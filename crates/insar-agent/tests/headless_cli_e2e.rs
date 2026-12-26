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
    CONTROL_PLANE_TARGET_NOT_FOUND, CONTROL_PLANE_UNAUTHORIZED, CONTROL_PLANE_VALIDATION_FAILED,
    JSON_RPC_INVALID_PARAMS, JSON_RPC_INVALID_REQUEST, JSON_RPC_METHOD_NOT_FOUND,
    JSON_RPC_PARSE_ERROR, MAX_JSON_RPC_MESSAGE_BYTES,
};
use insar_agent::geo_compute::{
    append_lineage_entry, sha256_file, GeoComputeScriptInfo, LineageEntry, LineageInput,
    LineageOutput,
};
use insar_agent::headless_cli::{
    dispatch_control_plane_line_optional, dispatch_mcp_line_with_config, execute_plan_compute,
    parse_cli_args, parse_cli_os_args, resolve_confined_workspace_path, run_cli_from_os_args,
    run_cli_with_io, run_mcp_stdio_loop, run_mcp_stdio_loop_with_config, run_serve_stdio_loop,
    verify_workspace_lineage, CliCommand, McpStdioConfig, PlanComputeEnvelope, PlanComputeError,
    ServeStdioConfig, EXIT_OK, EXIT_RUNTIME_ERROR, EXIT_USAGE_ERROR, MCP_PROTOCOL_VERSION_FALLBACK,
    MCP_PROTOCOL_VERSION_LATEST,
};
use insar_agent::lineage_fingerprint::{fingerprint_safe_directory, FingerprintStrategy};
use insar_agent::WORKSPACE_MANIFEST_REL_PATH;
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

