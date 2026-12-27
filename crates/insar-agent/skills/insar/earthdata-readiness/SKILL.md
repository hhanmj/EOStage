---
name: earthdata-readiness
description: "诊断 NASA Earthdata Login / ASF 凭证与授权就绪状态：令牌、.netrc、EULA 与 401/403，避免带无效凭证检索或下载。"
license: GPL-3.0-or-later
metadata:
  author: EOStage
  title:
    zh-CN: "Earthdata 与 ASF 凭证就绪诊断"
    en: "Earthdata & ASF Credential Readiness"
    ja: "Earthdata と ASF 資格情報の準備診断"
---

# Earthdata 与 ASF 凭证就绪诊断 (`earthdata-readiness`)

## 适用场景
- 访问 ASF Vertex、ASF 下载、HyP3 API 或 NASA Earthdata 前确认凭证可用。
- 出现 HTTP 401/403、被重定向到 `urs.earthdata.nasa.gov`、或下载 0 字节文件。
- 需区分缺失的是账号、令牌、EULA 同意还是应用授权。

## 输入与单位
- 身份方式：Earthdata 用户名/密码、`~/.netrc` 机器凭据或 Bearer 令牌（三选一，勿混用）。
- 令牌有效期：绝对过期时间（UTC），请求前校验 `now < exp`。
- 授权范围：目标数据集 EULA 与应用（如 ASF HyP3）授权状态（布尔）。

## 诊断步骤
1. 确认身份来源，区分账号、`.netrc` 与令牌三种方式。
2. 校验令牌未过期，经环境变量或钥匙串注入，不写入日志/仓库。
3. 确认账号已同意目标数据集 EULA。
4. 确认客户端应用已获授权访问受保护服务。
5. 用只读元数据请求做最小复现，再进入检索或下载。

## 常见错误（示例错误码为说明性占位，实际以工具返回为准）
- `HTTP_401` / `AUTH_UNAUTHORIZED`：凭证缺失或过期，先刷新令牌。
- `EULA_NOT_ACCEPTED`：未同意数据集协议，登录门户手动接受。
- 令牌写入脚本/日志：立即撤销并轮换。
- 账号密码直接拼接 URL：易被拒且泄露，改用 .netrc/令牌。

## 停止条件
- 账号未同意 EULA 或应用未授权：停止并说明需用户手动处理，不重试。
- 无可用凭证且用户无法提供：报告缺失项，不伪造访问。

## 交付物
- 就绪结论：账号/令牌/EULA/授权四项状态（就绪/缺失）。
- 安全提示：任何需要轮换或撤销的凭证。

## 验证协议
- 用受保护端点做只读探测，200 视为就绪；401/403 记录具体失败项。
- 结论仅依据观察到的响应，不臆测授权结果。

## 权威来源
- Earthdata Login：https://urs.earthdata.nasa.gov/
- Earthdata 登录指南：https://www.earthdata.nasa.gov/learn（未验证，NASA 站点可能返回 403）
- ASF 文档：https://docs.asf.alaska.edu/

## 明确局限
- 不代为接受 EULA、不存储或回显令牌。
- 认证头与配额以服务实时文档为准，可能随版本变化。
- 不替代账号管理员审批或组织级 SSO 配置。
