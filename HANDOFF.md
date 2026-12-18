# 接手须知（给改 bug 的人）

这份是 Agent2API 提供商插件 `agent2api-wasm-intern-inkstone`（v0.0.3）的完整源码。
**难点不在写代码，而在上游协议有很多隐式约束**——`docs/protocol.md` 把踩过的每条报错和原因
都记下来了，动手前请先看它。

---

## 1. 这是什么

把「书生·端砚」（Intern InkStone）接入 Agent2API 网关，让 OpenAI / Anthropic 客户端能用它的模型。

v0.5.0 把原先两个独立插件整合为**单一 Provider** `intern-inkstone-api`，通过插件设置
`channel` 选择通道：

| 设置值 | 通道 | 凭据 | 上游 |
| --- | --- | --- | --- |
| `client`（默认） | 客户端协议 | `uaa-token` + `ssoUid` | `/api/orbit/v1/local-agent/*` |
| `api_key` | API Key | `sk-` API Key（可选 Cookie） | `/v1/chat/completions` |

两通道的对比与单价见 `README.md`。

---

## 2. 怎么跑起来

```bash
cd /e/project/agent2api-plugin
CARGO_TARGET_DIR=D:/a2a_build/intern-inkstone-target \
  cargo build --release --target wasm32-unknown-unknown
```

产物：`D:/a2a_build/intern-inkstone-target/wasm32-unknown-unknown/release/agent2api_wasm_intern_inkstone.wasm`

### 两个必踩的坑

**① 需要可用的 host 工具链**。本机使用 `stable-x86_64-pc-windows-msvc` 可正常编译；若某台机器没有 VS C++ Build Tools，MSVC host 链接 proc-macro 会失败，改用 GNU host 工具链：

```bash
RUSTUP_DIST_SERVER=https://rsproxy.cn RUSTUP_UPDATE_ROOT=https://rsproxy.cn/rustup \
  rustup toolchain install stable-x86_64-pc-windows-gnu --profile minimal
RUSTUP_DIST_SERVER=https://rsproxy.cn \
  rustup target add wasm32-unknown-unknown --toolchain stable-x86_64-pc-windows-gnu
```

**② 工程路径不能含非 ASCII 字符**（中文目录名）。GNU `ld` 会把 build script 的输出路径写坏。
用纯 ASCII 的 `CARGO_TARGET_DIR`（如 `D:/a2a_build/intern-inkstone-target`）规避。

### 打包成可安装的 zip

ZIP **根目录**放这些（不要多套一层文件夹）：

```
pack.json
wasm.json
intern_inkstone.wasm          ← 由 agent2api_wasm_intern_inkstone.wasm 重命名
assets/logo.png
licenses/...
```

命名必须是 `{pack.id}-{pack.version}-wasm32-unknown-unknown.zip`。打包与安装细节见
`docs/build-and-deploy.md`。

---

## 3. 代码结构

```
src/
├─ lib.rs        入口：metadata（含 settings_schema/settings_group）、handle 方法分派、admin.action
├─ settings.rs   读取设置项 channel（client / api_key），提供 schema 与 group
├─ account.rs    统一账号：凭据解析、身份、JWT 到期、按需创建 API Key（账号锁）、公开视图同步
├─ login.rs      短信 / 统一粘贴凭据 / OAuth 登录
├─ chat.rs       客户端协议通道对话（OpenAI → /api/orbit/v1/local-agent/messages SSE）
├─ api_chat.rs   API Key 通道对话（OpenAI 兼容转发，含 preflight 与 output_cap）
├─ decision.rs   intern-decision-4b → /v1/systemone
├─ preflight.rs  API Key 通道图片预检与字段清理
├─ stream.rs     API Key 通道 SSE 中转与 JSON 响应改写
├─ models.rs     双通道模型目录、缓存（meta.channel）、output_cap
├─ usage.rs      墨点额度（5h / 7d 窗口 + 月度免费包）
├─ checkin.rs    每月免费墨点幂等领取
├─ keys.rs       控制台 API Key 创建（Idempotency-Key、重名重试）与探活
├─ client.rs     控制台 / TokenPlan 网关 HTTP 封装
├─ endpoints.rs  上游地址与常量
├─ errors.rs     错误识别、分类、脱敏、重试头解析
├─ api.rs        客户端协议 / SSO 注册检查 / 随机数与北京时间解析
└─ util.rs       时间、SHA-256、随机串、文本工具
```

### 关键流程

**账号与身份**（`account.rs`）
- secret schema 2：`{uaaToken, ssoUid, phone, wechatName, name, apiKey, cookie, uid, nickname,
  keyId, keyName, source, validatedAt}`（`keyNotice` 仅旧版本账号可能残留，创建成功后会移除）。
