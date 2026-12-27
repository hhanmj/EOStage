---
name: mintpy-inversion-diagnostics
description: "诊断 MintPy 时序 InSAR 反演失败：参考点、解缠误差、相干性与网络连通性，定位 smallbaseline 反演与速率估算异常的根因。"
license: GPL-3.0-or-later
metadata:
  author: EOStage
  title:
    zh-CN: "MintPy 反演诊断"
    en: "MintPy Inversion Diagnostics"
    ja: "MintPy 反転診断"
---

# MintPy 反演诊断 (`mintpy-inversion-diagnostics`)

## 适用场景
- `smallbaselineApp` 在加载、网络反演、解缠误差改正或速率估算阶段失败或异常。
- 速率存在整体偏移、跳变、条纹或大面积空洞。
- 需检查参考点、相干性与干涉网络连通性。

## 输入与单位
- 干涉栈：`ifgramStack.h5`、几何与 DEM，时间基线（天）、空间基线（米）。
- 相干性：像元相干性（0–1），报告分位数。
- 形变速率：mm/yr；累积位移：mm；参考点坐标（经纬度）。

## 诊断步骤
1. 核对输入清单一致性、基线与几何范围。
2. 验证参考点位于稳定、相干、非形变区。
3. 统计相干性分位数，剔除低相干像元；检查解缠误差分布。
4. 检查时空基线网是否连通，避免孤立子网。
5. 逐阶段运行并比对中间产品，锁定失败环节。

## 常见错误（示例错误码为说明性占位，实际以工具返回为准）
- `MINTPY_REFERENCE_POINT_MISSING`：未设参考点或越界/失相干。
- `MINTPY_UNWRAP_ERROR`：解缠误差未改正，速率局部跳变。
- `MINTPY_COHERENCE_LOW`：阈值过高导致有效像元过少。
- `MINTPY_NETWORK_DISCONNECTED`：干涉网不连通，反演欠定。

## 停止条件
- 参考点无法落在稳定相干区：停止并请用户指定或放宽条件。
- 干涉网不连通且无法补对：停止，报告断网干涉对。

## 交付物
- 诊断表：失败阶段、可疑根因、受影响像元比例。
- 建议修正：参考点、相干性阈值或网络补对。

## 验证协议
- 逐步重跑并对比速率/位移统计，确认异常收敛。
- 结论绑定运行版本与参数，保留可复现命令。

## 权威来源
- MintPy 文档：https://mintpy.readthedocs.io/
- MintPy 源码：https://github.com/insarlab/MintPy
- ISCE2 源码：https://github.com/isce-framework/isce2

## 明确局限
- 不保证对每类地质/大气信号给出唯一归因。
- 大气、DEM 误差与真实形变可能混淆，需外部数据区分。
- 阈值以 MintPy 版本文档与本地试验为准。
