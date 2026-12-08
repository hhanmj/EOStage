---
name: mintpy-inversion-diagnostics
description: "诊断 MintPy 时序 InSAR 反演失败：参考点、解缠误差、相干性与网络连通性，定位 smallbaseline 反演与速率估算异常的根因。"
license: GPL-3.0-or-later
metadata:
  author: EOStage
---

# MintPy 反演诊断 (`mintpy-inversion-diagnostics`)

## 适用场景
- `smallbaselineApp` 在加载、网络反演、解缠误差改正或速率估算阶段失败或产出异常。
- 形变速率存在整体偏移、跳变、条纹或大面积空洞，需要区分是数据问题还是反演配置问题。
- 需要检查参考点、相干性阈值与干涉网络连通性。

## 诊断步骤
1. **检查输入清单**：确认 `ifgramStack.h5`、几何与 DEM 文件一致，时间/空间基线在合理范围。
2. **验证参考点**：参考点应位于稳定、相干、非形变区；越界或落入失相干区会产生整体偏移。
3. **评估相干性与解缠**：分位数统计相干性，剔除低相干像元；检查解缠误差是否集中在低相干或大梯度区。
4. **检查网络连通性**：确认干涉对构成连通的时空基线网，避免孤立子网导致反演欠定。
5. **分步定位**：逐阶段运行并比对中间产品，锁定失败发生在加载、改正还是反演环节。

## 常见错误
- `MINTPY_REFERENCE_POINT_MISSING`：未设置参考点或参考点越界/失相干。
- `MINTPY_UNWRAP_ERROR`：解缠误差未改正，速率出现局部跳变。
- `MINTPY_COHERENCE_LOW`：相干性阈值过高导致有效像元过少。
- `MINTPY_NETWORK_DISCONNECTED`：干涉网不连通，反演欠定。

## 权威来源
- MintPy 官方文档：https://mintpy.readthedocs.io/
- MintPy 源码与示例：https://github.com/insarlab/MintPy
- ISCE2 处理器文档：https://isce2.readthedocs.io/en/main/

## 明确局限
- 本技能提供诊断路径与判定依据，不保证对每类地质/大气信号给出唯一归因。
- 大气延迟、DEM 误差与真实形变可能相互混淆，需结合外部数据进一步区分。
- 阈值与参数应以 MintPy 版本对应文档与本地试验为准，不硬编码通用数值。
