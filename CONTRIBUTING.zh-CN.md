# 参与贡献 EOStage

[English](CONTRIBUTING.md) · **简体中文**

## 欢迎与参与方式

感谢你关注并参与 **EOStage**！无论你是遥感科研人员、GIS 工程师，还是桌面端/前端开发者，我们都非常欢迎高质量的问题反馈、数据源建议与 Pull Request。参与社区交流时请遵守 [行为准则（CODE_OF_CONDUCT.md）](CODE_OF_CONDUCT.md)。

你可以直接通过以下 GitHub Issue 模板发起讨论：

- [反馈 Bug（Bug Report）](https://github.com/hhanmj/EOStage/issues/new?template=bug_report.yml) — 可复现的程序错误、下载异常、界面问题或跨平台兼容性问题。
- [提出功能建议（Feature Request）](https://github.com/hhanmj/EOStage/issues/new?template=feature_request.yml) — 工作流改进、桌面端能力增强或交互体验优化。
- [科研与数据源提案（Research / Data Source Proposal）](https://github.com/hhanmj/EOStage/issues/new?template=research_proposal.yml) — 新地球观测数据源接入、科学产品支持或遥感分析方法提案。

## 欢迎哪些贡献

代码贡献与遥感领域专业贡献同样重要：

- **缺陷修复与测试：** 聚焦明确的 Rust、Tauri 或 React/TypeScript 修复，并补充对应的单元测试或交互测试。
- **遥感数据源（`data-source`）：** 新增或完善地球观测数据渠道、检索筛选条件、空间裁剪能力或交付模式。
- **遥感专家技能（`skill` / `SKILL.md`）：** 结构化、科学严谨的地学作业流程与辅助脚本（详见下方[贡献技能与插件](#贡献技能与插件)）。
- **界面体验与多语言本地化（`zh-CN` / `en` / `ja`）：** 地图交互优化、无障碍改进，以及多语言遥感专业术语校对。
- **文档与可复现工作流：** 使用指南、数据源说明、排障经验与端到端科研复现示例。

如果你想先找一个容易上手的切入点，可以浏览 [`good first issue`](https://github.com/hhanmj/EOStage/labels/good%20first%20issue) 与 `help wanted` 标签下的议题。

## 贡献者署名与 PR 质量标准

- **贡献者署名：** 每一个结构清晰、具有实际价值、通过代码评审与 CI 检查并合入 `main` 分支的 PR 均会保留 Git 作者署名；在符合 GitHub 关联邮箱与贡献者统计规则的前提下，作者将展示于 [GitHub Contributors](https://github.com/hhanmj/EOStage/graphs/contributors) 与 README 贡献者墙中。
- **范围对齐：** 文档完善、翻译校对和聚焦的小型 Bug 修复可以直接提交 PR；涉及较大新功能、新数据源接入或架构调整的改动，建议先开 Issue 对齐方案与范围，避免重复返工。
- **质量底线：** 为保证评审高效且有价值，我们会礼貌婉拒低质量或“刷提交”式 PR——包括无意义的格式化改动、刻意拆分的零碎拼写 PR、未经验证的原始 AI 代码倾倒，以及缺少清晰动机、触发场景或验证说明的 PR。

## 本地开发与验证

EOStage 是基于 Rust + Tauri 2 与 React + TypeScript（`ui/`）构建的桌面应用。

1. 先阅读 [docs/README.md](docs/README.md) 了解完整文档目录与本地开发指南。
2. 进行结构性改动前，请先阅读 [docs/code-standards.md](docs/code-standards.md) 与 [docs/architecture/repository-map.md](docs/architecture/repository-map.md)。
3. 如需自托管或调试可选的 Stage-2 启动引导高清图集包与桌面 CSP 白名单，请参阅 [docs/onboarding-atlas-cdn.md](docs/onboarding-atlas-cdn.md)。

提交 Pull Request 前，请在本地运行以下验证命令：

```bash
# 前端检查、测试与 Tauri 构建
cd ui && npm run check && npm test && npm run build:tauri && cd ..

# Rust 工作区检查（未安装可选 runtime/gis 时相关测试会清晰标记为 ignored）
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1

# 可选：原生 GIS 严格回归测试（本地已安装 runtime/gis 时）
INSAR_GIS_RUNTIME_ROOT=/path/to/runtime/gis bash scripts/run_native_gis_tests.sh

# 公开仓库卫生、许可证与图集 CDN/CSP 一致性检查
python3 scripts/check_public_hygiene.py
python3 scripts/audit_tauri_host_licenses.py --mode distribution
node scripts/check_atlas_cdn_csp.mjs
```

## 贡献规则

- **最小化且聚焦的改动：** 每个 PR 聚焦于一个清晰的 Bug 修复或功能目标，并附带匹配的单元/交互测试。
- **科学与数据严谨性：** 严禁伪造元数据、绕过凭据脱敏逻辑，或在未明确告知用户的情况下静默替换不同的科学产品。
- **第三方代码与许可证：** 所有贡献必须兼容 **GPL-3.0-or-later**。不得将无许可证的第三方代码或素材拷贝进仓库；任何合规引入的外部改编均须在 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) 中登记。
- **开发者原创声明（DCO 1.1）：** 外部贡献遵循 DCO 1.1，请使用 `git commit -s` 为每个提交附带署名行：

  ```bash
  git commit -s -m "docs: clarify local verification steps"
  # 会自动附加：Signed-off-by: Your Name <you@example.com>
  ```

## 贡献技能与插件

EOStage 严格执行五层扩展边界（详见 [PRODUCT.md](PRODUCT.md#extension-skill-plugin-mcp--runtime-component-principles)）：

- **技能（`SKILL.md`）：** 规范主体必须使用结构化英文编写，明确规定触发条件、输入与单位、决策规则、失败/停止条件、交付产物与验证协议，同时附带多语言卡片元数据（`zh-CN`、`en`、`ja`）以及正例与反例测试。请勿将简短角色提示词或纯教科书摘录作为独立技能提交。
- **插件（Plugins）：** 必须打包至少一项经 EOStage 端到端验证的真实可执行能力（真实的 MCP 服务、受限适配器或经审查的脚本执行器），并提供最小测试夹具与完整的包完整性校验；纯方法论内容应归入 **Skills**，而非 **Plugins**。
- **MCP 连接器与运行组件（Runtime Components）：** 仅声明真实的 MCP stdio / Streamable HTTP 端点（不得包装 `tauri://` 内部接口），并通过组件 ID 声明共享重型运行时依赖（GDAL/PROJ、垂直基准格网），避免重复打包二进制文件。
