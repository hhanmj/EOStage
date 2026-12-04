# Task Contract — Agent 坐标与 CRS 转换

## Objective

让用户通过现有 GeoAgent 固定工具进行严格的十进制度/度分秒坐标解析和显式 WGS84（EPSG:4326）↔ CGCS2000（EPSG:4490）转换；返回轴序、请求精度、转换依据和操作精度。没有满足精度要求的正式转换操作时明确失败，禁止使用不做基准面平移的 ballpark 近似。

本切片是 Owner 2026-12-04 数据准备能力任务（私有研究 issue #59）的第三个 P0 纵向切片。

## Source and status

- Owning request: Owner 2026-12-04；私有研究 issue #59。
- Implementation branch: `feat/59-agent-data-prep`。
- Base: `3b0934e`（公开 EOStage `main@430bd9b` 之上的 issue #59 分支）。
- Initial worktree: clean。
- Status: `verified-packaged`；实现、聚焦/受影响测试和静态门禁通过；内部最终只读复审 `PASS`（0 Blocker / 0 Major）。Codex 外部异构复审两轮发现已全部修复，按治理上限未开第三轮。归档产品运行时的动态 PROJ ABI 冒烟测试通过（含恶意 `PROJ_AUX_DB` / `PROJ_DATA` 环境）；打包 IPC 与桌面 Agent 点击级 E2E 通过。当前 EPSG 数据只有 unknown-accuracy 的 ballpark WGS84↔CGCS2000 操作，因此真实跨 CRS 成功不可验收，工具按设计明确失败。

## Packaged acceptance evidence (2026-12-05)

- 使用 folder-portable 包（非安装包）验证产品运行时；DD/DMS 同 CRS 身份转换通过，原始数值保留，显示值按纬度与操作精度保守舍入。
- 打包 IPC E2E 覆盖 WGS84/CGCS2000 身份转换、1 m 与 1000 m 跨 CRS 请求、显式轴序和非法精度拒绝；跨 CRS 均返回 `TRANSFORMATION_PARAMETERS_REQUIRED`。
- 桌面 Agent 点击级 E2E 通过真实「全部对话 → 打开会话」和「新对话 → 输入 → 发送」完成；界面渲染 `coordinate_convert` 工具行与结论卡，`session.json` / `run.json` 真实落盘。
- 身份转换结论为 `identity_same_crs`，原始输出 `31.82, 116.39666666666668`，显示值 `31.820, 116.397`；跨 CRS 结论明确为 `TRANSFORMATION_PARAMETERS_REQUIRED`，未编造转换坐标。
- 已知无关原生回归：归档 GDAL COG 运行时不支持 WEBP 压缩，既有 `native_cog_driver_webp_compression_and_overview_decimation_work` 失败；坐标 ABI 冒烟测试仍通过。

## Non-goals

- 不新增独立 UI、工作台或 Agent 循环。
- 不支持 GCJ-02、BD-09、西安80、北京54或任意投影 CRS。
- 不猜 UTM 分带、不猜基准面参数、不把 WGS84 与 CGCS2000 静默当作同一坐标。
- 不允许模型传入任意 PROJ pipeline、网格文件或本机路径。
- 不做矢量/栅格重投影、格式转换或 P1 工作。

## Owners

- 纯坐标解析与转换契约：`crates/insar-core/src/coordinate.rs`。
- 原生 PROJ 运行时调用：`crates/insar-gis/src/coordinate.rs`、`crates/insar-gis/src/runtime.rs`、`crates/insar-gis/src/lib.rs`。
- 桌面 Agent 投影与执行：`src-tauri/src/agent.rs`、`src-tauri/src/geodata_tools.rs`。
- Agent 工具目录、schema 与参数门禁：`contracts/v3/agent-tool-catalog.v1.json`、`contracts/v3/agent-coordinate-convert.v1.schema.json`、`crates/insar-agent/src/host.rs`、`crates/insar-agent/src/catalog.rs`。
- 模型可见 schema 与宿主调用链：`crates/insar-agent/src/session.rs`、`crates/insar-agent/src/executor.rs`。
- 技能发现与展示：`ui/public/skills/eo-agent-capability-routing/SKILL.md`、`ui/public/skills/manifest.json`、`ui/src/lib/geoscienceSkillsCatalog.ts`、`ui/src/lib/agentRegisteredTools.ts`。
- 回归测试：`crates/insar-core`、`crates/insar-gis`、`crates/insar-agent/tests/{catalog,host,executor,session}.rs`、`src-tauri/src/geodata_tools.rs`。

## Must preserve

