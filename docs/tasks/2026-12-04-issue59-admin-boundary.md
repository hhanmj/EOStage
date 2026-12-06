# Task Contract — Agent 行政区划候选来源与精确选择

## Objective

让用户通过现有 GeoAgent 行政区划工具查询 AOI 候选时，得到可审计的来源、层级、上级区划（提供方未给出时显式为空）和精确候选标识；存在多个候选时必须通过用户选择确定，绑定 AOI 只能使用本次会话检索返回并由用户选定的精确候选，不能静默采用第一条自由文本匹配。

本切片是 Owner 2026-12-04 数据准备能力任务（私有研究 issue #59）的第一个 P0 纵向切片。

## Source and status

- Owning request: Owner 2026-12-04；私有研究 issue #59。
- Implementation branch: `feat/59-agent-data-prep`。
- Base: public `hhanmj/EOStage` `main@430bd9b98be7cff880e7ccfa2ed712009ab70402`。
- Initial worktree: clean；无保留 WIP。
- Status: `verified-offline`；实现、聚焦/受影响测试和静态门禁通过；内部最终定点复审 `PASS`（0 Blocker / 0 Major / 0 Minor / 0 Nit）。外部异构复审两轮发现已全部修复，按治理上限未开第三轮。尚未做真实提供方、打包或桌面点击验收。

## Non-goals

- 不新增独立 UI、工作台或 Agent 循环。
- 不新增坐标转换、文件元数据检查、矢量转换或 DEM 地形算子。
- 不改变行政区划提供方路由或权限模式；Tianditu 仅跳过当前 Store schema 不支持的缓存写入，不改 schema。
- 不承诺乡村级覆盖，不把 bbox 当作行政区边界。
- 不修改 P1 范围、发布流程或远端分支。

## Owners

- Agent 工具目录与模型可见 schema：`contracts/v3/agent-tool-catalog.v1.json`、`crates/insar-agent/src/session.rs`、`crates/insar-agent/src/host.rs`。
- Agent 到应用服务的投影：`crates/insar-application-service/src/agent_tools.rs`。
- 行政区划候选/边界规范化：`crates/insar-application-service/src/boundary_service.rs`、`crates/insar-application-service/src/admin_boundaries.rs`。
- 会话级候选核验：`crates/insar-agent/src/session.rs`。
- 工具展示镜像：`ui/src/lib/agentRegisteredTools.ts`。
- 回归测试：`crates/insar-application-service/tests/agent_boundary_tools.rs`、`crates/insar-application-service/tests/boundary_service.rs`、`crates/insar-agent/tests/host.rs`、`crates/insar-agent/tests/session.rs`。

## Must preserve

- `AOI-REG-001`：真实 Polygon/MultiPolygon、精确层级与稳定身份；预览不等于绑定；bbox 仅为显示或规划数据。
- `AGENT-REG-001`：权限模式不扩大工具范围；未映射工具不得自动执行。
- `AGENT-REG-002`：模型外发文本不得携带本机路径或凭据。
- 现有 DataV / Nominatim / 台湾 domestic-only 路由与争议区政策。
- 现有 Agent run/session 审计记录可以写入；结构化非法输入不得产生 AOI 变更、plan/approval 行、提供方请求或边界缓存写入。自由文本重名判定所需的候选检索允许发生，但不得绑定 AOI 或持久化边界几何。
- 现有手动行政区划入口和权限行为不变。

## Acceptance

1. `admin_boundary_search` 的每个候选返回精确 `admin_code`、`provider`、`provider_object_id`、`source`、`attribution`、`admin_level`、`parent`（未知时为显式空值）、`cache_status` 和 bbox。
2. 多个候选返回 `selection_required: true` 和 `matched_count`；宿主把候选置于待选择状态并跨轮次持久化，只有 `ask_user_question` 返回精确 `admin_code` 或唯一对应显示名后才核验，禁止默认绑定第一条。精确代码优先于显示名；同名显示名不得一次核验多个候选，重查单个候选或扩展工具也不得绕过用户选择。待选容量达到上限时失败关闭，不能静默丢弃后转为自动核验。
3. `working_aoi_set` 使用检索返回的精确 `admin_code` 时，通过现有 AOI 设置流程绑定真实几何；未核验编码在解析/提供方请求/缓存写入之前拒绝。旧版无策略版本的核验状态文件作废，裸编码不得作为已验证身份。
4. 自由文本重名且无法唯一确定时返回明确失败，不修改 AOI；候选检索本身允许发生，但不得持久化边界几何。
5. 现有单候选、手动入口、权限模式和会话隔离测试继续通过。
6. 不新增 UI 入口；工具展示镜像与实际契约一致。

## Required verification

- 先添加失败测试，证明当前投影缺少来源/上级区划、精确标识和重名拒收。
- `cargo test --locked --offline -p insar-application-service --test agent_boundary_tools --test boundary_service --test agent_tools --test boundary_source_policy`
- `cargo test --locked --offline -p insar-agent --lib --test host --test session --test catalog --test permission`
- `cargo fmt -p insar-agent -p insar-application-service -- --check`（完整 `--all` 在长 Windows 路径下触发 error 206，按包检查并记录原因）。
- `cargo clippy --locked --offline -p insar-agent -p insar-application-service --all-targets -- -D warnings`
- `node scripts/generate_v3_contracts.mjs --check`
- `npm --prefix ui run check`、`npm --prefix ui run test:unit`、`npm --prefix ui run build:tauri`
- `python scripts/check_public_hygiene.py`、`python scripts/check_ascii_quotes.py`
- `git diff --check`
- 实现与聚焦测试通过后，派独立只读审查从 `agent_send` 最外层入口追踪到候选投影、会话核验和 AOI 绑定。

## Memory impact

- 受影响契约：`AOI-REG-001`、`AGENT-REG-001`、`AGENT-REG-002`。
- 公开仓库无 `memories/` 与 `check_memory_impact.py`；私有仓库需在代码同步后复核上述契约并决定是否重签。
- 本切片不改变持久化 schema；无需数据迁移。

## Rollback

- 回滚本切片的实现与测试提交即可恢复旧投影和旧自由文本解析行为。
- 无持久化格式、协议版本或用户输出兼容性变化；已绑定的 AOI 几何保持可读。
