//! Sources behind an API key: Anthropic's API and DeepSeek, which speaks the same
//! protocol, are passed through; OpenAI is translated (openai.rs).

use super::models::split_1m;
use super::session::error_body;
use super::slots::{slot_for, Config};
use super::reply;
use crate::core;
use axum::body::Body;
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;

pub fn http() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            // A key must not follow a redirect to somewhere else.
            .redirect(reqwest::redirect::Policy::custom(|a| a.error("unexpected redirect")))
            .build()
            .expect("the system's TLS works")
    })
}

/// Where a source's API is. CCGW_TEST_API puts all of them behind one address (tests).
pub fn origin(provider: &str) -> String {
    if let Ok(base) = std::env::var("CCGW_TEST_API") {
        return format!("{base}/{provider}");
    }
    match provider {
        "anthropic" => "https://api.anthropic.com",
        "deepseek" => "https://api.deepseek.com",
        _ => "https://api.openai.com",
    }
    .into()
}

pub fn key_or_problem(provider: &str) -> Result<String, String> {
    let (name, env) = match provider {
        "anthropic" => ("Anthropic", "ANTHROPIC_API_KEY"),
        "deepseek" => ("DeepSeek", "DEEPSEEK_API_KEY"),
        _ => ("OpenAI", "OPENAI_API_KEY"),
    };
    core::read_api_key(provider).filter(|k| !k.is_empty()).ok_or_else(|| format!("Configure {env} for ccgw: add the {name} key in CCGW Panel."))
}

/// "[1m]" is how Claude Code and ccgw name the 1M-context variant; the API does not know
/// it. Its 1M models take long contexts under their plain name.
pub fn upstream_text(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(mut v) if v["model"].as_str().is_some_and(|m| split_1m(m).1) => {
            v["model"] = split_1m(v["model"].as_str().unwrap_or("")).0.into();
            v.to_string()
        }
        _ => raw.into(), // as it came; the API explains what is wrong with it
    }
}

/// Thinking blocks are signed by the service that wrote them, so a chat carried over from
/// another source is refused. The same request without them, if it has any.
fn without_thinking(text: &str) -> Option<String> {
    let mut v: Value = serde_json::from_str(text).ok()?;
    let mut dropped = false;
    let messages = v["messages"].as_array_mut()?;
    for m in messages.iter_mut().filter(|m| m["role"] == "assistant") {
        if let Some(c) = m["content"].as_array_mut() {
            let before = c.len();
            c.retain(|b| !b["type"].as_str().unwrap_or("").ends_with("thinking"));
            dropped |= c.len() < before;
        }
    }
    messages.retain(|m| m["content"].as_array().is_none_or(|c| !c.is_empty()));
    dropped.then(|| v.to_string())
}

pub fn is_anthropic_route(method: &Method, path: &str) -> bool {
    if method == Method::GET {
        let id = path.strip_prefix("/v1/models/");
        return path == "/v1/models" || id.is_some_and(|i| !i.is_empty() && i.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)));
    }
    method == Method::POST && matches!(path, "/v1/messages" | "/v1/messages/count_tokens")
}

/// `path` starts at the API's root and has the query, if any.
pub async fn proxy(provider: &str, method: Method, path: &str, headers: &HeaderMap, body: Option<String>) -> Response {
    let name = if provider == "deepseek" { "DeepSeek" } else { "Anthropic" };
    let key = match key_or_problem(provider) {
        Ok(k) => k,
        Err(e) => return reply(503, error_body("api_error", &e)),
    };
    let base = origin(provider) + if provider == "deepseek" { "/anthropic" } else { "" };
    let send = |body: Option<String>| {
        let mut r = http().request(method.clone(), format!("{base}{path}")).header("x-api-key", &key);
        r = r.header("anthropic-version", headers.get("anthropic-version").and_then(|v| v.to_str().ok()).unwrap_or("2023-06-01"));
        for h in ["anthropic-beta", "anthropic-workspace-id", "accept"] {
            if let Some(v) = headers.get(h) {
                r = r.header(h, v);
            }
        }
        match body {
            Some(b) => r.header("content-type", "application/json").body(b),
            None => r,
        }
        .send()
    };
    let unreachable = || reply(502, error_body("api_error", &format!("Could not reach the {name} API.")));
    let Ok(mut up) = send(body.clone()).await else { return unreachable() };
    if up.status().as_u16() >= 400 {
        let (status, head) = (up.status(), up.headers().clone());
        let Ok(text) = up.text().await else { return unreachable() };
        let lower = text.to_lowercase();
        let retry = body.as_deref().filter(|_| status == 400 && lower.contains("signature") && lower.contains("thinking")).and_then(without_thinking);
        let Some(retry) = retry else { return refused(status, &head, text) };
        match send(Some(retry)).await {
            Ok(r) => up = r,
            Err(_) => return unreachable(),
        }
    }
    let mut r = Response::builder().status(up.status());
    for (k, v) in forwarded(up.headers()) {
        r = r.header(k, v);
    }
    r.body(Body::from_stream(up.bytes_stream())).unwrap_or_else(|_| unreachable())
}

