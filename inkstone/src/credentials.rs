//! 凭据解析：把宿主给的登录/回调载荷归一化为 API Key + 控制台 Cookie。
//!
//! 支持的来源：
//! - `login_methods` 的 token 流程：`{kind:"token", token:"sk-...", extra:{cookie:"..."}}`
//! - 手工表单：`{payload:{methodIndex, inputs:{cookie|apiKey, name}}}`
//! - 内嵌窗口回调：`{source:{kind:"manual", payload:{cookie:"uaa-token=..."}}}`

use agent2api_wasm_sdk::{Error, Result, Value};

use crate::account;

/// 归一化后的登录输入。
pub struct Input {
    /// 端砚 API Key；可缺省，缺省时用 Cookie 自动创建。
    pub api_key: Option<String>,
    /// 控制台 Cookie（必须包含 `uaa-token`）。
    pub cookie: Option<String>,
    /// 可选的 Key 名称。
    pub name: Option<String>,
}

/// 解析并校验登录载荷。
pub fn parse(params: &Value) -> Result<Input> {
    let mut input = Input {
        api_key: None,
        cookie: None,
        name: None,
    };

    // 1) 账号表单的 token 流程。
    if params.get("kind").and_then(Value::as_str) == Some("token") {
        collect(params, &mut input);
        return validate(input);
    }

    // 2) 内嵌窗口回调：凭据在 source.payload 内。
    if let Some(payload) = params.get("source").and_then(|source| source.get("payload")) {
        collect(payload, &mut input);
    }

    // 3) 宿主提交的表单：凭据在 payload 或 payload.inputs 内。
    collect(params, &mut input);

    validate(input)
}

fn collect(value: &Value, input: &mut Input) {
    match value {
        Value::String(text) => collect_text(text, input),
        Value::Object(object) => {
            for (key, item) in object {
                match key.as_str() {
                    "apiKey" | "api_key" | "key" | "sk" | "token" => {
                        if input.api_key.is_none() {
                            let text = clean(item);
                            if !text.is_empty() && text != "undefined" && text != "null" {
                                input.api_key = Some(text);
                            }
                        }
                    }
                    "cookie" | "cookieHeader" | "uaaToken" | "uaa_token" => {
                        let text = clean(item);
                        if !text.is_empty() {
                            let candidate = if key == "uaaToken" || key == "uaa_token" {
                                format!("uaa-token={text}")
                            } else if !text.contains('=') && !text.contains(';') {
                                // 只粘贴了 uaa-token 的值。
                                format!("uaa-token={text}")
                            } else {
                                text
                            };
                            if input.cookie.is_none() {
                                input.cookie = Some(candidate);
                            }
                        } else if let Some(nested) = item.as_object() {
                            let header = nested
                                .iter()
                                .filter_map(|(name, value)| {
                                    let value = clean(value);
                                    (!value.is_empty()).then(|| format!("{name}={value}"))
                                })
                                .collect::<Vec<_>>()
                                .join("; ");
                            if !header.is_empty() && input.cookie.is_none() {
                                input.cookie = Some(header);
                            }
                        }
                    }
                    "name" | "keyName" => {
                        if input.name.is_none() {
                            let text = clean(item);
                            if !text.is_empty() {
                                input.name = Some(text);
                            }
                        }
                    }
                    "inputs" | "extra" | "payload" | "source" | "credential" | "credentials"
                    | "secret" | "data" => collect(item, input),
                    _ => {}
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                // 支持 cookie 数组 [{name, value}]。
                let name = clean(&item["name"]);
                let value_text = clean(&item["value"]);
                if !name.is_empty() && !value_text.is_empty() {
                    if input.cookie.is_none() {
                        input.cookie = Some(format!("{name}={value_text}"));
                    }
                    break;
                }
                collect(item, input);
            }
        }
        _ => {}
    }
}

fn collect_text(text: &str, input: &mut Input) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if text.starts_with('{') || text.starts_with('[') {
        if let Ok(value) = serde_json::from_str::<Value>(text) {
            collect(&value, input);
            return;
        }
    }
    if text.starts_with("sk-") || (!text.contains('=') && !text.contains(';')) {
        if input.api_key.is_none() {
            input.api_key = Some(text.to_string());
        }
    } else if text.to_ascii_lowercase().contains("uaa-token=") {
        if input.cookie.is_none() {
            input.cookie = Some(text.to_string());
        }
    } else if input.cookie.is_none() {
        input.cookie = Some(text.to_string());
    }
}

fn validate(mut input: Input) -> Result<Input> {
    if let Some(cookie) = &input.cookie {
        if cookie.len() > 48 * 1024 {
            return Err(Error::http(400, "端砚 Cookie 过长"));
        }
        if account::cookie_value(cookie, "uaa-token").is_none() {
            input.cookie = None;
        }
    }
    if input.api_key.as_deref().is_some_and(|key| key.len() > 512) {
        return Err(Error::http(400, "端砚 API Key 过长"));
    }
    if input.api_key.is_none() && input.cookie.is_none() {
        return Err(Error::http(400, "请粘贴端砚 API Key，或提供包含 uaa-token 的控制台 Cookie"));
    }
    Ok(input)
}

fn clean(value: &Value) -> String {
    value.as_str().map(str::trim).unwrap_or("").to_string()
}