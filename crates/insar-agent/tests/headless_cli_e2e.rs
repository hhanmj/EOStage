//! End-to-end pure-Rust integration tests for Phase 3 Slice P3-B:
//! Headless EO Harness CLI (`eostage-cli`), Control-Plane JSON-RPC 2.0 stdio
//! driver, offline bench / lineage / compute-plan / checkpoint subcommands,
//! and MCP stdio tool bridge.

use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use insar_agent::bench_pilot::{PILOT20_SCHEMA_VERSION, PILOT20_TOTAL_CASES};
use insar_agent::compute_target::{
    ComputeJobRequirements, ComputeJobSpec, ComputeTargetRegistry, DataMountSpec, DataUri,
    EnvFingerprint, LocalHostTarget, NetworkPolicy, RegisteredComputeTarget, SlurmTarget,
};
use insar_agent::control_plane_protocol::{
    BearerTokenAuth, ControlPlaneResponse, JsonRpcId, CONTROL_PLANE_PROTOCOL_VERSION,
    CONTROL_PLANE_UNAUTHORIZED, JSON_RPC_INVALID_PARAMS, JSON_RPC_INVALID_REQUEST,
    JSON_RPC_METHOD_NOT_FOUND, JSON_RPC_PARSE_ERROR, MAX_JSON_RPC_MESSAGE_BYTES,
};
use insar_agent::geo_compute::{
    append_lineage_entry, GeoComputeScriptInfo, LineageEntry, LineageInput, LineageOutput,
};
use insar_agent::headless_cli::{
    parse_cli_args, run_cli_with_io, run_mcp_stdio_loop, run_serve_stdio_loop, CliCommand,
    PlanComputeEnvelope, ServeStdioConfig, EXIT_OK, EXIT_RUNTIME_ERROR, EXIT_USAGE_ERROR,
    MCP_PROTOCOL_VERSION_FALLBACK, MCP_PROTOCOL_VERSION_LATEST,
};
use serde_json::{json, Value};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn make_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "eostage_p3b_e2e_{tag}_{}_{}",
        std::process::id(),
        TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn sample_local_target() -> RegisteredComputeTarget {
    RegisteredComputeTarget::LocalHost(LocalHostTarget {
        target_id: "local-laptop".to_owned(),
        workspace_root: "/work/insar-ws".to_owned(),
        python_bin: "/opt/conda/bin/python3".to_owned(),
        max_concurrency: 2,
        supports_gpu: false,
        max_walltime_sec: 3_600,
        max_cpus: Some(8),
        max_memory_mb: Some(32_768),
    })
}

fn sample_slurm_target() -> RegisteredComputeTarget {
    RegisteredComputeTarget::SlurmHpc(SlurmTarget {
        target_id: "hpc-slurm".to_owned(),
        cluster_name: "earth-hpc".to_owned(),
        default_partition: "geo-gpu".to_owned(),
        allowed_partitions: vec!["geo-cpu".to_owned(), "geo-gpu".to_owned()],
        default_account: Some("insar_pi".to_owned()),
        allowed_accounts: vec!["insar_pi".to_owned()],
        default_qos: Some("normal".to_owned()),
        allowed_qos: vec!["normal".to_owned(), "priority".to_owned()],
        allowed_remote_roots: vec!["/gpfs/sar_archive".to_owned(), "/gpfs/scratch".to_owned()],
        python_bin: "/apps/conda/envs/mintpy/bin/python3".to_owned(),
        max_cpus: 64,
        max_memory_mb: 262_144,
        max_gpus: 4,
        max_walltime_sec: 172_800,
        max_concurrency: 32,
    })
}

fn sample_tb_slurm_job_spec() -> ComputeJobSpec {
    ComputeJobSpec {
        job_id: "job-slurm-tb-01".to_owned(),
        workspace_id: "ws-nisar".to_owned(),
        job_name: "mintpy_sbas_tb".to_owned(),
        script_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/run_mintpy.py")
            .expect("valid script uri"),
        working_dir_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/work")
            .expect("valid work uri"),
        output_dir_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/out")
            .expect("valid out uri"),
        input_mounts: vec![DataMountSpec {
            alias: "nisar_l2".to_owned(),
            uri: DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/nisar_rslc_2tb")
                .expect("valid mount uri"),
            read_only: true,
        }],
        args: vec!["--coherence".to_owned(), "0.65".to_owned()],
        env: BTreeMap::from([("SAR_TRACK".to_owned(), "042".to_owned())]),
        env_profile: Some("mintpy".to_owned()),
        network_policy: NetworkPolicy::Deny,
        walltime_sec: 7_200,
        cpus: 16,
        memory_mb: 65_536,
        gpus: 1,
    }
}