#[test]
fn workspace_root_confinement_validated_at_startup_and_enforced_in_serve_and_mcp() {
    let root = make_temp_dir("confinement_root");
    let outside = make_temp_dir("confinement_outside");
    let inside_ws = root.join("ws_inside");
    fs::create_dir_all(inside_ws.join(".eostage")).expect("create inside ws");

    // Seed valid lineage inside confined workspace
    let lineage_path = inside_ws.join(".eostage").join("lineage.jsonl");
    append_lineage_entry(
        &lineage_path,
        LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin-conf-1".to_owned(),
            run_id: "run-conf-1".to_owned(),
            workspace_id: "ws-conf".to_owned(),
            session_id: None,
            timestamp_utc: "2026-12-26T00:00:00Z".to_owned(),
            target_id: "local-laptop".to_owned(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/run.py".to_owned(),
                sha256: "a".repeat(64),
            },
            args: vec![],
            env_fingerprint: EnvFingerprint {
                kind: "conda".to_owned(),
                name: "insar".to_owned(),
                python_version: "3.11.9".to_owned(),
                key_packages: BTreeMap::new(),
            },
            exit_code: 0,
            duration_ms: 10,
            outputs: vec![],
            prev_entry_sha256: String::new(),
        },
    )
    .expect("append lineage");

    // 1. Startup rejects missing --workspace-root in both serve-stdio and mcp-stdio
    let missing = root.join("does_not_exist");
    let missing_str = missing.to_str().expect("utf8 missing");
    let (s_code, _, s_err) = run_cmd(&["serve-stdio", "--workspace-root", missing_str], b"");
    assert_eq!(s_code, EXIT_RUNTIME_ERROR);
    assert!(s_err.contains("workspace-root"));

    let (m_code, _, m_err) = run_cmd(&["mcp-stdio", "--workspace-root", missing_str], b"");
    assert_eq!(m_code, EXIT_RUNTIME_ERROR);
    assert!(m_err.contains("workspace-root"));

    // 2. Direct helper rejects traversal and outside absolute paths with generic message
    assert!(
        resolve_confined_workspace_path(Some(&root), std::path::Path::new("ws_inside")).is_ok()
    );
    assert!(resolve_confined_workspace_path(Some(&root), &inside_ws).is_ok());
    let trav_err = resolve_confined_workspace_path(
        Some(&root),
        std::path::Path::new("../confinement_outside"),
    )
    .expect_err("traversal must fail");
    assert_eq!(trav_err, "workspace path escapes configured workspace_root");
    let abs_err = resolve_confined_workspace_path(Some(&root), &outside)
        .expect_err("outside abs path must fail");
    assert_eq!(abs_err, "workspace path escapes configured workspace_root");

    // 3. serve-stdio enforces confinement in workspace.list and lineage.verify
    let serve_cfg = ServeStdioConfig {
        auth: None,
        workspace_root: Some(root.clone()),
        registry: ComputeTargetRegistry::new(),
    };
    let escape_list = dispatch_control_plane_line_optional(
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "workspace.list",
            "params": { "root": outside.to_str().expect("utf8 outside") }
        })
        .to_string(),
        &serve_cfg,
    )
    .expect("response");
    assert_eq!(
        escape_list.error.as_ref().unwrap().code,
        CONTROL_PLANE_VALIDATION_FAILED
    );
    assert_eq!(
        escape_list.error.as_ref().unwrap().message,
        "workspace path escapes configured workspace_root"
    );

    let escape_verify = dispatch_control_plane_line_optional(
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "lineage.verify",
            "params": { "workspace": outside.to_str().expect("utf8 outside") }
        })
        .to_string(),
        &serve_cfg,
    )
    .expect("response");
    assert_eq!(
        escape_verify.error.as_ref().unwrap().code,
        CONTROL_PLANE_VALIDATION_FAILED
    );
    assert_eq!(
        escape_verify.error.as_ref().unwrap().message,
        "workspace path escapes configured workspace_root"
    );

    let ok_verify = dispatch_control_plane_line_optional(
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "lineage.verify",
            "params": { "workspace": "ws_inside" }
        })
        .to_string(),
        &serve_cfg,
    )
    .expect("response");
    assert_eq!(ok_verify.result.as_ref().unwrap()["valid"], json!(true));

    // 4. mcp-stdio enforces confinement in eo_lineage_verify
    let mcp_cfg = McpStdioConfig {
        workspace_root: Some(root.clone()),
    };
    let mcp_escape = dispatch_mcp_line_with_config(
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "eo_lineage_verify",
                "arguments": { "workspace": outside.to_str().expect("utf8 outside") }
            }
        })
        .to_string(),
        &mcp_cfg,
    )
    .expect("mcp response");
    let mcp_res = mcp_escape.result.as_ref().expect("CallToolResult");
    assert_eq!(mcp_res["isError"], json!(true));
    assert_eq!(mcp_res["structuredContent"]["valid"], json!(false));
    assert_eq!(
        mcp_res["structuredContent"]["error"],
        json!("workspace path escapes configured workspace_root")
    );

    let mcp_ok = dispatch_mcp_line_with_config(
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "eo_lineage_verify",
                "arguments": { "workspace": "ws_inside" }
            }
        })
        .to_string(),
        &mcp_cfg,
    )
    .expect("mcp response");
    assert_eq!(mcp_ok.result.as_ref().unwrap()["isError"], json!(false));
    assert_eq!(
        mcp_ok.result.as_ref().unwrap()["structuredContent"]["valid"],
        json!(true)
    );

    // 5. Unix symlink escape rejected at startup and inside workspace_root
    #[cfg(unix)]
    {
        let sym_root = root.join("sym_escape");
        std::os::unix::fs::symlink(&outside, &sym_root).expect("create symlink");
        let sym_str = sym_root.to_str().expect("utf8 sym");

        let (sym_s, _, _) = run_cmd(&["serve-stdio", "--workspace-root", sym_str], b"");
        assert_eq!(sym_s, EXIT_RUNTIME_ERROR);
        let (sym_m, _, _) = run_cmd(&["mcp-stdio", "--workspace-root", sym_str], b"");
        assert_eq!(sym_m, EXIT_RUNTIME_ERROR);

        let sym_err =
            resolve_confined_workspace_path(Some(&root), std::path::Path::new("sym_escape"))
                .expect_err("symlink escape must fail");
        assert_eq!(sym_err, "workspace path escapes configured workspace_root");
    }

    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn mcp_physics_guard_merges_preflight_and_shorthand_and_rejects_conflicts() {
    let cfg = McpStdioConfig::default();

    // 1. Merge preflight + non-conflicting top-level sar_mean_coherence -> triggers PHY-SAR-005
    let merged_coh = dispatch_mcp_line_with_config(
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "eo_physics_guard_check",
                "arguments": {
                    "preflight": { "input_crs": "EPSG:4326" },
                    "sar_mean_coherence": 1.25
                }
            }
        })
        .to_string(),
        &cfg,
    )
    .expect("resp");
    let structured = &merged_coh.result.as_ref().unwrap()["structuredContent"];
    assert_eq!(structured["passed"], json!(false));
    assert!(structured["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["rule_id"] == json!("PHY-SAR-005")));

    // 2. Merge preflight + non-conflicting top-level script_content -> triggers unsafe pickle check
    let merged_script = dispatch_mcp_line_with_config(
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "eo_physics_guard_check",
                "arguments": {
                    "preflight": { "input_crs": "EPSG:32650" },
                    "script_rel_path": "scripts/load.py",
                    "script_content": "import pickle\nobj = pickle.loads(raw_bytes)\n"
                }
            }
        })
        .to_string(),
        &cfg,
    )
    .expect("resp");
    let script_struct = &merged_script.result.as_ref().unwrap()["structuredContent"];
    assert_eq!(script_struct["passed"], json!(false));
    assert!(!script_struct["findings"].as_array().unwrap().is_empty());

    // 3. Conflicting duplicate script_content / script_rel_path / input_crs -> -32602
    for conflict_args in [
        json!({
            "preflight": { "script_content": "a = 1" },
            "script_content": "a = 2"
        }),
        json!({
            "preflight": { "script_rel_path": "scripts/a.py" },
            "script_rel_path": "scripts/b.py"
        }),
        json!({
            "preflight": { "input_crs": "EPSG:4326" },
            "input_crs": "EPSG:32650"
        }),
    ] {
        let conflict = dispatch_mcp_line_with_config(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "eo_physics_guard_check",
                    "arguments": conflict_args
                }
            })
            .to_string(),
            &cfg,
        )
        .expect("resp");
        assert_eq!(
            conflict.error.as_ref().unwrap().code,
            JSON_RPC_INVALID_PARAMS
        );
    }
}

#[test]
fn non_utf8_os_args_return_usage_error_without_panicking() {
    use std::ffi::OsString;

    assert_eq!(
        parse_cli_os_args([OsString::from("--version")]),
        Ok(CliCommand::Version)
    );
    assert_eq!(
        run_cli_from_os_args([OsString::from("unknown-subcmd")]),
        EXIT_USAGE_ERROR
    );

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let bad_arg = OsString::from_vec(vec![0xff, 0xfe, b'x']);
        let err = parse_cli_os_args([OsString::from("bench"), bad_arg.clone()])
            .expect_err("non-UTF-8 arg must return CliParseError");
        assert!(err.message.contains("UTF-8"));
        assert_eq!(
            run_cli_from_os_args([OsString::from("bench"), bad_arg]),
            EXIT_USAGE_ERROR
        );
    }
}

struct FaultyBufReader {
    steps: Vec<Result<Vec<u8>, std::io::ErrorKind>>,
    idx: usize,
    cur_buf: Vec<u8>,
    cur_pos: usize,
}

