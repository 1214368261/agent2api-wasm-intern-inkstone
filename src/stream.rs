//! SSE 中转：把端砚上游的流式事件原样转给宿主，并在结束后补 `[DONE]`。

use agent2api_wasm_sdk::{self as sdk, http, json, sse::SseDecoder, Error, Result, Value};

use crate::errors;

/// 消费上游响应：JSON 响应改写成 SSE 分片，SSE 响应逐事件透传。
pub fn consume(mut response: http::Response, protected: &[String]) -> Result<()> {
    let content_type = response
        .header_values("content-type")
        .first()
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    if content_type.contains("application/json") {
        let bytes = response.bytes(8 * 1024 * 1024)?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::http(502, "端砚模型响应不是有效 JSON"))?;
        return json_chunks(value, protected);
    }
    if content_type.contains("text/html") {
        return Err(Error::http(502, "端砚返回了网页而不是对话内容"));
    }

    let mut decoder = SseDecoder::default();
    let mut started = false;
    let mut meaningful = false;
    let mut done = false;
    while let Some(bytes) = response.read()? {
        for data in decoder.push(&bytes)? {
            if handle_event(&data, &mut started, &mut meaningful, protected)? {
                done = true;
                break;
            }
        }
        if done {
            break;
        }
    }
    if !done {
        for data in decoder.push(b"\n\n")? {
            if handle_event(&data, &mut started, &mut meaningful, protected)? {
                done = true;
                break;
            }
        }
    }
    if !started {
        return Err(Error::http(502, "端砚上游流未返回任何事件"));
    }
    if !done {
        if !meaningful {
            return Err(Error::http(502, "端砚未返回内容或结束原因"));
        }
        sdk::stream_bytes(b"data: [DONE]\n\n")?;
    }
    Ok(())
}

