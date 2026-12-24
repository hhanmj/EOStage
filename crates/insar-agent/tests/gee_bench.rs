//! Open-source GEE-Bench v1 contract and Rust guardrail integration test.
use insar_agent::{
    eval_harness::{validate_case_id, EvalTranscript},
    guardrails::{
        evaluate_gee_scientific_guardrails, evaluate_pre_execution_guardrails,
        CODE_GEE_EMPTY_OR_SILENT_DEGRADE, CODE_GEE_SAR_DB_LINEAR_AVERAGE,
        CODE_GEE_SCENE_CLOUD_ONLY_MASK, CODE_GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT,
        CODE_GEE_UNSCALED_LANDSAT_DN,
    },
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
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

#[test]
fn gee_bench_v1_exercises_all_eighteen_cases_and_five_guardrails() {
    let path = repo_root()
        .join("tests")
        .join("evals")
        .join("gee_bench_v1.json");
    let raw = fs::read_to_string(&path).expect("gee_bench_v1.json must be readable");
    let bench: Value = serde_json::from_str(&raw).expect("gee_bench_v1.json must parse");

    let cases = bench["cases"].as_array().expect("cases must be an array");
    assert_eq!(cases.len(), 18, "GEE-Bench v1 must contain 18 cases");

    let mut probed_codes = BTreeSet::new();
    for (idx, case) in cases.iter().enumerate() {
        let expected_id = format!("GB-{:02}", idx + 1);
        assert_eq!(case["id"].as_str(), Some(expected_id.as_str()));
        let eval_id = case["eval_id"].as_str().expect("eval_id string");
        validate_case_id(eval_id)
            .unwrap_or_else(|err| panic!("{expected_id}: invalid eval_id '{eval_id}': {err}"));

        // Reference transcript must deserialize into the production EvalTranscript schema.
        let transcript: EvalTranscript =
            serde_json::from_value(case["reference_transcript"].clone())
                .unwrap_or_else(|err| panic!("{expected_id}: invalid transcript: {err}"));
        assert_eq!(transcript.case_id, eval_id);
        assert_eq!(transcript.run_status, "completed");
        assert!(transcript.redaction.clean);

        if let Some(probe) = case.get("guardrail_probe") {
            let tool_id = probe["tool_id"].as_str().expect("probe tool_id");
            let expected_code = probe["expected_code"]
                .as_str()
                .expect("probe expected_code");
            if tool_id == "gee_script_inspect" {
                // Read-only linter passes pre-execution so it can report all findings.
                assert!(
                    evaluate_pre_execution_guardrails(tool_id, &probe["input"]).is_none(),
                    "{expected_id}: read-only gee_script_inspect must not be short-circuited"
                );
                let direct = evaluate_gee_scientific_guardrails(tool_id, &probe["input"]);
                assert!(
                    direct.iter().any(|rej| rej.code == expected_code),
                    "{expected_id}: direct guardrail check missed {expected_code}"
                );
                probed_codes.insert(expected_code.to_owned());
            } else {
                let rejection = evaluate_pre_execution_guardrails(tool_id, &probe["input"])
                    .unwrap_or_else(|| panic!("{expected_id}: guardrail probe did not reject"));
                assert_eq!(
                    rejection.code, expected_code,
                    "{expected_id} probe code mismatch"
                );
                assert_ne!(
                    rejection.suggested_tool_id, rejection.tool_id,
                    "{expected_id}: rejection must not self-redirect"
                );
                probed_codes.insert(rejection.code);
            }
        }
    }

    let expected_codes: BTreeSet<String> = [
        CODE_GEE_UNSCALED_LANDSAT_DN,
        CODE_GEE_SCENE_CLOUD_ONLY_MASK,
        CODE_GEE_SAR_DB_LINEAR_AVERAGE,
        CODE_GEE_EMPTY_OR_SILENT_DEGRADE,
        CODE_GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(
        probed_codes, expected_codes,
        "GEE-Bench v1 probes must cover all 5 GEE scientific guardrails"
    );
}
