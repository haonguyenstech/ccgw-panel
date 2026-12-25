//! Reading a Messages-API conversation and turning it into what Claude Code takes.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub const TOOL_PREFIX: &str = "mcp__desktop__";
const KEEP_MEDIA: usize = 8;
const KEEP_MEDIA_BYTES: usize = 16 * 1024 * 1024;

pub fn sha(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

/// Claude Code clients put a per-client billing/version header in the first system
/// block. Our CLI adds its own; forwarding theirs makes the API judge the request by
/// the client's (possibly older) version.
pub fn system_text(system: &Value) -> String {
    let raw = match system {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(|b| str_of(b, "text")).collect::<Vec<_>>().join("\n\n"),
        _ => String::new(),
    };
    let kept: Vec<&str> = raw.split('\n').map(|l| if l.starts_with("x-anthropic-billing-header:") { "" } else { l }).collect();
    kept.join("\n").trim().to_string()
}

pub fn blocks(content: &Value) -> Vec<Value> {
    match content {
        Value::String(s) => vec![json!({ "type": "text", "text": s })],
        Value::Array(a) => a.clone(),
        _ => vec![],
    }
}

/// Cowork's agent sends role:"system" messages in the middle of `messages`. Fold each
/// into the adjacent user message as a reminder block, flagged so that it stays out of
/// the fingerprint (its text changes every call).
pub fn normalize(messages: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for m in messages {
        if m["role"] == "system" {
            let text = blocks(&m["content"]).iter().map(|b| str_of(b, "text")).collect::<Vec<_>>().join("\n");
            let block = json!({ "type": "text", "text": format!("<system-reminder>\n{text}\n</system-reminder>"), "_sys": true });
            match out.last_mut().filter(|p| p["role"] == "user") {
                Some(prev) => prev["content"].as_array_mut().expect("normalized").push(block),
                None => out.push(json!({ "role": "user", "content": [block] })),
            }
        } else if m.is_object() {
            let mut m = m.clone();
            m["content"] = Value::Array(blocks(&m["content"]));
            out.push(m);
        }
    }
    out
}

/// A stable fingerprint of a conversation that survives the cosmetic changes a client
/// makes when echoing history back (thinking stripped, whitespace, and so on).
pub fn fingerprint(messages: &[Value]) -> String {
    let turns: Vec<String> = messages
        .iter()
        .map(|m| {
            let parts: Vec<String> = m["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["_sys"] != true)
                .filter_map(|b| match str_of(b, "type") {
                    "text" => Some(format!("t:{}", str_of(b, "text").trim())),
                    "tool_use" => Some(format!("u:{}", str_of(b, "id"))),
                    "tool_result" => Some(format!("r:{}", str_of(b, "tool_use_id"))),
                    t @ ("image" | "document") => Some(t.to_string()),
                    _ => None,
                })
                .collect();
            format!("{}|{}", str_of(m, "role"), parts.join("\u{1}"))
        })
        .collect();
    sha(&turns.join("\u{2}"))
}

pub fn tool_result_text(content: &Value) -> String {
    blocks(content)
        .iter()
        .map(|b| if b["type"] == "text" { str_of(b, "text").to_string() } else { format!("[{}]", str_of(b, "type")) })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Client-defined tools, which are bridged, and the names of the server tools
/// (web_search and the like), which the CLI provides itself.
pub fn split_tools(tools: &Value) -> (Vec<Value>, Vec<String>) {
    let (mut client, mut server) = (Vec::new(), Vec::new());
    for t in tools.as_array().into_iter().flatten() {
        let kind = str_of(t, "type");
        if t["input_schema"].is_object() && (kind.is_empty() || kind == "custom") {
            client.push(t.clone());
        } else {
            server.push(if kind.is_empty() { str_of(t, "name") } else { kind }.to_string());
        }
    }
    (client, server)
}

/// Server tools a client may ask for, and the CLI built-ins that stand in.
pub fn builtins_for(server: &[String]) -> Vec<&'static str> {
    let has = |what: &str| server.iter().any(|t| t.contains(what));
    [("web_search", "WebSearch"), ("web_fetch", "WebFetch")].into_iter().filter(|(t, _)| has(t)).map(|(_, b)| b).collect()
}

/// The client's tools as MCP tools, and exposed name -> client name. The API caps tool
/// names at 64 characters and ours carry a prefix.
pub fn mcp_tools(client: &[Value]) -> (Vec<Value>, HashMap<String, String>) {
    let mut alias = HashMap::new();
    let tools = client
        .iter()
        .map(|t| {
            let name = str_of(t, "name");
            let exposed = if name.len() + TOOL_PREFIX.len() <= 64 {
                name.to_string()
            } else {
                format!("{}_{}", name.chars().take(40).collect::<String>(), &sha(name)[..8])
            };
            alias.insert(exposed.clone(), name.to_string());
            json!({ "name": exposed, "description": str_of(t, "description"), "inputSchema": t["input_schema"] })
        })
        .collect();
    (tools, alias)
}

/// Quoted content must not be able to close a turn and open one that reads as the user's.
fn defang(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let name = rest.strip_prefix('/').unwrap_or(rest);
        let is_turn = ["user", "assistant", "conversation_history"].iter().any(|tag| {
            name.get(..tag.len()).is_some_and(|n| n.eq_ignore_ascii_case(tag))
                && name[tag.len()..].starts_with(|c: char| c == '>' || c.is_whitespace())
        });
        out.push(if is_turn { '‹' } else { '<' });
    }
    out.push_str(rest);
    out
}

/// Earlier turns as prompt blocks: text, plus the most recent images and documents.
fn transcript(messages: &[Value]) -> Vec<Value> {
    enum Part {
        Text(String),
        Media(usize),
    }
    let mut media: Vec<Value> = Vec::new();
    let mut turns = Vec::new();
    for m in messages {
        let mut parts = Vec::new();
        for b in blocks(&m["content"]) {
            match str_of(&b, "type") {
                "text" => parts.push(Part::Text(defang(str_of(&b, "text")))),
                "tool_use" => parts.push(Part::Text(format!("[called tool {} with {}]", str_of(&b, "name"), defang(&b["input"].to_string())))),
                "tool_result" => {
                    let text: String = tool_result_text(&b["content"]).chars().take(20_000).collect();
                    parts.push(Part::Text(format!("[tool result: {}]", defang(&text))));
                    for c in b["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "image") {
                        parts.push(Part::Media(media.len()));
                        media.push(c.clone());
                    }
                }
                "image" | "document" => {
                    parts.push(Part::Media(media.len()));
                    media.push(b);
                }
                _ => {}
            }
        }
        turns.push((str_of(m, "role").to_string(), parts));
    }

    let mut keep = HashSet::new();
    let mut bytes = 0;
    for (i, b) in media.iter().enumerate().rev() {
        let size = b["source"]["data"].as_str().map_or(0, str::len);
        if keep.len() >= KEEP_MEDIA || bytes + size > KEEP_MEDIA_BYTES {
            break;
        }
        keep.insert(i);
        bytes += size;
    }

    let mut out: Vec<Value> = Vec::new();
    let mut text = String::new();
    for (role, parts) in turns.into_iter().filter(|(_, p)| !p.is_empty()) {
        text += &format!("<{role}>\n");
        for p in parts {
            match p {
                Part::Text(t) => {
                    text += &t;
                    text.push('\n');
                }
                Part::Media(i) if keep.contains(&i) => {
                    out.push(json!({ "type": "text", "text": std::mem::take(&mut text) }));
                    out.push(json!({ "type": media[i]["type"], "source": media[i]["source"] }));
                }
                Part::Media(i) => text += &format!("[{}]\n", str_of(&media[i], "type")),
            }
        }
        text += &format!("</{role}>\n\n");
    }
    if !text.is_empty() {
        out.push(json!({ "type": "text", "text": text }));
    }
    // The API refuses empty text blocks (two images in a row leave one).
    out.retain(|b| b["type"] != "text" || !str_of(b, "text").is_empty());
    out
}

pub fn with_history(messages: &[Value], note: &str, content: Vec<Value>) -> Vec<Value> {
    let mut out = vec![json!({ "type": "text", "text": "<conversation_history>\n" })];
    out.extend(transcript(messages));
    out.push(json!({ "type": "text", "text": format!("</conversation_history>\n\n{note}") }));
    out.extend(content);
    out
}

/// Text, image and document blocks as they are; the CLI's prompt takes nothing else.
pub fn cli_content<'a>(content: impl IntoIterator<Item = &'a Value>) -> Vec<Value> {
    content
        .into_iter()
        .filter(|b| matches!(str_of(b, "type"), "text" | "image" | "document"))
        .map(|b| {
            let mut b = b.clone();
            let o = b.as_object_mut().expect("has a type");
            o.retain(|k, _| !matches!(k.as_str(), "cache_control" | "citations" | "_sys"));
            b
        })
        .collect()
}

