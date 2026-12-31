---
name: insar-scenario-playbooks
description: "7 大 InSAR 场景端到端决策剧本：基线构网、大气电离层改正、解缠守卫与时间函数速率建模。"
license: GPL-3.0-or-later
metadata:
  author: EOStage
  title:
    zh-CN: "InSAR 场景决策剧本"
    en: "InSAR Scenario Playbooks"
    ja: "InSAR シナリオプレイブック"
---

# InSAR 场景决策剧本 (`insar-scenario-playbooks`)

## 适用场景
覆盖城市沉降、矿区尾矿、高山植被滑坡、火山、同震/震后、冻土活动层及通用基线的 C/L 波段执行剧本。

## 输入与单位
- 波段(C: 5.55 cm / L: 24 cm)、梯度(cm/px)、跨度(yr)、主震日期(`YYYYMMDD`)、`_conncomp` 状态。

## 诊断步骤
1. `urban_subsidence`：`deramp=no`，ERA5/GACOS/OPERA 对流层改正(禁 `height_correlation`)，`timeFunc.periodic=1.0`，`tempCoh=0.7`。
2. `mining_tailings`：梯度 >1.39 cm/px(C) 或 >5.95 cm/px(L) 切 POT；否则 `connNumMax=2`、`unwrap=bridging`(禁 `phase_closure`)、`timeFunc.polynomial=2`、`deramp=no`。
3. `alpine_vegetated_landslide`：严禁 `height_correlation`，用 `pyaps/gacos/opera`；`connCompMinArea=500`、`tempCoh=0.4`、`weightFunc=var`；L 波段 `split_spectrum`。
4. `volcanic_deformation`：`deramp=no`、`shadow_mask=false`，禁 `height_correlation`，`connCompMinArea=500`。
5. `earthquake_co_postseismic`：`deramp=no`，设 `stepFuncDate` 与 `timeFunc.log=YYYYMMDD,tau`；C 波段 `ionosphericDelayMethod=no`，L 波段 `split_spectrum`。
6. `permafrost_active_layer`：跨度 `>= 2.0 yr`(C)/`>= 1.5 yr`(L) 且含冬季跨年对；`timeFunc.periodic=1.0,0.5`，`deramp=linear`，`tempCoh=0.4`。

## 常见错误
- 缺 `_conncomp` 仍跑 `bridging`/`phase_closure`(MintPy 两者均读 `connectComponent`)：应降级为 `no` 并告警。
- 仅写 `.cfg` 的 `timeFunc` 未用于速率最小二乘拟合，导致季节或震后项污染长期速率。
- `connNumMax <= 2` 启用 `phase_closure` 引入伪闭环误差。

## 停止条件
- 跨度、连通域或梯度违反红线且未放行时停止反演。

## 交付物
- 场景诊断摘要、告警码与可复现 `smallbaselineApp.cfg`。

## 验证协议
- 对齐 `contracts/v3/insar-scenario-presets.v1.json` 阈值，核验速率与无改正基线残差。

## 权威来源
- MintPy: https://mintpy.readthedocs.io/
- Yunjun et al. (2019), Computers & Geosciences

## 明确局限
- 极端快速形变或全面失相干区需结合 GNSS、光学追踪或 L 波段联合解译。
