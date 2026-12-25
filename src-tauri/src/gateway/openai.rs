//! OpenAI behind the Messages API: Chat Completions, or Responses where GPT-6 models
//! need it for tools.

use super::apis::{http, key_or_problem, origin};
use super::conversation::system_text;
use super::session::OutTx;
use super::slots::{slot_for, slots, Config};
use super::usage::Facts;
use super::writer::{Call, Tokens, Writer};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;

type Input<T> = Result<T, String>;

fn blocks(content: &Value) -> Input<Vec<Value>> {
    match content {
        Value::String(s) => Ok(vec![json!({ "type": "text", "text": s })]),
        Value::Array(a) => Ok(a.clone()),
        Value::Null => Ok(vec![]),
        _ => Err("content must be text or a list of content blocks".into()),
    }
}

fn text_of(blocks: &[Value]) -> String {
    blocks.iter().filter(|b| b["type"] == "text").map(|b| b["text"].as_str().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

pub fn image_url(b: &Value) -> Option<String> {
    let s = &b["source"];
    match s["type"].as_str()? {
        "url" => s["url"].as_str().map(Into::into),
        "base64" => Some(format!("data:{};base64,{}", s["media_type"].as_str()?, s["data"].as_str()?)),
        _ => None,
    }
}

fn user_part(b: &Value) -> Input<Value> {
    match b["type"].as_str().unwrap_or("") {
        "text" => return Ok(json!({ "type": "text", "text": b["text"] })),
        // The tools themselves are in the request; this only says which were found.
        "tool_reference" if b["tool_name"].as_str().is_some_and(|n| !n.is_empty()) => {
            return Ok(json!({ "type": "text", "text": format!("Tool reference: {}", b["tool_name"].as_str().unwrap_or("")) }));
        }
        "image" => {
            if let Some(url) = image_url(b) {
                return Ok(json!({ "type": "image_url", "image_url": { "url": url } }));
            }
        }
        _ => {}
    }
    Err(format!("OpenAI mode does not support this {} input block", b["type"].as_str().unwrap_or("unknown")))
}

fn messages_for(req: &Value) -> Input<Vec<Value>> {
    let given = req["messages"].as_array().filter(|m| !m.is_empty()).ok_or("messages must be a non-empty list")?;
    let mut out = Vec::new();
    let system = system_text(&req["system"]);
    if !system.is_empty() {
        out.push(json!({ "role": "developer", "content": system }));
    }
    for m in given {
        let content = blocks(&m["content"])?;
        match m["role"].as_str().unwrap_or("") {
            "system" => out.push(json!({ "role": "developer", "content": text_of(&content) })),
            "assistant" => {
                let text = text_of(&content);
                let calls: Vec<Value> = content
                    .iter()
                    .filter(|b| b["type"] == "tool_use")
                    .map(|b| {
                        let input = if b["input"].is_null() { json!({}) } else { b["input"].clone() };
                        json!({ "id": b["id"], "type": "function", "function": { "name": b["name"], "arguments": input.to_string() } })
                    })
                    .collect();
                if !calls.is_empty() {
                    let text = if text.is_empty() { Value::Null } else { text.into() };
                    out.push(json!({ "role": "assistant", "content": text, "tool_calls": calls }));
                } else if !text.is_empty() {
                    out.push(json!({ "role": "assistant", "content": text }));
                }
            }
            "user" => {
                let mut parts = Vec::new();
                for b in &content {
                    if b["type"] != "tool_result" {
                        parts.push(user_part(b)?);
                        continue;
                    }
                    // A tool message takes text. Images from a result go into the user
                    // message after it, once every call has its answer.
                    let result = blocks(&b["content"])?.iter().map(user_part).collect::<Input<Vec<_>>>()?;
                    let text = text_of(&result);
                    let text = if text.is_empty() { "(tool returned no text)" } else { &text };
                    let mark = if b["is_error"] == true { "Tool error: " } else { "" };
                    out.push(json!({ "role": "tool", "tool_call_id": b["tool_use_id"], "content": format!("{mark}{text}") }));
                    parts.extend(result.into_iter().filter(|p| p["type"] != "text"));
                }
                if !parts.is_empty() {
                    out.push(json!({ "role": "user", "content": parts }));
                }
            }
            role => return Err(format!("Unsupported message role: {role}")),
        }
    }
    Ok(out)
}

fn completion_request(req: &Value, model: &str) -> Input<Value> {
    let messages = messages_for(req)?;
    let tools: Vec<Value> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["name"].is_string() && t["input_schema"].is_object())
        .map(|t| {
            let mut f = json!({ "name": t["name"], "parameters": t["input_schema"] });
            if t["description"].is_string() {
                f["description"] = t["description"].clone();
            }
            json!({ "type": "function", "function": f })
        })
        .collect();
    let stream = req["stream"] == true;
    // Desktop tests the gateway by asking for one token in reply to ".". OpenAI's budget
    // also counts reasoning and can refuse that before any text.
    let probe = req["max_tokens"] == 1
        && !stream
        && req["tools"].as_array().is_none_or(Vec::is_empty)
        && messages.len() == 1
        && messages[0]["role"] == "user"
        && messages[0]["content"].as_array().is_some_and(|c| c.len() == 1 && c[0]["text"] == ".");
    let mut p = json!({ "model": model, "messages": messages, "stream": stream });
    if probe {
        p["max_completion_tokens"] = 32.into();
    } else if req["max_tokens"].is_number() {
        p["max_completion_tokens"] = req["max_tokens"].clone();
    }
    if stream {
        p["stream_options"] = json!({ "include_usage": true });
    }
    let choice = &req["tool_choice"];
    let kind = choice["type"].as_str().unwrap_or("");
    if tools.is_empty() {
        if matches!(kind, "tool" | "any") {
            return Err("OpenAI mode requires a client tool with an input schema".into());
        }
        return Ok(p);
    }
    p["tool_choice"] = match kind {
        "tool" if !tools.iter().any(|t| t["function"]["name"] == choice["name"]) => return Err("This tool is unavailable in OpenAI mode".into()),
        "tool" => json!({ "type": "function", "function": { "name": choice["name"] } }),
        "any" => "required".into(),
        "none" => "none".into(),
        _ => "auto".into(),
    };
    if choice["disable_parallel_tool_use"] == true {
        p["parallel_tool_calls"] = false.into();
    }
    p["tools"] = tools.into();
    Ok(p)
}

fn responses_request(p: &Value) -> Value {
    let mut input = Vec::new();
    for m in p["messages"].as_array().into_iter().flatten() {
        if m["role"] == "tool" {
            input.push(json!({ "type": "function_call_output", "call_id": m["tool_call_id"], "output": m["content"] }));
            continue;
        }
        let content = match &m["content"] {
            Value::Array(parts) => parts
                .iter()
                .map(|x| match x["type"].as_str() {
                    Some("image_url") => json!({ "type": "input_image", "image_url": x["image_url"]["url"], "detail": "auto" }),
                    _ => json!({ "type": "input_text", "text": x["text"] }),
                })
                .collect::<Vec<_>>()
                .into(),
            c => c.clone(),
        };
        if !content.is_null() && content != "" {
            input.push(json!({ "role": m["role"], "content": content }));
        }
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            input.push(json!({ "type": "function_call", "call_id": c["id"], "name": c["function"]["name"], "arguments": c["function"]["arguments"] }));
        }
    }
    let mut r = json!({ "model": p["model"], "input": input, "stream": p["stream"], "store": false });
    if !p["max_completion_tokens"].is_null() {
        r["max_output_tokens"] = p["max_completion_tokens"].clone();
    }
    if let Some(tools) = p["tools"].as_array() {
        r["tools"] = tools
            .iter()
            .map(|t| {
                let mut f = json!({ "type": "function", "strict": false });
                for (k, v) in t["function"].as_object().into_iter().flatten() {
                    f[k] = v.clone();
                }
                f
            })
            .collect::<Vec<_>>()
            .into();
        r["tool_choice"] = match &p["tool_choice"] {
            c @ Value::Object(_) => json!({ "type": "function", "name": c["function"]["name"] }),
            c => c.clone(),
        };
        if !p["parallel_tool_calls"].is_null() {
            r["parallel_tool_calls"] = p["parallel_tool_calls"].clone();
        }
    }
    r
}

