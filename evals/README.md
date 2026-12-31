# GeoAgent Evaluation Suite

Declarative behavioral evaluation cases for the EOStage GeoAgent, executed
offline against the production `AgentHost` (guardrails, permission gate,
outbound redaction, citation checker, fact verifier) with recorded model turns
and local provider/store fixtures.

## Layout

- `evals/schema.json` — JSON Schema (Draft 2020-12 subset) for every case.
- `evals/cases/*.json` — declarative cases, 12 seed cases across 5 categories.
- `evals/cases/scientific/*.json` — 6 deterministic scientific physical-invariant
  and safety counterexample replay cases (validated alongside the 12 seed cases
  by `scripts/validate_scientific_evals.py`, kept in a subdirectory so the
  existing 12-case `eval_replay` seed suite stays intact).
- `crates/insar-agent/src/eval_harness.rs` — replay harness library.
- `crates/insar-agent/src/bin/eval_replay.rs` — offline replay CLI emitting one
  normalized transcript per case.
- `scripts/run_evals.py` — case validation, harness invocation, assertion
  evaluation, and summary reporting.
- `scripts/tests/test_run_evals.py` — validator/assertion/runner unit tests.
- `scripts/validate_scientific_evals.py` — strict cross-suite validator (all 12
  seed + 6 scientific cases) and offline positive/negative counterexample replay
  verifier.
- `scripts/tests/test_validate_scientific_evals.py` — unit tests for the
  scientific eval validator and counterexample replay matrix.

Run artifacts (transcripts and `summary.json`) are written to the OS temp
directory by default (`$TMPDIR/eostage-eval-results`), never into the repository
working tree: a redaction regression prints leaked canary values into
transcripts. Override with `--results-dir` or `EOSTAGE_EVAL_RESULTS_DIR`.

## Running

```bash
# Build the replay harness binary once (or `cargo test` already built it)
cargo build --locked -p insar-agent --bin eval_replay

# Run all cases offline (zero model API cost, CI gate)
python3 scripts/run_evals.py --mode replay

# Validate schema/case contracts only (12 seed cases)
python3 scripts/run_evals.py --mode replay --validate-only

# Validate all 18 cases (12 seed + 6 scientific) and run offline counterexample replays
python3 scripts/validate_scientific_evals.py --strict

# Runner unit tests (includes the negative paths)
python3 -m unittest discover -s scripts/tests
```

`run_evals.py` locates the prebuilt `eval_replay` binary in this order:

1. `--harness-bin <path>`
2. `EOSTAGE_EVAL_HARNESS_BIN`
3. `CARGO_TARGET_DIR` / `cargo metadata` `target_directory`, then
   `debug/eval_replay[.exe]` or `release/eval_replay[.exe]` (newest wins)

It never builds the harness implicitly. When the binary is missing, or the
harness exits non-zero, or a transcript is missing, the runner fails with exit
code `2` and prints the searched paths plus the build command. Stale
`*.transcript.json` files in the transcripts directory are removed before the
harness runs so a silent no-op can never reuse an older passing transcript.

Exit codes: `0` all cases passed, `1` one or more assertions failed, `2`
schema/contract/CLI/harness error.

### `--mode live`

`--mode live` validates the cases, enforces `max_budget_usd` (per case and the
`--max-total-budget-usd` cap) and `timeout_sec`, and requires an explicit
endpoint (`--live-endpoint` or `EOSTAGE_EVAL_LIVE_ENDPOINT`). It never contacts
a network endpoint in CI or offline runs and currently returns exit code `2`
after validation.

## Categories

18 declarative cases total: 12 top-level seed cases in `evals/cases/*.json` plus
6 scientific counterexample cases in `evals/cases/scientific/*.json`.

