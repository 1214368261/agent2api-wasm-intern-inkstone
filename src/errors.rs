//! 端砚上游错误识别、错误码分类、脱敏包装与 SSE 错误帧。
//!
//! 同时服务两条通道：
//! - 客户端协议通道（`intern_inkstone_upstream`）：保留客户端协议的状态码与上游 code。
//! - API Key 通道（`inkstone_*`）：按 HTTP 状态与业务码区分鉴权/额度/限流/请求错误。

use agent2api_wasm_sdk::{self as sdk, json, Error, Value};

use crate::{api, util};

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

/// 生成 API Key 通道脱敏后的上游错误：4xx 保留原状态，其余统一 502。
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
        .and_then(util::timestamp);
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

fn code_of(body: &Value) -> String {
    body["error"]["code"]
        .as_str()
        .or_else(|| body["error"]["type"].as_str())
        .or_else(|| body["code"].as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn upstream_code(body: &Value) -> Option<i64> {
    [
        body.get("code"),
        body["error"].get("code"),
        body.get("upstream_code"),
        body.get("upstreamCode"),
        body.get("err_code"),
        body.get("error_code"),
    ]
    .into_iter()
    .flatten()
    .find_map(api::int_value)
}

fn reset_at(body: &Value) -> Option<i64> {
    for value in [
        body.get("reset_at"),
        body.get("resetAt"),
        body.get("next_recover_at"),
        body["error"].get("reset_at"),
        body["error"].get("resetAt"),
    ] {
        if let Some(number) = value.and_then(api::num_value) {
            if number > 0.0 && number <= 8.64e15 {
                return Some(if number < 1e12 {
                    (number * 1000.0) as i64
                } else {
                    number as i64
                });
            }
        }
    }
    let seconds = [
        body.get("retry_after"),
        body.get("retryAfter"),
        body["error"].get("retry_after"),
    ]
    .into_iter()
    .flatten()
    .find_map(api::num_value)
    .filter(|seconds| *seconds > 0.0 && *seconds <= 86_400.0)?;
    Some(sdk::now().saturating_add((seconds * 1000.0) as i64))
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
    let raw = api::message_of(&body);
    let lower = format!("{raw} {}", message_of(&body)).to_ascii_lowercase();
    let code = if code_of(&body).is_empty() {
        code_text(&body).unwrap_or_default().to_ascii_lowercase()
    } else {
        code_of(&body)
    };
    let content_blocked = [
        "content_filter",
        "content_policy",
        "content blocked",
        "content policy",
        "safety",
        "sensitive",
        "inappropriate content",
        "内容安全",
        "内容审核",
        "敏感内容",
        "违规",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern) || code.contains(pattern));
    let quota_limited = status == 402
        || status == 429
        || (status == 403 && exhausted(&body))
        || matches!(
            code.as_str(),
            "quota_exceeded" | "rate_limit_error" | "rate_limited" | "rate_limit_exceeded" | "insufficient_balance"
        )
        || [
            "quota_exceeded",
            "quota exceeded",
            "insufficient_quota",
            "insufficient credits",
            "insufficient_balance",
            "rate limit",
            "rate_limit",
            "too many requests",
            "额度",
            "限流",
        ]
        .iter()
        .any(|pattern| lower.contains(pattern) || code.contains(pattern));
    let token_expired = status == 401
        || (status == 403 && disabled(&body))
        || matches!(
            code.as_str(),
            "invalid_api_key"
                | "api_key_disabled"
                | "user_disabled"
                | "authentication_error"
                | "unauthorized"
                | "invalid_token"
        )
        || lower.contains("invalid api key")
        || lower.contains("invalid_api_key")
        || lower.contains("user token expired");
    let (kind, mapped) = if content_blocked {
        ("content_blocked", 400u16)
    } else if token_expired {
        ("token_expired", 401u16)
    } else if quota_limited {
        ("quota_limited", 429u16)
    } else {
        (
            "fatal",
            match status {
                400 | 403 | 404 | 413 | 422 | 503 => status,
                _ => 502,
            },
        )
    };
    json!({
        "kind": kind,
        "status": mapped,
        "message": raw,
        "upstream_code": upstream_code(&body),
        "reset_at": reset_at(&body),
    })
}

pub fn http_error(status: u16, body: &Value) -> Error {
    let status = if (400..600).contains(&status) {
        status
    } else {
        502
    };
    let class = classify(status, body);
    let message = class["message"]
        .as_str()
        .filter(|text| !text.is_empty())
        .unwrap_or("端砚上游错误")
        .chars()
        .take(4096)
        .collect::<String>();
    let mut error = Error::http(status, message)
        .with_code("intern_inkstone_upstream")
        .with_reset(class["reset_at"].as_i64());
    error.upstream_code = class["upstream_code"].as_i64();
    error
}

/// 把错误包装成 SSE 错误帧内容。
pub fn event(error: &Error) -> Value {
    json!({
        "error": {
            "message": error.message,
            "status": error.status.unwrap_or(502),
            "type": "upstream_error",
            "code": error.code,
            "upstream_code": error.upstream_code,
            "reset_at": error.reset_at,
            "credential_scope": error.credential_scope,
        }
    })
}