/// A finished reply, from either API.
#[derive(Default)]
struct Done {
    text: String,
    calls: Vec<Call>,
    reason: &'static str,
    tokens: Tokens,
}

fn stop_reason(r: &str) -> &'static str {
    match r {
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        "content_filter" => "refusal",
        _ => "end_turn",
    }
}

fn chat_tokens(u: &Value) -> Tokens {
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    Tokens { input: n(&u["prompt_tokens"]), output: n(&u["completion_tokens"]), cached: n(&u["prompt_tokens_details"]["cached_tokens"]) }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").into()
}

fn from_chat(v: &Value) -> Done {
    let c = &v["choices"][0];
    let m = &c["message"];
    let said = m["content"].as_str().filter(|s| !s.is_empty()).or(m["refusal"].as_str()).unwrap_or("");
    let call = |t: &Value| Call { id: text(&t["id"]), name: text(&t["function"]["name"]), arguments: text(&t["function"]["arguments"]) };
    Done {
        text: said.into(),
        calls: m["tool_calls"].as_array().into_iter().flatten().map(call).collect(),
        reason: stop_reason(c["finish_reason"].as_str().unwrap_or("")),
        tokens: chat_tokens(&v["usage"]),
    }
}

fn from_response(v: &Value) -> Done {
    let mut d = Done::default();
    for item in v["output"].as_array().into_iter().flatten() {
        if item["type"] == "function_call" {
            d.calls.push(Call { id: text(&item["call_id"]), name: text(&item["name"]), arguments: text(&item["arguments"]) });
        } else if item["type"] == "message" {
            for p in item["content"].as_array().into_iter().flatten() {
                d.text.push_str(p["text"].as_str().or(p["refusal"].as_str()).unwrap_or(""));
            }
        }
    }
    d.reason = match v["incomplete_details"]["reason"].as_str() {
        _ if !d.calls.is_empty() => "tool_use",
        Some("max_output_tokens") => "max_tokens",
        Some("content_filter") => "refusal",
        _ => "end_turn",
    };
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let u = &v["usage"];
    d.tokens = Tokens { input: n(&u["input_tokens"]), output: n(&u["output_tokens"]), cached: n(&u["input_tokens_details"]["cached_tokens"]) };
    d
}

