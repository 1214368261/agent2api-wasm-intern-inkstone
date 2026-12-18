# 书生·端砚（Intern InkStone）Agent2API 插件

接入书生·端砚（Intern InkStone）的单一 Agent2API WASM Provider 插件。同一个 Provider
`intern-inkstone-api` 通过插件设置 `channel` 在两套通道间切换：

| 通道 | 设置值 | 凭据 | 说明 |
| --- | --- | --- | --- |
| 客户端协议通道（默认） | `client` | `uaa-token` + `ssoUid` | 直连桌面客户端接口 `/api/orbit/v1/local-agent/*`，单价约为 API Key 通道的 1/25，支持深度思考、工具调用、图片输入、会话复用与断流容错 |
| API Key 通道 | `api_key` | `sk-` API Key（可选 Cookie） | OpenAI 兼容 `/v1/chat/completions`，长期凭据，支持图片预检、每月免费墨点签到与 `intern-decision-4b`（SystemOne） |
| 自动模式 | `auto` | 两者皆可 | 优先客户端协议通道；登录态缺失或过期时自动降级到 API Key 通道（按 API Key 单价计费），模型清单会显示当前实际通道 |

- 插件包 ID：`agent2api-wasm-intern-inkstone`
- Provider ID：`intern-inkstone-api`（与 0.4.4 客户端通道一致，升级不重建账号）
- 当前版本：`0.0.3`
- 运行目标：`wasm32-unknown-unknown`，零 WASI 导入
- 许可证：`AGPL-3.0-only`
- `wasm.json` 的 `verified` 为 `true`（已在宿主中验证）

> 0.5.0 是把原 `inkstone`（API Key 通道，0.1.0）与 `inkstone-client`（客户端协议通道，
> 0.4.4）整合后的统一插件；0.0.1 为整合后的首个公开发布版本，0.0.2 起 `verified` 置为 `true`
> （已在宿主中完成验证）。

---

## 1. 两通道对比

| 项目 | API Key 通道（`api_key`） | 客户端协议通道（`client`，默认） |
| --- | --- | --- |
| 上游基址 | `https://discovery-api.intern-ai.org.cn/v1` | `https://discovery.intern-ai.org.cn/api/orbit/v1/*` |
| 凭据 | `sk-` API Key（长期），可选控制台 Cookie | `uaa-token`（JWT，约 14 天）+ `ssoUid` |
| 相对单价（DeepSeek-V4.1-Flash-1017） | 输入 1000 / 缓存 20 / 输出 4000（墨点 / 1M tokens） | 输入 ≈ 40 / 缓存 ≈ 0.87 / 输出 ≈ 162，约 1/25 |
| 深度思考 | 平台忽略 `reasoning` / `thinking` 参数 | 支持 `thinking` 档位（按模型映射） |
| 工具调用 | 透传 OpenAI `tools` | 转 Anthropic 风格并清洗 schema |
| 图片输入 | 预检：≤100 张、单张 ≤10 MB、总计 ≤40 MB、PNG/JPEG/WebP/GIF/BMP | 仅保留最近 4 张，PNG / JPEG |
| 会话复用 | 无状态 | 按 `session` 或首条消息指纹映射 `chat_id`（6 小时 TTL） |
| `intern-decision-4b` | 支持（`/v1/systemone`） | 支持（需账号上有 API Key） |
| 额度 / 签到 | 额度需 Cookie；每月免费墨点签到 | 额度需 `uaa-token`；签到同样可用 |
| 错误重试策略 | 401/402/403 停止；429/5xx 交宿主默认 | 交宿主默认策略 |

---

## 2. 登录方式

`login.methods` 提供 3 种方式（按 `methodIndex` 区分）：

1. **手机号验证码登录**：OpenXLab SSO + 阿里云人机验证；发送验证码前检查手机号是否已注册。
2. **粘贴凭据**：自动识别 `uaa-token`（`eyJ...`）、API Key（`sk-...`）、控制台 Cookie、账号 JSON；同一段文本中同时包含 API Key 与 Cookie（如 `sk-...; uaa-token=...` 或 JSON）时会一并保存。
3. **官方登录页 OAuth**：可选择内置窗口或系统浏览器；内置窗口会自动捕获回调，系统浏览器则把带 `?code=` 的完整地址粘贴回授权链接框，换取 `uaa-token`。

以 `uaa-token` 登录（方式 1 / 2 / 3）只保存登录态，不会创建 API Key；当首次真正使用 API Key 通道
（刷新/读取模型目录或发起对话）或调用 `intern-decision-4b` 时，插件才会用当前 `uaa-token` 按需
创建一把 API Key 并写回账号，已有 API Key 直接复用，并用账号锁串行化并发创建，避免重复登录在
控制台堆积孤儿 Key。仅粘贴 API Key 的账号也可以直接使用 API Key 通道。

---

## 3. 功能

- **设置切换通道**：声明 `settings.schema.v1`，在 Agent2API 插件设置里选择
  「客户端协议通道」「自动」或「API Key 通道」；模型缓存按实际生效通道隔离。宿主保存设置时不会回调插件，
  但下次读取/刷新模型目录时插件会检测通道变化并自动拉取当前通道实时清单（`models.list` 缓存缺失、通道不匹配或超过 10 分钟时自动拉取）。
- **自动模式**：`channel=auto` 时按账号登录态自动选择通道，客户端登录态不可用时在对话和模型目录中自动降级到 API Key 通道，并在模型清单 `message` 中给出降级提示。
- **额度接口认证回退**：额度与账号校验接口先发 `Authorization: Bearer`，若返回未授权（401 / A0211 / -10002）再以 `Cookie: uaa-token=...` 重试一次。
- **邀请码 / 邀请链接**：插件设置 `invite` 可填完整邀请链接，或只填邀请码 / 用户 ID；
  短信登录发现手机号未注册时，提示中的注册地址会使用该邀请链接。
