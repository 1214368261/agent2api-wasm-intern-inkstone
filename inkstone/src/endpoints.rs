//! 端砚上游地址与固定常量。
//!
//! `CONSOLE` 是网页控制台：模型公开目录、墨点余额、Key 管理都在这台主机。
//! `API` 是 Token Plan 的 OpenAI 兼容网关（已带 `/v1`）。
//! 两个 origin 都必须在 `wasm.json.origins` 中显式声明。

pub const PROVIDER: &str = "intern-inkstone";
pub const LABEL: &str = "书生·端砚";

pub const CONSOLE: &str = "https://discovery.intern-ai.org.cn";
pub const API: &str = "https://discovery-api.intern-ai.org.cn/v1";

/// 端砚使用的 OpenXLab SSO。网页端登录必须顶层跳转到该地址，
/// 不能在 iframe 内加载（SSO 会下发 `frame-ancestors` 限制）。
pub const SSO: &str = "https://sso.openxlab.org.cn";
/// SSO 登录页；`redirect` 必须是百分号编码后的回跳地址，登录成功后
/// SSO 会带 `?code=` 回到该地址。
///
/// 回跳目标刻意选端砚主域下的一段 **API 响应**（`/api/...`，返回 JSON）：
/// - 控制台 SPA 会把 `/robots.txt` 这类未知路径重写到 `/chat`，把 `code` 冲掉；
/// - `/api/` 由服务端直接返回纯 JSON，不执行脚本、不跳转，地址栏稳定保留 `?code=`，
///   用户可原样复制。插件再用 `AUTH_EXCHANGE` 自己换 `uaa-token`。
/// `clientId` 来自 discovery-home 的 SiteLinkConfig（生产环境固定值）。
pub const LOGIN_URL: &str = "https://sso.openxlab.org.cn/authentication?redirect=https%3A%2F%2Fdiscovery.intern-ai.org.cn%2Fapi%2Ftokenplan%2Fv1%2Fkeys&clientId=dagw07mkg1bazlxzoy31&source=discovery";

/// 用 SSO 一次性 `code` 换 `uaa-token`。
///
/// 生产环境的 `authApiBase` 是 `https://discovery.intern-ai.org.cn/api/user-center/v1`
/// （见 discovery-home `site-links.js` 的 `resolveApiGateway()`），不是 home 域。
/// 响应 `{code:0,data:{token}}`；错误如 `{code:-40132,msg:"SSO authentication failed"}`。
pub const AUTH_EXCHANGE: &str = "https://discovery.intern-ai.org.cn/api/user-center/v1/users/auth";

pub const PUBLIC_MODELS: &str = "/api/tokenplan/v1/public/models";
pub const BALANCE: &str = "/api/tokenplan/v1/credits/balance";
pub const PACKAGES: &str = "/api/tokenplan/v1/credits/packages";
pub const VALIDATE: &str = "/api/tokenplan/v1/users/validate";
pub const FREE_GRANT: &str = "/api/tokenplan/v1/users/free-grant";
pub const KEYS: &str = "/api/tokenplan/v1/keys";

pub const MODELS: &str = "/models";
pub const CHAT: &str = "/chat/completions";
pub const SYSTEMONE: &str = "/systemone";

/// 端砚决策模型 id；它不出现在普通聊天清单中，由插件单独暴露为普通模型。
pub const DECISION_MODEL: &str = "intern-decision-4b";

/// 与网页控制台一致的 User-Agent，降低被风控误判的概率。
pub const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Safari/537.36";