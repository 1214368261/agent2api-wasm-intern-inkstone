//! 插件设置：宿主 `settings.schema.v1` 声明与运行时读取。
//!
//! 设置项：
//! - `channel`：`client`（默认）为桌面客户端协议通道，单价更低，需要 uaa-token；
//!   `api_key` 为 Token Plan API Key 通道（OpenAI 兼容 `/v1/chat/completions`）；
//!   `auto` 为自动模式：优先客户端通道，登录态缺失或过期时自动降级到 API Key 通道。
//! - `invite`：可选的邀请码 / 邀请链接，仅用于手机号未注册时的注册引导。
//!
//! 宿主不会在设置变更后自动刷新模型目录，因此 `models` 模块会把实际生效的通道写入目录
//! 元数据，发现通道变化时忽略旧缓存并回退到对应通道的内置清单。

use agent2api_wasm_sdk::{self as sdk, json, Value};

pub const CHANNEL_KEY: &str = "channel";
pub const CHANNEL_CLIENT: &str = "client";
pub const CHANNEL_API_KEY: &str = "api_key";
/// 自动模式：优先客户端通道，登录态缺失或过期时自动降级到 API Key 通道。
pub const CHANNEL_AUTO: &str = "auto";
pub const INVITE_KEY: &str = "invite";

/// 端砚注册落地页基址；邀请参数放在查询串中。
const INVITE_BASE: &str = "https://discovery.intern-ai.org.cn/chat/";
/// 端砚邀请活动标识，与官网邀请链接保持一致。
const INVITE_ACTIVITY: &str = "inkstone-invite";

/// 将设置值解析为通道名；未配置、空白或非法值回退到默认客户端通道。
pub fn parse_channel(value: &str) -> String {
    match value.trim() {
        CHANNEL_API_KEY => CHANNEL_API_KEY.to_string(),
        CHANNEL_AUTO => CHANNEL_AUTO.to_string(),
        _ => CHANNEL_CLIENT.to_string(),
    }
}

/// 读取当前配置的通道（`client` / `auto` / `api_key`）。
pub fn channel() -> String {
    match sdk::settings::get(CHANNEL_KEY) {
        Ok(Value::String(value)) => parse_channel(&value),
        _ => CHANNEL_CLIENT.to_string(),
    }
}

/// 当前是否显式配置为 API Key 通道。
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
                "description": "客户端协议通道走 /api/orbit/v1/local-agent/*（uaa-token，单价约为 API Key 通道的 1/25，支持工具调用与图片）；API Key 通道走 discovery-api.intern-ai.org.cn/v1/chat/completions（sk- 长期凭据，支持每月签到与 SystemOne 决策模型）；自动模式在登录态缺失或过期时改用 API Key 通道（按 API Key 单价计费），有可用登录态时仍优先客户端通道。",
                "type": "select",
                "default": CHANNEL_CLIENT,
                "options": [
                    { "value": CHANNEL_CLIENT, "label": "客户端协议通道（默认，单价更低，需要 uaa-token）" },
                    { "value": CHANNEL_AUTO, "label": "自动（客户端优先，登录态不可用时切 API Key）" },
                    { "value": CHANNEL_API_KEY, "label": "API Key 通道（长期凭据，支持签到，单价较高）" }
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
    fn channel_parsing_falls_back_to_client() {
        assert_eq!(parse_channel("client"), CHANNEL_CLIENT);
        assert_eq!(parse_channel(" api_key "), CHANNEL_API_KEY);
        assert_eq!(parse_channel("auto"), CHANNEL_AUTO);
        assert_eq!(parse_channel(""), CHANNEL_CLIENT);
        assert_eq!(parse_channel("unknown"), CHANNEL_CLIENT);
    }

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