impl FaultyBufReader {
    fn new(steps: Vec<Result<Vec<u8>, std::io::ErrorKind>>) -> Self {
        Self {
            steps,
            idx: 0,
            cur_buf: Vec::new(),
            cur_pos: 0,
        }
    }
}

impl std::io::Read for FaultyBufReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let avail = std::io::BufRead::fill_buf(self)?;
        let n = avail.len().min(buf.len());
        buf[..n].copy_from_slice(&avail[..n]);
        std::io::BufRead::consume(self, n);
        Ok(n)
    }
}

impl std::io::BufRead for FaultyBufReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.cur_pos < self.cur_buf.len() {
            return Ok(&self.cur_buf[self.cur_pos..]);
        }
        if self.idx >= self.steps.len() {
            return Ok(&[]);
        }
        let step = self.steps[self.idx].clone();
        self.idx += 1;
        match step {
            Ok(bytes) => {
                self.cur_buf = bytes;
                self.cur_pos = 0;
                Ok(&self.cur_buf[..])
            }
            Err(kind) => Err(std::io::Error::new(kind, "injected io error")),
        }
    }

    fn consume(&mut self, amt: usize) {
        self.cur_pos = (self.cur_pos + amt).min(self.cur_buf.len());
    }
}

#[test]
fn stdio_loops_retry_eintr_recover_invalid_utf8_and_exit_on_fatal_io_error() {
    // 1. serve-stdio: EINTR -> valid ping -> invalid UTF-8 -> valid ping -> fatal BrokenPipe
    let mut serve_reader = FaultyBufReader::new(vec![
        Err(std::io::ErrorKind::Interrupted),
        Ok(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"health.ping\",\"params\":{}}\n".to_vec()),
        Ok(vec![0xff, 0xfe, b'\n']),
        Ok(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"health.ping\",\"params\":{}}\n".to_vec()),
        Err(std::io::ErrorKind::BrokenPipe),
    ]);
    let mut serve_out = Vec::new();
    let serve_res = run_serve_stdio_loop(
        &mut serve_reader,
        &mut serve_out,
        &ServeStdioConfig::default(),
    );
    assert!(serve_res.is_err(), "fatal IO error must exit with Err");

    let serve_lines: Vec<ControlPlaneResponse> = String::from_utf8(serve_out)
        .expect("utf8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonrpc"))
        .collect();
    assert_eq!(serve_lines.len(), 3);
    assert_eq!(
        serve_lines[0].result.as_ref().unwrap()["status"],
        json!("ok")
    );
    assert_eq!(
        serve_lines[1].error.as_ref().unwrap().code,
        JSON_RPC_PARSE_ERROR
    );
    assert_eq!(
        serve_lines[2].result.as_ref().unwrap()["status"],
        json!("ok")
    );

    // 2. mcp-stdio: EINTR -> valid ping -> invalid UTF-8 -> valid ping -> fatal BrokenPipe
    let mut mcp_reader = FaultyBufReader::new(vec![
        Err(std::io::ErrorKind::Interrupted),
        Ok(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":{}}\n".to_vec()),
        Ok(vec![0xff, 0xfe, b'\n']),
        Ok(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\",\"params\":{}}\n".to_vec()),
        Err(std::io::ErrorKind::BrokenPipe),
    ]);
    let mut mcp_out = Vec::new();
    let mcp_res =
        run_mcp_stdio_loop_with_config(&mut mcp_reader, &mut mcp_out, &McpStdioConfig::default());
    assert!(mcp_res.is_err(), "fatal IO error must exit with Err");

    let mcp_lines: Vec<ControlPlaneResponse> = String::from_utf8(mcp_out)
        .expect("utf8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonrpc"))
        .collect();
    assert_eq!(mcp_lines.len(), 3);
    assert!(mcp_lines[0].error.is_none());
    assert_eq!(
        mcp_lines[1].error.as_ref().unwrap().code,
        JSON_RPC_PARSE_ERROR
    );
    assert!(mcp_lines[2].error.is_none());
}

