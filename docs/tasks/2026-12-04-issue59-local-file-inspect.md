# Task Contract — Agent 本地文件元数据检查

## Objective

让用户在本条消息中明确给出一个本地栅格文件后，GeoAgent 能通过现有固定工具目录只读检查该文件，返回格式、大小、声明的 CRS（未知时明确未知）以及栅格尺寸/波段/数据类型；模型永远看不到本机路径，工具永远不写入文件。

本切片是 Owner 2026-12-04 数据准备能力任务（私有研究 issue #59）的第二个 P0 纵向切片。

## Source and status

- Owning request: Owner 2026-12-04；私有研究 issue #59。
- Implementation branch: `feat/59-agent-data-prep`。
- Base: `3f3bf18`（公开 EOStage `main@430bd9b` 之上的 issue #59 分支）。
- Initial worktree: clean。
- Status: `verified-offline`；工具、路径引用、元数据投影、正反测试和静态门禁通过；内部最终定点复审 `PASS`（0 Blocker / 0 Major / 0 Minor / 0 Nit）。外部异构复审两轮发现已全部修复，按治理上限未开第三轮。尚未做真实 GIS 运行时、打包或桌面点击验收。

## Non-goals

- 不新增独立 UI、工作台或 Agent 循环。
- 不支持远程 URL、`/vsi*`、UNC、设备路径、目录、VRT 或多个文件。
- 首期只做栅格文件；矢量格式检查、格式转换、栅格处理、DEM 地形算子和坐标转换不在本切片。
- 不修改文件、不创建输出目录、不写 Store 或边界缓存。
- 不承诺所有栅格/矢量格式；首期只覆盖现有运行时或纯 Rust 结构解析能够可靠识别的格式，其余明确返回不支持。

## Owners

- 用户消息文件引用与固定工具读取链：`crates/insar-agent/src/session.rs`、`crates/insar-agent/src/executor.rs`。
- Agent 工具目录、模型 schema 与参数门禁：`contracts/v3/agent-tool-catalog.v1.json`、`crates/insar-agent/src/host.rs`、`crates/insar-agent/src/catalog.rs`。
- 桌面原生检查与白名单投影：`src-tauri/src/agent.rs`、`src-tauri/src/geodata_tools.rs`。
- 原生栅格检查与路径校验：`crates/insar-gis/src/stream_ops.rs`、`crates/insar-gis/src/lib.rs`。
- 技能发现：`ui/public/skills/eo-agent-capability-routing/SKILL.md`、`ui/public/skills/manifest.json`、`ui/src/lib/geoscienceSkillsCatalog.ts`。
- 回归测试：`crates/insar-agent/tests/session.rs`、`crates/insar-agent/tests/host.rs`、`crates/insar-agent/tests/catalog.rs`、`crates/insar-agent/tests/executor.rs`、`src-tauri/src/agent.rs`。

## Must preserve

- `AGENT-REG-002`：模型外发文本不得携带本机路径或凭据；文件路径只能由宿主从用户消息解析。
- 现有路径 containment、no-follow、symlink/reparse、常规文件和 VRT 拒绝规则。
- 拒收前零副作用：非法输入不得创建目录、临时文件、任务、计划或缓存。
- 用户在当前消息中明确写出一个本地栅格路径，仅授权宿主检查该文件；不扩展为任意路径、目录或后续轮次文件访问。
- 保留现有 Windows symlink/reparse 预检与 GDAL 只读打开；预检到 GDAL 按路径重开之间仍存在个人本地工具可接受的 TOCTOU 边界，本切片不声称句柄级防替换。
- 未知 CRS 保持未知；不可用运行时与文件本身无 CRS 必须区分。
- 现有手动 GIS 入口、权限模式与 Agent 审计行为不变。

## Acceptance

1. 用户消息包含一个受支持的本地文件路径时，模型只看到固定文件引用；调用固定 Tier-0 工具后返回结构化元数据。
2. 结果包含格式、字节大小、声明 CRS（`crs.status: "declared"`，无法安全识别标识时 `value: null`）或 `crs.status: "unknown"`；栅格包含宽、高、波段数和数据类型；不包含任何本机路径。
3. 原生运行时不可用时返回明确 `GIS_RUNTIME_UNAVAILABLE`，不得伪装成文件无 CRS 或零波段。
4. 不存在、目录、symlink/reparse、`..`、VRT、远程/UNC/设备路径、多个路径、未授权根目录和损坏文件均被拒绝，且无写入。
5. 模型不能通过伪造 host-only 路径字段或 warm-cache 绕过输入门禁。
6. 不新增 UI 入口；工具可被现有 Agent 发现，禁用技能不改变工具权限。

## Required verification

- 先添加失败测试，证明当前没有固定文件检查工具、路径引用和元数据投影。
- `cargo test --locked --offline -p insar-agent --lib --test host --test catalog --test executor --test session`
- `cargo test --locked --offline -p eostage-desktop --lib local_raster_`
- `cargo fmt -p insar-agent -p eostage-desktop -- --check`
- `cargo clippy --locked --offline -p insar-agent -p eostage-desktop --all-targets -- -D warnings`
- `node scripts/generate_v3_contracts.mjs --check`
- `npm --prefix ui run check`、受影响 UI 单测与 `npm --prefix ui run build:tauri`
- `python scripts/check_public_hygiene.py`、`git diff --check`
- 实现与测试通过后，从 `agent_send` 最外层入口做独立只读复审，覆盖路径引用、缓存、权限、运行时不可用和输出脱敏。

## Memory impact

- 受影响契约：`AGENT-REG-001`、`AGENT-REG-002`；如新增文件检查行为，需要在私有仓库补充对应回归契约。
- 公开仓库无 `memories/`；代码同步私有仓库后再复核记忆证据。
- 本切片不改变持久化 schema，无需迁移。

## Rollback

- 回滚本切片的工具目录、读取链、投影、技能和测试提交即可。
- 不改变持久化格式或用户已有文件；已绑定的 AOI 与任务状态不受影响。
