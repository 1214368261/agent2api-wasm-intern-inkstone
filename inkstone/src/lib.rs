//! 书生·端砚（Intern InkStone）Token Plan 的 Agent2API Provider 插件。
//!
//! 核心职责：
//! - 用端砚 Token Plan 的 API Key 转发 OpenAI 兼容的 `/v1/chat/completions` 流式请求。
//! - 用控制台 Cookie（`uaa-token`）读取墨点额度、执行每月免费墨点领取。
//! - 支持桌面内嵌窗口登录：捕获官方登录 Cookie 后自动创建并验证 API Key。
//! - 在转发前做图片数量/大小/格式预检，并移除平台不支持的思考强度字段。
//! - 把 `intern-decision-4b` 作为普通模型暴露，转发到端砚 SystemOne 决策接口。
//!
//! 安全约束：仅访问 `wasm.json` 声明的两个 HTTPS origin；不读写本地文件，
//! 不发起重定向，所有凭据仅保存在账号 secret 中并在错误信息里脱敏。

use agent2api_wasm_sdk::{self as sdk, error_rules, json, Error, Result, Value};

mod account;
mod chat;
mod checkin;
mod client;
mod credentials;
mod decision;
mod endpoints;
mod errors;
mod keys;
mod login;
mod models;
mod preflight;
mod stream;
mod usage;
mod util;

use endpoints::PROVIDER;

/// 构造 Provider 元数据（`init` 与 `provider.info` 共用）。
///
/// 能力取舍：
/// - `refresh=false`：端砚控制台 cookie 没有 OAuth refresh 端点，API Key 长期有效。
/// - `web_login=true`：桌面端可用内嵌窗口捕获官方登录 cookie。
/// - `checkin.daily=false`：免费墨点是每月幂等领取，不是每日签到。
fn metadata() -> Value {
    let meta = json!({
        "id": PROVIDER,
        "label": endpoints::LABEL,
        "order": 100,
        "capabilities": {
            "chat": true,
            "stateful": false,
            "refresh": false,
            "model_refresh": true,
            "usage": true,
            "checkin": true,
            "claims": false,
            "web_login": true,
            "refresh_uses_account": false,
            "supports_default_model": false,
            "env_credentials": false,
            "anonymous_default_session": false,
            "system_proxy_when_unset": false,
            "sse_model_rewrite": false,
            "sse_strip_newline_chunks": false
        },
        "login_methods": [{
            "kind": "token",
            "label": "端砚 API Key",
            "placeholder": "sk-...",
            "extra_fields": [{
                "key": "cookie",
                "label": "控制台 Cookie（可选，用于额度与签到）",
                "secret": true,
                "optional": true
            }]
        }],
        "account_features": {
            "usage": true,
            "credit_detail": true,
            "credit_expiry": true,
            "claim": true,
            "identifier": ["uid"],
            "expiry": [],
            "long_lived": true
        },
        "checkin": {
            "description": "领取端砚官方每月赠送的免费墨点（官方接口幂等，每天点也只会发放一次）",
            "daily": true,
            "modes": ["checkin"]
        },
        "refusal_finishes": ["content_filter"],
        "refusal_markers": [],
        "default_models": models::default_models()
    });
    error_rules::attach(
        meta,
        vec![
            error_rules::class("auth", &[401], &["inkstone_auth"]),
            error_rules::class("auth", &[403], &["inkstone_auth"]),
            error_rules::class("rate_limit", &[429], &["inkstone_rate_limit"]),
            error_rules::class("balance", &[402, 403], &["inkstone_quota"]),
        ],
        vec![],
    )
}

/// 处理宿主转发的 `admin.action` 子命令。
fn admin(params: &Value) -> Result<Value> {
    let payload = params.get("payload").cloned().unwrap_or(Value::Null);
    let action = payload
        .get("action")
        .or_else(|| params.get("action"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match action {
        "auth.methods" => {
            let locale = payload
                .get("locale")
                .and_then(Value::as_str)
                .unwrap_or("zh-CN");
            Ok(login::methods(locale))
        }
        "quota.sources" => {
            let report = payload
                .get("report")
                .or_else(|| payload.get("quota"))
                .cloned()
                .unwrap_or_else(|| payload.clone());
            Ok(usage::sources(&report))
        }
        "checkin.info" => checkin::status(),
        _ => Err(Error::unsupported()),
    }
}

/// ABI 入口：把宿主的每个方法映射到具体模块。
fn handle(method: &str, params: Value) -> Result<Value> {
    match method {
        "init" => Ok(json!([metadata()])),
        "provider.info" => Ok(metadata()),
        "ping" => Ok(json!(true)),
        "shutdown" => Ok(Value::Null),
        "account.normalize" => account::normalize(&params),
        "account.view" => account::view(&params["secret"]),
        "account.identity" => {
            let secret = params.get("secret").cloned().unwrap_or(Value::Null);
            Ok(json!(account::identity(&secret)?))
        }
        // 端砚没有可交换的刷新令牌；API Key 长期有效，ensure/refresh 直接返回它，
        // expiring 固定 false（永不临期）。宿主对返回值有强类型要求：
        // ensure/refresh 必须是字符串，expiring 必须是布尔。
        "token.ensure" | "token.refresh" => Ok(json!(account::current()?.api_key()?)),
        "token.expiring" => Ok(json!(false)),
        "models.list" => models::list(),
        "models.refresh" => models::refresh(),
        "usage.query" => usage::query(),
        "checkin.claim" | "claim" => checkin::claim(),
        "claim.status" => checkin::status(),
        "conversation" => {
            chat::forward(params)?;
            Ok(Value::Null)
        }
        "classify" => {
            let status = params.get("status").and_then(Value::as_u64).unwrap_or(0) as u16;
            Ok(json!(errors::classify(status, &params["body"])))
        }
        "is_error_response" => {
            let status = params.get("status").and_then(Value::as_u64).unwrap_or(0) as u16;
            Ok(json!(status >= 400 || errors::failed(&params["body"])))
        }
        "error.policy" => {
            let status = params.get("status").and_then(Value::as_u64).unwrap_or(0) as u16;
            Ok(json!({ "stop": matches!(status, 401 | 402 | 403) }))
        }
        "retry.decision" => {
            let status = params.get("status").and_then(Value::as_u64).unwrap_or(0) as u16;
            if matches!(status, 429 | 500 | 502 | 503 | 504) {
                Ok(json!({ "action": "default" }))
            } else {
                Ok(json!({ "action": "stop", "reason": "端砚请求失败，不自动重试" }))
            }
        }
        "retry_advice" => Ok(Value::Null),
        "cooldown_models" => Ok(json!({ "models": [] })),
        "refusal_markers" => Ok(json!({ "finishes": ["content_filter"], "markers": [] })),
        "reasoning_patch" => Ok(json!({ "action": "skip" })),
        "admin.action" => admin(&params),
        "login.start" => login::start(&params),
        "login.callback" => login::callback(&params),
        "login.poll" => login::poll(&params),
        "login.cancel" => login::cancel(&params),
        _ => Err(Error::unsupported()),
    }
}

sdk::export_provider!(handle);