fn handle_event(
    data: &str,
    started: &mut bool,
    meaningful: &mut bool,
    protected: &[String],
) -> Result<bool> {
    let data = data.trim();
    if data.is_empty() {
        return Ok(false);
    }
    if data == "[DONE]" {
        if !*meaningful {
            return Err(Error::http(502, "端砚未返回内容或结束原因"));
        }
        if !*started {
            sdk::stream_head(200)?;
            *started = true;
        }
        sdk::stream_bytes(b"data: [DONE]\n\n")?;
        return Ok(true);
    }
    let mut value: Value = serde_json::from_str(data)
        .map_err(|_| Error::http(502, "端砚流式事件不是有效 JSON"))?;
    normalize_usage(&mut value);
    if errors::failed(&value) {
        let error = errors::upstream(200, &value, protected);
        if *started {
            let _ = sdk::stream_event(&errors::event(&error));
        }
        return Err(error);
    }
    for choice in value["choices"].as_array().into_iter().flatten() {
        if choice["finish_reason"] == "content_filter" {
            let error = Error::http(403, "本次内容被上游内容审核拒绝")
                .with_code("inkstone_content_blocked");
            if *started {
                let _ = sdk::stream_event(&errors::event(&error));
            }
            return Err(error);
        }
        let delta = &choice["delta"];
        *meaningful = delta["content"].as_str().is_some_and(|text| !text.is_empty())
            || delta["reasoning_content"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
            || delta["tool_calls"]
                .as_array()
                .is_some_and(|calls| !calls.is_empty())
            || choice["finish_reason"].as_str().is_some();
    }
    if !*started {
        sdk::stream_head(200)?;
        *started = true;
    }
    let out = serde_json::to_string(&value).unwrap_or_else(|_| data.to_string());
    sdk::stream_bytes(format!("data: {out}\n\n").as_bytes())?;
    Ok(false)
}

/// 把上游用法字段归一化成宿主认识的 OpenAI 形状。
///
/// DeepSeek 风格上游用 `prompt_cache_hit_tokens` / `cache_read_tokens` 表示命中
/// 缓存的输入 token，而宿主日志只读 `prompt_tokens_details.cached_tokens`；
/// 不补这一层时，即使上游命中了缓存，宿主也会显示为“没有缓存”。
fn normalize_usage(value: &mut Value) {
    if !value["usage"].is_object() {
        return;
    }
    let usage = &mut value["usage"];
    let cached = [
        usage.pointer("/prompt_tokens_details/cached_tokens"),
        usage.pointer("/input_tokens_details/cached_tokens"),
        usage.get("cached_tokens"),
        usage.get("prompt_cache_hit_tokens"),
        usage.get("cache_read_tokens"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_i64)
    .filter(|count| *count >= 0)
    .max();
    if let Some(count) = cached {
        if !usage["prompt_tokens_details"].is_object() {
            usage["prompt_tokens_details"] = json!({});
        }
        usage["prompt_tokens_details"]["cached_tokens"] = json!(count);
    }
    let thought = [
        usage.pointer("/completion_tokens_details/reasoning_tokens"),
        usage.get("reasoning_tokens"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_i64)
    .filter(|count| *count >= 0)
    .max();
    if let Some(count) = thought {
        if !usage["completion_tokens_details"].is_object() {
            usage["completion_tokens_details"] = json!({});
        }
        usage["completion_tokens_details"]["reasoning_tokens"] = json!(count);
    }
    if let Some((prompt, completion)) = usage["prompt_tokens"]
        .as_i64()
        .zip(usage["completion_tokens"].as_i64())
    {
        let current = usage["total_tokens"].as_i64().unwrap_or(0);
        usage["total_tokens"] = json!(current.max(prompt.saturating_add(completion)));
    }
}

/// 把非流式 chat completion 改写成 SSE 分片，兼容忽略 `stream` 的上游。
fn json_chunks(mut value: Value, protected: &[String]) -> Result<()> {
    if errors::failed(&value) {
        return Err(errors::upstream(200, &value, protected));
    }
    normalize_usage(&mut value);
    let choices = value["choices"].as_array().cloned().unwrap_or_default();
    if choices.is_empty() {
        return Err(Error::http(502, "端砚模型响应缺少 choices"));
    }
    sdk::stream_head(200)?;
    for (index, choice) in choices.iter().enumerate() {
        let mut message = choice.get("message").cloned().unwrap_or_else(|| json!({}));
        if let Some(calls) = message["tool_calls"].as_array_mut() {
            for (position, call) in calls.iter_mut().enumerate() {
                call["index"] = json!(position);
            }
        }
        let chunk = json!({
            "id": value["id"],
            "object": "chat.completion.chunk",
            "created": value["created"],
            "model": value["model"],
            "choices": [{
                "index": index,
                "delta": message,
                "finish_reason": choice["finish_reason"]
            }],
            "usage": value["usage"]
        });
        sdk::stream_event(&chunk)?;
    }
    sdk::stream_bytes(b"data: [DONE]\n\n")?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::normalize_usage;
    use agent2api_wasm_sdk::json;

    #[test]
    fn deepseek_cache_hit_tokens_become_cached_tokens() {
        let mut value = json!({
            "usage": {
                "prompt_tokens": 80,
                "completion_tokens": 20,
                "total_tokens": 100,
                "prompt_cache_hit_tokens": 64,
                "prompt_cache_miss_tokens": 16
            }
        });
        normalize_usage(&mut value);
        assert_eq!(value["usage"]["prompt_tokens_details"]["cached_tokens"], json!(64));
        assert_eq!(value["usage"]["total_tokens"], json!(100));
    }

    #[test]
    fn existing_cached_tokens_are_kept_and_totals_fixed() {
        let mut value = json!({
            "usage": {
                "prompt_tokens": 30,
                "completion_tokens": 10,
                "prompt_tokens_details": { "cached_tokens": 12 },
                "reasoning_tokens": 5
            }
        });
        normalize_usage(&mut value);
        assert_eq!(value["usage"]["prompt_tokens_details"]["cached_tokens"], json!(12));
        assert_eq!(value["usage"]["completion_tokens_details"]["reasoning_tokens"], json!(5));
        assert_eq!(value["usage"]["total_tokens"], json!(40));
    }
}
