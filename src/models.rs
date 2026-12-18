//! 模型目录：按设置中的通道（客户端协议 / API Key）返回对应清单。
//!
//! - 客户端通道：刷新 `/api/orbit/v1/local-agent/models`（Bearer uaa-token + id: ssoUid），
//!   静态兜底为 2026-12-18 快照。
//! - API Key 通道：live `/v1/models` 与公开元数据合并，兜底为内置清单。
//! 两条通道都额外暴露 `intern-decision-4b`（SystemOne 决策模型）。
//! 缓存元数据带 `channel` 字段，切换设置后旧通道的缓存会被忽略。

use std::collections::{BTreeSet, HashSet};

use agent2api_wasm_sdk::{self as sdk, json, Result, Value};

use crate::{account, api, client, endpoints, settings, util};

const TTL_MS: i64 = 10 * 60 * 1000;
const DEFAULT_OUTPUT: u64 = 32_768;
/// 公开元数据缺失时的保守上下文长度。
const UNKNOWN_CONTEXT: u64 = 32_768;

fn model_entry(
    id: &str,
    name: &str,
    context: u64,
    max_output: u64,
    tools: bool,
    reasoning: bool,
    images: bool,
) -> Value {
    let mut model = json!({
        "id": id,
        "name": name,
        "supportsToolCall": tools,
        "supportsReasoning": reasoning,
        "supportsImages": images,
    });
    if context > 0 {
        model["context_length"] = json!(context);
        model["maxInputTokens"] = json!(context);
        model["contextWindow"] = json!(context);
    }
    if max_output > 0 {
        model["maxOutputTokens"] = json!(max_output);
    }
    model
}

/// 2026-12-18 `/api/orbit/v1/local-agent/models` 快照。
const CLIENT_FALLBACK: [(&str, &str, u64, u64, bool, bool, bool); 6] = [
    ("Auto", "Default", 1_000_000, 65_536, true, true, true),
    ("书生-S2.1-Flash", "书生-S2.1-Flash", 524_288, 131_072, true, true, true),
    ("书生-Atria-Dawn", "书生-Atria-Dawn", 512_000, 32_768, true, true, false),
    ("书生-A1.5", "书生-A1.5", 256_000, 16_384, true, true, true),
    ("Deepseek-v4.1-Flash-1017", "Deepseek-v4.1-Flash-1017", 1_000_000, 65_536, true, true, true),
    ("GLM-5.3", "GLM-5.3", 1_000_000, 131_072, true, true, false),
];

/// API Key 通道内置兜底清单：(id, context, reasoning, tool, images, free, rate)。
///
/// 与 TokenPlan 公开模型清单保持一致（2026-12-18）：`Agents-A1` / `intern-s2`
/// 已 deprecated；实际价格与能力以刷新时拉取的公开元数据为准，rate < 0 表示未知。
const API_FALLBACK: [(&str, u64, bool, bool, bool, bool, f64); 9] = [
    ("deepseek-v4.1-flash-1017", 1_048_576, true, true, true, false, 1.0),
    ("glm-5.3", 1_048_576, true, true, false, false, 8.0),
    ("kimi-k3.1-pro", 1_048_576, true, true, true, false, -1.0),
    ("qwen3.8-27b", 262_144, true, true, true, false, 0.8),
    ("Sage-A1.5", 524_288, true, true, true, true, 0.0),
    ("Sage-A1.5-1124", 524_288, true, true, true, false, -1.0),
    ("Sage-A1.5-Taiyi", 524_288, true, true, true, false, -1.0),
    ("Sage-S2.1-Flash", 524_288, true, true, true, false, -1.0),
    ("Atria-Dawn", 524_288, true, true, false, false, -1.0),
];

fn client_fallback_models() -> Vec<Value> {
    let mut models: Vec<Value> = CLIENT_FALLBACK
        .iter()
        .map(|(id, name, context, max_output, tools, reasoning, images)| {
            model_entry(id, name, *context, *max_output, *tools, *reasoning, *images)
        })
        .collect();
    models.push(decision_row());
    models
}

