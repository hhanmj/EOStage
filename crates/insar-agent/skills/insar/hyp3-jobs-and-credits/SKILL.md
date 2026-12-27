---
name: hyp3-jobs-and-credits
description: "规划与诊断 ASF HyP3 按需 InSAR 作业的提交、排队与积分/配额消耗，解释作业失败与积分不足并给出受控重试边界。"
license: GPL-3.0-or-later
metadata:
  author: EOStage
  title:
    zh-CN: "HyP3 作业与积分诊断"
    en: "HyP3 Jobs & Credits Diagnostics"
    ja: "HyP3 ジョブとクレジットの診断"
---

# HyP3 作业与积分诊断 (`hyp3-jobs-and-credits`)

## 适用场景
- 通过 HyP3 API 提交 Sentinel-1 InSAR、Burst InSAR、autoRIFT 或 offset 作业前后的成本与参数评估。
- 作业长时间 `PENDING`/`RUNNING`、失败或积分/配额不足。
- 需区分「作业被拒」「积分不足」「排队超时」。

## 输入与单位
- 场景对：成对 granule（同轨、同极化），起止 UTC 时间。
- 产品类型与分辨率：决定单作业积分消耗（积分，无量纲计数）。
- 账户余额与并发上限：积分余额（积分）、并发作业数（个）。

## 诊断步骤
1. 核对受支持的场景对、产品类型与处理选项。
2. 按产品类型估算单作业积分，批量前核对余额与并发。
3. 提交后记录 `job_id`，用状态端点轮询，区分排队与执行失败。
4. 读取作业日志与错误字段，定位输入、服务端或配额原因。
5. 仅对瞬时错误重试；参数或积分问题先修正再提交。

## 常见错误（示例错误码为说明性占位；真实 Hyp3Error::code 见括号）
- `HYP3_INSUFFICIENT_CREDITS`：积分不足，充值或缩减规模。
- `HYP3_UNAUTHORIZED`、`HYP3_INVALID_INPUT`：真实 Hyp3Error 码，分别指认证失效、参数无效。
- 排队超时、提交被拒（如 `HYP3_QUEUE_TIMEOUT`/`HYP3_SUBMIT_REJECTED`，均为说明性占位）：降并发或修正输入。
- 盲重试失败作业：可能重复扣费并掩盖根因。

## 停止条件
- 积分不足且用户不补充：停止提交，报告所需积分。
- 认证失效（`HYP3_UNAUTHORIZED`）：停止，转 earthdata-readiness 处理凭证。

## 交付物
- 作业计划：场景对、产品类型、预估积分、并发数。
- 状态报告：`job_id`、状态、失败原因（若有）。

## 验证协议
- 以服务端状态端点为准，逐作业核对 `SUCCEEDED/FAILED`。
- 积分消耗以账户余额变化核对，不只凭估算下结论。

## 权威来源
- HyP3 文档：https://hyp3-docs.asf.alaska.edu/
- HyP3 产品说明：https://hyp3-docs.asf.alaska.edu/products/
- HyP3 API：https://hyp3-api.asf.alaska.edu/

## 明确局限
- 积分单价、并发与配额由 ASF 动态调整，不硬编码数值。
- 不代为提交或支付作业，真实提交需用户确认与有效凭证。
- 队列与积分状态以服务端实时返回为准。
