//! 对话转发：校验请求、图片预检、补齐 stream 参数，再转发到端砚网关。
//!
//! `intern-decision-4b` 走独立的 SystemOne 分支；其余模型一律 OpenAI Chat Completions。

use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};

use crate::{account, client, decision, endpoints, errors, models, preflight, stream};

pub fn forward(mut params: Value) -> Result<()> {
    let mut body = sdk::take_body(&mut params).unwrap_or(Value::Null);
    drop(params);

    let record = account::current()?;
    let mut current = record.clone();
    let mut api_key = account::api_key(&record["secret"]);
    let mut secret = record["secret"].clone();
    if api_key.is_empty() {
        let (created, updated) = account::ensure_api_key(&record)?;
        api_key = created;
        current = updated;
        secret = current["secret"].clone();
    }

    let model = body
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty() && model.len() <= 256 && !model.contains('\u{0}'))
        .map(str::to_string)
        .ok_or_else(|| Error::http(400, "请指定端砚模型名称"))?;

    if model == endpoints::DECISION_MODEL {
        return decision::forward(&current, body);
    }

    let fields = body
        .as_object_mut()
        .ok_or_else(|| Error::http(400, "对话内容必须是 JSON 对象"))?;
    if !fields
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| !messages.is_empty())
    {
        return Err(Error::http(400, "端砚对话至少需要一条消息"));
    }
    preflight::rewrite(fields)?;

    for key in ["max_tokens", "max_completion_tokens"] {
        if let Some(value) = fields.get(key).filter(|value| !value.is_null()) {
            if !value.as_u64().is_some_and(|number| number > 0) {
                return Err(Error::http(400, "最大输出长度必须是正整数"));
            }
        }
    }
    let has_max_tokens = fields
        .get("max_tokens")
        .map(|value| !value.is_null())
        .unwrap_or(false);
    if has_max_tokens {
        fields.remove("max_completion_tokens");
    } else if let Some(value) = fields.remove("max_completion_tokens") {
        fields.insert("max_tokens".to_string(), value);
    }
    if let Some(cap) = models::output_cap(&model) {
        if let Some(value) = fields.get_mut("max_tokens") {
            if let Some(number) = value.as_u64() {
                *value = json!(number.min(cap));
            }
        }
    }

    fields.insert("model".to_string(), json!(model));
    fields.insert("stream".to_string(), json!(true));
    let mut options = fields
        .get("stream_options")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    options.insert("include_usage".to_string(), json!(true));
    fields.insert("stream_options".to_string(), Value::Object(options));

    let protected = account::protected(&secret);
    let headers = json!({
        "Authorization": format!("Bearer {api_key}"),
        "Content-Type": "application/json",
        "Accept": "text/event-stream",
        "User-Agent": endpoints::UA
    });
    let response = http::open_timeout(
        "POST",
        &format!("{}{}", endpoints::API, endpoints::CHAT),
        headers,
        Some(&body),
        600_000,
    )?;
    account::unchanged(&current)?;
    if !(200..300).contains(&response.status) {
        let status = response.status;
        let value = client::response_json(response);
        return Err(errors::upstream(status, &value, &protected));
    }
    stream::consume(response, &protected)
}