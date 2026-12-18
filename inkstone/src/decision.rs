//! SystemOne 决策模型转发。
//!
//! 端砚决策接口 `POST /v1/systemone` 的真实契约（已实测）：
//! ```json
//! {
//!   "model": "intern-decision-4b",
//!   "state": { ... },                    // 任意上下文对象
//!   "questions": {                       // 必须是非空对象：问题 id -> 问题
//!     "q1": { "type": "choice", "criteria": { "a": "选项A", "b": "选项B" } }
//!   }
//! }
//! ```
//! - 支持的问题类型：`choice`（`criteria` 为对象：选项值 -> 选项说明）、
//!   `noul`（`criteria` 为对象，返回 `noul` 概率）。
//! - 返回：`{answers: {q1: {type, probabilities, confidence, choice}},
//!   model, request_id, usage: {input_tokens, output_tokens}}`。
//!
//! 宿主把 `intern-decision-4b` 当普通聊天模型调用，因此这里把聊天消息映射成
//! 决策请求：
//! - 最后一条 user 文本是 JSON 且含 `questions`（对象）→ 直接使用；
//! - 是 JSON 且含 `question`（单个问题）或自身带 `type` → 包成 `questions: {"q1": ...}`；
//! - 是 JSON 且含 `state` → 用作 `state`；其余情况把非最后消息放进 `state.messages`；
//! - 不是合法 JSON 或缺少问题定义 → 返回 400，提示所需 JSON 形状。
//! 上游返回的 JSON 会渲染成一条 assistant 文本 SSE 分片。

use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};

use crate::{account, client, endpoints, errors, util};

pub fn forward(current: &Value, body: Value) -> Result<()> {
    let mut record = current.clone();
    let mut api_key = account::api_key(&record["secret"]);
    if api_key.is_empty() {
        let (created, updated) = account::ensure_api_key(&record)?;
        api_key = created;
        record = updated;
    }
    let secret = &record["secret"];
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let payload = build_payload(&messages, body.get("question"), body.get("questions"))?;

    let protected = account::protected(secret);
    let headers = json!({
        "Authorization": format!("Bearer {api_key}"),
        "Content-Type": "application/json",
        "Accept": "application/json",
        "User-Agent": endpoints::UA
    });
    let response = http::open_timeout(
        "POST",
        &format!("{}{}", endpoints::API, endpoints::SYSTEMONE),
        headers,
        Some(&payload),
        120_000,
    )?;
    account::unchanged(&record)?;
    let status = response.status;
    let value = client::response_json(response);
    if !(200..300).contains(&status) || errors::failed(&value) {
        return Err(errors::upstream(status, &value, &protected));
    }
    emit(&render(&value), usage_of(&value))
}

/// 组装 SystemOne 请求体。
fn build_payload(
    messages: &[Value],
    question: Option<&Value>,
    questions: Option<&Value>,
) -> Result<Value> {
    let mut state = Value::Null;
    let mut questions = questions.cloned();

    // 显式字段优先（宿主可能直接透传 question/questions）。
    if questions.is_none() {
        if let Some(question) = question.filter(|value| value.is_object()) {
            let mut map = serde_json::Map::new();
            map.insert("q1".to_string(), question.clone());
            questions = Some(Value::Object(map));
        }
    }

    if questions.is_none() {
        if let Some(last) = last_user_text(messages) {
            let parsed = serde_json::from_str::<Value>(last.trim()).ok();
            if let Some(Value::Object(object)) = parsed {
                if let Some(value) = object.get("questions").filter(|value| value.is_object()) {
                    questions = Some(value.clone());
                } else if let Some(value) = object.get("question").filter(|value| value.is_object()) {
                    let mut map = serde_json::Map::new();
                    map.insert("q1".to_string(), value.clone());
                    questions = Some(Value::Object(map));
                } else if object.get("type").is_some() {
                    let mut map = serde_json::Map::new();
                    map.insert("q1".to_string(), Value::Object(object.clone()));
                    questions = Some(Value::Object(map));
                }
                if let Some(value) = object.get("state").filter(|value| value.is_object()) {
                    state = value.clone();
                }
            }
        }
    }

    let Some(mut questions) = questions.filter(|value| value.as_object().is_some_and(|map| !map.is_empty()))
    else {
        return Err(Error::http(
            400,
            "intern-decision-4b 需要决策问题 JSON：{\"questions\":{\"q1\":{\"type\":\"choice\",\"criteria\":{\"a\":\"...\",\"b\":\"...\"}}}}",
        )
        .with_code("inkstone_invalid_request"));
    };

    // 规范化每个问题：choice 的 choices 数组转成 criteria 对象；noul 缺 criteria 时补默认。
    if let Some(map) = questions.as_object_mut() {
        for (_, item) in map.iter_mut() {
            normalize_question(item);
        }
    }

    if state.is_null() {
        // 没有显式 state 时，把除最后一条外的对话作为上下文放进 state。
        let context: Vec<Value> = if messages.len() > 1 {
            messages[..messages.len() - 1].to_vec()
        } else {
            Vec::new()
        };
        state = if context.is_empty() {
            json!({})
        } else {
            json!({ "messages": context })
        };
    }

    Ok(json!({
        "model": endpoints::DECISION_MODEL,
        "state": state,
        "questions": questions
    }))
}

