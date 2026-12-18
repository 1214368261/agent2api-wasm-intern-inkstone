//! 与上下文无关的通用工具：文本/数字归一化、时间戳、摘要、随机串、脱敏。
//!
//! 不依赖额外日期库：仅用 UTC 民用日历换算处理 `YYYY-MM-DD` 与北京时间文本，
//! 保证离线可构建并减少 WASM 体积。

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};
use sha2::{Digest, Sha256};

/// 当前 Unix 毫秒时间。
pub fn now() -> Result<i64> {
    Ok(sdk::now())
}

/// 把毫秒时间格式化为 `YYYY-MM-DD`（UTC）。
pub fn date(ms: i64) -> Result<String> {
    let days = ms.div_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    Ok(format!("{year:04}-{month:02}-{day:02}"))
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
///
/// 支持整数/数字字符串、RFC3339（含时区偏移）、以及端砚 `credits/balance` 与
/// 墨点包返回的北京时间文本（无时区，按 +08:00 解释）。
pub fn timestamp(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_i64() {
        return Some(normalize_epoch(number));
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(ms) = parse_rfc3339(text) {
        return Some(ms);
    }
    for format in [DateTimeFormat::Seconds, DateTimeFormat::Minutes, DateTimeFormat::TSeconds] {
        if let Some(ms) = parse_beijing(text, format) {
            return Some(ms);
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

#[derive(Clone, Copy)]
enum DateTimeFormat {
    Seconds,
    Minutes,
    TSeconds,
}

/// 解析 RFC3339 时间文本（`YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)`）。
fn parse_rfc3339(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ') {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: u32 = text.get(5..7)?.parse().ok()?;
    let day: u32 = text.get(8..10)?.parse().ok()?;
    let hour: u32 = text.get(11..13)?.parse().ok()?;
    let minute: u32 = text.get(14..16)?.parse().ok()?;
    let second: u32 = text.get(17..19)?.parse().ok()?;
    let mut rest = text.get(19..)?;
    let mut millis = 0i64;
    if let Some(after) = rest.strip_prefix('.') {
        let digits: String = after.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        let padded = format!("{:0<3}", digits.chars().take(3).collect::<String>());
        millis = padded.parse().ok()?;
        rest = &after[digits.len()..];
    }
    let offset_seconds = if rest.starts_with('Z') || rest.starts_with('z') {
        0i64
    } else if rest.starts_with('+') || rest.starts_with('-') {
        let sign = if rest.starts_with('-') { -1i64 } else { 1i64 };
        let zone = &rest[1..];
        let (zh, zm) = if zone.len() >= 5 && zone.as_bytes()[2] == b':' {
            (&zone[0..2], &zone[3..5])
        } else if zone.len() >= 4 {
            (&zone[0..2], &zone[2..4])
        } else {
            return None;
        };
        let zh: i64 = zh.parse().ok()?;
        let zm: i64 = zm.parse().ok()?;
        sign * (zh * 3600 + zm * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day)?;
    let seconds = days.checked_mul(86_400)?
        + i64::from(hour) * 3600
        + i64::from(minute) * 60
        + i64::from(second)
        - offset_seconds;
    seconds.checked_mul(1000)?.checked_add(millis)
}

/// 解析不带时区的北京时间文本，按 UTC+8 换算为 Unix 毫秒。
fn parse_beijing(text: &str, format: DateTimeFormat) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 16 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let separator = bytes[10];
    match format {
        DateTimeFormat::TSeconds if separator != b'T' && separator != b't' => return None,
        DateTimeFormat::Seconds | DateTimeFormat::Minutes if separator != b' ' && separator != b'T' && separator != b't' => return None,
        _ => {}
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: u32 = text.get(5..7)?.parse().ok()?;
    let day: u32 = text.get(8..10)?.parse().ok()?;
    let hour: u32 = text.get(11..13)?.parse().ok()?;
    let minute: u32 = text.get(14..16)?.parse().ok()?;
    let second: u32 = match format {
        DateTimeFormat::Minutes => 0,
        _ => {
            if bytes.get(16) != Some(&b':') {
                return None;
            }
            text.get(17..19)?.parse().ok()?
        }
    };
    if bytes.len() > 19 && matches!(format, DateTimeFormat::Seconds | DateTimeFormat::TSeconds) {
        // 仅接受空白结尾，避免把带时区文本误按北京时间解释。
        if !text[19..].trim().is_empty() {
            return None;
        }
    }
    let days = days_from_civil(year, month, day)?;
    let seconds = days.checked_mul(86_400)?
        + i64::from(hour) * 3600
        + i64::from(minute) * 60
        + i64::from(second)
        - 8 * 3600;
    seconds.checked_mul(1000)
}

/// 民用日期（公历）转自 1970-01-01 起的天数；`month` 为 1..=12。
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// 自 1970-01-01 起的天数转公历 (年, 月, 日)。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year, month as u32, day as u32)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_dates() {
        assert_eq!(date(0).unwrap(), "1970-01-01");
        assert_eq!(date(1_700_000_000_000).unwrap(), "2023-11-14");
        assert_eq!(days_from_civil(2024, 2, 29), Some(19_782));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    #[test]
    fn parse_timestamps() {
        assert_eq!(timestamp(&json!("2024-01-01 08:00:00")), Some(1_704_067_200_000));
        assert_eq!(timestamp(&json!("2024-01-01T00:00:00Z")), Some(1_704_067_200_000));
        assert_eq!(timestamp(&json!("2024-01-01T08:00:00+08:00")), Some(1_704_067_200_000));
        assert_eq!(timestamp(&json!(1_704_067_200)), Some(1_704_067_200_000));
    }
}