#[test]
fn strict_json_rpc_envelope_arrays_null_id_notifications_and_typed_params() {
    let serve_cfg = ServeStdioConfig::default();
    let mcp_cfg = McpStdioConfig::default();

    // 1. Non-object JSON frames (arrays & primitives) -> -32600
    for frame in [
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#,
        "42",
        "null",
    ] {
        let s = dispatch_control_plane_line_optional(frame, &serve_cfg).expect("serve err");
        assert_eq!(s.error.as_ref().unwrap().code, JSON_RPC_INVALID_REQUEST);
        assert!(s.validate().is_ok());

        let m = dispatch_mcp_line_with_config(frame, &mcp_cfg).expect("mcp err");
        assert_eq!(m.error.as_ref().unwrap().code, JSON_RPC_INVALID_REQUEST);
        assert!(m.validate().is_ok());
    }

    // 2. Explicit `id: null` -> -32600 with id: 0
    let null_id_line = r#"{"jsonrpc":"2.0","id":null,"method":"health.ping","params":{}}"#;
    let s_null = dispatch_control_plane_line_optional(null_id_line, &serve_cfg).expect("serve err");
    assert_eq!(s_null.id, JsonRpcId::Number(0));
    assert_eq!(
        s_null.error.as_ref().unwrap().code,
        JSON_RPC_INVALID_REQUEST
    );
    assert!(s_null.validate().is_ok());

    let m_null = dispatch_mcp_line_with_config(null_id_line, &mcp_cfg).expect("mcp err");
    assert_eq!(m_null.id, JsonRpcId::Number(0));
    assert_eq!(
        m_null.error.as_ref().unwrap().code,
        JSON_RPC_INVALID_REQUEST
    );
    assert!(m_null.validate().is_ok());

    // 3. Invalid string id before jsonrpc version check -> fallback id 0 (validates cleanly)
    let bad_id_ver = r#"{"jsonrpc":"1.0","id":"","method":"ping","params":{}}"#;
    let s_bad = dispatch_control_plane_line_optional(bad_id_ver, &serve_cfg).expect("serve err");
    assert_eq!(s_bad.id, JsonRpcId::Number(0));
    assert_eq!(s_bad.error.as_ref().unwrap().code, JSON_RPC_INVALID_REQUEST);
    assert!(s_bad.validate().is_ok());

    let m_bad = dispatch_mcp_line_with_config(bad_id_ver, &mcp_cfg).expect("mcp err");
    assert_eq!(m_bad.id, JsonRpcId::Number(0));
    assert_eq!(m_bad.error.as_ref().unwrap().code, JSON_RPC_INVALID_REQUEST);
    assert!(m_bad.validate().is_ok());

    // 4. Absent `id` notifications emit NO response in BOTH serve-stdio and mcp-stdio
    assert!(dispatch_control_plane_line_optional(
        r#"{"jsonrpc":"2.0","method":"health.ping","params":{}}"#,
        &serve_cfg,
    )
    .is_none());
    assert!(dispatch_mcp_line_with_config(
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        &mcp_cfg,
    )
    .is_none());

    // 5. Non-object `params` -> -32602
    let array_params = r#"{"jsonrpc":"2.0","id":5,"method":"health.ping","params":[1,2]}"#;
    let s_par = dispatch_control_plane_line_optional(array_params, &serve_cfg).expect("serve err");
    assert_eq!(s_par.error.as_ref().unwrap().code, JSON_RPC_INVALID_PARAMS);
    let m_par = dispatch_mcp_line_with_config(
        r#"{"jsonrpc":"2.0","id":5,"method":"ping","params":[1,2]}"#,
        &mcp_cfg,
    )
    .expect("mcp err");
    assert_eq!(m_par.error.as_ref().unwrap().code, JSON_RPC_INVALID_PARAMS);

    // 6. Non-object MCP tools/call `arguments` and unknown fields in initialize/ping/tools/list -> -32602
    for bad_mcp in [
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"eo_bench_pilot20","arguments":"bad"}}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"initialize","params":{"protocolVersion":"2025-03-26","extra":1}}"#,
        r#"{"jsonrpc":"2.0","id":8,"method":"ping","params":{"extra":1}}"#,
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/list","params":{"extra":1}}"#,
    ] {
        let resp = dispatch_mcp_line_with_config(bad_mcp, &mcp_cfg).expect("mcp err");
        assert_eq!(resp.error.as_ref().unwrap().code, JSON_RPC_INVALID_PARAMS);
        assert!(resp.validate().is_ok());
    }
}

#[test]
fn mcp_tools_call_returns_is_error_true_for_domain_failures() {
    let cfg = McpStdioConfig::default();

    // 1. eo_compute_plan domain failure (unknown target_id) -> CallToolResult { isError: true }
    let plan_err = dispatch_mcp_line_with_config(
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "eo_compute_plan",
                "arguments": {
                    "targets": [sample_local_target()],
                    "spec": sample_tb_slurm_job_spec(),
                    "target_id": "nonexistent-target"
                }
            }
        })
        .to_string(),
        &cfg,
    )
    .expect("mcp resp");
    assert!(
        plan_err.error.is_none(),
        "domain failure must not be JSON-RPC error"
    );
    let res = plan_err.result.as_ref().unwrap();
    assert_eq!(res["isError"], json!(true));
    assert_eq!(res["structuredContent"]["code"], json!("target_not_found"));

    // 2. eo_lineage_verify domain failure (missing workspace) -> CallToolResult { isError: true }
    let lin_err = dispatch_mcp_line_with_config(
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "eo_lineage_verify",
                "arguments": { "workspace": "/nonexistent/eostage/workspace/xyz" }
            }
        })
        .to_string(),
        &cfg,
    )
    .expect("mcp resp");
    assert!(lin_err.error.is_none());
    let lin_res = lin_err.result.as_ref().unwrap();
    assert_eq!(lin_res["isError"], json!(true));
    assert_eq!(lin_res["structuredContent"]["valid"], json!(false));
}

