---
name: eo-workbench-concept
description: 把遥感功能构想写成可评审的用户任务、工作台状态、数据交付与验收条件。
license: Apache-2.0
---

## 核心输入与证据速查

| 输入 | 使用方式 |
|---|---|
| 任务或模型上下文 | 在用户要求设计新功能、比较交互方案或确定最小可用范围时使用。先用一句话写出使用者、决策对象和完成任务后能交付什么。对于已有功能，以当前代码或运行证据核实入口，将未证实能力标为待接入。 |

## 科学与工程红线

- 沿一条真实任务路径列出输入、系统动作、用户可见状态和产物。逐项说明 AOI、日期、所选数据和输出网格由谁确定；变更条件后标记旧结果，不能让旧预览冒充新结果。将数据可用性、质量合格和文件成功写出设为独立判据。
- 比较两个确实可行的设计，只围绕用户的关键取舍，例如即时低分辨率预览与按原网格交付的耗时。给出推荐方案、理由和本轮实现边界。只有实际接口支持预估、取消或恢复时才承诺对应交互。
- 交付一页设计稿：任务句、主流程、异常状态、产物契约、可复现验收。每项验收给出初始条件、动作和可观察结果。至少覆盖一个正常案例和一个会改变用户决策的异常。

**场景演练**　设计“按城市制作月度 NDVI 图”。同名城市先区分行政区；区域和月份确认后展示有效覆盖率。全云时保留区域和月份供调整。预览成功后磁盘写入失败，应保留预览并单独显示交付失败。

## 配方路由

| 要解决的问题 | 配方 |
|---|---|
| 检查预览与交付是否被混为同一成功状态 | [check-workbench-states.md](references/check-workbench-states.md) |

## Known Limitations

- State-contract specifications define behavioral boundaries and acceptance gates, not runtime performance benchmarks or visual layout aesthetics.
- Separating preview success from physical disk delivery prevents false completion claims, but still requires real end-to-end verification against actual provider responses and local storage.
- Abstract workflow contracts cannot substitute for dataset-specific physical constraints such as vertical datums, orbital timing, or cloud-mask validity.

## Boundaries

- **Auth prerequisites**: No credentials are required; the output is a requirement, state-contract and acceptance document only.
- **Out of scope**: Do not use for implementing interface code, for claiming files landed on disk before they exist, or for designing satellite processing chains.
