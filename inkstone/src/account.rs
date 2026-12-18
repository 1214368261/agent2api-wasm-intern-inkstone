//! 端砚账号的归一化、视图与一致性校验。
//!
//! secret 结构（schema=1）：
//! `{schema, apiKey, cookie, uid, nickname, keyId?, keyName?, source, validatedAt}`
//! - `apiKey`：聊天网关凭据。
//! - `cookie`：控制台 Cookie，用于额度、礼包、Key 管理。
//! - `source`：`cookie_snapshot`（内嵌窗口/粘贴 Cookie）或 `manual`（直接粘贴 Key）。

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};

use crate::{client, credentials, endpoints, keys, util};

pub struct Account {
    pub record: Value,
    pub secret: Value,
}

impl Account {
    /// 取聊天用 API Key。
    pub fn api_key(&self) -> Result<String> {
        let key = util::text(&self.secret, &["apiKey", "api_key"]);
        if key.is_empty() {
            return Err(Error::http(401, "端砚账号缺少 API Key，请重新登录或粘贴 API Key")
                .with_code("inkstone_auth"));
        }
        Ok(key)
    }

    /// 取控制台 Cookie；只粘贴 Key 的账号没有。
    pub fn cookie(&self) -> Option<String> {
        let cookie = util::text(&self.secret, &["cookie"]);
        (!cookie.is_empty()).then_some(cookie)
    }

    /// 取控制台 `uaa-token`；额度与签到需要它。
    pub fn uaa(&self) -> Result<String> {
        let cookie = self.cookie().ok_or_else(|| {
            Error::http(401, "端砚账号缺少控制台 Cookie，无法查询额度或领取墨点")
                .with_code("inkstone_auth")
        })?;
        cookie_value(&cookie, "uaa-token").ok_or_else(|| {
            Error::http(401, "端砚 Cookie 中缺少 uaa-token，请重新登录控制台")
                .with_code("inkstone_auth")
        })
    }

    /// 需要在错误信息里脱敏的凭据集合。
    pub fn protected(&self) -> Vec<String> {
        let mut out = Vec::new();
        for key in ["apiKey", "api_key", "cookie"] {
            let value = util::text(&self.secret, &[key]);
            if value.len() >= 8 {
                out.push(value);
            }
        }
        let cookie = util::text(&self.secret, &["cookie"]);
        if let Some(uaa) = cookie_value(&cookie, "uaa-token") {
            if uaa.len() >= 8 {
                out.push(uaa);
            }
        }
        out
    }

    /// 长请求发出前/返回后确认账号未被切换。
    pub fn unchanged(&self) -> Result<()> {
        let current = sdk::account()?;
        let changed = current.get("provider").and_then(Value::as_str) != Some(endpoints::PROVIDER)
            || current.get("id") != self.record.get("id")
            || current.get("identity") != self.record.get("identity")
            || current.get("secret") != Some(&self.secret)
            || sdk::account_disabled(&current);
        if changed {
            return Err(Error::http(409, "端砚账号在本次操作期间发生变化，请重试")
                .with_code("inkstone_account_changed"));
        }
        Ok(())
    }
}

