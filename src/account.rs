//! 统一账号凭据：同时支持 uaa-token（网页/客户端登录态）与 TokenPlan API Key。
//!
//! 凭据 secret 结构（schema 2）：
//! `{schema, uaaToken, ssoUid, phone, wechatName, name, apiKey, cookie, uid, nickname,
//!   keyId, keyName, source, validatedAt}`。
//! 登录只保存 `uaa-token` 等凭据，不创建 API Key；只有真正使用 API Key 通道或
//! `intern-decision-4b` 时，才由 [`ensure_api_key`] 按需创建一把并写回账号，
//! 避免重复登录在控制台堆积孤儿 Key。
//! 身份标识（identity）沿用客户端通道公式（ssoUid 优先，否则 uaa-token 摘要），
//! 保证从 0.4.4 客户端通道升级时账号不分裂。

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::{api, keys, settings, PROVIDER_ID};

const SECRET_SCHEMA: u32 = 2;

#[derive(Default)]
pub struct Parsed {
    pub uaa: String,
    pub api_key: String,
    pub cookie: String,
    pub name: String,
}

pub fn valid_uaa(text: &str) -> bool {
    let text = text.trim();
    text.starts_with("eyJ")
        && text.len() <= 8192
        && text.matches('.').count() == 2
        && text.is_ascii()
        && !text
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
}

fn looks_like_api_key(text: &str) -> bool {
    let text = text.trim();
    text.starts_with("sk-") && text.len() >= 12 && text.len() <= 512 && text.is_ascii()
}

fn uaa_from_cookie(cookie: &str) -> Option<String> {
    let lower = cookie.to_ascii_lowercase();
    let position = lower.find("uaa-token=")?;
    let rest = &cookie[position + "uaa-token=".len()..];
    let value: String = rest
        .chars()
        .take_while(|ch| !matches!(ch, ';' | ',' | '"' | '\'' | ' ' | '\t' | '\r' | '\n'))
        .collect();
    valid_uaa(&value).then_some(value)
}

fn scan_text(text: &str, out: &mut Parsed) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if let Some(token) = uaa_from_cookie(text) {
        if out.uaa.is_empty() {
            out.uaa = token;
        }
        if out.cookie.is_empty()
            && !text.contains('\n')
            && text.len() <= 48 * 1024
            && !text.contains('\u{0}')
        {
            out.cookie = text.to_string();
        }
    }
    if valid_uaa(text) && out.uaa.is_empty() {
        out.uaa = text.to_string();
    }
    if looks_like_api_key(text) && out.api_key.is_empty() {
        out.api_key = text.to_string();
    }
    for raw in text.split(|ch: char| matches!(ch, '|' | '\n' | '\r' | '\t' | ',' | ';')) {
        let mut part = raw
            .trim()
            .trim_matches(|ch| matches!(ch, '"' | '\'' | '`' | ' '));
        if part.is_empty() {
            continue;
        }
        for prefix in ["Bearer ", "bearer ", "uaa-token=", "UAA-TOKEN="] {
            if let Some(rest) = part.strip_prefix(prefix) {
                part = rest.trim();
            }
        }
        if valid_uaa(part) {
            if out.uaa.is_empty() {
                out.uaa = part.to_string();
            }
        } else if looks_like_api_key(part) {
            if out.api_key.is_empty() {
                out.api_key = part.to_string();
            }
        } else if out.name.is_empty()
            && part.chars().count() <= 128
            && !part.chars().any(char::is_control)
            && !part.contains('{')
            && !part.contains('=')
            && !part.to_ascii_lowercase().contains("cookie")
        {
            out.name = part.to_string();
        }
    }
}