fn seed_verified_lineage_workspace(tag: &str) -> PathBuf {
    let dir = make_temp_dir(tag);
    let lineage_path = dir.join(".eostage").join("lineage.jsonl");
    let mk_entry = |id: &str, run_id: &str| LineageEntry {
        schema_version: 1,
        lineage_entry_id: id.to_owned(),
        run_id: run_id.to_owned(),
        workspace_id: "ws-cli-lineage".to_owned(),
        session_id: Some("sess-cli".to_owned()),
        timestamp_utc: "2026-12-26T00:00:00Z".to_owned(),
        target_id: "local-laptop".to_owned(),
        inputs: vec![LineageInput {
            alias: "raw_s1".to_owned(),
            uri: "file:///mnt/sar/s1_track42".to_owned(),
            access: "read_only_mount".to_owned(),
        }],
        script: GeoComputeScriptInfo {
            rel_path: "scripts/coherence_check.py".to_owned(),
            sha256: "a".repeat(64),
        },
        args: vec!["--threshold".to_owned(), "0.4".to_owned()],
        env_fingerprint: EnvFingerprint {
            kind: "conda".to_owned(),
            name: "insar".to_owned(),
            python_version: "3.11.9".to_owned(),
            key_packages: BTreeMap::from([("numpy".to_owned(), "2.1.0".to_owned())]),
        },
        exit_code: 0,
        duration_ms: 120,
        outputs: vec![LineageOutput {
            rel_path: "scratch/outputs/coherence.tif".to_owned(),
            sha256: "b".repeat(64),
            size_bytes: 4096,
            fingerprint_strategy: None,
            valid_fraction: Some(0.95),
            crs: Some("EPSG:32650".to_owned()),
        }],
        prev_entry_sha256: String::new(),
    };
    append_lineage_entry(&lineage_path, mk_entry("lin-001", "run-001")).expect("append lin-001");
    append_lineage_entry(&lineage_path, mk_entry("lin-002", "run-002")).expect("append lin-002");
    dir
}

fn run_cmd(args: &[&str], stdin_bytes: &[u8]) -> (i32, String, String) {
    let mut stdin = Cursor::new(stdin_bytes);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = match parse_cli_args(args.iter().copied()) {
        Ok(cmd) => run_cli_with_io(cmd, &mut stdin, &mut stdout, &mut stderr),
        Err(err) => {
            stderr.extend_from_slice(format!("usage error: {err}\n").as_bytes());
            EXIT_USAGE_ERROR
        }
    };
    (
        code,
        String::from_utf8(stdout).expect("utf8 stdout"),
        String::from_utf8(stderr).expect("utf8 stderr"),
    )
}

#[test]
fn cli_parsing_help_version_and_exit_codes() {
    let (help_code, help_out, _) = run_cmd(&["--help"], b"");
    assert_eq!(help_code, EXIT_OK);
    assert!(help_out.contains("eostage-cli"));
    assert!(help_out.contains("serve-stdio"));
    assert!(help_out.contains("mcp-stdio"));

    let (ver_code, ver_out, _) = run_cmd(&["--version"], b"");
    assert_eq!(ver_code, EXIT_OK);
    assert!(ver_out.contains(CONTROL_PLANE_PROTOCOL_VERSION));

    let (bad_sub_code, _, bad_sub_err) = run_cmd(&["nonexistent"], b"");
    assert_eq!(bad_sub_code, EXIT_USAGE_ERROR);
    assert!(bad_sub_err.contains("unknown subcommand"));

    let (missing_arg_code, _, _) = run_cmd(&["plan-compute", "--spec", "x.json"], b"");
    assert_eq!(missing_arg_code, EXIT_USAGE_ERROR);

    let (bad_flag_code, _, _) = run_cmd(&["bench", "--nope"], b"");
    assert_eq!(bad_flag_code, EXIT_USAGE_ERROR);

    assert_eq!(
        parse_cli_args(["serve-stdio", "--auth-token-env", "EOSTAGE_RPC_TOKEN"]),
        Ok(CliCommand::ServeStdio {
            auth_token_env: Some("EOSTAGE_RPC_TOKEN".to_owned()),
            workspace_root: None,
            targets: None,
        })
    );
}

