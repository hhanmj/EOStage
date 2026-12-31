---
name: insar-parameter-presets
description: "按研究区与 C/L 波段映射 MintPy/HyP3 参数预设，守护物理红线与解缠边界。"
license: GPL-3.0-or-later
metadata:
  author: EOStage
  title:
    zh-CN: "InSAR 场景参数预设"
    en: "InSAR Scenario Parameter Presets"
    ja: "InSAR シナリオパラメータプリセット"
---

# InSAR 场景参数预设 (`insar-parameter-presets`)

## 适用场景
7 类预设：`urban_subsidence`、`mining_tailings`、`alpine_vegetated_landslide`、`volcanic_deformation`、`earthquake_co_postseismic`、`permafrost_active_layer`、`general_baseline`，适配 C 波段(5.55 cm)与 L 波段(24 cm)。

## 输入与单位
- 场景 ID、波段(C/L)、梯度(cm/px)、跨度(yr)、SNAPHU `_conncomp*.tif` 状态。
- lambda/4 混叠上限：C 波段 `<= 1.39 cm/px`，L 波段 `<= 5.95 cm/px`。

## 诊断步骤
1. `urban_subsidence`：`deramp=no`，`tropo=pyaps/gacos/opera`(禁 `height_correlation`)，`timeFunc.periodic=1.0`，`unwrap=bridging+phase_closure`，`connCompMinArea=2500`，`tempCoh=0.7`。
2. `mining_tailings`：`deramp=no`，`timeFunc.polynomial=2`，`connNumMax=2`，`unwrap=bridging`(避开 `phase_closure`)，`tempCoh=0.5`，`mask=no`。
3. `alpine_vegetated_landslide`：禁 `height_correlation`，用 `pyaps/gacos/opera`；`connCompMinArea=500`(>1000 告警)，`tempCoh=0.4`，`weightFunc=var`。
4. `volcanic_deformation`：`deramp=no`，`shadow_mask=false`，禁 `height_correlation`，`connCompMinArea=500`，`tempCoh=0.5`。
5. `earthquake_co_postseismic`：`deramp=no`，设 `stepFuncDate` 与 `timeFunc.log=YYYYMMDD,tau`；C 波段 `ionosphericDelayMethod=no`，L 波段 `split_spectrum`。
6. `permafrost_active_layer`：`timeFunc.periodic=1.0,0.5`，`deramp=linear`，`tempCoh=0.4`，跨度 C 波段 `>= 2.0 yr` / L 波段 `>= 1.5 yr`(含冬季跨年对)。

## 常见错误
- `INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN`：城市/滑坡/火山禁用 `height_correlation`。
- `INSAR_WARN_DERAMP_SIGNAL_ABSORPTION`：火山/同震/矿区/城市启用 `deramp` 削弱真实形变。
- `INSAR_WARN_CONNCOMP_MISSING_DOWNGRADE`：缺 `_conncomp` 时 `bridging+phase_closure` 降级为 `no`；显式 `bridging`/`phase_closure` 报 `INSAR_UNWRAP_CONNCOMP_MISSING`。
- `INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED`：超混叠上限需切 POT。
- `INSAR_WARN_SEASONAL_SPAN_INSUFFICIENT`：冻土跨度不足 2.0 yr(C)/1.5 yr(L)。

## 停止条件
- 超混叠上限且拒绝 POT，或缺失 `_conncomp` 仍强制 `bridging`/`phase_closure` 时阻断。

## 交付物
- `smallbaselineApp.cfg`、预设参数覆盖与 `InsarPhysicalWarning` 告警。

## 验证协议
- 与 `contracts/v3/insar-scenario-presets.v1.json` 对齐；确认 `timeFunc` 参数用于速率拟合。

## 权威来源
- MintPy: https://mintpy.readthedocs.io/
- ASF HyP3: https://hyp3-docs.asf.alaska.edu/

## 明确局限
- 预设为经验基线，强失相干或极端大气异常仍需人工核验残差。
