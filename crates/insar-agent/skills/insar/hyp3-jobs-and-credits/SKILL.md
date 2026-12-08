---
name: hyp3-jobs-and-credits
description: "规划与诊断 ASF HyP3 按需 InSAR 作业的提交、排队与积分/配额消耗，解释作业失败与积分不足等错误并给出受控重试边界。"
license: GPL-3.0-or-later
metadata:
  author: EOStage
---

# HyP3 作业与积分诊断 (`hyp3-jobs-and-credits`)

## 适用场景
- 通过 HyP3 API 提交 Sentinel-1 InSAR、Burst InSAR、autoRIFT 或 offset 作业前的成本与参数评估。
- 作业长时间 `PENDING`/`RUNNING`、失败或积分/配额不足时的定位。
- 需要区分「作业被拒」「积分不足」「排队超时」三类问题。

## 诊断步骤
1. **核对输入**：确认选择的是受支持的场景对/成对 granule、正确产品类型与处理选项，避免无效组合被拒。
2. **估算积分**：按产品类型与分辨率估算单作业积分消耗，批量提交前核对账户余额与并发上限。
3. **提交与轮询**：提交后记录 `job_id`，通过状态端点轮询；区分排队等待与执行失败。
4. **读取失败原因**：读取作业日志与错误字段，定位是输入不匹配、服务端错误还是配额阻断。
5. **受控重试**：仅对瞬时错误重试；对参数错误或积分不足先修正再提交，避免重复消耗积分。

## 常见错误
- `HYP3_INSUFFICIENT_CREDITS`：账户积分不足，需充值或减少作业规模。
- `HYP3_QUEUE_TIMEOUT`：排队超时，降低并发或错峰提交。
- `HYP3_SUBMIT_REJECTED`：输入不满足要求（几何、极化、成对关系），修正后再提交。
- 反复盲目重试失败作业：可能重复扣费并掩盖真实原因。

## 权威来源
- ASF HyP3 文档：https://docs.asf.alaska.edu/hyp3/
- HyP3 API 参考：https://hyp3-api.asf.alaska.edu/
- HyP3 产品指南：https://hyp3-docs.asf.alaska.edu/guides/

## 明确局限
- 积分单价、并发与配额策略由 ASF 动态调整，本技能不硬编码具体数值。
- 本技能不代为提交或支付作业，真实提交需用户确认与有效凭证。
- 队列与积分状态以服务端实时返回为准，不做离线估算的最终结论。