#[test]
fn lineage_verify_fails_closed_on_empty_ledger_tampered_artifacts_and_symlink_export() {
    // 1. 0-entry empty ledger fails closed
    let empty_ws = make_temp_dir("empty_lineage");
    fs::create_dir_all(empty_ws.join(".eostage")).expect("mkdir .eostage");
    fs::write(empty_ws.join(".eostage").join("lineage.jsonl"), b"").expect("write empty");
    let empty_report = verify_workspace_lineage(&empty_ws);
    assert!(!empty_report.valid);
    assert_eq!(empty_report.entry_count, 0);
    assert!(empty_report
        .error
        .as_deref()
        .unwrap_or("")
        .contains("empty"));
    let _ = fs::remove_dir_all(&empty_ws);

    // 2. On-disk script + Sha256Full output + SafeManifestSha256V1 output verification
    let ws = make_temp_dir("artifact_verify");
    let script_path = ws.join("scripts").join("run.py");
    fs::create_dir_all(script_path.parent().unwrap()).expect("mkdir scripts");
    fs::write(&script_path, b"print('ok')\n").expect("write script");
    let script_sha = sha256_file(&script_path).expect("hash script");

    let out_path = ws.join("outputs").join("coh.tif");
    fs::create_dir_all(out_path.parent().unwrap()).expect("mkdir outputs");
    fs::write(&out_path, b"COHERENCE-V1").expect("write output");
    let out_sha = sha256_file(&out_path).expect("hash output");

    let safe_dir = ws.join("outputs").join("S1A_TEST.SAFE");
    fs::create_dir_all(safe_dir.join("measurement")).expect("mkdir safe");
    fs::write(safe_dir.join("manifest.safe"), b"<xfdu>v1</xfdu>").expect("write manifest");
    fs::write(safe_dir.join("measurement").join("band.tif"), b"BAND-V1").expect("write band");
    let safe_fp = fingerprint_safe_directory(&safe_dir, None).expect("fp safe");

    let lineage_path = ws.join(".eostage").join("lineage.jsonl");
    append_lineage_entry(
        &lineage_path,
        LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin-art-1".to_owned(),
            run_id: "run-art-1".to_owned(),
            workspace_id: "ws-art".to_owned(),
            session_id: None,
            timestamp_utc: "2026-12-26T00:00:00Z".to_owned(),
            target_id: "local-laptop".to_owned(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/run.py".to_owned(),
                sha256: script_sha,
            },
            args: vec!["--fast".to_owned()],
            env_fingerprint: EnvFingerprint {
                kind: "conda".to_owned(),
                name: "insar".to_owned(),
                python_version: "3.11.9".to_owned(),
                key_packages: BTreeMap::new(),
            },
            exit_code: 0,
            duration_ms: 50,
            outputs: vec![
                LineageOutput {
                    rel_path: "outputs/coh.tif".to_owned(),
                    sha256: out_sha,
                    size_bytes: 12,
                    fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                    valid_fraction: Some(1.0),
                    crs: Some("EPSG:32650".to_owned()),
                },
                LineageOutput {
                    rel_path: "outputs/S1A_TEST.SAFE".to_owned(),
                    sha256: safe_fp.digest,
                    size_bytes: safe_fp.size_bytes,
                    fingerprint_strategy: Some(FingerprintStrategy::SafeManifestSha256V1),
                    valid_fraction: None,
                    crs: None,
                },
            ],
            prev_entry_sha256: String::new(),
        },
    )
    .expect("append entry");

    assert!(verify_workspace_lineage(&ws).valid);

    // Tamper on-disk script -> fails closed
    fs::write(&script_path, b"print('tampered')\n").expect("tamper script");
    let rep_script = verify_workspace_lineage(&ws);
    assert!(!rep_script.valid);
    assert!(rep_script
        .error
        .as_deref()
        .unwrap_or("")
        .contains("script digest mismatch"));
    fs::write(&script_path, b"print('ok')\n").expect("restore script");

    // Tamper on-disk Sha256Full output -> fails closed
    fs::write(&out_path, b"COHERENCE-TAMPERED").expect("tamper output");
    let rep_out = verify_workspace_lineage(&ws);
    assert!(!rep_out.valid);
    assert!(rep_out
        .error
        .as_deref()
        .unwrap_or("")
        .contains("output digest mismatch"));
    fs::write(&out_path, b"COHERENCE-V1").expect("restore output");

    // Tamper .SAFE manifest -> fails closed
    fs::write(safe_dir.join("manifest.safe"), b"<xfdu>v2</xfdu>").expect("tamper manifest");
    let rep_safe = verify_workspace_lineage(&ws);
    assert!(!rep_safe.valid);
    assert!(rep_safe
        .error
        .as_deref()
        .unwrap_or("")
        .contains("output digest mismatch"));
    fs::write(safe_dir.join("manifest.safe"), b"<xfdu>v1</xfdu>").expect("restore manifest");

    // 3. Atomic lineage export --output --json prints receipt on stdout
    let export_file = ws.join("export_provo.json");
    let (exp_code, exp_out, exp_err) = run_cmd(
        &[
            "lineage",
            "export",
            "--workspace",
            ws.to_str().expect("utf8 ws"),
            "--format",
            "provo",
            "--output",
            export_file.to_str().expect("utf8 export"),
            "--json",
        ],
        b"",
    );
    assert_eq!(exp_code, EXIT_OK, "stderr: {exp_err}");
    let receipt: Value = serde_json::from_str(&exp_out).expect("receipt JSON");
    assert_eq!(receipt["exported"], json!(true));
    assert_eq!(receipt["format"], json!("provo"));
    assert!(export_file.is_file());

    // 4. Unix symlink ancestor rejected on lineage export --output
    #[cfg(unix)]
    {
        let target_dir = make_temp_dir("export_sym_target");
        let sym_dir = ws.join("sym_out_dir");
        std::os::unix::fs::symlink(&target_dir, &sym_dir).expect("symlink dir");
        let sym_out_file = sym_dir.join("provo.json");
        let (sym_code, _, _) = run_cmd(
            &[
                "lineage",
                "export",
                "--workspace",
                ws.to_str().expect("utf8 ws"),
                "--format",
                "provo",
                "--output",
                sym_out_file.to_str().expect("utf8 sym out"),
            ],
            b"",
        );
        assert_eq!(sym_code, EXIT_RUNTIME_ERROR);
        let _ = fs::remove_dir_all(&target_dir);
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn cli_flag_parsing_rejects_flag_like_values_and_fork_branch_without_new_branch() {
    // Flag-like token consumed as missing value -> exit 2
    assert!(parse_cli_args(["plan-compute", "--spec", "--targets", "t.json"]).is_err());
    assert!(parse_cli_args(["lineage", "verify", "--workspace", "--json"]).is_err());
    // Literal '-' still allowed for stdin
    assert!(parse_cli_args(["plan-compute", "--spec", "-", "--targets", "t.json"]).is_ok());

    // `--checkpoint` alias reports actual flag token
    let cp_err = parse_cli_args([
        "checkpoint",
        "rewind",
        "--workspace",
        "/tmp",
        "--checkpoint",
    ])
    .expect_err("missing value for --checkpoint");
    assert!(cp_err.message.contains("--checkpoint"));

    // `--mode fork_branch` without `--new-branch` returns usage error (exit 2)
    let (code, _, stderr) = run_cmd(
        &[
            "checkpoint",
            "rewind",
            "--workspace",
            "/tmp",
            "--to",
            "cp-001",
            "--mode",
            "fork_branch",
        ],
        b"",
    );
    assert_eq!(code, EXIT_USAGE_ERROR);
    assert!(stderr.contains("--new-branch"));
}

#[test]
fn compute_plan_maps_typed_target_not_found_to_32002_in_both_methods() {
    let mut registry = ComputeTargetRegistry::new();
    registry.register(sample_local_target()).expect("reg local");

    let err = execute_plan_compute(
        &registry,
        &sample_tb_slurm_job_spec(),
        Some("does-not-exist"),
        None,
    )
    .expect_err("missing target must error");
    assert!(matches!(err, PlanComputeError::TargetNotFound(_)));
    assert_eq!(err.rpc_code(), CONTROL_PLANE_TARGET_NOT_FOUND);

    let cfg = ServeStdioConfig {
        auth: None,
        workspace_root: None,
        registry,
    };

    for method in ["compute.plan", "plan_compute_job"] {
        let resp = dispatch_control_plane_line_optional(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": {
                    "spec": sample_tb_slurm_job_spec(),
                    "target_id": "does-not-exist"
                }
            })
            .to_string(),
            &cfg,
        )
        .expect("resp");
        assert_eq!(
            resp.error.as_ref().unwrap().code,
            CONTROL_PLANE_TARGET_NOT_FOUND,
            "method {method} must return -32002"
        );
    }
}

