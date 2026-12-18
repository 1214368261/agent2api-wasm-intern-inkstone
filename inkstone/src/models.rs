//! 模型目录：端砚 live `/v1/models` 与公开元数据合并，冷启动时用内置清单兜底。
//!
//! 聊天清单以 live 为准（它代表该 API Key 真正可用的模型）；公开目录补齐上下文、
//! 输入类型、价格与能力；两者都缺时退回内置清单，绝不估算未公开的上下文。

use agent2api_wasm_sdk::{json, Result, Value};

use crate::{account, client, endpoints, util};

const DEFAULT_OUTPUT: u64 = 32_768;
/// 公开元数据缺失时的保守上下文长度，参考 magpie-intern-tokenplan 的 `unknownContextTokens`。
const UNKNOWN_CONTEXT: u64 = 32_768;

/// 内置兜底清单，仅在无法读取 live 模型时展示。
pub fn default_models() -> Vec<Value> {
    boot_rows()
}

fn boot_rows() -> Vec<Value> {
    let rows: [(&str, u64, bool, bool, bool, bool, f64); 8] = [
        ("Agents-A1", 262_144, false, true, true, true, 0.0),
        ("Atria-Dawn", 524_288, false, false, false, false, -1.0),
        ("Sage-A1.5", 524_288, false, true, true, true, 0.0),
        ("intern-s2", 262_144, false, true, true, true, 0.0),
        ("deepseek-v4.1-flash-1017", 1_048_576, true, true, true, false, 1.0),
        ("glm-5.3", 1_048_576, true, true, false, false, 8.0),
        ("minimax-m3", 1_048_576, true, true, false, false, 2.1),
        ("qwen3.8-27b", 262_144, true, true, true, false, 0.8),
    ];
    rows.iter()
        .map(|(id, context, reasoning, tool, images, free, rate)| {
            let mut row = json!({
                "id": id,
                "name": id,
                "supportsToolCall": tool,
                "supportsReasoning": reasoning,
                "supportsImages": images,
                "contextWindow": context,
                "maxOutputTokens": DEFAULT_OUTPUT,
                "source": "builtin",
                "verified": false
            });
            if *free {
                row["free"] = json!(true);
                row["rate"] = json!(0.0);
            } else if *rate >= 0.0 {
                row["rate"] = json!(rate);
            }
            row
        })
        .collect()
}

/// 读取模型列表。没有账号时返回内置清单。
pub fn list() -> Result<Value> {
    let api_key = account::current()
        .ok()
        .and_then(|account| account.api_key().ok());
    let (rows, remote, message) = match api_key {
        Some(api_key) => match fetch(&api_key) {
            Ok((rows, remote)) => (rows, remote, None),
            Err(error) => (boot_rows(), false, Some(error.message)),
        },
        None => (boot_rows(), false, None),
    };
    let refreshed_at = if remote { util::now().unwrap_or(0) } else { 0 };
    let mut result = json!({
        "models": rows,
        "meta": { "remote": remote, "refreshed_at": refreshed_at }
    });
    if let Some(message) = message {
        result["meta"]["message"] = json!(message);
    }
    Ok(result)
}

/// 强制刷新（与 list 相同，但附刷新计数）。
pub fn refresh() -> Result<Value> {
    let mut result = list()?;
    result["refreshed"] = json!(result["meta"]["remote"].as_bool().unwrap_or(false));
    result["count"] = json!(result["models"].as_array().map(Vec::len).unwrap_or(0));
    Ok(result)
}

/// 某模型的最大输出 token；未知模型按平台默认 32768 截断。
pub fn output_cap(model: &str) -> Option<u64> {
    boot_rows()
        .into_iter()
        .find(|row| row["id"] == json!(model))
        .and_then(|row| row["maxOutputTokens"].as_u64())
        .or(Some(DEFAULT_OUTPUT))
}

