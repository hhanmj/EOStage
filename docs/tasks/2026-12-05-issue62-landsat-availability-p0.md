# Task Contract — Landsat 年度档案可用性统计（P0）

## Objective

为 EOStage 建立正式的 Landsat Collection 2 Level-2 年度档案可用性统计能力（`archive_scene_count`），在下载前按「年份 × 卫星（L4/L5/L7/L8/L9）」统计与当前 AOI 相交的原始景数，输出结构化 JSON、带元数据的 CSV 以及堆叠柱状图 + 总量折线数据，由 GeoAgent 工具与 Workbench 轻量面板共用同一套核心逻辑。

本切片对应私有研究 issue #62（`Landsat Availability` GEE App 拆解）的 P0 阶段，并严格落实 Owner 拍板的三项边界：

1. 先做 P0（年度档案景数统计 + JSON/CSV 导出），暂不提前拉入 P1 逐像元栅格与 T2 内置 WRS-2 网格；
2. 数据源优先使用免账号的 Microsoft Planetary Computer STAC（`landsat-c2-l2`），同时支持 USGS M2M（`landsat_tm_c2_l2` / `landsat_etm_c2_l2` / `landsat_ot_c2_l2`）按需切换；
3. GeoAgent 工具与 Workbench 轻量面板共用同一套查询规划、统计聚合与导出逻辑；无 GEE 账号时严格拒绝 `clear_observations`，绝不静默降级为云量近似值。

## Source and status

- Owning request: Owner 2026-12-05；私有研究 issue `EOStage-kb#62`。
- Implementation branch: `feat/62-landsat-availability-p0`。
- Base: `b6e69ec0`（公开 EOStage `main`）。
- Status: `in-progress`（Slice 1：P0 任务契约、JSON Schema、前端/共享纯领域规划与聚合导出模块及单元测试已完成；下一步接入 Rust 侧 count-only 查询命令、Agent 工具注册与 Workbench 轻量面板）。

## Non-goals

- 不在本切片实现 P1 的 GEE 逐像元有效观测次数栅格（`clear_observation_count`）与 GeoTIFF 导出。
- 不在本切片打包或渲染 T2 的内置 WRS-2 descending 轨道面网格。
- 不新建独立页面，不把 EOStage 做成 GEE App 克隆，不引入 Google Maps 依赖。
- 不引入平台账号池；USGS M2M 与后续 GEE 凭据均由用户侧提供。
- 不在缺少 GEE 账号或配额时伪造或静默近似逐像元有效观测数。
- 不把统计产品混同为原始反射率影像下载；所有输出必须显式标记 `is_derived_statistics: true` 与 `is_clear_observation_count: false`。

## Owners

- 任务契约：`docs/tasks/2026-12-05-issue62-landsat-availability-p0.md`。
- 工具输入/输出契约 Schema：`contracts/v3/agent-landsat-availability.v1.schema.json`。
- 共享规划、校验、聚合、图表与 CSV 导出纯逻辑：`ui/src/lib/landsatAvailability.ts`、`ui/src/lib/landsatAvailability.test.ts`。
- 后续 Slice 2（Rust 计数命令与 Agent 注册）：
  - `crates/insar-provider/src/planetary_computer.rs`（`numberMatched` count-only 查询）
  - `crates/insar-provider/src/usgs_m2m/scene_search.rs`（`maxResults=1` + `totalHits` 精确校验）
  - `contracts/v3/agent-tool-catalog.v1.json`、`crates/insar-agent/`、`src-tauri/src/agent.rs`、`src-tauri/src/geodata_tools.rs`
- 后续 Slice 3（Workbench 轻量面板）：
  - `ui/src/components/desktop/` 轻量复用面板，不新建独立页面。

## Must preserve

