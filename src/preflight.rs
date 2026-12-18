//! 图片预检与请求形状修正。
//!
//! 端砚 Token Plan 的限制（来自官方文档）：
//! - 单次请求 ≤ 100 张图片。
//! - 单张解码后 ≤ 10 MB，总计 ≤ 40 MB。
//! - 仅支持 PNG / JPEG / WebP / GIF / BMP。
//! - 不支持思考强度档位（reasoning/reasoning_effort/thinking/output_config.effort）。
//!
//! 预检失败时返回 400 形状错误（`invalid_media`），宿主可据此切换下一个 Provider。

use agent2api_wasm_sdk::{json, Error, Result, Value};

const MAX_IMAGES: usize = 100;
const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 40 * 1024 * 1024;
const ALLOWED: [&str; 5] = ["image/png", "image/jpeg", "image/webp", "image/gif", "image/bmp"];
const BAD_EXTENSIONS: [&str; 8] = ["svg", "svgz", "tiff", "tif", "heic", "heif", "avif", "ico"];

/// 就地修正请求体：移除不支持的字段、补齐 detail、检查图片数量/大小/格式。
pub fn rewrite(fields: &mut serde_json::Map<String, Value>) -> Result<()> {
    fields.remove("reasoning");
    fields.remove("reasoning_effort");
    fields.remove("thinking");
    if let Some(config) = fields.get_mut("output_config").and_then(Value::as_object_mut) {
        config.remove("effort");
    }

    let Some(messages) = fields.get_mut("messages").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let mut count = 0usize;
    let mut total = 0usize;
    for message in messages.iter_mut() {
        let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in content.iter_mut() {
            if part.get("type").and_then(Value::as_str) != Some("image_url") {
                continue;
            }
            count += 1;
            if count > MAX_IMAGES {
                return Err(invalid("单次请求图片数量超过 100 张"));
            }
            let Some(image) = part.get_mut("image_url") else { continue };
            let url = if let Some(text) = image.as_str() {
                let text = text.to_string();
                *image = json!({ "url": text });
                image["url"].as_str().unwrap_or("").to_string()
            } else {
                image.get("url").and_then(Value::as_str).unwrap_or("").to_string()
            };
            if image.is_object() && image.get("detail").is_none() {
                image["detail"] = json!("auto");
            }
            if url.is_empty() {
                return Err(invalid("图片地址为空"));
            }
            if let Some(rest) = url.strip_prefix("data:") {
                let Some((meta, payload)) = rest.split_once(',') else {
                    return Err(invalid("图片 data URL 格式异常"));
                };
                let mime = meta.strip_suffix(";base64").unwrap_or(meta).trim().to_ascii_lowercase();
                let mime = if mime == "image/jpg" {
                    "image/jpeg".to_string()
                } else {
                    mime
                };
                if !ALLOWED.contains(&mime.as_str()) {
                    return Err(invalid(&format!(
                        "不支持的图片类型 {mime}，仅支持 PNG/JPEG/WebP/GIF/BMP"
                    )));
                }
                let bytes = decoded_bytes(payload);
                if bytes > MAX_IMAGE_BYTES {
                    return Err(invalid("单张图片超过 10 MB"));
                }
                total = total.saturating_add(bytes);
                if total > MAX_TOTAL_BYTES {
                    return Err(invalid("图片总大小超过 40 MB"));
                }
            } else if url.starts_with("http://") || url.starts_with("https://") {
                if bad_extension(&url) {
                    return Err(invalid(
                        "图片扩展名不支持，请改用 PNG/JPEG/WebP/GIF/BMP 或 data URL",
                    ));
                }
            } else {
                return Err(invalid("图片地址必须是 data URL 或 http(s) URL"));
            }
        }
    }
    Ok(())
}

fn invalid(message: &str) -> Error {
    Error::http(400, format!("extra inputs are not permitted: {message}"))
        .with_code("invalid_media")
}

/// base64 解码后的字节数（不真正解码）。
fn decoded_bytes(payload: &str) -> usize {
    let padding = payload
        .as_bytes()
        .iter()
        .rev()
        .take_while(|byte| **byte == b'=')
        .count()
        .min(2);
    (payload.len() * 3 / 4).saturating_sub(padding)
}

fn bad_extension(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let extension = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    BAD_EXTENSIONS.contains(&extension.as_str())
}