fn fetch(api_key: &str) -> Result<(Vec<Value>, bool)> {
    let protected = vec![api_key.to_string()];
    let live = client::api_json("GET", endpoints::MODELS, api_key, None, &protected)?;
    let public = client::console_public().unwrap_or(Value::Null);
    let public_models = array_of(&public, &["models", "items", "list"]);
    let live_models = array_of(&live, &["models", "items", "list"]);
    let boot = boot_rows();
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for item in &live_models {
        let id = util::text(item, &["id", "model_id", "model"]);
        // 只认 `/models` 的 `data[].id`：保持大小写、去重；决策模型不进聊天清单。
        if id.is_empty()
            || id.chars().count() > 256
            || !seen.insert(id.clone())
            || is_decision_like(&id)
        {
            continue;
        }
        if let Some(meta) = public_models
            .iter()
            .find(|meta| util::text(meta, &["id", "model_id"]) == id)
        {
            rows.push(from_public(&id, meta));
        } else if let Some(row) = boot.iter().find(|row| row["id"] == json!(id)) {
            rows.push(row.clone());
        } else {
            rows.push(generic(&id));
        }
    }
    // 成功但 `data` 为空表示账号确实没有可用模型，不恢复快照、也不注入决策模型。
    if !rows.is_empty() {
        rows.push(decision_row());
    }
    Ok((rows, true))
}

/// 决策类模型（SystemOne / jev-* / intern-decision-*）不参与聊天列表。
fn is_decision_like(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    if lower.starts_with("jev-") || lower.starts_with("intern-decision") {
        return true;
    }
    for prefix in ["systemone", "system-one", "system_one", "system one"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if rest.is_empty() || rest.starts_with(&['-', '_', ' '][..]) {
                return true;
            }
        }
    }
    false
}

fn array_of(value: &Value, keys: &[&str]) -> Vec<Value> {
    if let Some(array) = value.as_array() {
        return array.clone();
    }
    for &key in keys {
        if let Some(array) = value.get(key).and_then(Value::as_array) {
            return array.clone();
        }
    }
    Vec::new()
}

fn from_public(id: &str, meta: &Value) -> Value {
    let name = {
        let name = util::text(meta, &["display_name", "display_name_en", "name"]);
        if name.is_empty() {
            id.to_string()
        } else {
            name
        }
    };
    let context = util::number(&meta["context_length"])
        .map(|value| value as u64)
        .unwrap_or(UNKNOWN_CONTEXT);
    let capabilities = meta["capabilities"].as_array().cloned().unwrap_or_default();
    let capability_text = capabilities
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .or_else(|| item.get("name").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(",")
        .to_ascii_lowercase();
    let reasoning = capability_text.contains("深度思考") || capability_text.contains("reasoning");
    let tool = capability_text.contains("工具调用") || capability_text.contains("tool calling");
    let inputs = meta["input_types"].as_array().cloned().unwrap_or_default();
    let images = inputs
        .iter()
        .filter_map(Value::as_str)
        .any(|kind| matches!(kind, "image" | "image_url" | "vision"));
    let input_price = util::number(&meta["input_uncached_price"])
        .or_else(|| util::number(&meta["input_price"]));
    let output_price = util::number(&meta["output_price"]);
    let free = input_price == Some(0.0) && output_price == Some(0.0);
    let rate = input_price
        .map(|price| ((price / 1000.0) * 10.0).round() / 10.0)
        .unwrap_or(0.0);
    let mut row = json!({
        "id": id,
        "name": name,
        "supportsToolCall": tool,
        "supportsReasoning": reasoning,
        "supportsImages": images,
        "contextWindow": context,
        "maxOutputTokens": DEFAULT_OUTPUT,
        "source": "remote",
        "verified": false,
        "rate": rate
    });
    if free {
        row["free"] = json!(true);
        row["rate"] = json!(0.0);
    }
    row
}

fn generic(id: &str) -> Value {
    json!({
        "id": id,
        "name": id,
        "supportsToolCall": true,
        "supportsReasoning": true,
        "supportsImages": true,
        "contextWindow": UNKNOWN_CONTEXT,
        "maxOutputTokens": DEFAULT_OUTPUT,
        "source": "remote",
        "verified": false
    })
}

fn decision_row() -> Value {
    json!({
        "id": endpoints::DECISION_MODEL,
        "name": "Intern Decision 4B · SystemOne",
        "supportsToolCall": false,
        "supportsReasoning": false,
        "supportsImages": false,
        "contextWindow": 32768,
        "maxOutputTokens": 4096,
        "source": "builtin",
        "verified": false,
        "description": "OpenAI 兼容转发到端砚 SystemOne 决策接口"
    })
}