fn normalize_question(question: &mut Value) {
    if question["type"] == "choice" {
        if question.get("criteria").is_none_or(Value::is_null) {
            if let Some(choices) = question.get("choices").and_then(Value::as_array).cloned() {
                let mut criteria = serde_json::Map::new();
                for choice in choices {
                    match &choice {
                        Value::String(value) => {
                            criteria.insert(value.clone(), json!(value));
                        }
                        Value::Object(_) => {
                            let id = util::text(&choice, &["id", "value", "key"]);
                            let label = util::text(&choice, &["label", "text", "name", "description"]);
                            if !id.is_empty() {
                                criteria.insert(
                                    id.clone(),
                                    if label.is_empty() { json!(id) } else { json!(label) },
                                );
                            }
                        }
                        _ => {}
                    }
                }
                if !criteria.is_empty() {
                    question["criteria"] = Value::Object(criteria);
                }
            }
        }
        if let Some(object) = question.as_object_mut() {
            object.remove("choices");
        }
    } else if question["type"] == "noul"
        && question.get("criteria").is_none_or(Value::is_null)
    {
        question["criteria"] = json!({
            "true": "The stated condition is true.",
            "false": "The stated condition is false."
        });
    }
}

/// 取最后一条 user 消息的纯文本。
fn last_user_text(messages: &[Value]) -> Option<String> {
    for message in messages.iter().rev() {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let text = match message.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|part| {
                    if part.get("type").and_then(Value::as_str) == Some("text") {
                        part.get("text").and_then(Value::as_str)
                    } else {
                        part.as_str()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            _ => continue,
        };
        let text = text.trim();
        if !text.is_empty() {
            return Some(text.to_string());
        }
    }
    None
}

/// 把上游 JSON 渲染成一条可读文本。
fn render(value: &Value) -> String {
    let data = value
        .get("data")
        .or_else(|| value.get("result"))
        .unwrap_or(value);
    serde_json::to_string_pretty(data).unwrap_or_else(|_| data.to_string())
}

fn usage_of(value: &Value) -> Value {
    let usage = value
        .get("usage")
        .or_else(|| value.get("data").and_then(|data| data.get("usage")));
    let input = usage
        .and_then(|usage| usage.get("input_tokens").or_else(|| usage.get("prompt_tokens")))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .and_then(|usage| usage.get("output_tokens").or_else(|| usage.get("completion_tokens")))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    json!({
        "prompt_tokens": input,
        "completion_tokens": output,
        "total_tokens": input + output
    })
}

fn emit(text: &str, usage: Value) -> Result<()> {
    let now = util::now()?;
    let id = format!("chatcmpl-{}", util::random_hex(12)?);
    sdk::stream_head(200)?;
    let chunk = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": now / 1000,
        "model": endpoints::DECISION_MODEL,
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": null
        }]
    });
    sdk::stream_event(&chunk)?;
    let final_chunk = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": now / 1000,
        "model": endpoints::DECISION_MODEL,
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
        "usage": usage
    });
    sdk::stream_event(&final_chunk)?;
    sdk::stream_bytes(b"data: [DONE]\n\n")?;
    Ok(())
}