#[test]
fn workspace_list_ignores_symlinked_markers_and_detects_real_manifest() {
    let root = make_temp_dir("ws_list_markers");

    // Real workspace with .eostage/workspace.toml
    let ws_manifest = root.join("ws_manifest");
    let manifest_path = ws_manifest.join(WORKSPACE_MANIFEST_REL_PATH);
    fs::create_dir_all(manifest_path.parent().unwrap()).expect("mkdir .eostage");
    fs::write(&manifest_path, b"name = \"test\"\n").expect("write manifest");

    // Real workspace with project.eostage.json
    let ws_proj = root.join("ws_proj");
    fs::create_dir_all(&ws_proj).expect("mkdir ws_proj");
    fs::write(ws_proj.join("project.eostage.json"), b"{}").expect("write proj");

    #[cfg(unix)]
    {
        let outside = make_temp_dir("ws_list_outside");
        let outside_file = outside.join("marker.json");
        fs::write(&outside_file, b"{}").expect("write outside marker");

        // Directory with ONLY a symlinked workspace.json must be ignored
        let ws_sym_marker = root.join("ws_sym_marker");
        fs::create_dir_all(&ws_sym_marker).expect("mkdir sym marker");
        std::os::unix::fs::symlink(&outside_file, ws_sym_marker.join("workspace.json"))
            .expect("symlink marker");

        // Directory with real .eostage but symlinked lineage.jsonl -> has_lineage: false
        let ws_sym_lin = root.join("ws_sym_lin");
        fs::create_dir_all(ws_sym_lin.join(".eostage")).expect("mkdir .eostage");
        std::os::unix::fs::symlink(
            &outside_file,
            ws_sym_lin.join(".eostage").join("lineage.jsonl"),
        )
        .expect("symlink lineage");

        let cfg = ServeStdioConfig {
            auth: None,
            workspace_root: Some(root.clone()),
            registry: ComputeTargetRegistry::new(),
        };
        let resp = dispatch_control_plane_line_optional(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "workspace.list",
                "params": {}
            })
            .to_string(),
            &cfg,
        )
        .expect("resp");
        let workspaces = resp.result.as_ref().unwrap()["workspaces"]
            .as_array()
            .unwrap();
        let names: Vec<&str> = workspaces
            .iter()
            .filter_map(|w| w.get("name").and_then(Value::as_str))
            .collect();
        assert!(names.contains(&"ws_manifest"));
        assert!(names.contains(&"ws_proj"));
        assert!(!names.contains(&"ws_sym_marker"));

        let sym_lin_entry = workspaces
            .iter()
            .find(|w| w.get("name") == Some(&json!("ws_sym_lin")))
            .expect("ws_sym_lin present");
        assert_eq!(sym_lin_entry["has_lineage"], json!(false));

        let _ = fs::remove_dir_all(&outside);
    }

    #[cfg(not(unix))]
    {
        let cfg = ServeStdioConfig {
            auth: None,
            workspace_root: Some(root.clone()),
            registry: ComputeTargetRegistry::new(),
        };
        let resp = dispatch_control_plane_line_optional(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "workspace.list",
                "params": {}
            })
            .to_string(),
            &cfg,
        )
        .expect("resp");
        let workspaces = resp.result.as_ref().unwrap()["workspaces"]
            .as_array()
            .unwrap();
        let names: Vec<&str> = workspaces
            .iter()
            .filter_map(|w| w.get("name").and_then(Value::as_str))
            .collect();
        assert!(names.contains(&"ws_manifest"));
        assert!(names.contains(&"ws_proj"));
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn lineage_verify_checks_present_artifacts_against_latest_recorded_version() {
    let ws = make_temp_dir("lineage_iterative");
    let script_path = ws.join("scripts").join("run.py");
    fs::create_dir_all(script_path.parent().unwrap()).expect("mkdir scripts");
    let out_path = ws.join("outputs").join("out.txt");
    fs::create_dir_all(out_path.parent().unwrap()).expect("mkdir outputs");

    let lineage_path = ws.join(".eostage").join("lineage.jsonl");

    // Run 1: initial script and output
    fs::write(&script_path, b"print('run 1')\n").expect("write script v1");
    fs::write(&out_path, b"RESULT-V1\n").expect("write output v1");
    let script_sha_v1 = sha256_file(&script_path).expect("hash script v1");
    let out_sha_v1 = sha256_file(&out_path).expect("hash output v1");

    append_lineage_entry(
        &lineage_path,
        LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin-iter-1".to_owned(),
            run_id: "run-iter-1".to_owned(),
            workspace_id: "ws-iter".to_owned(),
            session_id: Some("sess-iter".to_owned()),
            timestamp_utc: "2026-12-26T00:00:00Z".to_owned(),
            target_id: "local-laptop".to_owned(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/run.py".to_owned(),
                sha256: script_sha_v1,
            },
            args: vec!["--step".to_owned(), "1".to_owned()],
            env_fingerprint: EnvFingerprint {
                kind: "conda".to_owned(),
                name: "insar".to_owned(),
                python_version: "3.11.9".to_owned(),
                key_packages: BTreeMap::new(),
            },
            exit_code: 0,
            duration_ms: 25,
            outputs: vec![LineageOutput {
                rel_path: "outputs/out.txt".to_owned(),
                sha256: out_sha_v1,
                size_bytes: 10,
                fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                valid_fraction: None,
                crs: None,
            }],
            prev_entry_sha256: String::new(),
        },
    )
    .expect("append run 1");

    // Run 2: user edits scripts/run.py and overwrites outputs/out.txt
    fs::write(&script_path, b"print('run 2 updated')\n").expect("write script v2");
    fs::write(&out_path, b"RESULT-V2-UPDATED\n").expect("write output v2");
    let script_sha_v2 = sha256_file(&script_path).expect("hash script v2");
    let out_sha_v2 = sha256_file(&out_path).expect("hash output v2");

    append_lineage_entry(
        &lineage_path,
        LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin-iter-2".to_owned(),
            run_id: "run-iter-2".to_owned(),
            workspace_id: "ws-iter".to_owned(),
            session_id: Some("sess-iter".to_owned()),
            timestamp_utc: "2026-12-26T00:05:00Z".to_owned(),
            target_id: "local-laptop".to_owned(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/run.py".to_owned(),
                sha256: script_sha_v2,
            },
            args: vec!["--step".to_owned(), "2".to_owned()],
            env_fingerprint: EnvFingerprint {
                kind: "conda".to_owned(),
                name: "insar".to_owned(),
                python_version: "3.11.9".to_owned(),
                key_packages: BTreeMap::new(),
            },
            exit_code: 0,
            duration_ms: 30,
            outputs: vec![LineageOutput {
                rel_path: "outputs/out.txt".to_owned(),
                sha256: out_sha_v2,
                size_bytes: 18,
                fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                valid_fraction: None,
                crs: None,
            }],
            prev_entry_sha256: String::new(),
        },
    )
    .expect("append run 2");

    let ws_str = ws.to_str().expect("utf8 ws");

    // 1. Both CLI lineage verify and export succeed when on-disk files match run 2 (latest)
    let (ok_code, ok_out, ok_err) =
        run_cmd(&["lineage", "verify", "--workspace", ws_str, "--json"], b"");
    assert_eq!(ok_code, EXIT_OK, "stderr: {ok_err}");
    let ok_val: Value = serde_json::from_str(&ok_out).expect("verify JSON");
    assert_eq!(ok_val["valid"], json!(true));
    assert_eq!(ok_val["entry_count"], json!(2));

    let (exp_code, exp_out, exp_err) = run_cmd(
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
    assert_eq!(exp_code, EXIT_OK, "stderr: {exp_err}");
    let exp_val: Value = serde_json::from_str(&exp_out).expect("export provo JSON");
    assert!(exp_val.get("@context").is_some());

    // 2. Tampering on-disk script away from run 2 fails closed
    fs::write(&script_path, b"print('tampered after run 2')\n").expect("tamper script");
    let (tamper_script_code, tamper_script_out, _) =
        run_cmd(&["lineage", "verify", "--workspace", ws_str, "--json"], b"");
    assert_eq!(tamper_script_code, EXIT_RUNTIME_ERROR);
    let ts_val: Value = serde_json::from_str(&tamper_script_out).expect("tamper script JSON");
    assert_eq!(ts_val["valid"], json!(false));
    assert!(ts_val["error"]
        .as_str()
        .unwrap_or("")
        .contains("script digest mismatch"));
    fs::write(&script_path, b"print('run 2 updated')\n").expect("restore script v2");

    // 3. Tampering on-disk output away from run 2 fails closed (even reverting to run 1 bytes)
    fs::write(&out_path, b"RESULT-V1\n").expect("revert output to stale v1");
    let (tamper_out_code, tamper_out_json, _) =
        run_cmd(&["lineage", "verify", "--workspace", ws_str, "--json"], b"");
    assert_eq!(tamper_out_code, EXIT_RUNTIME_ERROR);
    let to_val: Value = serde_json::from_str(&tamper_out_json).expect("tamper output JSON");
    assert_eq!(to_val["valid"], json!(false));
    assert!(to_val["error"]
        .as_str()
        .unwrap_or("")
        .contains("output digest mismatch"));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn explicit_compute_target_enforces_mandatory_requirements_across_cli_rpc_and_mcp() {
    let dir = make_temp_dir("explicit_target_reqs");
    let targets_path = dir.join("targets.json");
    let conflict_spec_path = dir.join("spec_conflict.json");
    let ok_spec_path = dir.join("spec_ok.json");

    let targets = vec![sample_local_target(), sample_slurm_target()];
    fs::write(
        &targets_path,
        serde_json::to_string_pretty(&targets).expect("serialize targets"),
    )
    .expect("write targets");

    let conflicting_reqs = ComputeJobRequirements {
        requires_gpu: true,
        min_cpus: 16,
        min_memory_mb: 65_536,
        estimated_walltime_sec: 7_200,
        require_network_isolation: true,
        require_read_only_mounts: true,
        estimated_data_bytes: Some(2 * 1024 * 1024 * 1024 * 1024),
    };
    let compatible_reqs = ComputeJobRequirements {
        require_network_isolation: false,
        ..conflicting_reqs.clone()
    };

    let conflict_envelope = PlanComputeEnvelope {
        spec: sample_tb_slurm_job_spec(),
        target_id: Some("hpc-slurm".to_owned()),
        requirements: Some(conflicting_reqs.clone()),
    };
    let ok_envelope = PlanComputeEnvelope {
        spec: sample_tb_slurm_job_spec(),
        target_id: Some("hpc-slurm".to_owned()),
        requirements: Some(compatible_reqs.clone()),
    };
    fs::write(
        &conflict_spec_path,
        serde_json::to_string_pretty(&conflict_envelope).expect("serialize conflict envelope"),
    )
    .expect("write conflict spec");
    fs::write(
        &ok_spec_path,
        serde_json::to_string_pretty(&ok_envelope).expect("serialize ok envelope"),
    )
    .expect("write ok spec");

    let targets_str = targets_path.to_str().expect("utf8 targets path");
    let conflict_str = conflict_spec_path
        .to_str()
        .expect("utf8 conflict spec path");
    let ok_str = ok_spec_path.to_str().expect("utf8 ok spec path");

    // 1. CLI fails with exit 1 when SlurmHpc is explicitly selected with require_network_isolation=true
    let (cli_fail_code, _, cli_fail_err) = run_cmd(
        &[
            "plan-compute",
            "--spec",
            conflict_str,
            "--targets",
            targets_str,
            "--json",
        ],
        b"",
    );
    assert_eq!(cli_fail_code, EXIT_RUNTIME_ERROR);
    assert!(cli_fail_err.contains("network isolation"));

    // CLI succeeds when conflicting requirement is removed
    let (cli_ok_code, cli_ok_out, cli_ok_err) = run_cmd(
        &[
            "plan-compute",
            "--spec",
            ok_str,
            "--targets",
            targets_str,
            "--json",
        ],
        b"",
    );
    assert_eq!(cli_ok_code, EXIT_OK, "stderr: {cli_ok_err}");
    let cli_ok_val: Value = serde_json::from_str(&cli_ok_out).expect("cli ok JSON");
    assert_eq!(cli_ok_val["selected_target_id"], json!("hpc-slurm"));

    // 2. Control-Plane JSON-RPC returns -32003 (CONTROL_PLANE_VALIDATION_FAILED) for both methods
    let mut registry = ComputeTargetRegistry::new();
    registry.register(sample_local_target()).expect("reg local");
    registry.register(sample_slurm_target()).expect("reg slurm");
    let serve_cfg = ServeStdioConfig {
        auth: None,
        workspace_root: None,
        registry,
    };

    for method in ["compute.plan", "plan_compute_job"] {
        let rpc_fail = dispatch_control_plane_line_optional(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": {
                    "spec": sample_tb_slurm_job_spec(),
                    "target_id": "hpc-slurm",
                    "requirements": conflicting_reqs
                }
            })
            .to_string(),
            &serve_cfg,
        )
        .expect("rpc fail resp");
        assert_eq!(
            rpc_fail.error.as_ref().unwrap().code,
            CONTROL_PLANE_VALIDATION_FAILED,
            "method {method} must reject unsatisfied explicit target requirements with -32003"
        );

        let rpc_ok = dispatch_control_plane_line_optional(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": method,
                "params": {
                    "spec": sample_tb_slurm_job_spec(),
                    "target_id": "hpc-slurm",
                    "requirements": compatible_reqs
                }
            })
            .to_string(),
            &serve_cfg,
        )
        .expect("rpc ok resp");
        assert!(
            rpc_ok.error.is_none(),
            "method {method} must succeed without conflicting requirement: {rpc_ok:?}"
        );
    }

    // 3. MCP eo_compute_plan returns isError: true / validation_failed on conflict, isError: false when compatible
    let mcp_cfg = McpStdioConfig::default();
    let mcp_fail = dispatch_mcp_line_with_config(
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "eo_compute_plan",
                "arguments": {
                    "targets": targets,
                    "spec": sample_tb_slurm_job_spec(),
                    "target_id": "hpc-slurm",
                    "requirements": conflicting_reqs
                }
            }
        })
        .to_string(),
        &mcp_cfg,
    )
    .expect("mcp fail resp");
    assert!(mcp_fail.error.is_none());
    let mcp_fail_res = mcp_fail.result.as_ref().unwrap();
    assert_eq!(mcp_fail_res["isError"], json!(true));
    assert_eq!(
        mcp_fail_res["structuredContent"]["code"],
        json!("validation_failed")
    );

    let mcp_ok = dispatch_mcp_line_with_config(
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "eo_compute_plan",
                "arguments": {
                    "targets": targets,
                    "spec": sample_tb_slurm_job_spec(),
                    "target_id": "hpc-slurm",
                    "requirements": compatible_reqs
                }
            }
        })
        .to_string(),
        &mcp_cfg,
    )
    .expect("mcp ok resp");
    assert!(mcp_ok.error.is_none());
    let mcp_ok_res = mcp_ok.result.as_ref().unwrap();
    assert_eq!(mcp_ok_res["isError"], json!(false));
    assert_eq!(
        mcp_ok_res["structuredContent"]["selected_target_id"],
        json!("hpc-slurm")
    );

    let _ = fs::remove_dir_all(&dir);
}