fn refused(status: reqwest::StatusCode, head: &HeaderMap, text: String) -> Response {
    let mut r = Response::builder().status(status);
    for (k, v) in forwarded(head) {
        r = r.header(k, v);
    }
    r.body(Body::from(text)).unwrap_or_else(|_| reply(502, error_body("api_error", "bad response")))
}

fn forwarded(h: &HeaderMap) -> impl Iterator<Item = (&axum::http::HeaderName, &axum::http::HeaderValue)> {
    h.iter().filter(|(k, _)| matches!(k.as_str(), "content-type" | "cache-control" | "retry-after" | "request-id") || k.as_str().starts_with("anthropic-ratelimit-"))
}

pub async fn deepseek(cfg: &Config, req: &Value, headers: &HeaderMap) -> Response {
    let mut v = req.clone();
    // DeepSeek maps Claude's names itself; a slot the user changed overrides that.
    if let Some(s) = slot_for(cfg, "deepseek", v["model"].as_str().unwrap_or("")).filter(|s| s.model != s.default) {
        v["model"] = s.model.into();
    } else if let Some(m) = v["model"].as_str().map(|m| split_1m(m).0.to_string()) {
        v["model"] = m.into();
    }
    // It answers 422 to a client tool that spells out the default type.
    for t in v["tools"].as_array_mut().into_iter().flatten().filter(|t| t["type"] == "custom") {
        t.as_object_mut().expect("has a type").shift_remove("type");
    }
    proxy("deepseek", Method::POST, "/v1/messages", headers, Some(v.to_string())).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_a_body_as_it_came_unless_it_names_a_1m_model() {
        let odd = "{ \"model\":\"claude-opus-5-5\",  \"max_tokens\":1 }";
        assert_eq!(upstream_text(odd), odd);
        assert_eq!(upstream_text("{oops"), "{oops");
        assert_eq!(upstream_text("{\"model\":\"claude-opus-5-5[1m]\",\"max_tokens\":1}"), "{\"model\":\"claude-opus-5-5\",\"max_tokens\":1}");
    }

    #[test]
    fn drops_foreign_thinking() {
        let v = json!({ "messages": [{ "role": "user", "content": "a" }, { "role": "assistant", "content": [{ "type": "thinking" }] }, { "role": "assistant", "content": [{ "type": "redacted_thinking" }, { "type": "text", "text": "b" }] }] });
        let out: Value = serde_json::from_str(&without_thinking(&v.to_string()).unwrap()).unwrap();
        assert_eq!(out["messages"], json!([{ "role": "user", "content": "a" }, { "role": "assistant", "content": [{ "type": "text", "text": "b" }] }]));
        assert!(without_thinking(&json!({ "messages": [{ "role": "user", "content": "a" }] }).to_string()).is_none());
    }

    #[test]
    fn limits_the_routes() {
        assert!(is_anthropic_route(&Method::GET, "/v1/models/claude-x.1"));
        assert!(!is_anthropic_route(&Method::GET, "/v1/models/a/b"));
        assert!(!is_anthropic_route(&Method::POST, "/v1/files"));
        assert!(is_anthropic_route(&Method::POST, "/v1/messages"));
    }
}
