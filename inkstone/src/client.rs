//! 统一的 HTTP 调用与信封解包。
//!
//! 端砚控制台接口的认证有两套：
//! - `Bearer uaa-token`：额度、礼包、身份校验、免费发放。
//! - `Cookie: uaa-token=...`：Key 列表/创建/删除（Bearer 会被拒绝并返回 -10002）。

use agent2api_wasm_sdk::{self as sdk, json, Result, Value};

use crate::{endpoints, errors};

/// 读取响应体并解析 JSON；4xx/5xx 的错误体也要保留，不能被 SDK 的 `json()` 拒绝。
pub fn response_json(response: sdk::http::Response) -> Value {
    let bytes = response.bytes(8 * 1024 * 1024).unwrap_or_default();
    serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}))
}

fn headers_common() -> Value {
    json!({
        "Accept": "application/json",
        "Content-Type": "application/json",
        "User-Agent": endpoints::UA,
        "Origin": endpoints::CONSOLE,
        "Referer": format!("{}/", endpoints::CONSOLE)
    })
}

/// 解开 `{code:0,data:...}` / `{result:...}` 信封；没有信封时返回原值。
pub fn unwrap_data(value: Value) -> Value {
    value
        .get("data")
        .or_else(|| value.get("result"))
        .cloned()
        .unwrap_or(value)
}

fn finish(status: u16, value: Value, protected: &[String]) -> Result<Value> {
    if !(200..300).contains(&status) || errors::failed(&value) {
        return Err(errors::upstream(status, &value, protected));
    }
    Ok(unwrap_data(value))
}

/// 以 `Bearer` 访问控制台接口。
pub fn bearer_json(
    method: &str,
    path: &str,
    token: &str,
    body: Option<&Value>,
    protected: &[String],
) -> Result<Value> {
    let mut headers = headers_common();
    headers["Authorization"] = json!(format!("Bearer {token}"));
    // 参考实现（Johorion/src/inkstone.mjs）对所有接口同时带 Bearer 与 Cookie；
    // `/keys` 只认 Cookie，额度接口只认 Bearer，同时发送可兼容两类接口。
    headers["Cookie"] = json!(format!("uaa-token={token}"));
    let response = sdk::http::open_timeout(
        method,
        &format!("{}{}", endpoints::CONSOLE, path),
        headers,
        body,
        20_000,
    )?;
    let status = response.status;
    let value = response_json(response);
    finish(status, value, protected)
}

/// 以 `Bearer` 访问 Token Plan 网关。
pub fn api_json(
    method: &str,
    path: &str,
    api_key: &str,
    body: Option<&Value>,
    protected: &[String],
) -> Result<Value> {
    let headers = json!({
        "Authorization": format!("Bearer {api_key}"),
        "Accept": "application/json",
        "Content-Type": "application/json",
        "User-Agent": endpoints::UA
    });
    let response = sdk::http::open_timeout(
        method,
        &format!("{}{}", endpoints::API, path),
        headers,
        body,
        30_000,
    )?;
    let status = response.status;
    let value = response_json(response);
    finish(status, value, protected)
}

/// 读取公开模型元数据（无需鉴权）。
pub fn console_public() -> Result<Value> {
    let response = sdk::http::open_timeout(
        "GET",
        &format!(
            "{}{}?page=1&page_size=50",
            endpoints::CONSOLE,
            endpoints::PUBLIC_MODELS
        ),
        headers_common(),
        None,
        20_000,
    )?;
    let status = response.status;
    let value = response_json(response);
    finish(status, value, &[])
}