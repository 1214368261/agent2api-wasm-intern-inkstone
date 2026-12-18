//! 插件设置：宿主 `settings.schema.v1` 声明与运行时读取。
//!
//! 设置项：
//! - `channel`：`client`（默认）为桌面客户端协议通道，单价更低，需要 uaa-token；
//!   `api_key` 为 Token Plan API Key 通道（OpenAI 兼容 `/v1/chat/completions`）。
//! - `invite`：可选的邀请码 / 邀请链接，仅用于手机号未注册时的注册引导。
//!
//! 宿主不会在设置变更后自动刷新模型目录，因此 `models` 模块会把通道写入目录元数据，
//! 发现通道变化时忽略旧缓存并回退到对应通道的内置清单。

use agent2api_wasm_sdk::{self as sdk, json, Value};

pub const CHANNEL_KEY: &str = "channel";
pub const CHANNEL_CLIENT: &str = "client";
pub const CHANNEL_API_KEY: &str = "api_key";
pub const INVITE_KEY: &str = "invite";

/// 端砚注册落地页基址；邀请参数放在查询串中。
const INVITE_BASE: &str = "https://discovery.intern-ai.org.cn/chat/";
/// 端砚邀请活动标识，与官网邀请链接保持一致。
const INVITE_ACTIVITY: &str = "inkstone-invite";

/// 读取当前通道；未配置或值非法时回退到默认客户端通道。
pub fn channel() -> String {
    match sdk::settings::get(CHANNEL_KEY) {
        Ok(Value::String(value)) if value.trim() == CHANNEL_API_KEY => CHANNEL_API_KEY.to_string(),
        _ => CHANNEL_CLIENT.to_string(),
    }
}

/// 当前是否使用 API Key 通道。
pub fn is_api_key() -> bool {
    channel() == CHANNEL_API_KEY
}

/// 读取邀请配置并规范化为注册链接。
///
/// 返回值用于手机号未注册时的提示文案：
/// - 完整 `http(s)://` 链接原样返回；
/// - 查询串形式（含 `inviterUserId=` / `inviterUsername=` / `inviteActivity=`）拼到端砚注册页；
/// - 普通邀请码：`OpenXLab-` 开头按 `inviterUsername` 拼接，其余按 `inviterUserId` 拼接。
///
/// 未配置、空白、超长（>2048 字节）或包含空白/控制字符时返回 `None`。
pub fn invite_link() -> Option<String> {
    match sdk::settings::get(INVITE_KEY) {
        Ok(Value::String(value)) => normalize_invite(&value),
        _ => None,
    }
}

/// 将设置值规范化为注册链接；纯函数，便于单元测试。
pub fn normalize_invite(value: &str) -> Option<String> {
    let raw = value.trim();
    if raw.is_empty()
        || raw.len() > 2048
        || raw
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    if raw.starts_with("https://") || raw.starts_with("http://") {
        return Some(raw.to_string());
    }
    let query = if raw.contains("inviterUserId=")
        || raw.contains("inviterUsername=")
        || raw.contains("inviteActivity=")
    {
        raw.trim_start_matches('?').to_string()
    } else if raw.starts_with("OpenXLab-") {
        format!(
            "inviterUsername={}&inviteActivity={INVITE_ACTIVITY}",
            encode_component(raw)
        )
    } else {
        format!(
            "inviterUserId={}&inviteActivity={INVITE_ACTIVITY}",
            encode_component(raw)
        )
    };
    Some(format!("{INVITE_BASE}?{query}"))
}

/// 对查询参数值做最小百分号编码：仅保留 RFC 3986 unreserved 字符。
fn encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// 设置分组（与 `settings_schema` 同级）。
pub fn group() -> Value {
    json!({ "label": "书生·端砚" })
}

/// 设置声明：随 `init` 元数据返回。
pub fn schema() -> Value {
    json!({
        "version": 1,
        "title": "书生·端砚",
        "description": "选择对话请求使用的端砚通道；可配置新用户注册引导使用的邀请码或邀请链接。",
        "fields": [
            {
                "key": CHANNEL_KEY,
                "label": "通道",
                "description": "客户端协议通道单价更低（约 1/25），使用 uaa-token；API Key 通道使用 sk- 长期凭据，支持每月签到与 SystemOne 决策模型。",
                "type": "select",
                "default": CHANNEL_CLIENT,
                "options": [
                    { "value": CHANNEL_CLIENT, "label": "客户端协议通道（默认，价格更低）" },
                    { "value": CHANNEL_API_KEY, "label": "API Key 通道（长期凭据，支持签到）" }
                ]
            },
            {
                "key": INVITE_KEY,
                "label": "邀请码 / 邀请链接",
                "description": "仅用于手机号未注册时的注册引导：可粘贴完整邀请链接（https://...），也可只填邀请码或用户 ID（OpenXLab- 开头按 inviterUsername 拼接，其余按 inviterUserId 拼接）；留空则提示官网默认注册地址。",
                "type": "string",
                "default": "",
                "trim": true,
                "max_length": 2048
            }
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_full_link_is_kept() {
        let link = "https://discovery.intern-ai.org.cn/chat/?inviterUserId=864900418&inviterUsername=OpenXLab-04HPRqUA1&inviteActivity=inkstone-invite";
        assert_eq!(normalize_invite(link).as_deref(), Some(link));
    }

    #[test]
    fn invite_code_builds_registration_link() {
        assert_eq!(
            normalize_invite("864900418").as_deref(),
            Some("https://discovery.intern-ai.org.cn/chat/?inviterUserId=864900418&inviteActivity=inkstone-invite")
        );
        assert_eq!(
            normalize_invite("OpenXLab-04HPRqUA1").as_deref(),
            Some("https://discovery.intern-ai.org.cn/chat/?inviterUsername=OpenXLab-04HPRqUA1&inviteActivity=inkstone-invite")
        );
        assert_eq!(
            normalize_invite("?inviterUserId=1&inviterUsername=a").as_deref(),
            Some("https://discovery.intern-ai.org.cn/chat/?inviterUserId=1&inviterUsername=a")
        );
    }

    #[test]
    fn invite_empty_or_invalid_is_ignored() {
        assert_eq!(normalize_invite(""), None);
        assert_eq!(normalize_invite("   "), None);
        assert_eq!(normalize_invite("a b"), None);
        assert_eq!(normalize_invite(&"x".repeat(2049)), None);
    }
}
