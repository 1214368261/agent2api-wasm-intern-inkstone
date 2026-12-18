//! 登录流程：系统浏览器 SSO + 回调地址换码 + 手工粘贴。
//!
//! 端砚的登录态是网页 Cookie（`uaa-token`），由 OpenXLab SSO 下发；宿主只会
//! 为官方内置 provider 读取内嵌窗口 Cookie，第三方插件拿不到，因此：
//! - 主路径：系统浏览器打开 SSO，回跳地址保留 `code`，用户粘贴完整地址，
//!   插件调用 `/api/user-center/v1/users/auth` 换 token，再交给 `account::normalize`
//!   校验身份并创建 API Key。
//! - 兜底：直接粘贴 Cookie 或 API Key。

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};

use crate::{account, endpoints};

/// 登录方式列表。methodIndex 2 为内嵌窗口，0/1 为手工表单。
pub fn methods(locale: &str) -> Value {
    let instructions = if locale.starts_with("zh") {
        "登录成功后浏览器会停在一段 JSON 文本页，地址栏里带着 ?code=；把整条地址复制粘贴回面板的授权链接框，插件会自动换取登录态并创建 API Key。也可改用手工粘贴 Cookie 或 API Key。"
    } else {
        "After signing in, the browser lands on a JSON page whose address bar carries ?code=; paste that full URL back into the authorization-link field and the plugin exchanges it for a session and creates an API key. You can also paste a cookie or API key."
    };
    json!({
        "loginUrl": endpoints::LOGIN_URL,
        "methods": [
            {
                "methodIndex": 0,
                "type": "api",
                "label": "粘贴控制台 Cookie（自动创建 API Key）",
                "instructions": "从端砚控制台复制 Cookie（需包含 uaa-token），插件会用官方 Key 接口自动创建并验证 API Key。",
                "prompts": [
                    {
                        "key": "cookie",
                        "type": "text",
                        "label": "控制台 Cookie",
                        "secret": true,
                        "placeholder": "uaa-token=..."
                    },
                    {
                        "key": "name",
                        "type": "text",
                        "label": "API Key 名称（可选）",
                        "optional": true
                    }
                ]
            },
            {
                "methodIndex": 1,
                "type": "api",
                "label": "粘贴 API Key（可选附带 Cookie）",
                "instructions": "已有端砚 API Key 时直接粘贴；附加 Cookie 后可查询额度与签到。",
                "prompts": [
                    {
                        "key": "apiKey",
                        "type": "text",
                        "label": "端砚 API Key",
                        "secret": true,
                        "placeholder": "sk-..."
                    },
                    {
                        "key": "cookie",
                        "type": "text",
                        "label": "控制台 Cookie（可选）",
                        "secret": true,
                        "optional": true
                    }
                ]
            },
            {
                "methodIndex": 2,
                "type": "oauth",
                "label": "使用官方登录页",
                "instructions": instructions,
                "localOnly": false,
                "manualCallback": true,
                "callbackInput": "url",
                "browserMode": "external",
                "embeddedOnly": false,
                "desktopOnly": false,
                "validatesCallback": true
            }
        ]
    })
}

/// 启动系统浏览器登录。
pub fn start(params: &Value) -> Result<Value> {
    let payload = params.get("payload").cloned().unwrap_or(Value::Null);
    let index = payload
        .get("methodIndex")
        .or_else(|| params.get("methodIndex"))
        .cloned()
        .unwrap_or(Value::Null);
    if index.as_u64() != Some(2) {
        return Err(Error::http(400, "该登录方式请使用手工粘贴 Cookie 或 API Key"));
    }
    if payload
        .get("inputs")
        .is_some_and(|inputs| inputs.as_object().is_some_and(|object| !object.is_empty()))
    {
        return Err(Error::http(400, "官方登录页不接受手工输入"));
    }

    let mut started = sdk::cookie_login::start(
        endpoints::PROVIDER,
        endpoints::CONSOLE,
        &[
            endpoints::SSO.trim_start_matches("https://"),
            "discovery.intern-ai.org.cn",
            "discovery-api.intern-ai.org.cn",
        ],
    )?;
    // 宿主只会为官方内置 provider 读窗口 Cookie，第三方插件拿不到 Cookie，
    // 因此改为：系统浏览器打开 SSO，回跳地址保留 `code`，由用户粘贴地址，
    // 插件用 code 直接换 `uaa-token`。
    started["url"] = json!(endpoints::LOGIN_URL);
    started["external_browser"] = json!(true);
    started["instructions"] = json!(
        "登录成功后浏览器会停在一段 JSON 文本页，地址栏里带着 ?code=；把整条地址粘贴到面板的授权链接框后提交，插件会换取登录态并自动创建 API Key。"
    );
    started["login_ui"] = json!({
        "browserMode": "external",
        "manualCallback": true,
        "callbackInput": "url",
        "captureCallback": false
    });
    Ok(started)
}