/// Reads the stream, handing text to the writer as it comes.
async fn follow(up: reqwest::Response, responses: bool, w: &mut Writer) -> Result<Done, ()> {
    let mut bytes = up.bytes_stream();
    let mut line = Vec::new();
    let mut calls: std::collections::BTreeMap<u64, Call> = Default::default();
    let mut d = Done { reason: "end_turn", ..Default::default() };
    while let Some(chunk) = bytes.next().await {
        for part in chunk.map_err(|_| ())?.split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            let full = std::mem::take(&mut line);
            let Some(data) = std::str::from_utf8(&full).map_err(|_| ())?.strip_prefix("data:").map(str::trim).filter(|s| !s.is_empty()) else { continue };
            if data == "[DONE]" {
                if responses {
                    return Err(()); // its own end event has to come first
                }
                d.calls = calls.into_values().collect();
                return Ok(d);
            }
            let v: Value = serde_json::from_str(data).map_err(|_| ())?;
            if responses {
                match v["type"].as_str().unwrap_or("") {
                    "response.output_text.delta" | "response.refusal.delta" => w.say(v["delta"].as_str().unwrap_or("")),
                    "response.completed" | "response.incomplete" => return Ok(from_response(&v["response"])),
                    "response.failed" | "error" => return Err(()),
                    _ => {}
                }
                continue;
            }
            if !v["error"].is_null() {
                return Err(());
            }
            if v["usage"].is_object() {
                d.tokens = chat_tokens(&v["usage"]);
            }
            let c = &v["choices"][0];
            if let Some(r) = c["finish_reason"].as_str() {
                d.reason = stop_reason(r);
            }
            let delta = &c["delta"];
            w.say(delta["content"].as_str().filter(|s| !s.is_empty()).or(delta["refusal"].as_str()).unwrap_or(""));
            for t in delta["tool_calls"].as_array().into_iter().flatten() {
                let call = calls.entry(t["index"].as_u64().unwrap_or(0)).or_insert(Call { id: String::new(), name: String::new(), arguments: String::new() });
                if let Some(id) = t["id"].as_str().filter(|s| !s.is_empty()) {
                    call.id = id.into();
                }
                if let Some(n) = t["function"]["name"].as_str().filter(|s| !s.is_empty()) {
                    call.name = n.into();
                }
                call.arguments.push_str(t["function"]["arguments"].as_str().unwrap_or(""));
            }
        }
    }
    Err(()) // cut off
}

