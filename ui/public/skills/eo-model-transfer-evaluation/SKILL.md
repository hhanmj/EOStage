---
name: eo-model-transfer-evaluation
description: 为遥感分类或回归选择空间与时间独立的验证设计，用同一留出集判断模型是否适用目标地区。
license: Apache-2.0
---

## 核心输入与证据速查

| 输入 | 使用方式 |
|---|---|
| 任务或模型上下文 | 先明确预测对象和部署问题：同区插值、跨区迁移或未来预测。记录样本单位、标注日期、预测时可用的特征截止日期、空间分辨率及错误代价。 |

## 科学与工程红线

- 按部署任务留出。跨区按地区、地块或空间块分组；预测未来时训练期早于评估期。重叠切片、同地块多时相与重复样本放在同组。必要时根据影像窗口、特征邻域和空间自相关设置缓冲。归一化、缺测填补、特征选择、过采样、校准与调参都在训练侧拟合。
- 比较一个简单基线与候选模型，保持折、样本和指标一致。分类报告混淆矩阵、逐类召回、宏 F1 和样本数；稀有正类说明漏检与误报代价。回归报告原单位 MAE、RMSE 和分区偏差。概率用于决策时，以独立数据核查校准与阈值，最终测试集只评一次。
- 输出“部署范围—切分单位—数据泄漏检查—基线与候选—误差集中处—适用结论”。缺分组字段时说明可证明的范围；没有目标区独立标签时给出验证设计，跨区精度保留为未知。

**场景演练**　A 市模型在随机像元划分中精度很高，拟推广 B 市。先查同一地块是否跨折，再比较空间留出表现；B 市无标签时报告仅有 A 市证据，列出 B 市目标地类的独立标注需求。

## 配方路由

| 要解决的问题 | 配方 |
|---|---|
| 检查训练与测试是否共享独立采样单元 | [audit-group-overlap.md](references/audit-group-overlap.md) |

## Known Limitations

- Spatial block cross-validation reduces autocorrelation leakage, but choosing block sizes smaller than the spatial autocorrelation range of the target variable can still overestimate transfer accuracy.
- Temporal holdouts do not isolate spatial domain shift, and spatial holdouts do not capture inter-annual climate or sensor-calibration drift.
- Transfer metrics cannot guarantee reliability under unseen land-cover classes or covariate combinations outside the training support (extrapolation).

## Boundaries

- **Auth prerequisites**: No credentials are required; the evaluation design uses labels and predictions the user already holds.
- **Out of scope**: Do not use for in-sample accuracy claims, for hyperparameter search, or for interpolating station measurements into surfaces.
