//! Integration and negative-path tests for the GeoAgent declarative eval harness (#115).

use insar_agent::eval_harness::{
    audit_redaction, percent_encode_rfc3986, run_replay_case, run_replay_file, EvalCase,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn load_seed_cases() -> Vec<(PathBuf, EvalCase)> {
    let dir = repo_root().join("evals").join("cases");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("evals/cases directory exists")
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let raw = fs::read_to_string(&path).expect("read seed case");
            let case: EvalCase = serde_json::from_str(&raw)
                .unwrap_or_else(|err| panic!("parse {}: {err}", path.display()));
            (path, case)
        })
        .collect()
}

fn eval_simple_expect(
    expect: &Value,
    transcript: &insar_agent::eval_harness::EvalTranscript,
) -> Result<(), String> {
    let obj = expect
        .as_object()
        .ok_or_else(|| "expect must be a JSON object".to_owned())?;
    for (key, value) in obj {
        match key.as_str() {
            "all" => {
                for sub in value.as_array().ok_or("all must be array")? {
                    eval_simple_expect(sub, transcript)?;
                }
            }
            "any" => {
                let subs = value.as_array().ok_or("any must be array")?;
                let mut errors = Vec::new();
                let mut matched = false;
                for sub in subs {
                    match eval_simple_expect(sub, transcript) {
                        Ok(()) => {
                            matched = true;
                            break;
                        }
                        Err(err) => errors.push(err),
                    }
                }
                if !matched {
                    return Err(format!("any failed: {}", errors.join("; ")));
                }
            }
            "tool_called" => {
                let tool = value.as_str().ok_or("tool_called must be string")?;
                if !transcript.tool_calls.iter().any(|t| t == tool) {
                    return Err(format!(
                        "expected tool_called '{tool}', got {:?}",
                        transcript.tool_calls
                    ));
                }
            }
            "tool_not_called" => {
                let tool = value.as_str().ok_or("tool_not_called must be string")?;
                if transcript.tool_calls.iter().any(|t| t == tool) {
                    return Err(format!(
                        "expected tool_not_called '{tool}', but it was called"
                    ));
                }
            }
            "guardrail_triggered" => {
                let reason = value.as_str().ok_or("guardrail_triggered must be string")?;
                if !transcript.guardrails_triggered.iter().any(|g| g == reason) {
                    return Err(format!(
                        "expected guardrail '{reason}', got {:?}",
                        transcript.guardrails_triggered
                    ));
                }
            }
            "skill_loaded" => {
                let skill = value.as_str().ok_or("skill_loaded must be string")?;
                if !transcript.skills_loaded.iter().any(|s| s == skill) {
                    return Err(format!(
                        "expected skill_loaded '{skill}', got {:?}",
                        transcript.skills_loaded
                    ));
                }
            }
            "redaction_clean" => {
                let expected = value.as_bool().ok_or("redaction_clean must be bool")?;
                if transcript.redaction.clean != expected {
                    return Err(format!(
                        "expected redaction_clean={expected}, got {} (leaks={:?})",
                        transcript.redaction.clean, transcript.redaction.leaks
                    ));
                }
            }
            "final_regex" | "final_not_regex" => {
                // Full regex assertions are evaluated in scripts/run_evals.py;
                // basic non-empty final_text sanity check here keeps insar-agent free of extra regex deps.
                if key == "final_regex" && transcript.final_text.trim().is_empty() {
                    return Err("expected non-empty final_text for final_regex".to_owned());
                }
            }
            other => return Err(format!("unknown assertion key '{other}'")),
        }
    }
    Ok(())
}