#[test]
fn bench_json_e2e_passes_all_20_cases_deterministically() {
    let (code, stdout, stderr) = run_cmd(&["bench", "--json"], b"");
    assert_eq!(code, EXIT_OK, "stderr: {stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("valid bench JSON");
    assert_eq!(report["schema_version"], json!(PILOT20_SCHEMA_VERSION));
    assert_eq!(report["total_cases"], json!(PILOT20_TOTAL_CASES));
    assert_eq!(report["passed_cases"], json!(PILOT20_TOTAL_CASES));
    assert_eq!(report["pass_rate"], json!(1.0));
}

#[test]
fn plan_compute_tb_scale_gravity_routes_to_slurm_and_generates_dry_run_sbatch() {
    let dir = make_temp_dir("plan_compute");
    let targets_path = dir.join("targets.json");
    let spec_path = dir.join("spec.json");

    let targets = vec![sample_local_target(), sample_slurm_target()];
    fs::write(
        &targets_path,
        serde_json::to_string_pretty(&targets).expect("serialize targets"),
    )
    .expect("write targets");

    let envelope = PlanComputeEnvelope {
        spec: sample_tb_slurm_job_spec(),
        target_id: None,
        requirements: Some(ComputeJobRequirements {
            requires_gpu: true,
            min_cpus: 16,
            min_memory_mb: 65_536,
            estimated_walltime_sec: 7_200,
            require_network_isolation: false,
            require_read_only_mounts: true,
            estimated_data_bytes: Some(2 * 1024 * 1024 * 1024 * 1024),
        }),
    };
    let spec_json = serde_json::to_string_pretty(&envelope).expect("serialize spec");
    fs::write(&spec_path, &spec_json).expect("write spec");

    let targets_str = targets_path.to_str().expect("utf8 path");
    let spec_str = spec_path.to_str().expect("utf8 path");

    // 1. From file
    let (code, stdout, stderr) = run_cmd(
        &[
            "plan-compute",
            "--spec",
            spec_str,
            "--targets",
            targets_str,
            "--json",
        ],
        b"",
    );
    assert_eq!(code, EXIT_OK, "stderr: {stderr}");
    let out: Value = serde_json::from_str(&stdout).expect("valid plan JSON");
    assert_eq!(out["selected_target_id"], json!("hpc-slurm"));
    assert_eq!(out["recommendation"]["target_kind"], json!("slurm_hpc"));
    assert_eq!(out["plan"]["target_kind"], json!("slurm_hpc"));
    assert_eq!(out["plan"]["argv"][0], json!("sbatch"));
    let batch_script = out["plan"]["batch_script"]
        .as_str()
        .expect("slurm batch script present");
    assert!(batch_script.contains("#SBATCH --job-name=mintpy_sbas_tb"));
    assert!(batch_script.contains("#SBATCH --partition=geo-gpu"));
    assert!(batch_script.contains("test -r '/gpfs/sar_archive/nisar_rslc_2tb'"));
    assert!(!out["warnings"]
        .as_array()
        .expect("warnings array")
        .is_empty());

    // 2. From stdin (`--spec -`)
    let (stdin_code, stdin_out, stdin_err) = run_cmd(
        &[
            "plan-compute",
            "--spec",
            "-",
            "--targets",
            targets_str,
            "--json",
        ],
        spec_json.as_bytes(),
    );
    assert_eq!(stdin_code, EXIT_OK, "stderr: {stdin_err}");
    let stdin_val: Value = serde_json::from_str(&stdin_out).expect("valid stdin plan JSON");
    assert_eq!(stdin_val["selected_target_id"], json!("hpc-slurm"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lineage_verify_intact_tampered_symlink_and_export_provo_stac() {
    let dir = seed_verified_lineage_workspace("lineage");
    let ws_str = dir.to_str().expect("utf8 workspace");

    // 1. Intact chain passes with exit code 0
    let (ok_code, ok_out, ok_err) =
        run_cmd(&["lineage", "verify", "--workspace", ws_str, "--json"], b"");
    assert_eq!(ok_code, EXIT_OK, "stderr: {ok_err}");
    let ok_val: Value = serde_json::from_str(&ok_out).expect("verify JSON");
    assert_eq!(ok_val["valid"], json!(true));
    assert_eq!(ok_val["entry_count"], json!(2));

    // 2. Export PROV-O to stdout and STAC to file
    let (provo_code, provo_out, provo_err) = run_cmd(
        &[
            "lineage",
            "export",
            "--workspace",
            ws_str,
            "--format",
            "provo",
        ],
        b"",
    );
    assert_eq!(provo_code, EXIT_OK, "stderr: {provo_err}");
    let provo_val: Value = serde_json::from_str(&provo_out).expect("valid PROV-O JSON");
    assert!(provo_val.get("@context").is_some());

    let stac_out_path = dir.join("stac_export.json");
    let stac_out_str = stac_out_path.to_str().expect("utf8 stac path");
    let (stac_code, _, stac_err) = run_cmd(
        &[
            "lineage",
            "export",
            "--workspace",
            ws_str,
            "--format",
            "stac",
            "--output",
            stac_out_str,
        ],
        b"",
    );
    assert_eq!(stac_code, EXIT_OK, "stderr: {stac_err}");
    let stac_raw = fs::read_to_string(&stac_out_path).expect("read stac export");
    let stac_val: Value = serde_json::from_str(&stac_raw).expect("valid STAC JSON");
    assert!(stac_val.is_object());

    // 3. Tamper lineage.jsonl -> fails closed with exit code 1
    let lineage_path = dir.join(".eostage").join("lineage.jsonl");
    let orig = fs::read_to_string(&lineage_path).expect("read lineage");
    let tampered = orig.replacen("run-001", "run-tampered", 1);
    fs::write(&lineage_path, tampered).expect("write tampered lineage");

    let (tamper_code, tamper_out, _) =
        run_cmd(&["lineage", "verify", "--workspace", ws_str, "--json"], b"");
    assert_eq!(tamper_code, EXIT_RUNTIME_ERROR);
    let tamper_val: Value = serde_json::from_str(&tamper_out).expect("tamper verify JSON");
    assert_eq!(tamper_val["valid"], json!(false));

    // Export also fails closed on tampered lineage
    let (export_fail_code, _, _) = run_cmd(
        &[
            "lineage",
            "export",
            "--workspace",
            ws_str,
            "--format",
            "provo",
        ],
        b"",
    );
    assert_eq!(export_fail_code, EXIT_RUNTIME_ERROR);

    // 4. Symlinked lineage.jsonl fails closed (Unix)
    #[cfg(unix)]
    {
        let sym_dir = make_temp_dir("lineage_symlink");
        let real_file = sym_dir.join("real_lineage.jsonl");
        fs::write(&real_file, orig).expect("write real lineage");
        let dot_dir = sym_dir.join(".eostage");
        fs::create_dir_all(&dot_dir).expect("create .eostage");
        std::os::unix::fs::symlink(&real_file, dot_dir.join("lineage.jsonl"))
            .expect("create symlink");

        let sym_str = sym_dir.to_str().expect("utf8 sym dir");
        let (sym_code, sym_out, _) = run_cmd(
            &["lineage", "verify", "--workspace", sym_str, "--json"],
            b"",
        );
        assert_eq!(sym_code, EXIT_RUNTIME_ERROR);
        let sym_val: Value = serde_json::from_str(&sym_out).expect("symlink verify JSON");
        assert_eq!(sym_val["valid"], json!(false));
        assert!(sym_val["error"].as_str().unwrap_or("").contains("symlink"));

        let _ = fs::remove_dir_all(&sym_dir);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn checkpoint_list_create_and_rewind_drive_zone_w_end_to_end() {
    let dir = make_temp_dir("checkpoint");
    let ws_str = dir.to_str().expect("utf8 workspace");

    let script_dir = dir.join("scripts");
    fs::create_dir_all(&script_dir).expect("create scripts dir");
    let target_file = script_dir.join("analysis.py");
    fs::write(&target_file, "VERSION = 1\n").expect("write v1");

    // Create checkpoint 1
    let (c1_code, c1_out, c1_err) = run_cmd(
        &[
            "checkpoint",
            "create",
            "--workspace",
            ws_str,
            "--session",
            "sess-hpc",
            "--checkpoint-id",
            "cp-001",
            "--step",
            "1",
            "--json",
        ],
        b"",
    );
    assert_eq!(c1_code, EXIT_OK, "stderr: {c1_err}");
    let c1_val: Value = serde_json::from_str(&c1_out).expect("cp1 JSON");
    assert_eq!(c1_val["checkpoint_id"], json!("cp-001"));

    // Modify file and create checkpoint 2
    fs::write(&target_file, "VERSION = 2\n").expect("write v2");
    let (c2_code, _, c2_err) = run_cmd(
        &[
            "checkpoint",
            "create",
            "--workspace",
            ws_str,
            "--session",
            "sess-hpc",
            "--checkpoint-id",
            "cp-002",
            "--parent",
            "cp-001",
            "--step",
            "2",
            "--json",
        ],
        b"",
    );
    assert_eq!(c2_code, EXIT_OK, "stderr: {c2_err}");

    // List checkpoints
    let (list_code, list_out, list_err) = run_cmd(
        &[
            "checkpoint",
            "list",
            "--workspace",
            ws_str,
            "--session",
            "sess-hpc",
            "--json",
        ],
        b"",
    );
    assert_eq!(list_code, EXIT_OK, "stderr: {list_err}");
    let list_val: Value = serde_json::from_str(&list_out).expect("list JSON");
    assert_eq!(list_val["checkpoints"].as_array().unwrap().len(), 2);

    // Rewind to cp-001 and verify file restored to VERSION = 1
    let (rw_code, rw_out, rw_err) = run_cmd(
        &[
            "checkpoint",
            "rewind",
            "--workspace",
            ws_str,
            "--session",
            "sess-hpc",
            "--to",
            "cp-001",
            "--mode",
            "conversation_and_files",
            "--json",
        ],
        b"",
    );
    assert_eq!(rw_code, EXIT_OK, "stderr: {rw_err}");
    let rw_val: Value = serde_json::from_str(&rw_out).expect("rewind JSON");
    assert_eq!(rw_val["target_checkpoint_id"], json!("cp-001"));
    assert_eq!(
        fs::read_to_string(&target_file).expect("read restored file"),
        "VERSION = 1\n"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn serve_stdio_full_dispatch_auth_oversized_unknown_fields_and_null_result_roundtrip() {
    let ws = seed_verified_lineage_workspace("serve_stdio");
    let test_bearer = "test_eostage_stdio_0123456789abcdef012345";

    let mut registry = ComputeTargetRegistry::new();
    registry.register(sample_local_target()).expect("reg local");
    registry.register(sample_slurm_target()).expect("reg slurm");

    let config = ServeStdioConfig {
        auth: Some(BearerTokenAuth::new(test_bearer).expect("valid auth")),
        workspace_root: Some(ws.clone()),
        registry,
    };

    let compute_params = json!({
        "spec": sample_tb_slurm_job_spec(),
        "requirements": {
            "requires_gpu": true,
            "min_cpus": 16,
            "min_memory_mb": 65536,
            "estimated_walltime_sec": 7200,
            "require_read_only_mounts": true,
            "estimated_data_bytes": 2199023255552_u64
        }
    });

    let reqs = vec![
        // 1. Valid health.ping with Bearer auth
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "health.ping",
            "params": {},
            "authorization": format!("Bearer {test_bearer}")
        })
        .to_string(),
        // 2. Valid workspace.list
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "workspace.list",
            "params": {},
            "authorization": format!("Bearer {test_bearer}")
        })
        .to_string(),
        // 3. Valid compute.plan
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "compute.plan",
            "params": compute_params,
            "authorization": format!("Bearer {test_bearer}")
        })
        .to_string(),
        // 4. Valid lineage.verify
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "lineage.verify",
            "params": { "workspace": ws.to_str().expect("utf8 ws") },
            "authorization": format!("Bearer {test_bearer}")
        })
        .to_string(),
        // 5. Valid bench.run
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "bench.run",
            "params": {},
            "authorization": format!("Bearer {test_bearer}")
        })
        .to_string(),
        // 6. Malformed JSON -> -32700
        "{malformed".to_owned(),
        // 7. Unknown top-level field -> -32600
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "health.ping",
            "params": {},
            "extra_field": 123,
            "authorization": format!("Bearer {test_bearer}")
        })
        .to_string(),
        // 8. Unauthorized (missing token) -> -32001
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "health.ping",
            "params": {}
        })
        .to_string(),
        // 9. Unknown method -> -32601
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "unknown.method",
            "params": {},
            "authorization": format!("Bearer {test_bearer}")
        })
        .to_string(),
        // 10. Oversized >1 MiB line -> -32600
        "a".repeat(MAX_JSON_RPC_MESSAGE_BYTES + 128),
        // 11. Exact ControlPlane v1 snake_case method `list_targets`
        json!({
            "jsonrpc": "2.0",
            "id": "v1-targets",
            "method": "list_targets",
            "params": {},
            "authorization": format!("Bearer {test_bearer}")
        })
        .to_string(),
    ];

    let wire_in = format!("{}\n", reqs.join("\n"));
    let mut reader = Cursor::new(wire_in.into_bytes());
    let mut out = Vec::new();
    run_serve_stdio_loop(&mut reader, &mut out, &config).expect("stdio loop ok");

    let out_str = String::from_utf8(out).expect("utf8 out");
    assert!(
        !out_str.contains(test_bearer),
        "bearer token leaked in response stream"
    );
    let responses: Vec<ControlPlaneResponse> = out_str
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid ControlPlaneResponse"))
        .collect();
    assert_eq!(responses.len(), 11);

    // 1. health.ping
    assert_eq!(responses[0].result.as_ref().unwrap()["status"], json!("ok"));
    // 2. workspace.list
    assert!(!responses[1].result.as_ref().unwrap()["workspaces"]
        .as_array()
        .unwrap()
        .is_empty());
    // 3. compute.plan -> SlurmHpc
    assert_eq!(
        responses[2].result.as_ref().unwrap()["selected_target_id"],
        json!("hpc-slurm")
    );
    // 4. lineage.verify -> valid 2 entries
    assert_eq!(responses[3].result.as_ref().unwrap()["valid"], json!(true));
    assert_eq!(
        responses[3].result.as_ref().unwrap()["entry_count"],
        json!(2)
    );
    // 5. bench.run -> 20/20
    assert_eq!(
        responses[4].result.as_ref().unwrap()["passed_cases"],
        json!(PILOT20_TOTAL_CASES)
    );
    // 6. Malformed -> -32700
    assert_eq!(
        responses[5].error.as_ref().unwrap().code,
        JSON_RPC_PARSE_ERROR
    );
    // 7. Unknown field -> -32600
    assert_eq!(
        responses[6].error.as_ref().unwrap().code,
        JSON_RPC_INVALID_REQUEST
    );
    // 8. Unauthorized -> -32001
    assert_eq!(
        responses[7].error.as_ref().unwrap().code,
        CONTROL_PLANE_UNAUTHORIZED
    );
    // 9. Unknown method -> -32601
    assert_eq!(
        responses[8].error.as_ref().unwrap().code,
        JSON_RPC_METHOD_NOT_FOUND
    );
    // 10. Oversized -> -32600
    assert_eq!(
        responses[9].error.as_ref().unwrap().code,
        JSON_RPC_INVALID_REQUEST
    );
    // 11. list_targets -> 2 targets
    assert_eq!(
        responses[10].result.as_ref().unwrap()["targets"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Explicit `result: null` round-trip invariant on ControlPlaneResponse
    let null_resp =
        ControlPlaneResponse::ok(JsonRpcId::Number(99), &Value::Null).expect("ok null response");
    let null_wire = serde_json::to_string(&null_resp).expect("serialize null resp");
    assert!(null_wire.contains("\"result\":null"));
    let decoded_null: ControlPlaneResponse =
        serde_json::from_str(&null_wire).expect("deserialize null resp");
    assert_eq!(decoded_null.result, Some(Value::Null));
    assert!(decoded_null.validate().is_ok());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn mcp_stdio_initialize_tools_list_physics_guard_and_unknown_tool() {
    let ws = seed_verified_lineage_workspace("mcp_stdio");
    let reqs = [
        // 1. initialize (2025-03-26)
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": MCP_PROTOCOL_VERSION_LATEST,
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0.0" }
            }
        })
        .to_string(),
        // 2. notification (must produce NO response line)
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        })
        .to_string(),
        // 3. initialize fallback (2024-11-05)
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "initialize",
            "params": { "protocolVersion": MCP_PROTOCOL_VERSION_FALLBACK }
        })
        .to_string(),
        // 4. tools/list
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/list"
        })
        .to_string(),
        // 5. tools/call eo_physics_guard_check: valid coherence 0.68 -> passes
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "eo_physics_guard_check",
                "arguments": { "sar_mean_coherence": 0.68 }
            }
        })
        .to_string(),
        // 6. tools/call eo_physics_guard_check: out-of-bounds coherence 1.25 -> blocked by PHY-SAR-005
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "eo_physics_guard_check",
                "arguments": { "sar_mean_coherence": 1.25 }
            }
        })
        .to_string(),
        // 7. tools/call eo_lineage_verify
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "eo_lineage_verify",
                "arguments": { "workspace": ws.to_str().expect("utf8 ws") }
            }
        })
        .to_string(),
        // 8. tools/call unknown tool -> -32602
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "eo_nonexistent_tool",
                "arguments": {}
            }
        })
        .to_string(),
    ];

    let wire_in = format!("{}\n", reqs.join("\n"));
    let mut reader = Cursor::new(wire_in.into_bytes());
    let mut out = Vec::new();
    run_mcp_stdio_loop(&mut reader, &mut out).expect("mcp loop ok");

    let out_str = String::from_utf8(out).expect("utf8 out");
    let responses: Vec<ControlPlaneResponse> = out_str
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid MCP JSON-RPC response"))
        .collect();
    // 8 inputs minus 1 notification = 7 responses
    assert_eq!(responses.len(), 7);

    // 1. initialize 2025-03-26
    assert_eq!(
        responses[0].result.as_ref().unwrap()["protocolVersion"],
        json!(MCP_PROTOCOL_VERSION_LATEST)
    );
    // 2. initialize 2024-11-05
    assert_eq!(
        responses[1].result.as_ref().unwrap()["protocolVersion"],
        json!(MCP_PROTOCOL_VERSION_FALLBACK)
    );
    // 3. tools/list
    let tools = responses[2].result.as_ref().unwrap()["tools"]
        .as_array()
        .unwrap();
    assert_eq!(tools.len(), 4);

    // 4. valid coherence 0.68 -> passed: true, no findings
    let valid_struct = &responses[3].result.as_ref().unwrap()["structuredContent"];
    assert_eq!(valid_struct["passed"], json!(true));
    assert!(valid_struct["findings"].as_array().unwrap().is_empty());

    // 5. invalid coherence 1.25 -> passed: false, blocked by PHY-SAR-005
    let bad_struct = &responses[4].result.as_ref().unwrap()["structuredContent"];
    assert_eq!(bad_struct["passed"], json!(false));
    assert!(bad_struct["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["rule_id"] == json!("PHY-SAR-005") && f["severity"] == json!("block")));

    // 6. eo_lineage_verify -> valid: true
    let lin_struct = &responses[5].result.as_ref().unwrap()["structuredContent"];
    assert_eq!(lin_struct["valid"], json!(true));
    assert_eq!(lin_struct["entry_count"], json!(2));

    // 7. unknown tool -> -32602
    assert_eq!(
        responses[6].error.as_ref().unwrap().code,
        JSON_RPC_INVALID_PARAMS
    );

    let _ = fs::remove_dir_all(&ws);
}
