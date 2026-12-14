# Task Contract

## Objective

Repair the DEM download and network-settings workflow as one observable outcome: a running DEM task shows real network-received bytes and a stable, honest speed slot; its frozen data channel is labeled truthfully; re-entering Network & Proxy shows the last saved mode without a System-proxy flash; saved route changes are described truthfully and adopted automatically at a safe transfer boundary; and a completed task offers a raster pixel probe only when its output contains a supported readable raster, using the task extent and preserving native diagnostics.

This is a bounded repair of existing download, settings, task-overview and raster-inspection seams. It follows the existing standalone raster-inspection pattern and reuses the current design tokens, queued settings mutation boundary and native GIS probe rather than adding a parallel workflow or dependency.

## Source and status

- Owning request: repair DEM download progress, channel display, network-proxy hydration/adoption and completed-task pixel probing.
- Implementation owner: dispatched implementation worker.
- Independent pre-implementation supervision: completed; findings reconciled against the current source before editing.
- Branch: `hhanmj/fix-dem-download-proxy`.
- Base commit inspected: `bcf65cbb802b582bfe6e1939a0f59dd7fe85021f`; the worktree started clean.
- Status: Task Contract only. Implementation, local verification, runtime verification, Owner acceptance and release approval are separate and not yet claimed.

## Non-goals

- No mid-response or open-socket route switching; an already-open HTTP socket keeps its route.
- No historical per-task proxy field, credential changes, new proxy model, telemetry or new design system.
- No fabricated DEM percentage, ETA or final cropped-raster size.
- No cache/reuse badge unless an existing summary fact directly proves it.
- No broad task-model, scheduler, raster-engine or packaging rewrite; no push, PR, merge, release or deployment.

## Owners

- Transfer telemetry and rate semantics: `crates/insar-download/src/transfer_activity.rs`; DEM/S2/optical producers in `crates/insar-application-service/src/{lib.rs,sentinel2_band_delivery.rs,optical_derived.rs}` and `src-tauri/src/application.rs`.
- Persisted task truth: `crates/insar-store/src/{core_restore.rs,task_telemetry.rs}` and existing schema 26 telemetry.
- Strict overview parsing and projection: `ui/src/shell/api/{types.ts,taskOverviewParser.ts,production.ts}`.
- Download presentation: `ui/src/components/desktop/DownloadTaskRow.tsx`, `ui/src/components/desktop/downloadFilterLogic.ts` and their focused tests.
- Settings hydration: `ui/src/shell/components/settings/NetworkProxySettingsTab.tsx`, `ui/src/shell/api/networkSettingsLogic.ts`, `ui/src/lib/bridge.ts`.
- Safe policy adoption: `crates/insar-application-service/src/network_routes.rs`, `crates/insar-application-service/src/unified_tasks.rs`, DEM execution/resume entrypoints in `src-tauri/src/application.rs`.
- Raster probe: `ui/src/components/desktop/RasterPixelProbePanel.tsx`, `ui/src/lib/bridge.ts`, `src-tauri/src/{commands.rs,geodata_tools.rs}`, `crates/insar-gis/src/stream_ops.rs`.

## Must preserve

- DEM-REG-001, DEM-REG-002 and DEM-REG-003: source naming/identity, exact raster grid/samples, and progress truth. Source-tile network bytes are never final cropped-raster size and never imply a fabricated percent/ETA.
- TASK-REG-003, TASK-REG-005, TASK-REG-006, TASK-REG-007, TASK-REG-010 and TASK-REG-016, plus any additional IDs printed by the memory-impact gate: frozen task metadata, cancellation, pause/resume, destination leases, transfer integrity and truthful task state.
- Range, `.part`, ETag and If-Range resume identity; credentials and redaction; atomic output promotion; task and destination integrity.
- Strict optional-field compatibility: old overview payloads without `operation`, network bytes or bbox remain readable; unknown provider/bbox values are not guessed.
- Open sockets retain their route. Pending policy application must remain automatic, race-safe and free of new business-operation requirements.

## Acceptance