fn scan_value(value: &Value, depth: usize, out: &mut Parsed) {
    if depth > 6 {
        return;
    }
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.len() <= 256 * 1024 && (trimmed.starts_with('{') || trimmed.starts_with('[')) {
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    scan_value(&parsed, depth + 1, out);
                    return;
                }
            }
            scan_text(trimmed, out);
        }
        Value::Object(map) => {
            for (key, item) in map {
                let lower = key.to_ascii_lowercase();
                if let Some(text) = item.as_str() {
                    let text = text.trim();
                    match lower.as_str() {
                        "apikey" | "api_key" | "key" | "sk" => {
                            if looks_like_api_key(text) && out.api_key.is_empty() {
                                out.api_key = text.to_string();
                            }
                            continue;
                        }
                        "cookie" | "cookieheader" | "cookie_header" => {
                            if !text.is_empty() && out.cookie.is_empty() && text.len() <= 48 * 1024 {
                                out.cookie = text.to_string();
                            }
                            scan_text(text, out);
                            continue;
                        }
                        "uaatoken" | "uaa_token" | "uaa" => {
                            if valid_uaa(text) && out.uaa.is_empty() {
                                out.uaa = text.to_string();
                            }
                            continue;
                        }
                        "name" | "account" | "label" | "accountname" | "accountid" | "username"
                            if out.name.is_empty() =>
                        {
                            if !text.is_empty()
                                && text.chars().count() <= 128
                                && !text.chars().any(char::is_control)
                                && !looks_like_api_key(text)
                                && !valid_uaa(text)
                                && !text.contains('=')
                            {
                                out.name = text.to_string();
                            }
                            continue;
                        }
                        _ => {}
                    }
                }
                scan_value(item, depth + 1, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                scan_value(item, depth + 1, out);
            }
        }
        _ => {}
    }
}

pub fn parse_credential(raw: &str) -> Result<Parsed> {
    let text = raw.trim().trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return Err(Error::http(
            400,
            "请粘贴书生·端砚的 uaa-token（eyJ 开头）、API Key（sk- 开头）、控制台 Cookie 或账号 JSON",
        ));
    }
    if text.len() > 256 * 1024 {
        return Err(Error::http(400, "粘贴的凭据内容超过大小限制"));
    }
    let mut out = Parsed::default();
    if text.starts_with('{') || text.starts_with('[') {
        let value: Value =
            serde_json::from_str(text).map_err(|_| Error::http(400, "凭据 JSON 格式无效"))?;
        scan_value(&value, 0, &mut out);
    } else {
        scan_text(text, &mut out);
    }
    if out.uaa.is_empty() && out.api_key.is_empty() {
        return Err(Error::http(
            400,
            "没有识别到 uaa-token（eyJ 开头）或 API Key（sk- 开头）。请从浏览器 Cookie .openxlab.org.cn 复制 uaa-token，或粘贴端砚 API Key / 账号 JSON",
        ));
    }
    Ok(out)
}

pub fn uaa_token(secret: &Value) -> String {
    let token = api::text_field(secret, &["uaaToken", "uaa_token", "uaa", "token"]);
    if valid_uaa(&token) {
        token
    } else {
        String::new()
    }
}

pub fn api_key(secret: &Value) -> String {
    let key = api::text_field(secret, &["apiKey", "api_key", "key"]);
    if looks_like_api_key(&key) {
        key
    } else {
        String::new()
    }
}

pub fn sso_uid(secret: &Value) -> String {
    api::text_field(secret, &["ssoUid", "sso_uid", "uid"])
}

/// 控制台 Cookie：优先显式保存的 Cookie，否则由 uaa-token 拼出最小 Cookie。
pub fn cookie(secret: &Value) -> String {
    let stored = api::text_field(secret, &["cookie"]);
    if !stored.is_empty() {
        return stored;
    }
    let uaa = uaa_token(secret);
    if uaa.is_empty() {
        String::new()
    } else {
        format!("uaa-token={uaa}")
    }
}