- **指标语义严格区分**：`archive_scene_count` 明确定义为“与 AOI 相交且满足日期、卫星、可选云量条件的原始档案景数”，明确不是逐像元有效观测次数（`clear_observation_count`）。
- **免账号优先，双源口径一致**：默认走 Microsoft Planetary Computer STAC（免账号，读取 `numberMatched`），用户显式选择或切到 USGS M2M 时走 `landsat_tm_c2_l2`（L4/L5）、`landsat_etm_c2_l2`（L7）、`landsat_ot_c2_l2`（L8/L9）并校验 `totalHitsAccuracy == "calculated"`。
- **按卫星服役窗口裁剪无效请求**：规划「年份 × 卫星」单元格时，自动跳过不可能存在数据的年份（如 2013 年前的 Landsat 8、2021 年前的 Landsat 9、1993 年后的 Landsat 4），将其计数记为 `0` 并标记为已裁剪，避免 40 年查询触发不必要的 429 限流。
- **结束日期包含当天**：`start_date` 至 `end_date` 均为闭区间；首尾不完整年份按实际起止日截断（`T00:00:00Z` 至 `T23:59:59Z`）。
- **异常与边界显式可判定**：空结果、取消（`REQUEST_CANCELLED`）、限流（`RATE_LIMITED_429`）、USGS 凭据缺失（`USGS_CREDENTIALS_REQUIRED`）、无 GEE 拒绝（`GEE_ACCOUNT_REQUIRED_NO_APPROXIMATION`）、超大时间跨度（`DATE_RANGE_TOO_LARGE`）必须有独立结构化错误码，禁止静默吞错或静默降级。
- **网络策略继承**：完全沿用 EOStage 既有 per-source 直连/代理规则。

## Acceptance

1. 给定合法 AOI、起止日期（含闰年与跨年）、卫星集合与可选云量阈值，能够确定性生成按卫星服役年份裁剪后的「年份 × 卫星」查询计划，且结束日期严格包含当天。
2. 同一 AOI/日期/卫星/云量条件下，年度堆叠之和与总计等于数据源返回的各单元格 `numberMatched`（MPC）或 `totalHits`（USGS M2M）之和。
3. 空结果返回 `total_scenes: 0`、`peak_year: null`、所有年份计数为 `0`，且不报错。
4. 缺 AOI、起止日期倒置、非法日期、超过 50 年跨度、非法云量（`< 0` 或 `> 100`）、空卫星列表均在发起任何外部请求前返回结构化错误。
5. 当请求 `mode: "clear_observations"` 且无 GEE 账号（或 P0 阶段尚未启用逐像元通道）时，明确返回 `GEE_ACCOUNT_REQUIRED_NO_APPROXIMATION` 或 `UNSUPPORTED_MODE_IN_P0`，绝不返回伪造或近似数值。
6. 导出的 CSV 包含完整元数据头（指标名称、指标定义、数据源、闭区间日期、云量条件、卫星列表、生成时间）及标准 `year,landsat_4,landsat_5,landsat_7,landsat_8,landsat_9,total_archive_scenes` 表格行。

## Required verification

- Slice 1（当前）：
  - `node scripts/generate_v3_contracts.mjs --check`
  - `python3 scripts/check_public_hygiene.py`
  - `python3 scripts/check_ascii_quotes.py`
  - `npm --prefix ui run check`
  - `npm --prefix ui run test:unit`
  - `npm --prefix ui run build:tauri`
  - `node scripts/check_tauri_single_host_bundle.mjs`
- Slice 2 & 3（Rust 计数命令、Agent 工具与 Workbench 轻量面板落地后）：
  - `cargo fmt --all -- --check`
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`
  - `cargo test --locked --workspace -- --test-threads=1`
  - `npm --prefix ui run test`

## Memory impact

- 后续在私有仓库 `memories/regression-contracts.md` 补充 `archive_scene_count` 指标定义、结束日期闭区间、无 GEE 拒绝近似值及双源计数契约。
- 本切片不修改本地持久化 schema，无需迁移。

## Rollback

- 回滚本分支新增的任务契约、JSON Schema 及 `ui/src/lib/landsatAvailability*` 文件即可，不影响现有 Landsat 检索、下载或 Agent 工具链。