1. Two unequal cumulative transfer chunks accumulate to their sum and yield a positive measured rate. DEM tile events and optical-derived events use one documented cumulative semantic.
2. A running DEM drawer/task row shows `网络已接收 …` from `network_bytes_received`; it does not label those bytes as final output size or a percentage.
3. While running, the speed line remains present. A missing fresh sample displays `速度 --`; no rate is invented.
4. The task badge uses the frozen `operation.source_provider` through a reviewed strict code-to-zh-CN map. Known DEM/source routes are distinguished; when operation metadata is absent no badge is shown, and when operation exists with an unknown/unmapped provider the badge shows the localized `未知渠道` label. Mixed multi-item tasks do not borrow an item-specific route.
5. After saving Direct and leaving/re-entering settings from another page, the first render shows Direct rather than System; the queued backend read reconciles external changes.
6. Saved proxy copy says new requests use the saved route and active tasks adopt it at the next safe boundary. Task-overview polling drives pending policy application after activity ends.
7. Existing frozen DEM snapshots remain readable and safe to resume. DEM execution/resume/retry reads current product proxy settings at execution start; Direct-to-System adoption is covered without changing an in-flight response or `.part`/Range identity.
8. A completed task shows the probe only when a supported readable raster is actually present. ZIP/TAR/H5-only output does not show it. Known bbox centers become default longitude/latitude; a missing bbox leaves both probe inputs empty rather than using a hardcoded Hefei fallback.
9. Probe failures retain typed code and bounded real reason, including `GIS_ENGINE_UNAVAILABLE` and `DEM_INVALID_RASTER`; unsupported host, out-of-bounds coordinates and no-GeoTIFF paths have explicit interaction coverage.

### Reproduction and focused RED-to-GREEN plan

- Rust transfer activity: at least two unequal chunks; assert cumulative bytes and positive rate. RED must fail on accumulated value/rate, not compilation or fixture setup.
- DEM event adapter: cumulative tile events and optical-derived deltas converge on one cumulative contract; old snapshots retain readable execution semantics.
- Overview/parser/projection: old payload without operation/network bytes, unknown provider, mixed multi-item task, localization/type rejection, and network-byte rendering.
- Settings interaction: save Direct, unmount/remount from another page, inspect the first render before queued hydration resolves.
- Policy adoption: task-overview polling invokes pending apply; active transfer remains pinned; paused/resumed DEM reads current settings; `.part`/Range metadata identity is unchanged.
- Probe interaction: no-GeoTIFF gating, unsupported host, out-of-bounds warning, typed GIS failure, bbox-center defaults and readable-raster visibility.
- Exact commands, exits and discovered/executed/failed/ignored counts will be appended after execution; unexecuted checks remain explicitly unexecuted.

### L4 runtime acceptance

After focused local checks pass, use the repository desktop hand-test workflow in a new isolated profile and a scratch output directory. Use real clicks and typing only; no localStorage/sessionStorage injection or invoke state mutation. Record `user_action`, `state_transition`, `persistence_or_io_proof` and screenshots for:

- DEM download shows real network bytes and a stable speed slot; pause/resume preserves task integrity.
- Save Direct-to-System during a running task; truthful pending note is visible, the open response does not change route, and adoption occurs at a safe boundary automatically.
- Leave and re-enter Network & Proxy from another page; first render retains the saved mode.
- Completed DEM probe uses the task-center defaults and returns real raster values.
- Completed SAR ZIP shows no probe; induced probe failure shows typed native diagnostics.

Runtime acceptance is not yet executed.

## Required verification

- Focused Rust tests for transfer activity, DEM/optical producers, DEM resume policy and task-overview adoption; `cargo fmt --all -- --check`; affected crate tests and Clippy.
- From `ui`: `npm run check`, focused unit/interaction tests, and `npm run test:all`/build when required by shared-state impact.
- Private governance scripts against this public code root: brand-hygiene/all validation and `scripts/check_memory_impact.py` with the public code root.
- `git diff --check` for every commit and final diff.
- Isolated desktop L4 acceptance above; report any scenario not executed and why.

## Memory impact