pub async fn turn(cfg: Config, req: Value, out: OutTx, facts: Facts) {
    let mut w = Writer::new(out.clone(), &req, "claude-sonnet-5");
    let key = match key_or_problem("openai") {
        Ok(k) => k,
        Err(e) => return w.fail(503, "api_error", &e),
    };
    let model = slot_for(&cfg, "openai", req["model"].as_str().unwrap_or("")).or_else(|| slots(&cfg, "openai").into_iter().nth(1)).map(|s| s.model).unwrap_or_default();
    facts.answered_by(&model);
    let payload = match completion_request(&req, &model) {
        Ok(p) => p,
        Err(e) => return w.fail(400, "invalid_request_error", &e),
    };
    let tools = payload["tools"].is_array() || payload["messages"].as_array().into_iter().flatten().any(|m| m["role"] == "tool" || m["tool_calls"].is_array());
    let gpt6 = model.strip_prefix("gpt-6").is_some_and(|r| r.is_empty() || r.starts_with(['.', '-']));
    let responses = tools && gpt6;
    let (path, body) = if responses { ("responses", responses_request(&payload)) } else { ("chat/completions", payload) };
    let work = async {
        let up = http().post(format!("{}/v1/{path}", origin("openai"))).bearer_auth(&key).json(&body).send().await.map_err(|_| None)?;
        let status = up.status().as_u16();
        if status >= 400 {
            let v: Value = up.json().await.unwrap_or_default();
            let code = v["error"]["code"].as_str().filter(|c| c.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
            let hint = code.map(|c| format!(" ({c})")).unwrap_or_default();
            // Not 401: Desktop turns that into a generic "run /login".
            let shown = if matches!(status, 401 | 403) { 502 } else { status };
            let kind = match shown {
                429 => "rate_limit_error",
                400 => "invalid_request_error",
                _ => "api_error",
            };
            return Err(Some((shown, kind, format!("OpenAI returned HTTP {status}{hint}"))));
        }
        if req["stream"] == true {
            return follow(up, responses, &mut w).await.map_err(|_| None);
        }
        let v: Value = up.json().await.map_err(|_| None)?;
        let d = if responses { from_response(&v) } else { from_chat(&v) };
        w.say(&d.text);
        Ok(d)
    };
    let done = tokio::select! {
        r = tokio::time::timeout(Duration::from_secs(300), work) => r.unwrap_or(Err(None)),
        _ = out.closed() => return, // stopped by the user
    };
    match done {
        Ok(d) => w.finish(&d.calls, d.reason, d.tokens),
        Err(Some((status, kind, message))) => w.fail(status, kind, &message),
        Err(None) => w.fail(502, "api_error", "Could not complete the request to OpenAI"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_tools_results_and_images() {
        let req = json!({ "system": "S", "max_tokens": 9, "stream": true, "tools": [{ "name": "look", "input_schema": { "type": "object" } }, { "name": "web_search", "type": "web_search_1" }],
            "messages": [{ "role": "user", "content": "q" }, { "role": "assistant", "content": [{ "type": "tool_use", "id": "t", "name": "look", "input": { "a": 1 } }] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "is_error": true, "content": [{ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA" } }] }] }] });
        let p = completion_request(&req, "gpt-x").unwrap();
        assert_eq!(p["messages"][0], json!({ "role": "developer", "content": "S" }));
        assert_eq!(p["messages"][2]["tool_calls"][0]["function"], json!({ "name": "look", "arguments": "{\"a\":1}" }));
        assert_eq!(p["messages"][3], json!({ "role": "tool", "tool_call_id": "t", "content": "Tool error: (tool returned no text)" }));
        assert_eq!(p["messages"][4]["content"][0]["image_url"]["url"], "data:image/png;base64,AA");
        assert_eq!((p["tools"].as_array().unwrap().len(), &p["tool_choice"], &p["max_completion_tokens"]), (1, &json!("auto"), &json!(9)));
        let r = responses_request(&p);
        assert_eq!(r["input"][2], json!({ "type": "function_call", "call_id": "t", "name": "look", "arguments": "{\"a\":1}" }));
        assert_eq!(r["input"][4]["content"][0]["type"], "input_image");
        assert_eq!((&r["tools"][0]["name"], &r["tools"][0]["strict"], &r["max_output_tokens"]), (&json!("look"), &json!(false), &json!(9)));
    }

    #[test]
    fn gives_desktops_probe_room_to_answer() {
        let p = |n: u64, t: &str| completion_request(&json!({ "max_tokens": n, "messages": [{ "role": "user", "content": t }] }), "m").unwrap()["max_completion_tokens"].clone();
        assert_eq!((p(1, "."), p(1, "x"), p(5, ".")), (json!(32), json!(1), json!(5)));
    }

    #[test]
    fn refuses_what_it_cannot_say() {
        let e = |v: Value| completion_request(&v, "m").unwrap_err();
        assert!(e(json!({ "messages": [] })).contains("non-empty"));
        assert!(e(json!({ "messages": [{ "role": "user", "content": [{ "type": "document" }] }] })).contains("document"));
        assert!(e(json!({ "messages": [{ "role": "user", "content": "a" }], "tool_choice": { "type": "any" } })).contains("input schema"));
    }

    #[test]
    fn reads_both_kinds_of_reply() {
        let c = from_chat(&json!({ "choices": [{ "finish_reason": "length", "message": { "content": "a" } }], "usage": { "prompt_tokens": 10, "completion_tokens": 2, "prompt_tokens_details": { "cached_tokens": 4 } } }));
        assert_eq!((c.text.as_str(), c.reason, c.tokens.input, c.tokens.cached), ("a", "max_tokens", 10, 4));
        let r = from_response(&json!({ "output": [{ "type": "message", "content": [{ "text": "b" }] }, { "type": "function_call", "call_id": "c", "name": "n", "arguments": "{}" }] }));
        assert_eq!((r.text.as_str(), r.reason, r.calls[0].id.as_str()), ("b", "tool_use", "c"));
    }
}
