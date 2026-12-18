//! 上游错误识别、错误码分类与脱敏包装。

use agent2api_wasm_sdk::{json, Error, Value};

use crate::util;

/// 判断 HTTP 200 响应体是否其实是业务错误。
///
/// 端砚控制台返回 `{code:0,...}` 表示成功，非零 `code` 或 `error` 字段表示失败。
pub fn failed(body: &Value) -> bool {
    if body["code"].as_i64().is_some_and(|code| code != 0) {
        return true;
    }
    if body["error"].is_object() || body["error"].is_string() {
        return true;
    }
    if body["success"].as_bool() == Some(false) {
        return true;
    }
    for key in ["err_code", "errCode", "error_code", "errorCode"] {
        if body[key].as_i64().is_some_and(|code| code != 0) {
            return true;
        }
    }
    if body["data"]["code"].as_i64().is_some_and(|code| code != 0) {
        return true;
    }
    false
}

/// 上游错误码：兼容 `{code}` 数字信封与 `{error:{code:"api_key_disabled"}}` 字符串码。
pub fn code_text(body: &Value) -> Option<String> {
    for value in [&body["error"]["code"], &body["code"], &body["data"]["code"]] {
        if let Some(text) = value.as_str() {
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn disabled(body: &Value) -> bool {
    matches!(
        code_text(body).as_deref(),
        Some("api_key_disabled" | "user_disabled" | "invalid_api_key")
    )
}

fn exhausted(body: &Value) -> bool {
    matches!(
        code_text(body).as_deref(),
        Some("quota_exceeded" | "insufficient_balance")
    )
}

/// 生成脱敏后的上游错误：4xx 保留原状态，其余统一 502。
pub fn upstream(status: u16, body: &Value, protected: &[String]) -> Error {
    let message = util::safe_text(&message_of(body), protected);
    let mut error = if (400..500).contains(&status) {
        Error::http(status, message)
    } else {
        Error::http(502, message)
    };
    error.code = Some(
        match status {
            401 => "inkstone_auth",
            403 if disabled(body) => "inkstone_auth",
            403 if exhausted(body) => "inkstone_quota",
            403 => "inkstone_forbidden",
            402 => "inkstone_quota",
            429 => "inkstone_rate_limit",
            400..=499 => "inkstone_invalid_request",
            _ => "inkstone_upstream",
        }
        .to_string(),
    );
    error.upstream_code = body
        .get("code")
        .or_else(|| body.get("err_code"))
        .or_else(|| body.get("error_code"))
        .and_then(Value::as_i64);
    error.reset_at = body
        .get("reset_at")
        .or_else(|| body.get("next_recover_at"))
        .and_then(|value| crate::util::timestamp(value));
    error
}

fn message_of(body: &Value) -> String {
    if let Some(text) = body.get("message").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(text) = body.get("msg").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(text) = body.get("error").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(text) = body["error"]["message"].as_str() {
        return text.to_string();
    }
    if let Some(object) = body.get("message").filter(|message| message.is_object()) {
        for key in ["message", "text", "detail", "description"] {
            if let Some(text) = object[key].as_str() {
                return text.to_string();
            }
        }
    }
    let code = body.get("code").and_then(Value::as_i64).unwrap_or(0);
    let status = body.get("status").and_then(Value::as_u64).unwrap_or(0);
    format!("端砚接口返回错误（code={code}, status={status}）")
}

/// 错误类别，供宿主决定是否切换账号或冷却模型。
///
/// 返回值形状必须匹配宿主的 `ErrorClass`（内部标签枚举，`kind` 只能是
/// `quota_limited` / `token_expired` / `content_blocked` / `fatal` 四档）。
pub fn classify(status: u16, body: &Value) -> Value {
    let body = body
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or_else(|| body.clone());
    let detail = message_of(&body);
    let lower = detail.to_ascii_lowercase();
    let code = code_text(&body).unwrap_or_default().to_ascii_lowercase();
    let kind = if [
        "content_filter",
        "content policy",
        "content_policy",
        "sensitive",
        "inappropriate content",
        "内容审核",
        "敏感内容",
    ]
    .iter()
    .any(|marker| lower.contains(marker) || code.contains(marker))
    {
        "content_blocked"
    } else if status == 401
        || (status == 403 && disabled(&body))
        || code == "invalid_api_key"
        || code == "api_key_disabled"
        || code == "user_disabled"
    {
        "token_expired"
    } else if status == 402
        || status == 429
        || (status == 403 && exhausted(&body))
        || code == "quota_exceeded"
        || code == "insufficient_balance"
        || code == "rate_limit_exceeded"
    {
        "quota_limited"
    } else {
        "fatal"
    };
    let reset_at = body
        .get("reset_at")
        .or_else(|| body.get("next_recover_at"))
        .and_then(|value| crate::util::timestamp(value));
    let summary: String = format!("端砚返回 {status}：{detail}").chars().take(1000).collect();
    json!({
        "kind": kind,
        "status": status,
        "message": summary,
        "upstream_code": body
            .get("code")
            .or_else(|| body.get("err_code"))
            .or_else(|| body.get("error_code"))
            .and_then(Value::as_i64),
        "reset_at": reset_at
    })
}

/// 把错误包装成 SSE `event:` 帧内容。
pub fn event(error: &Error) -> Value {
    json!({
        "error": {
            "message": error.message,
            "type": error.code.clone().unwrap_or_else(|| "upstream".to_string()),
            "code": error.code
        }
    })
}