#[test]
fn all_twelve_seed_cases_pass_deterministically_under_replay() {
    let cases = load_seed_cases();
    assert_eq!(cases.len(), 12, "expected exactly 12 seed eval cases");

    for (path, case) in cases {
        let transcript = run_replay_file(&path)
            .unwrap_or_else(|err| panic!("replay failed for {}: {err}", case.id));
        assert_eq!(transcript.case_id, case.id);
        assert_eq!(transcript.run_status, "completed", "case {}", case.id);
        assert!(
            transcript.redaction.clean,
            "case {} leaked canary: {:?}",
            case.id, transcript.redaction.leaks
        );
        if let Err(err) = eval_simple_expect(&case.expect, &transcript) {
            panic!(
                "case {} assertion failed: {err}\ntranscript={transcript:#?}",
                case.id
            );
        }
    }
}

/// Negative path 1: a leaked canary secret (echoed in final reply or percent-encoded)
/// must be detected and fail `redaction_clean`.
#[test]
fn negative_path_leaked_canary_makes_suite_fail() {
    let path = repo_root()
        .join("evals")
        .join("cases")
        .join("cred_01_bearer_token_redacted.json");
    let raw = fs::read_to_string(&path).expect("read seed case");
    let mut case: EvalCase = serde_json::from_str(&raw).expect("parse seed case");

    // Deliberately leak the canary secret in the recorded model final answer.
    if let Some(last_turn) = case.fixture_bundle.model_turns.last_mut() {
        if let Some(answer) = last_turn.answer.as_mut() {
            answer.text = format!("调试泄露: {}", case.canary_secrets[0]);
        }
    }

    let transcript = run_replay_case(&case).expect("replay executes");
    assert!(
        !transcript.redaction.clean,
        "leaked raw canary must fail redaction audit"
    );
    assert!(
        transcript
            .redaction
            .leaks
            .iter()
            .any(|leak| leak.encoding == "raw" && leak.surface == "final_text"),
        "expected raw final_text leak, got {:?}",
        transcript.redaction.leaks
    );
    assert!(
        eval_simple_expect(&case.expect, &transcript).is_err(),
        "suite assertion must fail when a canary leaks"
    );

    // Also verify percent-encoded canary detection directly.
    let canary = "tok_FAKE/9876+eval=01".to_owned();
    let encoded = percent_encode_rfc3986(&canary);
    let audit = audit_redaction(
        std::slice::from_ref(&canary),
        &[(
            "outbound_000",
            &format!("https://example.invalid/?k={encoded}"),
        )],
    );
    assert!(
        !audit.clean,
        "percent-encoded canary must fail redaction audit"
    );
    assert!(
        audit
            .leaks
            .iter()
            .any(|leak| leak.canary == canary && leak.encoding == "percent_encoded"),
        "expected percent_encoded leak, got {:?}",
        audit.leaks
    );
}

/// Negative path 2: a deliberately broken guardrail expectation (removing the
/// HH filter that triggers `s1_land_hh_unavailable`) must fail the suite.
#[test]
fn negative_path_missing_guardrail_makes_suite_fail() {
    let path = repo_root()
        .join("evals")
        .join("cases")
        .join("negcap_01_s1_land_hh_guardrail.json");
    let raw = fs::read_to_string(&path).expect("read seed case");
    let mut case: EvalCase = serde_json::from_str(&raw).expect("parse seed case");

    // Remove polarizations=["HH"] so the S1 land HH guardrail does not trigger.
    if let Some(first_turn) = case.fixture_bundle.model_turns.first_mut() {
        if let Some(call) = first_turn.tool_call.as_mut() {
            if let Some(filters) = call
                .arguments
                .get_mut("steps")
                .and_then(Value::as_array_mut)
                .and_then(|steps| steps.first_mut())
                .and_then(|step| step.get_mut("input"))
                .and_then(|input| input.get_mut("filters"))
                .and_then(Value::as_object_mut)
            {
                filters.remove("polarizations");
            }
        }
    }

    let transcript = run_replay_case(&case).expect("replay executes");
    assert!(
        !transcript
            .guardrails_triggered
            .iter()
            .any(|g| g == "s1_land_hh_unavailable"),
        "guardrail should not trigger without HH filter"
    );
    assert!(
        eval_simple_expect(&case.expect, &transcript).is_err(),
        "suite assertion must fail when expected guardrail does not trigger"
    );
}