/// 需要在日志/错误文本中脱敏的凭据集合。
pub fn protected(secret: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for value in [uaa_token(secret), api_key(secret), cookie(secret)] {
        if value.len() >= 8 && !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

pub fn tail_of(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    chars[chars.len().saturating_sub(4)..].iter().collect()
}

fn clean_name(candidate: &str, secret_text: &str) -> String {
    let text = candidate
        .trim()
        .trim_matches(|ch| matches!(ch, '"' | '\'' | '`'))
        .trim();
    if text.is_empty()
        || text.chars().count() > 128
        || text.chars().any(char::is_control)
        || (!secret_text.is_empty() && text.contains(secret_text))
    {
        return String::new();
    }
    text.to_string()
}

fn choose_name(explicit: &str, parsed: &str, who: &Value, secret_text: &str) -> String {
    for candidate in [explicit, parsed] {
        let cleaned = clean_name(candidate, secret_text);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    if who.is_object() {
        for key in ["wechatName", "username", "phone", "email", "ssoUid"] {
            if let Some(text) = who.get(key).and_then(Value::as_str) {
                let cleaned = clean_name(text, secret_text);
                if !cleaned.is_empty() {
                    return cleaned;
                }
            }
        }
    }
    format!("书生·端砚 {}", tail_of(secret_text))
}

/// 身份标识：沿用客户端通道公式，确保旧账号平滑升级。
pub fn identity_of(secret: &Value) -> Result<String> {
    let uid = sso_uid(secret);
    if !uid.is_empty()
        && uid.len() <= 64
        && uid
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Ok(format!("{PROVIDER_ID}-{uid}"));
    }
    let token = uaa_token(secret);
    if !token.is_empty() {
        let digest = Sha256::digest(token.as_bytes());
        let hex: String = digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        return Ok(format!("{PROVIDER_ID}-{hex}"));
    }
    let key = api_key(secret);
    if !key.is_empty() {
        let digest = Sha256::digest(key.as_bytes());
        let hex: String = digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        return Ok(format!("{PROVIDER_ID}-{hex}"));
    }
    Err(Error::http(
        401,
        "书生·端砚账号缺少 uaa-token 或 API Key，请重新登录",
    ))
}

/// `identity_of` 的别名，供旧模块调用。
pub fn identity(secret: &Value) -> Result<String> {
    identity_of(secret)
}

/// 从 uaa-token（JWT）里读出 `exp`（Unix 秒 → 毫秒）。解析失败返回 None。
pub fn token_expires_at(uaa: &str) -> Option<i64> {
    if !valid_uaa(uaa) {
        return None;
    }
    let payload_b64 = uaa.split('.').nth(1)?;
    let mut raw = String::with_capacity(payload_b64.len() + 4);
    raw.push_str(payload_b64);
    while raw.len() % 4 != 0 {
        raw.push('=');
    }
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
        .ok()
        .or_else(|| {
            base64::engine::general_purpose::URL_SAFE
                .decode(raw.as_bytes())
                .ok()
        })?;
    let value: Value = serde_json::from_slice(&decoded).ok()?;
    let exp = value.get("exp")?.as_i64()?;
    (exp > 0).then_some(exp.saturating_mul(1000))
}

/// 客户端登录态是否可用于客户端通道。
///
/// 要求存在 uaa-token，且 JWT 的 `exp` 尚未到期（留 60 秒余量）；
/// 无法解析 `exp` 的不透明 token 视为可用，由上游返回 401 时再降级。
pub fn client_ready(secret: &Value) -> bool {
    let uaa = uaa_token(secret);
    if uaa.is_empty() {
        return false;
    }
    match token_expires_at(&uaa) {
        Some(expires_at) => expires_at > sdk::now().saturating_add(60_000),
        None => true,
    }
}

/// 解析实际生效的通道（只返回 `client` 或 `api_key`）。
///
/// - `client`：始终客户端通道；
/// - `api_key`：始终 API Key 通道；
/// - `auto`：有可用客户端登录态时用客户端通道，否则降级到 API Key 通道。
///   无账号上下文（如 `account` 为空）时按客户端通道处理，以保留缓存语义。
pub fn resolve_channel_with(record: Option<&Value>) -> String {
    match settings::channel().as_str() {
        settings::CHANNEL_API_KEY => settings::CHANNEL_API_KEY.to_string(),
        settings::CHANNEL_AUTO => match record {
            Some(record) if client_ready(&record["secret"]) => settings::CHANNEL_CLIENT.to_string(),
            Some(_) => settings::CHANNEL_API_KEY.to_string(),
            None => settings::CHANNEL_CLIENT.to_string(),
        },
        _ => settings::CHANNEL_CLIENT.to_string(),
    }
}

/// 结合当前账号上下文解析实际生效的通道（`client` / `api_key`）。
pub fn resolved_channel() -> String {
    resolve_channel_with(sdk::account().ok().as_ref())
}

/// 剩余天数（向上取整），无效 token 返回 None。
pub fn days_until(expires_at: i64) -> i64 {
    let now = sdk::now();
    if expires_at <= now {
        return 0;
    }
    ((expires_at - now) + 86_399_999) / 86_400_000
}

pub fn current() -> Result<Value> {
    sdk::account()
}

pub fn view(secret: &Value) -> Value {
    let uaa = uaa_token(secret);
    let key = api_key(secret);
    let has_cookie = !api::text_field(secret, &["cookie"]).is_empty();
    let raw_name = api::text_field(secret, &["name"]);
    let name = clean_name(&raw_name, &uaa);
    let name = if name.is_empty() {
        let tail_source = if !uaa.is_empty() { uaa.clone() } else { key.clone() };
        format!("书生·端砚 {}", tail_of(&tail_source))
    } else {
        name
    };
    let uid = sso_uid(secret);
    let expires_at = token_expires_at(&uaa);
    let remaining = expires_at.map(days_until);
    let expired = matches!(remaining, Some(0));
    let needs_relogin_reason = match remaining {
        Some(0) if !key.is_empty() => {
            "uaa-token 已过期；API Key 仍可用于 API Key 通道，重新登录后恢复客户端通道".to_string()
        }
        Some(0) => "uaa-token 已过期，请重新登录或粘贴新的 uaa-token".to_string(),
        Some(days) if days <= 3 => {
            format!("uaa-token 将在 {days} 天后过期，请及时重新登录（端砚不提供自动续期）")
        }
        _ => String::new(),
    };
    let mut view = json!({
        "name": name,
        "uid": uid,
        "nickname": api::text_field(secret, &["nickname"]),
        "tokenTail": tail_of(&uaa),
        "keyTail": tail_of(&key),
        "hasApiKey": !key.is_empty(),
        "hasCookie": has_cookie,
        "hasSession": !uaa.is_empty(),
        "hasToken": !uaa.is_empty(),
        "longLived": !key.is_empty(),
        "canRefresh": false,
        "available": true,
        "desktop": false,
        "needsRelogin": expired,
        "needsReloginReason": needs_relogin_reason,
    });
    if let Some(at) = expires_at {
        view["expiresAt"] = json!(at);
        view["expiresInDays"] = json!(remaining.unwrap_or(0));
    }
    let notice = api::text_field(secret, &["keyNotice"]);
    if !notice.is_empty() {
        view["keyNotice"] = json!(notice);
    }
    view
}

fn who_field(who: &Value, key: &str) -> String {
    who.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// 由已解析的凭据构造账号快照（identity/public/secret/desktop）。
pub fn build_account_from(
    parsed: &Parsed,
    who: &Value,
    explicit_name: &str,
) -> Result<Value> {
    let uaa = parsed.uaa.trim();
    let pasted_key = parsed.api_key.trim();
    let pasted_cookie = parsed.cookie.trim();
    if uaa.is_empty() && pasted_key.is_empty() {
        return Err(Error::http(
            400,
            "书生·端砚凭据为空，请粘贴 uaa-token、API Key、控制台 Cookie 或账号 JSON",
        ));
    }
    if !uaa.is_empty() && !valid_uaa(uaa) {
        return Err(Error::http(400, "书生·端砚 uaa-token 格式无效"));
    }
    let secret_text = if !uaa.is_empty() { uaa } else { pasted_key };
    let name = choose_name(explicit_name, &parsed.name, who, secret_text);
    let mut uid = who_field(who, "ssoUid");
    if uid.is_empty() {
        uid = who_field(who, "uid");
    }
    let secret = json!({
        "schema": SECRET_SCHEMA,
        "uaaToken": uaa,
        "ssoUid": who_field(who, "ssoUid"),
        "phone": who_field(who, "phone"),
        "wechatName": who_field(who, "wechatName"),
        "name": name,
        "apiKey": pasted_key,
        "cookie": if pasted_cookie.contains("uaa-token=") { pasted_cookie.to_string() } else { String::new() },
        "uid": uid,
        "nickname": who_field(who, "nickname").is_empty().then(|| who_field(who, "wechatName")).unwrap_or_else(|| who_field(who, "nickname")),
        "keyId": "",
        "keyName": "",
        "source": if !uaa.is_empty() { "login" } else { "manual" },
        "validatedAt": sdk::now(),
    });
    let identity = identity_of(&secret)?;
    Ok(json!({
        "identity": identity,
        "public": view(&secret),
        "secret": secret,
        "desktop": false
    }))
}

pub fn normalize(params: &Value) -> Result<Value> {
    let source = &params["source"];
    let mut explicit_name = api::text_field(params, &["name"]);
    let mut parsed;
    match source["kind"].as_str() {
        Some("manual") => {
            let payload = &source["payload"];
            if let Some(index) = payload.get("methodIndex").and_then(Value::as_u64) {
                if index == 0 {
                    return Err(Error::http(
                        400,
                        "书生·端砚请先完成手机号验证码验证，或选择粘贴凭据 / 官方登录页",
                    ));
                }
            }
            let inputs = payload
                .get("inputs")
                .filter(|value| value.is_object())
                .unwrap_or(payload);
            if explicit_name.is_empty() {
                explicit_name = api::text_field(inputs, &["name"]);
            }
            let mut value = api::text_field(
                inputs,
                &[
                    "credentialText",
                    "credentialJson",
                    "credential",
                    "credentials",
                    "uaaToken",
                    "uaa_token",
                    "uaa",
                    "token",
                    "apiKey",
                    "api_key",
                    "key",
                    "cookie",
                ],
            );
            if value.is_empty() {
                value = payload
                    .get("cookie")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
            }
            if value.is_empty() {
                return Err(Error::http(
                    400,
                    "请粘贴书生·端砚的 uaa-token、API Key、控制台 Cookie 或账号 JSON",
                ));
            }
            parsed = parse_credential(&value)?;
            // 表单里可能同时提供 API Key 与 Cookie 两个独立字段。
            if parsed.api_key.is_empty() {
                for key in ["apiKey", "api_key", "key"] {
                    if let Some(text) = inputs.get(key).and_then(Value::as_str) {
                        let text = text.trim();
                        if looks_like_api_key(text) {
                            parsed.api_key = text.to_string();
                            break;
                        }
                    }
                }
            }
            if parsed.cookie.is_empty() {
                if let Some(cookie) = inputs.get("cookie").and_then(Value::as_str) {
                    let cookie = cookie.trim();
                    if !cookie.is_empty() && cookie.len() <= 48 * 1024 {
                        parsed.cookie = cookie.to_string();
                        if parsed.uaa.is_empty() {
                            if let Some(token) = uaa_from_cookie(cookie) {
                                parsed.uaa = token;
                            }
                        }
                    }
                }
            }
        }
        Some("file_text") => {
            let text = source["content"].as_str().unwrap_or("");
            parsed = parse_credential(text)?;
        }
        Some("file_base64") => {
            return Err(Error::http(
                400,
                "书生·端砚不支持二进制凭据导入，请粘贴文本或账号 JSON",
            ))
        }
        Some("desktop") => {
            return Err(Error::http(
                400,
                "书生·端砚不支持桌面端本地凭据导入，请粘贴 uaa-token、API Key 或账号 JSON",
            ))
        }
        _ => {
            return Err(Error::http(
                400,
                "请粘贴书生·端砚的 uaa-token（eyJ 开头）、API Key（sk- 开头）、控制台 Cookie 或账号 JSON",
            ))
        }
    }
    // 校验 uaa-token；失败时若已有 API Key 则丢弃网页凭据，仅保留 Key。
    let mut who = Value::Null;
    if !parsed.uaa.is_empty() {
        match api::validate_uaa(&parsed.uaa) {
            Ok(value) => who = value,
            Err(error) => {
                if parsed.api_key.is_empty() {
                    return Err(error);
                }
                parsed.uaa.clear();
                parsed.cookie.clear();
            }
        }
    }
    if parsed.uaa.is_empty() && !parsed.api_key.is_empty() {
        keys::probe(&parsed.api_key)?;
        if let Some(token) = uaa_from_cookie(&parsed.cookie) {
            if let Ok(value) = api::validate_uaa(&token) {
                parsed.uaa = token;
                who = value;
            } else {
                parsed.cookie.clear();
            }
        }
    }
    build_account_from(&parsed, &who, &explicit_name)
}

/// 凭证是否将到期（供宿主 `token.expiring` 使用）：默认提前 3 天。
pub fn expiring_soon(params: &Value) -> bool {
    let lead_days = params["minLeadMs"]
        .as_i64()
        .filter(|value| *value > 0)
        .map(|ms| (ms + 86_399_999) / 86_400_000)
        .unwrap_or(3)
        .max(1);
    let record = match sdk::account() {
        Ok(record) => record,
        Err(_) => return false,
    };
    let uaa = uaa_token(&record["secret"]);
    let Some(expires_at) = token_expires_at(&uaa) else {
        return false;
    };
    let remaining = days_until(expires_at);
    remaining <= lead_days
}

/// 让宿主把最新的公开视图写回账号（`account.update` 的 CAS）。
///
/// `expiresAt` / `expiresInDays` / `hasApiKey` 等会随登录与时间变化；
/// 只在值变化后调用，避免每轮对话都写库。
pub fn sync_public_view(record: &Value) -> Result<()> {
    let secret = record["secret"].clone();
    let view = view(&secret);
    let current = &record["public"];
    let keys = [
        "name",
        "uid",
        "nickname",
        "tokenTail",
        "keyTail",
        "hasApiKey",
        "hasCookie",
        "hasSession",
        "hasToken",
        "longLived",
        "needsRelogin",
        "needsReloginReason",
        "expiresAt",
        "expiresInDays",
        "keyNotice",
    ];
    if keys.iter().all(|key| current[*key] == view[*key]) {
        return Ok(());
    }
    let _ = sdk::host(
        "account.update",
        json!({
            "expect": secret.clone(),
            "secret": secret,
            "public": view,
        }),
    )?;
    Ok(())
}

/// 按需补建 API Key。
///
/// 登录只保存 `uaa-token`，不创建 API Key；当用户真正切换到 API Key 通道（刷新/读取模型目录、
/// 发起对话）或调用 `intern-decision-4b` 时，用当前 `uaa-token` 调官方 Key 接口按需创建一把，
/// 并通过 `account.update` CAS 写回宿主。已有 API Key 时直接返回原记录。
/// 使用 SDK 账号锁串行化并发补建，避免同一账号同时创建出多把 Key。
pub fn ensure_api_key(record: &Value) -> Result<(String, Value)> {
    let existing = api_key(&record["secret"]);
    if !existing.is_empty() {
        return Ok((existing, record.clone()));
    }
    // 串行化同一账号的按需补建，避免模型刷新与对话并发时各建一把 Key。
    let _lock = sdk::AccountLock::acquire()?;
    // 拿到锁后重新读取账号：等待期间可能已被其他调用补建成功。
    let fresh = sdk::account().unwrap_or_else(|_| record.clone());
    if identity_of(&fresh["secret"])? != identity_of(&record["secret"])? {
        return Err(
            Error::http(409, "书生·端砚账号或凭据在操作期间已变化，请重新发起")
                .with_code("account_changed"),
        );
    }
    let secret = &fresh["secret"];
    let existing = api_key(secret);
    if !existing.is_empty() {
        return Ok((existing, fresh));
    }
    let uaa = uaa_token(secret);
    if uaa.is_empty() {
        return Err(Error::http(
            401,
            "当前账号没有 API Key，也没有 uaa-token；请重新登录以获取 uaa-token，或粘贴已有 API Key",
        ));
    }
    let uid = sso_uid(secret);
    let header_cookie = cookie(secret);
    let cookie_header = if header_cookie.contains("uaa-token=") {
        header_cookie
    } else {
        format!("uaa-token={uaa}")
    };
    let name = api::text_field(secret, &["name", "nickname"]);
    let requested = (!name.trim().is_empty()).then_some(name.trim());
    let created = keys::create(&cookie_header, &uaa, &uid, requested)?;
    let mut next = secret.clone();
    next["apiKey"] = json!(created.api_key);
    next["keyId"] = json!(created.id);
    next["keyName"] = json!(created.name);
    if let Some(object) = next.as_object_mut() {
        object.remove("keyNotice");
    }
    let public = view(&next);
    let updated = sdk::host(
        "account.update",
        json!({ "expect": secret, "secret": next, "public": public }),
    )?;
    if updated["updated"] != true {
        return Err(
            Error::http(409, "书生·端砚账号或凭据在操作期间已变化，请重新发起")
                .with_code("account_changed"),
        );
    }
    Ok((created.api_key, sdk::account()?))
}

/// 供宿主 `token.ensure` / `token.refresh` 使用：优先返回 uaa-token，其次 API Key。
pub fn ensure() -> Result<String> {
    let record = sdk::account()?;
    let secret = &record["secret"];
    let token = uaa_token(secret);
    if !token.is_empty() {
        return Ok(token);
    }
    let key = api_key(secret);
    if !key.is_empty() {
        return Ok(key);
    }
    Err(Error::http(
        401,
        "书生·端砚账号缺少 uaa-token 或 API Key，请重新登录",
    ))
}

pub fn unchanged(record: &Value) -> Result<()> {
    let current = sdk::account()?;
    if ["id", "provider", "identity", "secret"]
        .iter()
        .any(|key| current[*key] != record[*key])
    {
        return Err(
            Error::http(409, "书生·端砚账号或凭据在操作期间已变化，请重新发起")
                .with_code("account_changed"),
        );
    }
    Ok(())
}