Run the memory-impact tool before implementation planning is finalized and again for staged/final changes. Record every printed Current Accepted Product Behavior ID. The expected durable action is a work log plus narrow updates to `memories/modules/dem.md` and `memories/modules/download-engine.md` for network-byte display, cumulative event semantics and safe policy-adoption cadence. After implementation and tests are committed, reverify at least DEM-REG-003 and any other contract made stale, committing memory evidence separately only in a safe isolated governance worktree. The dirty governance checkout and old WIP must not be modified.

## Rollback

Each implementation slice is an independently revertible commit: telemetry/display; channel badge; settings hydration/policy adoption; DEM execution semantics/probe. No schema migration or generated protocol change is planned. Rollback must keep existing frozen snapshots, telemetry rows and partial downloads readable; no persisted user output or `.part` file is deleted as part of rollback.

## Risks

- DEM behavior changes for already-frozen tasks; compatibility tests must prove safe resume and unchanged request identity.
- Poll-driven policy application must not retire active runtimes or mutate open sockets.
- Strict parser additions can reject old payloads if optionality is not preserved.
- Badge mapping can become stale as providers are added; unknown values must fail closed to `未知渠道`.
- Raster-presence detection must not claim readability from an extension alone; native typed failures remain visible.
- Row density and error length must be checked at the supported window size.
- Heavy Rust/Tauri work must remain serialized with other active workers; an isolated target may require a clean native build.

## Implementation and verification record

- Candidate source: `418c978ab05f6532275f9838a20a2e3c058a13e4` on `hhanmj/fix-dem-download-proxy`.
- Status: implemented and verified-offline; selected real-desktop scenarios verified-runtime; not packaged, not Owner-accepted and not release-approved.
- `npm run test:all` from `ui`: exit 0; 1,807 unit tests and 1,196 interaction tests discovered/executed, 0 failed, 0 skipped.
- `npm run build:tauri` from `ui`: exit 0.
- Rust focused tests: exit 0; 100 tests executed across transfer activity, Store DEM history, application telemetry/network routes, generated-contract parity, Tauri DEM progress, raster-source gating and the single-host command boundary; 0 failed, 0 ignored.
- `cargo clippy` for the affected crates and Tauri all-targets with `-D warnings`: exit 0.
- `cargo build --locked --manifest-path src-tauri/Cargo.toml --bin eostage-desktop` with a separate target directory: exit 0.
- `cargo fmt --all -- --check`, `node scripts/generate_v3_contracts.mjs --check`, public hygiene, governance `--scope all` and `git diff --check`: exit 0.
- Real-desktop L4 used an isolated profile and scratch output. Verified: real DEM network bytes and stable speed slot; pause with 67.5 MB measured network bytes; Direct-to-System save while paused; resume and completion under the saved System setting; settings leave/re-entry with Direct active on the first render; completed DEM probe defaults at the task bounds center and a real pixel result; ZIP-only output showing no probe; induced missing-raster failure showing `DEM_INVALID_RASTER: 本地栅格文件不可读` without a duplicated code.
- L4 not executed: an exact completed SAR ZIP task (the ZIP-only no-probe gate was exercised instead), a live `GIS_ENGINE_UNAVAILABLE` failure (covered by the typed interaction test), and direct packet-level proof that an open socket kept its route (the client remains constructed once per execution and existing route tests passed).
- Memory impact exited 1 because existing evidence digests are stale. It printed no Current Accepted Product Behavior IDs and flagged SAR-REG-001/004/007/008/009/010, TASK-REG-002/003/008/009/014/016, DEM-REG-001/002/003, AOI-REG-001, UI-REG-003, AUTH-REG-001, PRIV-REG-002, GACOS-REG-001, NISAR-REG-001/002/003, UA-REG-001, OPT-REG-001 and AGENT-REG-001.
- Memory follow-up: in a safe isolated governance worktree, run `scripts/reverify_memory_contract.py --contract <ID> --code-root <public-code-root>` for every affected critical contract, at minimum DEM-REG-003, and commit the resulting evidence separately. The dirty governance checkout was not modified.
- Independent post-implementation review remains required before packaging; the pre-implementation supervision report does not replace it.