fn boot_rows() -> Vec<Value> {
    let mut rows: Vec<Value> = API_FALLBACK
        .iter()
        .map(|(id, context, reasoning, tool, images, free, rate)| {
            let mut row = model_entry(id, id, *context, DEFAULT_OUTPUT, *tool, *reasoning, *images);
            row["source"] = json!("builtin");
            row["verified"] = json!(false);
            if *free {
                row["free"] = json!(true);
                row["rate"] = json!(0.0);
            } else if *rate >= 0.0 {
                row["rate"] = json!(*rate);
            }
            row
        })
        .collect();
    rows.push(decision_row());
    rows
}

/// 元数据里的默认模型清单：跟随实际生效的通道。
pub fn default_models() -> Vec<Value> {
    if account::resolved_channel() == settings::CHANNEL_API_KEY {
        boot_rows()
    } else {
        client_fallback_models()
    }
}

fn decision_row() -> Value {
    let mut row = model_entry(endpoints::DECISION_MODEL, "Intern Decision 4B · SystemOne", 32_768, 4096, false, false, false);
    row["source"] = json!("builtin");
    row["verified"] = json!(false);
    row["description"] = json!("OpenAI 兼容转发到端砚 SystemOne 决策接口");
    row
}

fn fallback_list(channel: &str) -> Value {
    let models = if channel == settings::CHANNEL_API_KEY {
        boot_rows()
    } else {
        client_fallback_models()
    };
    json!({
        "models": models,
        "meta": { "remote": false, "refreshed_at": 0, "channel": channel }
    })
}

fn cached_or_fallback(channel: &str) -> Value {
    match sdk::catalog::cached() {
        Ok(cached)
            if cached["models"].is_array()
                && cached["meta"].is_object()
                && cached["models"].as_array().is_some_and(|models| !models.is_empty()) =>
        {
            let cached_channel = cached["meta"]["channel"].as_str().unwrap_or(settings::CHANNEL_CLIENT);
            if cached_channel == channel {
                let mut list = json!({
                    "models": cached["models"],
                    "meta": cached["meta"],
                });
                if list["meta"]["channel"].is_null() {
                    list["meta"]["channel"] = json!(channel);
                }
                list
            } else {
                fallback_list(channel)
            }
        }
        _ => fallback_list(channel),
    }
}

fn outcome(mut list: Value, refreshed: bool, message: Option<String>) -> Value {
    list["refreshed"] = json!(refreshed);
    list["count"] = json!(list["models"].as_array().map(Vec::len).unwrap_or(0));
    if let Some(message) = message {
        list["message"] = json!(message);
    }
    list
}

/// 自动模式下补充可读提示，让用户知道当前实际使用的通道与降级情况。
fn annotate_auto(mut value: Value) -> Value {
    if settings::channel() != settings::CHANNEL_AUTO {
        return value;
    }
    let channel = value["meta"]["channel"].as_str().unwrap_or(settings::CHANNEL_CLIENT);
    let note = if channel == settings::CHANNEL_API_KEY {
        "自动模式：客户端登录态不可用，已降级到 API Key 通道（按 API Key 单价计费）"
    } else {
        "自动模式：当前使用客户端协议通道"
    };
    if value.get("message").and_then(Value::as_str).map(str::trim).unwrap_or("").is_empty() {
        value["message"] = json!(note);
    }
    value
}

/// 读取模型清单。两条通道都在缓存缺失、通道不匹配或过期时尝试实时拉取，
/// 失败或无账号上下文时保留现有清单/内置兜底。
pub fn list(params: &Value) -> Result<Value> {
    list_inner(params).map(annotate_auto)
}