- 科学真实性：未知精度、缺少 CRS 定义、缺少参数、运行时不可用和转换失败必须是不同状态。
- 轴序显式：EPSG:4326/4490 的官方轴序为 lat/lon；工具必须显式记录输入/输出轴序，不能隐式交换。
- 精度显式：用户声明精度必须有限、为正，并作为 PROJ 操作选择阈值；数值结果保留原始转换值，显示字符串不得暗示超过操作精度。
- 禁止 ballpark：PROJ 操作工厂禁用 ballpark，使用点位 AOI 和严格空间包含，丢弃缺少本地网格的操作；没有满足 `ACCURACY` 的正式操作时返回 `TRANSFORMATION_PARAMETERS_REQUIRED`。
- 同 CRS 身份转换可返回恒等结果，但必须标记 `method: "identity_same_crs"`，数值坐标保持原值，不能冒充基准面转换。
- 拒收前零副作用：非法坐标、CRS、轴序或精度不得发起原生调用、写文件或产生任务/计划。
- 现有 Agent 权限、工具发现和输出脱敏规则不变。

## Acceptance

1. 支持十进制度和度分秒输入，严格校验分/秒范围、半球、纬度 ±90°、经度 ±180°、负零和有限数值。
2. 支持显式 `lon_lat` / `lat_lon` 轴序；结果同时返回规范化坐标和轴序。
3. 支持 WGS84 ↔ CGCS2000 的显式转换请求；只有满足用户声明精度的非 ballpark PROJ 操作成功时才返回转换结果。
4. 结果包含 `method`、`basis`、`operation_accuracy_m`、`input.axis_order`、`output.axis_order`、`requested_precision_m` 和格式化坐标；跨 CRS 成功结果还包含操作名称、PROJ/运行时身份、运行时清单哈希和操作有效范围。
5. 运行时不可用返回 `GIS_RUNTIME_UNAVAILABLE`；缺少 CRS 定义返回 `COORDINATE_CRS_UNAVAILABLE`；无合格操作返回 `TRANSFORMATION_PARAMETERS_REQUIRED`；操作精度未知返回 `COORDINATE_ACCURACY_UNKNOWN`；历元依赖返回 `COORDINATE_EPOCH_REQUIRED`；执行失败返回 `COORDINATE_TRANSFORM_FAILED`；非法输入返回结构化拒绝。
6. 模型不能通过任意 pipeline、网格路径或 host-only 字段绕过门禁。
7. 不新增 UI 入口；工具可被现有 Agent 发现，技能说明明确禁止静默近似。

## Required verification

- 先添加失败测试，证明当前没有固定坐标工具、DMS 解析、显式轴序/精度和非 ballpark 门禁。
- `cargo test --locked --offline -p insar-core coordinate::tests`、`cargo test --locked --offline -p insar-gis --lib coordinate::tests`
- `cargo test --locked --offline -p insar-agent --lib --test catalog --test host --test executor --test session`
- `cargo test --locked --offline -p eostage-desktop --lib coordinate_`
- `cargo fmt -p insar-gis -p insar-agent -p eostage-desktop -- --check`
- `cargo clippy --locked --offline -p insar-gis -p insar-agent -p eostage-desktop --all-targets -- -D warnings`
- `node scripts/generate_v3_contracts.mjs --check`
- `npm --prefix ui run check`、`npm --prefix ui run test:unit`、`npm --prefix ui run build:tauri`
- `node scripts/check_tauri_single_host_bundle.mjs`
- `python scripts/check_public_hygiene.py`、`python scripts/check_ascii_quotes.py`、`python scripts/audit_tauri_host_licenses.py --mode distribution`、`git diff --check`
- `scripts/run_native_gis_tests.sh` 中的坐标 ABI 冒烟测试必须在恶意 `PROJ_AUX_DB` / `PROJ_DATA` 环境下仍通过；`proj_cross_crs_returns_auditable_non_ballpark_operation` 是仅在运行时确有合格操作时显式运行的 opt-in 测试，不进入通用原生回归脚本。
- 实现与测试通过后，从 `agent_send` 最外层入口做内部与 Codex 独立只读复审，覆盖科学语义、轴序、精度、ballpark、运行时不可用和输出真实性；外部异构复审最多两轮。

## Memory impact

- 受影响契约：`AGENT-REG-001`、`AGENT-REG-002`；需在私有仓库新增坐标转换科学语义与失败状态契约。
- 公开仓库无 `memories/`；代码同步私有仓库后再复核记忆证据。
- 本切片不改变持久化 schema，无需迁移。

## Rollback

- 回滚本切片的工具目录、解析/转换、投影、技能和测试提交即可。
- 不改变持久化格式或用户已有文件；已绑定的 AOI 与任务状态不受影响。