/// 判断输入像不像 Cookie 头（而不是一次性授权码）。
fn looks_like_cookie(text: &str) -> bool {
    text.contains("uaa-token=") || text.contains("; ") || text.matches('=').count() > 1
}

/// 从可能夹带 URL 的输入里取出 `code` 参数。
fn code_from(text: &str) -> Option<String> {
    let query = text.split_once("code=")?.1;
    let value = query
        .split(['&', '#', ' '])
        .next()
        .unwrap_or("")
        .trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// 用 SSO 授权码换取 `uaa-token`。
fn exchange(code: &str) -> Result<String> {
    let response = sdk::http::open_timeout(
        "POST",
        endpoints::AUTH_EXCHANGE,
        json!({
            "Accept": "application/json",
            "Content-Type": "application/json",
            "User-Agent": endpoints::UA,
            "Origin": endpoints::CONSOLE,
            "Referer": format!("{}/", endpoints::CONSOLE)
        }),
        Some(&json!({ "code": code })),
        20_000,
    )?;
    let status = response.status;
    let value = crate::client::response_json(response);
    if !(200..300).contains(&status) {
        return Err(Error::http(
            400,
            format!(
                "登录码换取失败（HTTP {status}）：{}",
                crate::util::text(&value, &["message", "msg"])
            ),
        ));
    }
    if value
        .get("code")
        .and_then(Value::as_i64)
        .is_some_and(|code| code != 0)
    {
        return Err(Error::http(
            400,
            format!(
                "登录码换取失败：{}",
                crate::util::text(&value, &["message", "msg"])
            ),
        ));
    }
    let data = value.get("data").unwrap_or(&value);
    let token = ["token", "access_token", "accessToken"]
        .iter()
        .find_map(|key| data.get(*key).and_then(Value::as_str))
        .or_else(|| {
            ["token", "access_token", "accessToken"]
                .iter()
                .find_map(|key| value.get(*key).and_then(Value::as_str))
        })
        .unwrap_or("")
        .trim();
    if token.is_empty() {
        return Err(Error::http(400, "登录码换取失败：响应里没有 token，请重新登录"));
    }
    Ok(token.to_string())
}

/// 接收登录回调：完整地址 → 换取 token；或直接粘贴的 Cookie。
pub fn callback(params: &Value) -> Result<Value> {
    let flow = params
        .get("flow")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let code = params
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let url = params
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let cookie = if looks_like_cookie(&code) && code_from(&url).is_none() {
        // 用户直接粘贴了 Cookie 头。
        code
    } else {
        let authorized = code_from(&url)
            .or_else(|| code_from(&code))
            .unwrap_or_else(|| code.clone());
        if authorized.is_empty() {
            return Err(Error::http(400, "登录回调缺少 code 或 Cookie"));
        }
        format!("uaa-token={}", exchange(&authorized)?)
    };

    sdk::cookie_login::callback(
        endpoints::PROVIDER,
        &json!({ "flow": flow, "code": cookie }),
        account::normalize,
    )
}

/// 轮询内嵌窗口状态。
pub fn poll(params: &Value) -> Result<Value> {
    let flow = params
        .get("flow")
        .or_else(|| params.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !flow.starts_with("cookie_login_") || flow.len() > 128 {
        return Ok(json!({ "state": "failed", "message": "端砚登录会话无效，请重新发起" }));
    }
    let pending = sdk::session_get(flow)?;
    if pending["provider"] == json!(endpoints::PROVIDER) && pending["state"] == json!("waiting") {
        Ok(json!({ "state": "pending" }))
    } else {
        Ok(json!({ "state": "failed", "message": "端砚登录窗口已关闭或超时，请重新发起" }))
    }
}

/// 取消内嵌窗口登录。
pub fn cancel(params: &Value) -> Result<Value> {
    sdk::cookie_login::cancel(params)
}