fn list_inner(params: &Value) -> Result<Value> {
    let channel = account::resolved_channel();
    let cached = cached_or_fallback(&channel);
    let age = sdk::now().saturating_sub(cached["meta"]["refreshed_at"].as_i64().unwrap_or(0));
    if cached["meta"]["remote"] == true && (0..TTL_MS).contains(&age) {
        return Ok(cached);
    }
    let _ = params;
    if channel != settings::CHANNEL_API_KEY {
        // 客户端通道：缓存缺失、通道不匹配或过期时尝试实时拉取；无账号上下文时返回现有清单。
        let record = match sdk::account() {
            Ok(record) => record,
            Err(_) => return Ok(cached),
        };
        return fetch_client(&record, cached);
    }
    let previous = cached;
    let record = sdk::account()?;
    let (api_key, record) = match account::api_key(&record["secret"]) {
        key if !key.is_empty() => (key, record),
        _ => match account::ensure_api_key(&record) {
            Ok(value) => value,
            Err(error)
                if matches!(
                    error.code.as_deref(),
                    Some("account_changed" | "intern_inkstone_uaa_expired")
                ) =>
            {
                return Err(error)
            }
            Err(error) => {
                return Ok(outcome(
                    previous,
                    false,
                    Some(format!("当前账号没有 API Key，自动创建失败：{}", error.message)),
                ))
            }
        },
    };
    match fetch_api(&api_key) {
        Ok(rows) => {
            let _ = account::unchanged(&record);
            let list = api_list(rows);
            if list.to_string().len() > 256 * 1024 {
                return Ok(outcome(previous, false, Some("端砚模型目录超过宿主限额，保留现有清单".into())));
            }
            Ok(list)
        }
        Err(error) => Ok(outcome(
            previous,
            false,
            Some(format!("端砚模型目录读取失败，保留现有清单：{}", error.message)),
        )),
    }
}

fn api_list(rows: Vec<Value>) -> Value {
    json!({
        "models": rows,
        "meta": { "remote": true, "refreshed_at": sdk::now(), "channel": settings::CHANNEL_API_KEY },
        "refreshed": true,
        "count": rows.len()
    })
}

/// 强制或按 TTL 刷新当前通道的模型目录。
pub fn refresh(params: &Value) -> Result<Value> {
    refresh_inner(params).map(annotate_auto)
}

fn refresh_inner(params: &Value) -> Result<Value> {
    let channel = account::resolved_channel();
    let previous = cached_or_fallback(&channel);
    if params["force"].as_bool() != Some(true) {
        let age = sdk::now().saturating_sub(previous["meta"]["refreshed_at"].as_i64().unwrap_or(0));
        if previous["meta"]["remote"] == true && (0..TTL_MS).contains(&age) {
            return Ok(outcome(previous, false, None));
        }
    }
    if channel == settings::CHANNEL_API_KEY {
        return refresh_api(previous);
    }
    refresh_client(params, previous)
}

fn refresh_client(params: &Value, previous: Value) -> Result<Value> {
    if params["account"].as_str().unwrap_or("").is_empty() {
        return Ok(outcome(previous, false, None));
    }
    let record = sdk::account()?;
    fetch_client(&record, previous)
}

/// 用账号的 uaa-token / ssoUid 拉取客户端通道实时模型目录。
fn fetch_client(record: &Value, previous: Value) -> Result<Value> {
    let uaa = account::uaa_token(&record["secret"]);
    let uid = account::sso_uid(&record["secret"]);
    if uaa.is_empty() || uid.is_empty() {
        return Ok(outcome(
            previous,
            false,
            Some("书生·端砚账号缺少 uaa-token 或 ssoUid，请重新登录".into()),
        ));
    }
    let live = api::desktop_models(&uaa, &uid);
    account::unchanged(record)?;
    let rows = match live {
        Ok(rows) => rows,
        Err(error)
            if matches!(
                error.code.as_deref(),
                Some("account_changed" | "intern_inkstone_uaa_expired")
            ) =>
        {
            return Err(error)
        }
        Err(error) => {
            return Ok(outcome(
                previous,
                false,
                Some(format!("模型目录刷新失败，保留现有清单：{}", error.message)),
            ))
        }
    };
    let mut seen = BTreeSet::new();
    let mut models = Vec::new();
    for row in rows {
        let id = row["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| {
                !id.is_empty() && id.len() <= 120 && !id.chars().any(char::is_control)
            });
        let Some(id) = id else { continue; };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let name = row["display_name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty() && name.chars().count() <= 200)
            .unwrap_or(id);
        let context = row["context_window"].as_u64().unwrap_or(0);
        let max_output = row["max_output_tokens"].as_u64().unwrap_or(0);
        let tools = row["supports_tools"].as_bool().unwrap_or(false);
        let reasoning = row["supports_thinking"].as_bool().unwrap_or(false);
        let images = row["supports_png_input"].as_bool().unwrap_or(false);
        models.push(model_entry(id, name, context, max_output, tools, reasoning, images));
    }
    if models.is_empty() {
        return Ok(outcome(
            previous,
            false,
            Some("端砚客户端模型目录为空，保留现有清单".into()),
        ));
    }
    models.push(decision_row());
    let list = json!({
        "models": models,
        "meta": { "remote": true, "refreshed_at": sdk::now(), "channel": settings::CHANNEL_CLIENT }
    });
    if list.to_string().len() > 256 * 1024 {
        return Ok(outcome(
            previous,
            false,
            Some("端砚模型目录超过宿主限额，保留现有清单".into()),
        ));
    }
    Ok(outcome(list, true, None))
}

