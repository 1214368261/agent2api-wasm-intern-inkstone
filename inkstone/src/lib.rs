//! 书生·端砚（Intern InkStone）统一 WASM 提供商插件。
//!
//! 同一个 Provider 通过设置项 `channel` 在两套通道间切换：
//! - `client`（默认）：网页登录态（uaa-token + ssoUid）直连客户端协议
//!   `/api/orbit/v1/local-agent/*`，单价更低，支持 messages/tools/thinking/图片；
//! - `api_key`：Token Plan API Key 转发 OpenAI 兼容 `/v1/chat/completions`，
//!   支持图片预检、每月免费墨点签到与 `intern-decision-4b`（SystemOne）。
//!
//! 登录方式：手机号验证码、粘贴 uaa-token / API Key / Cookie / 账号 JSON、
//! 官方登录页 OAuth。以 uaa-token 登录时会自动通过官方接口创建并保存一把 API Key。

mod account;
mod api;
mod api_chat;
mod chat;
mod checkin;
mod client;
mod decision;
mod endpoints;
mod errors;
mod keys;
mod login;
mod models;
mod preflight;
mod settings;
mod stream;
mod usage;
mod util;

use agent2api_wasm_sdk::{self as sdk, error_rules, json, Error, Result, Value};

pub const PROVIDER_ID: &str = endpoints::PROVIDER;

sdk::export_provider!(handle);

/// 构造 Provider 元数据（`init` 与 `provider.info` 共用）。
///
/// 能力取舍：
/// - `refresh=false`：端砚没有续期接口，uaa-token 约 14 天有效，API Key 长期有效；
/// - `web_login=true`：支持官方登录页与手工粘贴凭据；
/// - `checkin=true`：每月免费墨点幂等领取；
/// - `settings_schema`：声明通道切换设置项。
fn metadata() -> Value {
    let meta = json!({
        "id": endpoints::PROVIDER,
        "label": endpoints::LABEL,
        "order": 110,
        "capabilities": {
            "chat": true,
            "stateful": true,
            "refresh": false,
            "model_refresh": true,
            "usage": true,
            "checkin": true,
            "claims": false,
            "web_login": true,
            "sse_model_rewrite": false,
            "sse_strip_newline_chunks": false,
            "anonymous_default_session": false,
            "system_proxy_when_unset": false,
            "refresh_uses_account": true,
            "supports_default_model": false,
            "env_credentials": false
        },
        "settings_group": settings::group(),
        "settings_schema": settings::schema(),
        "login_methods": [
            { "kind": "sms", "hint": "手机号验证码登录" },
            {
                "kind": "token",
                "label": "粘贴 uaa-token / API Key / Cookie / 账号 JSON",
                "placeholder": "eyJ... / sk-... / uaa-token=... / 导出账号 JSON",
                "extra_fields": []
            }
        ],
        "account_features": {
            "usage": true,
            "credit_detail": true,
            "credit_expiry": true,
            "claim": true,
            "identifier": ["uid"],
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
                .or_else(|| params.get("locale"))
                .and_then(Value::as_str)
                .unwrap_or("zh-CN");
            Ok(login::methods(locale))
        }
        "quota.sources" => Ok(usage::sources_action(&params)),
        "checkin.info" => checkin::status(),
        "login.sms.send" => login::sms_send(&params),
        "login.sms.verify" => login::sms_verify(&params),
        _ => Err(Error::unsupported()),
    }
}

/// 根据当前通道选择要返回给宿主的凭据（API Key 通道优先返回 API Key）。
fn token_ensure() -> Result<Value> {
    if settings::is_api_key() {
        let record = account::current()?;
        let key = account::api_key(&record["secret"]);
        if key.is_empty() {
            return Err(Error::http(
                401,
                "API Key 通道需要 API Key：请重新登录以获取 uaa-token 后按需创建，或粘贴已有 API Key",
            ));
        }
        return Ok(json!(key));
    }
    Ok(json!(account::ensure()?))
}

fn handle(method: &str, mut params: Value) -> Result<Value> {
    match method {
        "init" => Ok(json!([metadata()])),
        "ping" => Ok(json!(true)),
        "provider.info" => Ok(metadata()),
        "shutdown" => Ok(Value::Null),
        "admin.action" => admin(&params),
        "account.normalize" => account::normalize(&params),
        "account.view" => Ok(account::view(&params["secret"])),
        "account.identity" => Ok(json!(account::identity_of(&params["secret"])?)),
        "token.ensure" | "token.refresh" => token_ensure(),
        // 端砚没有续期接口：客户端通道回答 uaa-token 是否临近过期，API Key 通道长期有效。
        "token.expiring" => Ok(json!(
            !settings::is_api_key() && account::expiring_soon(&params)
        )),
        "models.list" => models::list(&params),
        "models.refresh" => models::refresh(&params),
        "usage.query" => usage::query(),
        "checkin.claim" | "claim" => checkin::claim(),
        "claim.status" => checkin::status(),
        "conversation" => {
            if settings::is_api_key() {
                api_chat::forward(params)?;
            } else {
                chat::forward(&mut params)?;
            }
            Ok(Value::Null)
        }
        "login.start" => login::start(&params),
        "login.callback" => login::callback(&params),
        "login.poll" => login::poll(&params),
        "login.cancel" => login::cancel(&params),
        "classify" => Ok(errors::classify(
            params["status"]
                .as_u64()
                .and_then(|value| u16::try_from(value).ok())
                .unwrap_or(502),
            &params["body"],
        )),
        "is_error_response" => Ok(json!(
            params["status"].as_u64().unwrap_or(502) >= 400 || errors::failed(&params["body"])
        )),
        "error.policy" => {
            let status = params["status"].as_u64().unwrap_or(0);
            Ok(json!({
                "stop": settings::is_api_key() && matches!(status, 401 | 402 | 403)
            }))
        }
        "retry.decision" => {
            let status = params["status"].as_u64().unwrap_or(0);
            if settings::is_api_key() && !matches!(status, 429 | 500 | 502 | 503 | 504) {
                Ok(json!({ "action": "stop", "reason": "端砚请求失败，不自动重试" }))
            } else {
                Ok(json!({ "action": "default" }))
            }
        }
        "retry_advice" => Ok(Value::Null),
        "cooldown_models" => Ok(json!({ "models": [] })),
        "refusal_markers" => Ok(json!({ "finishes": ["content_filter"], "markers": [] })),
        "reasoning_patch" => Ok(json!({
            "action": "skip",
            "reason": "客户端通道按 reasoning_effort / thinking 映射 thinking 对象；API Key 通道移除不支持的思考字段，均不改写宿主补丁"
        })),
        "images.capabilities" => Ok(json!({ "generation": false, "editing": false })),
        _ => Err(Error::unsupported()),
    }
}
