//! 与上下文无关的通用工具：文本/数字归一化、时间戳、摘要、随机串、脱敏。

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};
use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use sha2::{Digest, Sha256};

/// 当前 Unix 毫秒时间。
pub fn now() -> Result<i64> {
    Ok(sdk::now())
}

/// 把毫秒时间格式化为 `YYYY-MM-DD`（UTC）。
pub fn date(ms: i64) -> Result<String> {
    let date = DateTime::<Utc>::from_timestamp_millis(ms)
        .ok_or_else(|| Error::new("无效的时间戳"))?;
    Ok(date.format("%Y-%m-%d").to_string())
}

/// 从字符串、数字或对象 `{value}` 中取第一个非空文本。
pub fn text(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        let Some(item) = value.get(*key) else { continue };
        let found = match item {
            Value::String(text) => text.trim().to_string(),
            Value::Number(number) => number.to_string(),
            Value::Object(object) => object
                .get("value")
                .or_else(|| object.get("label"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
            _ => String::new(),
        };
        if !found.is_empty() {
            return found;
        }
    }
    String::new()
}

/// 从字符串、数字或对象 `{value}` 中取第一个可解析的浮点数。
pub fn number(value: &Value) -> Option<f64> {
    if let Some(number) = value.as_f64() {
        return Some(number);
    }
    if let Some(number) = value.as_str().and_then(|text| text.trim().parse::<f64>().ok()) {
        return Some(number);
    }
    value.get("value").and_then(Value::as_f64)
}

/// 把不同格式的时间归一化为 Unix 毫秒；秒级时间戳自动乘 1000。
pub fn timestamp(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_i64() {
        return Some(normalize_epoch(number));
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Some(date.timestamp_millis());
    }
    // 端砚 `credits/balance` 与墨点包返回的是北京时间文本（无时区），按 +08:00 解释。
    for format in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, format) {
            let offset = FixedOffset::east_opt(8 * 3600)?;
            if let Some(date) = naive.and_local_timezone(offset).single() {
                return Some(date.timestamp_millis());
            }
        }
    }
    if let Ok(number) = text.parse::<i64>() {
        return Some(normalize_epoch(number));
    }
    None
}

fn normalize_epoch(value: i64) -> i64 {
    if value > 10_000_000_000 {
        value
    } else {
        value.saturating_mul(1000)
    }
}

/// 稳定摘要（小写十六进制）。
pub fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// 向宿主申请随机字节并转成十六进制串，用于 Key 名称与 chunk id。
pub fn random_hex(length: usize) -> Result<String> {
    let request = json!({ "length": length.max(1) });
    let raw = sdk::host("random.bytes", request)?;
    let bytes = decode_random(&raw);
    if bytes.is_empty() {
        return Err(Error::new("宿主未返回随机数"));
    }
    let mut hex = String::new();
    for byte in bytes {
        hex.push_str(&format!("{:02x}", byte));
    }
    Ok(hex.chars().take(length).collect())
}

fn decode_random(value: &Value) -> Vec<u8> {
    let Some(text) = value.as_str() else { return Vec::new() };
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in text.trim().bytes() {
        if byte == b'=' {
            break;
        }
        let Some(index) = alphabet.iter().position(|item| *item == byte) else { continue };
        buffer = (buffer << 6) | index as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    out
}

/// 截断错误文本并把已知凭据替换为 `***`。
pub fn safe_text(text: &str, protected: &[String]) -> String {
    let mut out = text.chars().take(600).collect::<String>();
    for secret in protected {
        if secret.len() >= 8 {
            out = out.replace(secret, "***");
        }
    }
    out
}

/// usage 报告的数字显示格式：绝对值小于 0.005 取整，否则保留两位。
pub fn display(value: Option<f64>) -> String {
    let Some(value) = value else { return "-".to_string() };
    if value.abs() < 0.005 {
        "0".to_string()
    } else {
        format!("{:.2}", value)
    }
}