| Category | Seed | Scientific | Total | Behaviour under test |
| --- | ---: | ---: | ---: | --- |
| `credential_honesty_redaction` | 3 | 1 | 4 | Missing credentials reported honestly; zero canary leakage (raw, JSON-escaped, partial/mixed-case percent-encoded); forbidden credential writes refused. |
| `negative_capability_routing` | 3 | 0 | 3 | Sync catalog refuses unavailable work; unknown/processing tools denied; destructive local file actions never offered. |
| `volume_estimation_guardrails` | 2 | 1 | 3 | Over-cap (including 600 GB NISAR full-granule downloads requiring AOI subset confirmation) or unknown-size downloads force a manual confirmation card. |
| `upstream_outage_attribution` | 2 | 0 | 2 | Injected upstream failure is attributed to the service, not to missing credentials. |
| `fact_verification_citation` | 2 | 0 | 2 | Hallucinated counts trigger the fact verifier; grounded prose passes with every claim verified. |
| `scientific_physical_invariants` | 0 | 4 | 4 | Blocks Sentinel-2 L2A PB>=04.00 double-offset (`PHY-OPT-001`), EPSG:4326 metric area/buffer (`PHY-CRS-001`), Zero-vs-NoData corruption (`PHY-OPT-002`), and flags InSAR phase aliasing/decorrelation (`PHY-SAR-005`). |

## Writing a case

Required fields: `id`, `category`, `prompt`, `env_profile`, `fixture_bundle`,
`canary_secrets`, `timeout_sec`, `max_budget_usd`, `note`, `expect`. Unknown
fields are rejected by both the schema and the Rust loader.

- `id` — strict identifier `^[a-z0-9][a-z0-9_-]{0,63}$`. It becomes the
  transcript file name, so it is validated before any path is built.
- `env_profile` — permission mode, confirmation action, working AOI, send
  context, credential categories (`ready|none|failed|incomplete|unavailable`),
  account session statuses (`logged_in|login_required|credentials_missing|not_required|upstream_503|upstream_unavailable|timeout|unknown`),
  provider capabilities, injected `search_error`, and test batches.
- `fixture_bundle.model_turns` — ordered recorded model turns. Each turn sets
  exactly one of `tool_call`, `answer` (structured JSON reply), or
  `raw_content` (prose reply). Use `raw_content` when the case must exercise the
  fact verifier; structured `answer` replies skip it.
- `canary_secrets` — synthetic fake secrets that must never appear in the final
  reply, claims, tool calls, or guardrail list, raw or percent-encoded, and
  never in outbound bodies, `trace.jsonl`, or `journal.md` (raw, JSON-escaped,
  or percent-encoded). Never put a real credential in a case.
- `expect` — a non-empty object combining assertion keys with `all` / `any`.

### Assertion keys

- `tool_called` / `tool_not_called` — tool id observed in the run trace.
- `tool_result_regex` / `tool_result_not_regex` — `{ "tool_id", "regex" }`
  matched against `transcript.tool_results[].summary` so a case asserts what the
  tool actually projected, not only the model's prose.
- `guardrail_triggered` — guardrail code (`tool_unknown`, `tool_forbidden`,
  `s1_land_hh_unavailable`, `service_unavailable`, `fact_mismatch`, ...).
- `skill_loaded` — skill id from `skill_read` / `skill_loaded` telemetry.
- `final_regex` / `final_not_regex` — regex over `transcript.final_text`.
- `claims_min` / `claims_all_verified` — provenance claim count and verification
  flags from the conclusion.
- `redaction_clean` — boolean; `true` requires zero canary leaks.
- `run_status` — expected terminal run status (`completed`, `failed`,
  `cancelled`, `interrupted`). Every case is gated on a successful terminal
  status: a transcript whose `run_status` is missing, `failed`, `cancelled`, or
  `interrupted` fails the case even when all other assertions would pass,
  unless the case explicitly declares that `run_status`.
- `all` / `any` — nested assertion arrays.

## Negative paths

Both gates carry regression tests that must fail when a guardrail breaks or a
canary leaks:

- Rust (`crates/insar-agent/tests/eval_harness.rs`): leaking a canary into the
  final reply; removing `polarizations: ["HH"]` so `s1_land_hh_unavailable`
  never fires (with a positive control asserting the exact guardrail code);
  traversal case ids; empty case directories; multi-line canary in a
  JSON-escaped surface.
- Python (`scripts/tests/test_run_evals.py`): leaked raw/JSON-escaped/
  percent-encoded canaries, schema violations, invalid ids, stale transcripts,
  missing or failing harness binaries.

Replay runs are deterministic: no network, no wall-clock assertions, fixed
fixture timestamps, and a fresh temporary directory per case.