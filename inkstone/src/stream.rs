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
    let value: Value = serde_json::from_str(data)
        .map_err(|_| Error::http(502, "端砚流式事件不是有效 JSON"))?;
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
    sdk::stream_bytes(format!("data: {data}\n\n").as_bytes())?;
    Ok(false)
}

/// 把非流式 chat completion 改写成 SSE 分片，兼容忽略 `stream` 的上游。
fn json_chunks(value: Value, protected: &[String]) -> Result<()> {
    if errors::failed(&value) {
        return Err(errors::upstream(200, &value, protected));
    }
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