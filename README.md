# 书生·端砚 Agent2API Provider 插件

把[书生·端砚](https://discovery.intern-ai.org.cn/)接入 [Agent2API](https://github.com/ProvidersPlugin/Agent2Providers) 的 WASM Provider 插件。
仓库里同时保存**两条通道**的实现，各自独立出包、各自一个 Provider ID。

| 目录 | 通道 | 插件包 ID | 提供商 ID | 版本 | 许可 |
| --- | --- | --- | --- | --- | --- |
| [`inkstone/`](inkstone/) | TokenPlan **API Key**（`/v1/chat/completions`） | `agent2api-wasm-intern-inkstone` | `intern-inkstone` | 0.1.0 | MIT |
| [`inkstone-client/`](inkstone-client/) | 桌面**客户端协议**（`/api/orbit/v1/local-agent/*`） | `agent2api-wasm-intern-inkstone` | `intern-inkstone-api` | 0.4.4 | AGPL-3.0-only |

> 两条通道共用同一个插件包 ID，**装其中一个会覆盖另一个**；Provider ID 不同，切换时账号需要重新添加。

## 两条通道怎么选

| 项目 | API Key 通道 | 客户端协议通道 |
| --- | --- | --- |
| 凭据 | `sk-` 开头的 TokenPlan API Key（另需 Cookie 才能看额度/签到） | 只要网页登录态 `uaa-token` |
| 相对单价 | 1×（官方公开价） | ≈ 1/25 |
| 工具调用 / 图片 / 思考档位 | 平台侧支持，思考强度参数被忽略 | 全支持（图片 ≤ 4 张/请求） |
| 每月免费墨点领取 | ✅ | ❌ |
| SystemOne 决策模型（`intern-decision-4b`） | ✅ | ❌ |
| 图片体积预检（10MB/张、40MB/次） | ✅ | 仅裁剪到最近 4 张 |
| 登录方式 | 粘贴 API Key / Cookie 自动建 Key / SSO 浏览器回调 | 手机号验证码 / 粘贴 `uaa-token` |

单价实测（`DeepSeek-V4.1-Flash-1017`，2026-12-18，单位：墨点 / 1M tokens）：

| 通道 | 未命中输入 | 命中缓存 | 输出 |
| --- | --- | --- | --- |
| 客户端 `-3rd` | ≈ 40 | ≈ 0.87 | ≈ 162 |
| API Key | 1000 | 20 | 4000 |

详见 [`inkstone-client/README.md`](inkstone-client/README.md) 与 [`inkstone-client/docs/protocol.md`](inkstone-client/docs/protocol.md)。

## 目录结构

```
inkstone/                  API Key 通道插件（自研，MIT）
  src/                     16 个模块：chat / models / usage / checkin / decision /
                           preflight / keys / credentials / login / stream / errors ...
  pack.json  wasm.json     Agent2API 插件清单
  assets/logo.png          插件图标

inkstone-client/           客户端协议通道插件（基于上游 0.4.4 源码，AGPL-3.0-only）
  src/                     8 个模块：chat(1041行) / account / api / login / models / usage / errors
  vendor/                  vendored agent2api-wasm-sdk（离线可构建）
  docs/                    protocol.md（上游协议实测）/ build-and-deploy.md / changelog.md
  HANDOFF.md               交接说明与已知问题
```

## 构建

两个目录都是独立 Cargo 工程，产物为 `wasm32-unknown-unknown`、零 WASI 导入。

```bash
# API Key 通道
cd inkstone
cargo build --release --target wasm32-unknown-unknown
# → target/wasm32-unknown-unknown/release/agent2api_wasm_intern_inkstone.wasm

# 客户端协议通道（vendored SDK，无需联网拉依赖）
cd ../inkstone-client
cargo build --release --target wasm32-unknown-unknown
# → target/wasm32-unknown-unknown/release/agent2api_wasm_intern_inkstone.wasm
```

工具链要求与打包步骤见 [`inkstone-client/docs/build-and-deploy.md`](inkstone-client/docs/build-and-deploy.md)。Windows 下工程路径含中文时需设 `CARGO_TARGET_DIR` 指向纯 ASCII 路径，否则 GNU ld 会写坏路径。

## 打包

ZIP 根目录必须直接放 `pack.json`、`wasm.json`、入口 `.wasm`（图标放 `assets/`），**不要套一层目录**。压缩包 ≤ 24 MiB、`.wasm` ≤ 16 MiB、单 provider 单 entry。

```bash
python - <<'PY'
import zipfile, os
root, entry, out = "inkstone", "intern-inkstone.wasm", "intern-inkstone-0.1.0.zip"
files = ["pack.json", "wasm.json", entry, "assets/logo.png"]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for f in files:
        z.write(os.path.join(root, f), f)
PY
```

## 安装

Agent2API → **插件 → 更多操作 → 从文件安装**，选择打好的 ZIP。装完在「提供商」里添加账号。

## 状态与限制

- 两个包的 `wasm.json` 中 `verified` 均为 `false`：真实环境验证尚未全程复跑。
- API Key 通道 0.1.0 已在本机 headless 宿主 + 真实上游跑通：模型目录、流式聊天、额度、签到、SystemOne、登录回调换码建 Key。
- 客户端协议通道 0.4.4 已跑通：模型目录、流式聊天、工具调用、额度、短信登录预检。
- 第三方 WASM 插件无法自动捕获登录 Cookie，端砚登录必须手动回调一次（详见 [`inkstone-client/README.md`](inkstone-client/README.md)）。
- API Key 通道的 `uaa-token`（Cookie）约 14 天过期且无自动续期，到期需重新粘贴。

## 待办

- 设置项切换「客户端通道 / API Key 通道」（宿主的 `settings.schema.v1` 机制，宿主不会因设置变更自动刷新模型目录，需插件自行失效缓存）。
- 两个插件整合为单一 Provider（宿主限制一个 WASM 包只能声明一个 Provider ID）。
- 把 API Key 通道独有的每月签到、SystemOne 决策模型、图片体积预检移植到客户端协议通道。

## 许可

`inkstone/` 为 MIT；`inkstone-client/` 及其 `vendor/agent2api-wasm-sdk` 为 AGPL-3.0-only，两者许可不兼容，请分别遵守各自目录下的许可声明。