- **模型目录**：客户端通道 6 个内置模型 + `intern-decision-4b`；API Key 通道 9 个内置模型 +
  `intern-decision-4b`（与官方 TokenPlan 当前清单一致）。均支持在线刷新与 10 分钟缓存；
  API Key 通道若账号只有 `uaa-token` 而没有 API Key，读取目录或对话时会按需自动补建 Key 并写回账号。
- **对话**：流式输出、深度思考（`reasoning_content`）、工具调用、图片输入、会话复用、
  客户端通道断流容错（已收到有效输出但缺 `message_end` 时按正常结束收尾）；API Key 通道会把
  上游 DeepSeek 风格的 `prompt_cache_hit_tokens` / `cache_read_tokens` 归一化为
  `prompt_tokens_details.cached_tokens`，供宿主日志显示缓存命中。
- **SystemOne 决策模型**：`intern-decision-4b` 映射到 `/v1/systemone`，支持 `choice` / `noul`。
- **额度与签到**：墨点额度（5 小时 / 7 天窗口 + 月度免费包）；每月免费墨点幂等领取。
- **错误处理**：API Key 通道 401/402/403 停止重试，429/5xx 交给宿主默认重试；错误文本中的
  凭据会被脱敏。API Key 创建达到每账号 10 把上限时返回 `inkstone_key_limit` 并提示到控制台清理，不会按名称前缀自动删除 Key。

---

## 4. 目录

```
agent2api-wasm-intern-inkstone/
├── Cargo.toml / Cargo.lock      # crate agent2api-wasm-intern-inkstone（cdylib，离线构建）
├── LICENSE                      # AGPL-3.0-only
├── pack.json                    # 插件包清单（单 Provider）
├── wasm.json                    # 能力与允许的上游域名
├── assets/logo.png              # 图标
├── vendor/agent2api-wasm-sdk/   # vendored SDK（AGPL-3.0-only）
├── licenses/                    # SDK 许可证
├── docs/
│   ├── protocol.md              # 端砚上游协议记录
│   ├── build-and-deploy.md      # 本机构建、打包、安装与验证清单
│   └── changelog.md             # 版本变更记录
├── HANDOFF.md                   # 维护交接说明
└── src/
    ├── lib.rs                   # 入口：metadata / handle / admin
    ├── settings.rs              # 设置项 channel（client / api_key）
    ├── account.rs               # 统一账号凭据（uaa-token + API Key + Cookie）与身份
    ├── login.rs                 # 短信 / 粘贴 / OAuth 登录
    ├── chat.rs                  # 客户端协议通道对话（OpenAI → 客户端 SSE）
    ├── api_chat.rs              # API Key 通道对话（OpenAI 兼容转发）
    ├── decision.rs              # intern-decision-4b → SystemOne
    ├── preflight.rs             # API Key 通道图片预检与请求修正
    ├── stream.rs                # API Key 通道 SSE 中转
    ├── models.rs                # 双通道模型目录
    ├── usage.rs                 # 墨点额度
    ├── checkin.rs               # 每月免费墨点签到
    ├── keys.rs                  # 控制台 API Key 创建与探活
    ├── client.rs                # 控制台 / 网关 HTTP 封装
    ├── endpoints.rs             # 上游地址与常量
    ├── errors.rs                # 错误识别、分类、脱敏
    ├── api.rs                   # 客户端协议 / SSO 接口
    └── util.rs                  # 时间、摘要、随机串、文本工具
```

---

## 5. 构建与打包

本机工具链与完整命令见 [`docs/build-and-deploy.md`](docs/build-and-deploy.md)。要点：

- 本机使用 `stable-x86_64-pc-windows-msvc` 工具链与 `wasm32-unknown-unknown` target；
- 建议将 `CARGO_TARGET_DIR` 指向纯 ASCII 路径（避免非 ASCII 路径下的链接器问题）；
- ZIP 根目录直接放 `pack.json`、`wasm.json`、`intern_inkstone.wasm`、`assets/`、`licenses/`；
- 约束：ZIP ≤ 24 MiB、wasm ≤ 16 MiB、单 Provider、零 WASI。

---

## 6. 验证状态

| 能力 | 状态 |
| --- | --- |
| 客户端协议通道（0.4.4 基线） | 已实测：登录、对话、工具、图片、模型、额度、断流容错 |
| API Key 通道（0.1.0 基线） | 已实测：Key 登录、对话、图片预检、签到、SystemOne、额度 |
| 0.0.1 整合（统一账号 / 设置切换 / 邀请码配置 / 精简登录方式 / OAuth 内置窗口 / API Key 按需创建与账号锁 / 模型清单修正 / 缓存用量归一化 / 客户端模型目录自动拉取） | 编译通过（0 warning）、单元测试（`util`、`settings`、`stream`）通过、wasm 零 WASI 自检通过；已在宿主中验证，`verified: true` |

---

## 7. 许可证

`AGPL-3.0-only`。插件由两个原插件整合而来：API Key 通道原为 MIT，客户端协议通道与
vendored `agent2api-wasm-sdk` 为 AGPL-3.0-only；整合后整体按 AGPL-3.0-only 发布，
详见 [`licenses/agent2api-wasm-sdk-AGPL-3.0.txt`](licenses/agent2api-wasm-sdk-AGPL-3.0.txt)。