fn refresh_api(previous: Value) -> Result<Value> {
    let record = sdk::account()?;
    let (api_key, record) = match account::api_key(&record["secret"]) {
        key if !key.is_empty() => (key, record),
        _ => match account::ensure_api_key(&record) {
            Ok(value) => value,
            Err(error)
                if matches!(
                    error.code.as_deref(),
                    Some("account_changed" | "intern_inkstone_uaa_expired")
                ) =>
            {
                return Err(error)
            }
            Err(error) => {
                return Ok(outcome(
                    previous,
                    false,
                    Some(format!("当前账号没有 API Key，自动创建失败：{}", error.message)),
                ))
            }
        },
    };
    let fetched = fetch_api(&api_key);
    account::unchanged(&record)?;
    match fetched {
        Ok(rows) => {
            let list = api_list(rows);
            if list.to_string().len() > 256 * 1024 {
                return Ok(outcome(
                    previous,
                    false,
                    Some("端砚模型目录超过宿主限额，保留现有清单".into()),
                ));
            }
            Ok(list)
        }
        Err(error)
            if matches!(error.code.as_deref(), Some("account_changed" | "intern_inkstone_uaa_expired")) =>
        {
            Err(error)
        }
        Err(error) => Ok(outcome(
            previous,
            false,
            Some(format!("端砚模型目录刷新失败，保留现有清单：{}", error.message)),
        )),
    }
}

/// 某模型的最大输出 token；未知模型按平台默认 32768 截断。
pub fn output_cap(model: &str) -> Option<u64> {
    if model == endpoints::DECISION_MODEL {
        return Some(4096);
    }
    for row in boot_rows().into_iter().chain(client_fallback_models().into_iter()) {
        if row["id"] == json!(model) {
            if let Some(cap) = row["maxOutputTokens"].as_u64() {
                return Some(cap);
            }
        }
    }
    Some(DEFAULT_OUTPUT)
}

fn fetch_api(api_key: &str) -> Result<Vec<Value>> {
    let protected = vec![api_key.to_string()];
    let live = client::api_json("GET", endpoints::MODELS, api_key, None, &protected)?;
    let public = client::console_public().unwrap_or(Value::Null);
    let public_models = array_of(&public, &["models", "items", "list"]);
    let live_models = array_of(&live, &["models", "items", "list"]);
    let boot = boot_rows();
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for item in &live_models {
        let id = util::text(item, &["id", "model_id", "model"]);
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
    if !rows.is_empty() {
        rows.push(decision_row());
    }
    Ok(rows)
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
    let mut row = model_entry(id, &name, context, DEFAULT_OUTPUT, tool, reasoning, images);
    row["source"] = json!("remote");
    row["verified"] = json!(false);
    row["rate"] = json!(rate);
    if free {
        row["free"] = json!(true);
        row["rate"] = json!(0.0);
    }
    row
}

fn generic(id: &str) -> Value {
    let mut row = model_entry(id, id, UNKNOWN_CONTEXT, DEFAULT_OUTPUT, true, true, true);
    row["source"] = json!("remote");
    row["verified"] = json!(false);
    row
}
