# 书生·端砚 Agent2API Provider 插件

把[书生·端砚](https://discovery.intern-ai.org.cn/)接入 [Agent2API](https://github.com/ProvidersPlugin/Agent2Providers) 的 WASM Provider 插件。

| 目录 | 说明 | 插件包 ID | 提供商 ID | 版本 | 许可 |
| --- | --- | --- | --- | --- | --- |
| [`inkstone/`](inkstone/) | 统一插件：设置项 `channel` 切换客户端协议通道 / API Key 通道，`invite` 配置未注册时的邀请注册链接 | `agent2api-wasm-intern-inkstone` | `intern-inkstone-api` | 0.0.1 | AGPL-3.0-only |

## 两条通道

| 项目 | 客户端协议通道（默认，`client`） | API Key 通道（`api_key`） |
| --- | --- | --- |
| 上游 | `/api/orbit/v1/local-agent/*` | `/v1/chat/completions` |
| 凭据 | `uaa-token` + `ssoUid`（约 14 天） | `sk-` API Key（长期），可选 Cookie |
| 相对单价 | ≈ 1/25 | 1×（官方公开价） |
| 工具调用 / 图片 / 思考档位 | 全支持（图片最近 4 张） | 工具/图片支持，思考参数被平台忽略 |
| 每月免费墨点领取 | ✅（账号含 uaa-token 或含 uaa-token 的 Cookie 即可） | ✅（同左，按统一账号） |
| `intern-decision-4b`（SystemOne） | ✅（需账号上有 API Key） | ✅ |

- 同一 Provider 下通过插件设置 `channel` 切换通道，模型缓存按通道隔离。
- 以 `uaa-token` 登录只保存登录态；首次使用 API Key 通道或 `intern-decision-4b` 时才按需创建并保存一把 API Key（账号锁防并发重复创建），已有 API Key 直接复用；只有 API Key 的账号也可使用 API Key 通道。
- 登录方式：手机号验证码、粘贴凭据（自动识别 uaa-token / API Key / 控制台 Cookie / 账号 JSON）、官方登录页 OAuth。

## 构建、打包与验证

见 [`inkstone/docs/build-and-deploy.md`](inkstone/docs/build-and-deploy.md)。要点：Windows 使用
`stable-x86_64-pc-windows-msvc` 工具链与 `wasm32-unknown-unknown` target，`CARGO_TARGET_DIR`
指向纯 ASCII 路径；ZIP 根目录放 `pack.json`、`wasm.json`、`intern_inkstone.wasm`、`assets/`、
`licenses/`。

当前 0.0.1 为整合版本：wasm32 release 编译通过（0 warning）、单元测试（`util`、`settings`、`stream`）通过、零 WASI
自检通过，并已生成 `inkstone/dist/` 安装包；**尚未在宿主中安装与端到端实测**，`wasm.json`
的 `verified` 保持 `false`。

## 许可

`AGPL-3.0-only`（整合前的 API Key 通道为 MIT，客户端协议通道与 vendored
`agent2api-wasm-sdk` 为 AGPL-3.0-only）。