/// 从 Cookie 头里取指定名称的值。
pub fn cookie_value(header: &str, name: &str) -> Option<String> {
    for part in header.split(';') {
        let part = part.trim();
        let Some((key, value)) = part.split_once('=') else { continue };
        if key.trim().eq_ignore_ascii_case(name) {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// 读取当前账号并校验版本。
pub fn current() -> Result<Account> {
    let record = sdk::account()?;
    if record.get("provider").and_then(Value::as_str) != Some(endpoints::PROVIDER) {
        return Err(Error::new("当前账号不属于书生·端砚").with_code("inkstone_account"));
    }
    if sdk::account_disabled(&record) {
        return Err(Error::new("书生·端砚账号已被禁用").with_code("inkstone_account"));
    }
    let secret = record.get("secret").cloned().unwrap_or(Value::Null);
    if secret.get("schema").and_then(Value::as_u64) != Some(1) {
        return Err(Error::new("书生·端砚账号凭据版本不兼容，请重新登录")
            .with_code("inkstone_account"));
    }
    Ok(Account { record, secret })
}

/// 稳定账号标识：优先用 uid，其次用 API Key 摘要。
pub fn identity(secret: &Value) -> Result<String> {
    let uid = util::text(secret, &["uid"]);
    if !uid.is_empty() {
        return Ok(digest_id(&format!("uid:{uid}")));
    }
    let api_key = util::text(secret, &["apiKey", "api_key"]);
    if api_key.is_empty() {
        return Err(Error::http(400, "端砚凭据缺少账号标识").with_code("inkstone_auth"));
    }
    Ok(digest_id(&format!("key:{api_key}")))
}

/// 账号的公开视图（不含凭据）。
pub fn view(secret: &Value) -> Result<Value> {
    let api_key = util::text(secret, &["apiKey", "api_key"]);
    let cookie = util::text(secret, &["cookie"]);
    let uid = util::text(secret, &["uid"]);
    let nickname = util::text(secret, &["nickname"]);
    let key_tail = tail(&api_key);
    let source = {
        let source = util::text(secret, &["source"]);
        if source.is_empty() {
            "manual".to_string()
        } else {
            source
        }
    };
    let name = if nickname.is_empty() {
        endpoints::LABEL.to_string()
    } else {
        format!("{}（{}）", endpoints::LABEL, nickname)
    };
    Ok(json!({
        "name": name,
        "nickname": nickname,
        "uid": uid,
        "keyTail": key_tail,
        "hasApiKey": !api_key.is_empty(),
        "hasCookie": !cookie.is_empty(),
        "canRefresh": false,
        "desktop": false,
        "available": true,
        "longLived": true,
        "source": source
    }))
}

/// 处理 `account.normalize`：校验凭据，必要时自动创建 API Key。
pub fn normalize(params: &Value) -> Result<Value> {
    let input = credentials::parse(params)?;
    let mut api_key = input.api_key.unwrap_or_default();
    let mut cookie = input.cookie.unwrap_or_default();
    let mut uid = String::new();
    let mut nickname = String::new();
    let mut source = "manual".to_string();

    // Cookie 失效但 API Key 有效时仍允许保存，仅放弃额度/签到能力。
    if !cookie.is_empty() {
        match cookie_value(&cookie, "uaa-token") {
            Some(uaa) => {
                match client::bearer_json("GET", endpoints::VALIDATE, &uaa, None, &[uaa.clone()]) {
                    Ok(identity) => {
                        uid = util::text(
                            &identity,
                            &["uid", "id", "user_id", "userId", "userCode", "username", "sub"],
                        );
                        nickname = util::text(
                            &identity,
                            &["nickname", "name", "display_name", "displayName", "username"],
                        );
                        source = "cookie_snapshot".to_string();
                    }
                    Err(error) if api_key.is_empty() => return Err(error),
                    Err(_) => cookie.clear(),
                }
            }
            None if api_key.is_empty() => {
                return Err(Error::http(400, "端砚 Cookie 中缺少 uaa-token").with_code("inkstone_auth"))
            }
            None => cookie.clear(),
        }
    }

    let validated_at = util::now()?;

    if api_key.is_empty() {
        if cookie.is_empty() {
            return Err(Error::http(400, "请粘贴端砚 API Key，或提供控制台 Cookie 以自动创建 API Key"));
        }
        let uaa = cookie_value(&cookie, "uaa-token").unwrap();
        let created = keys::create(&cookie, &uaa, &uid, input.name.as_deref())?;
        api_key = created.api_key;
        let secret = json!({
            "schema": 1,
            "apiKey": api_key,
            "cookie": cookie,
            "uid": uid,
            "nickname": nickname,
            "keyId": created.id,
            "keyName": created.name,
            "source": source,
            "validatedAt": validated_at
        });
        return normalize_result(secret);
    }

    keys::probe(&api_key)?;
    let secret = json!({
        "schema": 1,
        "apiKey": api_key,
        "cookie": cookie,
        "uid": uid,
        "nickname": nickname,
        "source": source,
        "validatedAt": validated_at
    });
    normalize_result(secret)
}

fn normalize_result(secret: Value) -> Result<Value> {
    let identity = identity(&secret)?;
    let public = view(&secret)?;
    Ok(json!({
        "identity": identity,
        "public": public,
        "secret": secret,
        "desktop": false
    }))
}

fn digest_id(text: &str) -> String {
    let digest = util::digest(text);
    format!("ink-{}", &digest[..16])
}

fn tail(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 4 {
        return text.to_string();
    }
    chars[chars.len() - 4..].iter().collect()
}