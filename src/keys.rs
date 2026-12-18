//! 端砚控制台 API Key 的创建与探活。
//!
//! Key 名称格式 `ink-<host4>-<acct4>-<rand4>`，18 字符，最多 10 个/账号。
//! 创建接口只返回一次明文；建完需用 `/v1/models` 探活，网关生效有数秒延迟。

use agent2api_wasm_sdk::{self as sdk, json, Error, Result};

use crate::{client, endpoints, errors, util};

pub struct Created {
    pub id: String,
    pub name: String,
    pub api_key: String,
}

/// 用控制台 Cookie 创建并验证一个 API Key。
pub fn create(cookie: &str, uaa: &str, uid: &str, requested: Option<&str>) -> Result<Created> {
    let protected = vec![cookie.to_string(), uaa.to_string()];
    let base_name = match requested.map(str::trim) {
        Some(name) if !name.is_empty() && name.chars().count() <= 20 => name.to_string(),
        _ => key_name(uaa, uid)?,
    };
    let mut last = None;
    for attempt in 0..2 {
        let name = if attempt == 0 {
            base_name.clone()
        } else {
            format!("{}-{}", base_name.chars().take(16).collect::<String>(), util::random_hex(2)?)
        };
        match create_once(cookie, uaa, &name, &protected) {
            Ok(created) => return Ok(created),
            Err(error)
                if matches!(error.upstream_code, Some(-15109 | -15108)) =>
            {
                last = Some(error);
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| Error::http(502, "端砚创建 API Key 失败")))
}

fn create_once(cookie: &str, uaa: &str, name: &str, protected: &[String]) -> Result<Created> {
    let headers = json!({
        "Accept": "application/json",
        "Content-Type": "application/json",
        "User-Agent": endpoints::UA,
        "Origin": endpoints::CONSOLE,
        "Referer": format!("{}/", endpoints::CONSOLE),
        "Cookie": cookie,
        "Authorization": format!("Bearer {uaa}"),
        "Idempotency-Key": format!("ink-{}", util::random_hex(16)?)
    });
    let body = json!({ "name": name });
    let response = sdk::http::open_timeout(
        "POST",
        &format!("{}{}", endpoints::CONSOLE, endpoints::KEYS),
        headers,
        Some(&body),
        20_000,
    )?;
    let status = response.status;
    let value = client::response_json(response);
    if !(200..300).contains(&status) || errors::failed(&value) {
        let mut error = errors::upstream(status, &value, protected);
        // 仅识别官方上限错误码/文案并给出明确处理指引，不按名称前缀批量删除 Key，避免误删用户其它 Key。
        if matches!(error.upstream_code, Some(-15110 | -15100))
            || error.message.contains("上限")
            || error.message.to_ascii_lowercase().contains("limit")
        {
            error.code = Some("inkstone_key_limit".to_string());
            error.message = format!(
                "端砚控制台 API Key 数量已达上限（每账号最多 10 把）：请前往端砚控制台 {} 删除不用的 Key，或在插件中粘贴已有 API Key 后重试",
                endpoints::CONSOLE
            );
        }
        return Err(error);
    }
    let data = client::unwrap_data(value);
    let api_key = util::text(&data, &["key", "api_key", "apiKey", "token", "secret"]);
    if api_key.is_empty() {
        return Err(Error::http(502, "端砚创建 API Key 成功但未返回明文，请手动粘贴 API Key")
            .with_code("inkstone_key_missing"));
    }
    probe(&api_key)?;
    Ok(Created {
        id: util::text(&data, &["id", "key_id", "keyId"]),
        name: name.to_string(),
        api_key,
    })
}

fn key_name(uaa: &str, uid: &str) -> Result<String> {
    let host = util::digest(&format!("host:{uaa}"));
    let account = util::digest(&format!("acct:{uid}"));
    let random = util::random_hex(4)?;
    Ok(format!("ink-{}-{}-{}", &host[..4], &account[..4], random))
}

/// 用 `/v1/models` 探活。
///
/// 新 Key 在网关生效需要几秒，401/403 先按"还没生效"重试（参考实现给的是
/// 0/1.5/3/4.5/6 秒共 5 次，合计约 15 秒）。
/// 网关鉴权在前：错误的 Key 会先拿到 401；一旦过了鉴权但模型目录返回 5xx
/// （实测有 503），说明 Key 本身有效，只是目录服务暂不可用——重试几次后
/// 按参考实现的做法不再视为拒绝。
pub fn probe(api_key: &str) -> Result<()> {
    let headers = json!({
        "Authorization": format!("Bearer {api_key}"),
        "Accept": "application/json",
        "User-Agent": endpoints::UA
    });
    let mut auth_error = None;
    let mut transient = None;
    for delay in [0u64, 1500, 3000, 4500, 6000] {
        if delay > 0 {
            let _ = sdk::sleep(delay);
        }
        let response = sdk::http::open_timeout(
            "GET",
            &format!("{}{}", endpoints::API, endpoints::MODELS),
            headers.clone(),
            None,
            20_000,
        )?;
        let status = response.status;
        if (200..300).contains(&status) {
            return Ok(());
        }
        if status == 401 || status == 403 {
            auth_error = Some(Error::http(401, "端砚 API Key 未通过验证").with_code("inkstone_auth"));
            continue;
        }
        if status == 429 || status >= 500 {
            transient = Some(status);
            continue;
        }
        return Err(Error::http(502, format!("端砚 API Key 探活失败（HTTP {status}）")));
    }
    if let Some(error) = auth_error {
        return Err(error);
    }
    if transient.is_some() {
        // 已通过鉴权，仅目录服务暂不可用：Key 有效，不阻断登录。
        return Ok(());
    }
    Err(Error::http(502, "端砚 API Key 探活失败"))
}