- identity：`ssoUid` → `intern-inkstone-api-{ssoUid}`；否则 `sha256(uaa)[..8]` hex；再否则
  `sha256(apiKey)[..8]`。**必须保持这个顺序**，否则已有账号会分裂。
- `normalize()` 允许 `methodIndex` 1–4（0 是短信，宿主走 `login.sms.verify`），也接受
  `file_text`；能从顶层或 `inputs` 里识别 `uaa-token`、`sk-`、Cookie、账号 JSON。
- 登录只保存 `uaa-token` 等凭据，不创建 API Key；只有真正使用 API Key 通道（模型读取/刷新、
  对话）或 `intern-decision-4b` 时，`ensure_api_key()` 才在账号锁内用 `uaa-token` 调 `keys::create()`
  按需创建一把并 CAS 写回账号，已有 `apiKey` 直接复用。
- `token.ensure`：API Key 通道返回 API Key（没有则 401）；客户端通道返回 `uaa-token`。

**登录**（`login.rs`）
- 方式索引：0 短信、1 统一粘贴（`credentialText`）、2 OAuth（`browserMode: choice`，内置窗口/系统浏览器均可）。
- `login.start` 只接受 4；`sdk::cookie_login::start(provider, CONSOLE, hosts)` 需要
  `wasm.json` 声明 `sessions.v1`。回调由宿主带着 `{flow, code}` 调 `login.callback`：Cookie
  直接透传，`code`/`url` 走 `AUTH_EXCHANGE` 换 `uaa-token`，再交给
  `sdk::cookie_login::callback(..., account::normalize)`。
- `login.cancel(params)` 按 flow 前缀 `cookie_login_` 分派给 `sdk::cookie_login::cancel`，
  否则取消短信登录 state。

**设置与模型**（`settings.rs` / `models.rs`）
- `settings::channel()` 每次调用都读 `sdk::settings::get("channel")`，非法值回退 `client`。
- 模型目录缓存（`catalog.get/put`）的 meta 带 `channel`；通道不一致视为缓存失效。
- 客户端通道追加 `intern-decision-4b`；`output_cap("intern-decision-4b") = 4096`。

**对话分派**（`lib.rs`）
- `conversation` 方法：`settings::is_api_key()` → `api_chat::forward(params)`，否则
  `chat::forward(&mut params)`。
- 两通道遇到 `intern-decision-4b` 都转 `decision::forward(&current, body)`（需要 API Key）。
- 客户端通道：`/chat/new` → `/local-turns` → `/local-agent/messages` SSE 转 OpenAI chunk；
  保留 0.4.4 断流容错（已输出过有效内容但缺 `message_end` 时补 `stop` + `[DONE]`）。
- API Key 通道：移除 `reasoning*`/`thinking`、`output_config.effort`，合并 `max_tokens`、
  截断 `output_cap`、强制 `stream:true` + `stream_options.include_usage:true`。

**错误策略**（`lib.rs` / `errors.rs`）
- API Key 通道：`error.policy` 对 401/402/403 停止；`retry.decision` 对 429/5xx 返回默认重试，
  其余停止。
- 客户端通道：`error.policy` 恒 `stop:false`；`retry.decision` 恒默认。
- 错误消息里的 uaa / API Key / Cookie 由 `util::safe_text` 或 `chat::redact` 脱敏。

---

## 4. 不能动的三条底线

1. Provider ID 固定为 `intern-inkstone-api`（改动会让所有已添加账号失效）。
2. 插件包 ID 固定为 `agent2api-wasm-intern-inkstone`。
3. `wasm.json` 的 `origins` 只保留实际需要的三个域名：
   `https://discovery.intern-ai.org.cn`、`https://discovery-api.intern-ai.org.cn`、
   `https://sso.openxlab.org.cn`。

---

## 5. 当前状态

- 0.0.3 新增 `channel=auto` 自动降级、额度接口 Bearer→Cookie 回退、Key 上限安全提示与设置文案优化；`wasm32` release 编译、单元测试与打包记录见 `docs/changelog.md` 0.0.3。
- 0.0.2 基于 0.0.1（整合代码在 0.5.0 基础上恢复官方 `logo.png` 图标、新增设置项 `invite` 邀请码/邀请链接，登录方式精简为 3 种，OAuth 支持内置窗口与系统浏览器，登录不再自动创建 API Key、改为缺 Key 时按需创建并加账号锁，模型兜底清单更新为 9 个、缓存用量字段归一化、客户端通道 models.list 缓存失效时自动拉取），**wasm32 release 编译通过（0 warning）、单元测试（`util`、`settings`、`stream`）通过、
  零 WASI 自检通过并已生成 `dist/` 安装包**；已在宿主中验证，`wasm.json` 的 `verified` 为 `true`。
- 已知待验证项：设置切换后模型目录刷新、按需创建 API Key 的真实链路、OAuth 回调换 token、
  统一账号升级旧账号、API Key 通道签到与 SystemOne。
