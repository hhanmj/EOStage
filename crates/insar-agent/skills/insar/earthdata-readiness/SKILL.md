---
name: earthdata-readiness
description: "诊断 NASA Earthdata Login / ASF 凭证与授权就绪状态：令牌、.netrc、EULA 与 401 授权失败，避免在数据检索或下载前带着无效凭证开工。"
license: GPL-3.0-or-later
metadata:
  author: EOStage
---

# Earthdata 与 ASF 凭证就绪诊断 (`earthdata-readiness`)

## 适用场景
- 访问 ASF Vertex、ASF 下载、HyP3 API 或 NASA Earthdata 数据前，确认凭证有效。
- 现象为 HTTP 401/403、登录被重定向到 `urs.earthdata.nasa.gov`、或下载得到 0 字节文件。
- 需要判断缺失的究竟是账号、令牌、EULA 同意还是应用授权。

## 诊断步骤
1. **确认身份来源**：区分 Earthdata 用户名/密码、`~/.netrc` 机器凭据与 Bearer 令牌三种方式，勿混用。
2. **检查令牌**：调用受保护端点前校验令牌未过期；令牌应通过环境变量或钥匙串注入，绝不写入命令历史或日志。
3. **检查 EULA**：确认账号已同意目标数据集（如 Sentinel-1、ALOS）的授权协议。
4. **检查应用授权**：确认客户端应用已获授权访问 ASF HyP3 等受保护服务。
5. **最小复现**：用只读、无副作用的元数据请求验证凭证，再进入检索或下载。

## 常见错误
- `EARTHDATA_LOGIN_REQUIRED` / `HTTP_401`：凭证缺失或已过期，先刷新令牌。
- `EULA_NOT_ACCEPTED`：账号未同意数据集协议，需登录门户手动接受。
- 将令牌写入脚本、仓库或日志：凭证泄露风险，立即撤销并轮换。
- 用账号密码直接拼接 URL：可能被拒绝且泄露凭据，改用 .netrc/令牌。

## 权威来源
- Earthdata Login 门户：https://urs.earthdata.nasa.gov/
- Earthdata 登录与 .netrc 指南：https://www.earthdata.nasa.gov/learn/use-data/earthdata-login
- ASF 数据访问说明：https://asf.alaska.edu/data/how-to-access-data/

## 明确局限
- 本技能只给出就绪诊断与安全边界，不代为接受 EULA、不存储或回显任何令牌。
- 具体端点的认证头与配额以对应服务（ASF、HyP3）实时文档为准，可能随版本变化。
- 无法替代账号管理员的授权审批或组织级 SSO 配置。