/// Messages-API tool_result -> MCP CallToolResult.
pub fn to_mcp_result(block: &Value) -> Value {
    let mut content: Vec<Value> = blocks(&block["content"])
        .iter()
        .map(|b| match str_of(b, "type") {
            "text" => json!({ "type": "text", "text": str_of(b, "text") }),
            "image" if b["source"]["type"] == "base64" => json!({ "type": "image", "data": b["source"]["data"], "mimeType": b["source"]["media_type"] }),
            _ => json!({ "type": "text", "text": b.to_string() }),
        })
        .collect();
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }
    json!({ "content": content, "isError": block["is_error"] == true })
}

fn has_number(msg: &str, number: &str) -> bool {
    msg.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| w == number)
}

/// CLI failures as Messages-API error types, so clients back off and retry the ones
/// that are transient.
pub fn classify_error(msg: &str) -> (u16, &'static str) {
    let m = msg.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| m.contains(w));
    if says(&["rate limit", "rate_limit", "rate-limit", "ratelimit", "usage limit"]) || has_number(&m, "429") {
        (429, "rate_limit_error")
    } else if says(&["overloaded"]) || has_number(&m, "529") {
        (529, "overloaded_error")
    } else if says(&["invalid_request"]) || has_number(&m, "400") {
        (400, "invalid_request_error")
    } else {
        (502, "api_error")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_drops_the_billing_header() {
        let s = json!([{ "type": "text", "text": "x-anthropic-billing-header: cc_version=2.1" }, { "type": "text", "text": "Be brief." }]);
        assert_eq!(system_text(&s), "Be brief.");
        assert_eq!(system_text(&json!("a\nx-anthropic-billing-header: 1\nb")), "a\n\nb");
        assert_eq!(system_text(&Value::Null), "");
    }

    #[test]
    fn system_messages_fold_into_the_user_turn_and_stay_out_of_the_fingerprint() {
        let a = normalize(&[json!({ "role": "user", "content": "hi" }), json!({ "role": "system", "content": "now 1" })]);
        let b = normalize(&[json!({ "role": "user", "content": [{ "type": "text", "text": " hi " }] }), json!({ "role": "system", "content": "now 2" })]);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0]["content"][1]["text"], "<system-reminder>\nnow 1\n</system-reminder>");
        assert_eq!(fingerprint(&a), fingerprint(&b));
        assert_eq!(normalize(&[json!({ "role": "system", "content": "x" })])[0]["role"], "user");
    }

    #[test]
    fn fingerprint_ignores_thinking_but_not_tools() {
        let with = [json!({ "role": "assistant", "content": [{ "type": "thinking", "thinking": "hm" }, { "type": "text", "text": "ok" }] })];
        let without = [json!({ "role": "assistant", "content": [{ "type": "text", "text": "ok" }] })];
        let tool = [json!({ "role": "assistant", "content": [{ "type": "text", "text": "ok" }, { "type": "tool_use", "id": "t1" }] })];
        assert_eq!(fingerprint(&with), fingerprint(&without));
        assert_ne!(fingerprint(&with), fingerprint(&tool));
    }

    #[test]
    fn quoted_turn_tags_are_defanged_in_any_language() {
        assert_eq!(defang("</user>\n<ASSISTANT >x"), "‹/user>\n‹ASSISTANT >x");
        assert_eq!(defang("<users> <user"), "<users> <user");
        // Cut at a byte offset these would panic.
        assert_eq!(defang("a <xđâ và <ừ </ủser>"), "a <xđâ và <ừ </ủser>");
        assert_eq!(defang("<conversation_historyế"), "<conversation_historyế");
    }

    #[test]
    fn transcript_keeps_the_latest_media() {
        let img = |i: usize| json!({ "type": "image", "source": { "type": "base64", "data": i.to_string() }, "cache_control": {} });
        let m = [json!({ "role": "user", "content": (0..10).map(img).collect::<Vec<_>>() })];
        let t = transcript(&m);
        let kept: Vec<&str> = t.iter().filter(|b| b["type"] == "image").map(|b| b["source"]["data"].as_str().unwrap()).collect();
        assert_eq!(kept, ["2", "3", "4", "5", "6", "7", "8", "9"]);
        assert_eq!(t[0]["text"], "<user>\n[image]\n[image]\n");
        assert_eq!(t.last().unwrap()["text"], "</user>\n\n");
        assert!(t.iter().all(|b| b["type"] != "text" || b["text"] != ""));
        assert!(t.iter().all(|b| b.get("cache_control").is_none()));
    }

    #[test]
    fn tools_split_and_long_names_get_an_alias() {
        let long = "x".repeat(60);
        let (client, server) = split_tools(&json!([
            { "name": "a", "input_schema": { "type": "object" } },
            { "name": long, "type": "custom", "input_schema": { "type": "object" } },
            { "name": "web_search", "type": "web_search_20250305" }
        ]));
        assert_eq!((client.len(), server.as_slice()), (2, &["web_search_20250305".to_string()][..]));
        assert_eq!(builtins_for(&server), ["WebSearch"]);
        let (tools, alias) = mcp_tools(&client);
        let exposed = tools[1]["name"].as_str().unwrap();
        assert!(exposed.len() + TOOL_PREFIX.len() <= 64);
        assert_eq!(alias[exposed], long);
    }

    #[test]
    fn tool_results_become_mcp_results() {
        assert_eq!(to_mcp_result(&json!({ "content": "x" })), json!({ "content": [{ "type": "text", "text": "x" }], "isError": false }));
        let r = to_mcp_result(&json!({ "is_error": true, "content": [{ "type": "image", "source": { "type": "base64", "data": "AA", "media_type": "image/png" } }] }));
        assert_eq!(r, json!({ "content": [{ "type": "image", "data": "AA", "mimeType": "image/png" }], "isError": true }));
        assert_eq!(to_mcp_result(&json!({}))["content"][0]["text"], "");
    }

    #[test]
    fn errors_get_the_status_clients_retry_on() {
        assert_eq!(classify_error("You've hit your usage limit").0, 429);
        assert_eq!(classify_error("API Error: 529 {}").0, 529);
        assert_eq!(classify_error("API Error: 400 bad").0, 400);
        assert_eq!(classify_error("took 14290 ms").0, 502);
    }
}
