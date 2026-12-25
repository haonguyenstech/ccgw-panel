//! Serves the Messages API through the locally signed-in Codex CLI (a ChatGPT plan).
//!
//! One `codex app-server` process holds every conversation as a thread. The system prompt
//! is the thread's base instructions and earlier turns are put into its history, so a chat
//! can be picked up from any other source. The client's tools are the thread's dynamic
//! tools: when the model calls one, Codex asks us; we end the reply with tool_use and
//! answer once the next request brings the tool_result.
//! Codex's own shell, MCP servers, plugins and hooks stay out of these threads.

use super::conversation::*;
use super::openai::image_url;
use super::session::OutTx;
use super::slots::{slot_for, slots, Config};
use super::usage::Facts;
use super::writer::{Call, Tokens, Writer};
use super::{lock, log, random_hex, Gateway};
use crate::core;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

const OFF: [&str; 13] = [
    "plugins", "hooks", "apps", "multi_agent", "memories", "goals", "shell_tool", "image_generation", "browser_use", "computer_use", "skill_mcp_dependency_install",
    "model_catalog_in_context", "model_catalog_lookup",
];

/// A failure whose text is meant for the user.
#[derive(Debug, Clone)]
pub struct Failure(u16, String);
type Res<T> = Result<T, Failure>;

fn stopped() -> Failure {
    Failure(502, "Codex stopped unexpectedly".into())
}
fn invalid(m: impl Into<String>) -> Failure {
    Failure(400, m.into())
}

fn error_type(status: u16) -> &'static str {
    match status {
        400 | 409 => "invalid_request_error",
        429 => "rate_limit_error",
        529 => "overloaded_error",
        _ => "api_error",
    }
}

fn turn_failure(e: &Value) -> Failure {
    let message = e["message"].as_str().unwrap_or("the turn failed");
    let info = &e["codexErrorInfo"];
    let kind = info.as_str().or_else(|| info.as_object()?.keys().next().map(String::as_str)).unwrap_or("");
    let has = |words: &[&str]| words.iter().any(|w| kind.contains(w));
    match kind {
        // Clients compact the conversation when they read this wording.
        "contextWindowExceeded" => Failure(400, format!("prompt is too long: {message}")),
        // Not 401: Desktop turns that into a generic "run /login" and drops the message.
        "unauthorized" => Failure(400, "Codex is not signed in. Run: codex login".into()),
        "serverOverloaded" => Failure(529, format!("Codex: {message}")),
        _ if has(&["usageLimit", "rateLimit", "SpendLimit"]) => Failure(429, format!("Codex: {message}")),
        _ => Failure(if has(&["modelNotFound", "badRequest", "Policy"]) { 400 } else { 502 }, format!("Codex: {message}")),
    }
}

// ---------------------------------------------------------------- app-server

#[derive(Default)]
struct Thread {
    busy: bool,
    turn: Option<String>,
    fp: String,
    fp_len: usize,
    context: u64,
    /// tool_use id handed to the client -> Codex's request id
    calls: HashMap<String, Value>,
    used: Option<Instant>,
}

struct Session {
    thread: String,
    key: String,
    names: HashMap<String, String>,
    state: Mutex<Thread>,
    events: tokio::sync::Mutex<mpsc::UnboundedReceiver<Value>>,
}

pub struct Server {
    stdin: Mutex<Option<mpsc::UnboundedSender<String>>>,
    waiting: Mutex<HashMap<u64, oneshot::Sender<Res<Value>>>>,
    next: AtomicU64,
    sessions: Mutex<HashMap<String, (Arc<Session>, mpsc::UnboundedSender<Value>)>>,
    dead: AtomicBool,
    end: tokio::sync::Notify,
    models: Mutex<Vec<Value>>,
    off: Mutex<Value>,
}

impl Server {
    /// Starts `codex app-server` and speaks its JSON-RPC over stdio.
    async fn start(cfg: &Config, live: impl Fn(bool) + Send + 'static) -> Res<Arc<Self>> {
        let chosen = cfg.get("codexPath").and_then(Value::as_str).filter(|s| !s.is_empty());
        let (program, prefix) = core::find_codex(chosen).ok_or(Failure(503, "Codex CLI not found. Install it (npm i -g @openai/codex), then run: codex login".into()))?;
        let work = core::home_dir().join("work");
        let _ = std::fs::create_dir_all(&work);
        let mut cmd = core::quiet(program);
        cmd.args(prefix).arg("app-server").args(OFF.iter().flat_map(|f| ["--disable", f])).current_dir(work).env("PATH", core::login_path());
        let mut child = tokio::process::Command::from(cmd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Failure(502, format!("Could not run Codex: {e}")))?;
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let me = Arc::new(Server {
            stdin: Mutex::new(Some(tx)),
            waiting: Mutex::default(),
            next: AtomicU64::new(1),
            sessions: Mutex::default(),
            dead: AtomicBool::new(false),
            end: tokio::sync::Notify::new(),
            models: Mutex::default(),
            off: Mutex::new(json!({})),
        });
        let mut stdin = child.stdin.take().expect("piped");
        tokio::spawn(async move {
            while let Some(l) = rx.recv().await {
                if stdin.write_all((l + "\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        let reader = me.clone();
        live(true);
        tokio::spawn(async move {
            let mut lines = BufReader::new(child.stdout.take().expect("piped")).split(b'\n');
            loop {
                let line = tokio::select! { l = lines.next_segment() => l, _ = reader.end.notified() => break };
                let Ok(Some(line)) = line else { break };
                if let Ok(m) = serde_json::from_slice::<Value>(&line) {
                    reader.on_message(m);
                }
            }
            reader.dead.store(true, Ordering::SeqCst);
            lock(&reader.stdin).take();
            lock(&reader.waiting).clear(); // every waiter gets "stopped"
            lock(&reader.sessions).clear();
            let _ = child.kill().await;
            live(false);
        });
        let guard = EndOnDrop(Some(me.clone()));
        let hello = json!({ "clientInfo": { "name": "ccgw", "title": "ccgw", "version": "1.0" }, "capabilities": { "experimentalApi": true } });
        me.request("initialize", hello).await?;
        me.write(json!({ "method": "initialized" }));
        guard.keep();
        Ok(me)
    }

    fn write(&self, v: Value) {
        if let Some(tx) = &*lock(&self.stdin) {
            let _ = tx.send(v.to_string());
        }
    }

    async fn request(&self, method: &str, params: Value) -> Res<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.waiting).insert(id, tx);
        self.write(json!({ "id": id, "method": method, "params": params }));
        if self.dead.load(Ordering::SeqCst) {
            return Err(stopped());
        }
        rx.await.unwrap_or(Err(stopped()))
    }

    /// Asks for something nobody waits on.
    fn tell(&self, method: &str, params: Value) {
        self.write(json!({ "id": self.next.fetch_add(1, Ordering::Relaxed), "method": method, "params": params }));
    }

    fn on_message(&self, m: Value) {
        if m["method"].is_null() {
            if let Some(tx) = m["id"].as_u64().and_then(|id| lock(&self.waiting).remove(&id)) {
                let _ = tx.send(if m["error"].is_null() { Ok(m["result"].clone()) } else { Err(Failure(502, format!("Codex: {}", m["error"]["message"].as_str().unwrap_or("error")))) });
            }
            return;
        }
        let asks = !m["id"].is_null();
        let to = m["params"]["threadId"].as_str().and_then(|t| lock(&self.sessions).get(t).map(|(_, tx)| tx.clone()));
        match to {
            Some(tx) if !asks || m["method"] == "item/tool/call" => drop(tx.send(m)),
            // approvals and the like
            _ if asks => self.write(json!({ "id": m["id"], "error": { "code": -32601, "message": "not available through ccgw" } })),
            _ => {}
        }
    }

    async fn learn(&self) -> Res<()> {
        let (config, models) = tokio::try_join!(self.request("config/read", json!({ "includeLayers": false })), self.catalog())?;
        // Switched off one by one: an empty table would leave the configured ones in place.
        let names = config["config"]["mcp_servers"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default();
        *lock(&self.off) = names.into_iter().map(|n| (n, json!({ "enabled": false }))).collect::<serde_json::Map<_, _>>().into();
        *lock(&self.models) = models;
        Ok(())
    }

    async fn catalog(&self) -> Res<Vec<Value>> {
        let r = self.request("model/list", json!({ "limit": 100 })).await?;
        Ok(r["data"].as_array().into_iter().flatten().filter(|m| m["hidden"] != true).cloned().collect())
    }

    pub fn close(&self) {
        self.end.notify_one();
    }

    pub fn sessions(&self) -> usize {
        lock(&self.sessions).len()
    }

    fn all(&self) -> Vec<Arc<Session>> {
        lock(&self.sessions).values().map(|(s, _)| s.clone()).collect()
    }

    /// Whether a thread waits for one of these tool results.
    pub fn waits_for(&self, results: &[Value]) -> bool {
        self.all().iter().any(|s| s.waits_for(results))
    }

    pub fn evict(&self, max: usize, ttl: Duration) {
        let mut idle: Vec<(Duration, Arc<Session>)> = self
            .all()
            .into_iter()
            .filter_map(|s| {
                let t = lock(&s.state);
                let idle = (!t.busy).then(|| t.used.map_or(Duration::ZERO, |u| u.elapsed()));
                drop(t);
                idle.map(|i| (i, s))
            })
            .collect();
        idle.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        for (t, s) in idle {
            if self.sessions() > max || t > ttl {
                self.drop_session(&s);
            }
        }
    }

    fn drop_session(&self, s: &Session) {
        if lock(&self.sessions).remove(&s.thread).is_none() {
            return;
        }
        self.answer(s, &[], "");
        if let Some(turn) = lock(&s.state).turn.take() {
            self.tell("turn/interrupt", json!({ "threadId": s.thread, "turnId": turn }));
        }
        self.tell("thread/unsubscribe", json!({ "threadId": s.thread }));
    }

    /// Hands tool results to the calls that wait for them; the rest are cancelled.
    fn answer(&self, s: &Session, results: &[Value], extra: &str) {
        let mut calls = std::mem::take(&mut lock(&s.state).calls);
        let ours: Vec<(&Value, Value)> = results.iter().filter_map(|b| Some((b, calls.remove(b["tool_use_id"].as_str()?)?))).collect();
        let last = ours.len().saturating_sub(1);
        for (i, (b, request)) in ours.into_iter().enumerate() {
            let mut items: Vec<Value> = result_parts(b)
                .into_iter()
                .map(|p| match p {
                    Part::Image(url) => json!({ "type": "inputImage", "imageUrl": url }),
                    Part::Text(t) => json!({ "type": "inputText", "text": t }),
                })
                .collect();
            // What the user typed next to the results has no other way into a running turn.
            if !extra.is_empty() && i == last {
                items.push(json!({ "type": "inputText", "text": format!("\n\nThe user adds:\n{extra}") }));
            }
            self.write(json!({ "id": request, "result": { "contentItems": items, "success": b["is_error"] != true } }));
        }
        for request in calls.into_values() {
            self.write(json!({ "id": request, "result": { "contentItems": [{ "type": "inputText", "text": "cancelled" }], "success": false } }));
        }
    }
}

struct EndOnDrop(Option<Arc<Server>>);
impl EndOnDrop {
    fn keep(mut self) {
        self.0 = None;
    }
}
impl Drop for EndOnDrop {
    fn drop(&mut self) {
        if let Some(s) = self.0.take() {
            s.close();
        }
    }
}

/// The models this ChatGPT plan offers.
pub async fn list_models(cfg: &Config) -> Result<Vec<String>, String> {
    let ask = async {
        let server = Server::start(cfg, |_| {}).await?;
        let _end = EndOnDrop(Some(server.clone()));
        server.catalog().await
    };
    match tokio::time::timeout(Duration::from_secs(20), ask).await {
        Ok(Ok(m)) => Ok(m.iter().filter_map(|m| m["model"].as_str().map(String::from)).collect()),
        Ok(Err(e)) => Err(e.1),
        Err(_) => Err("Codex did not answer in time".into()),
    }
}

/// The one shared process, started when it is not there.
pub async fn shared(gw: &Arc<Gateway>) -> Res<Arc<Server>> {
    let mut slot = gw.codex.lock().await;
    if let Some(s) = slot.as_ref().filter(|s| !s.dead.load(Ordering::SeqCst)) {
        return Ok(s.clone());
    }
    let counter = gw.clone();
    let live = move |up| {
        if up {
            counter.live.fetch_add(1, Ordering::SeqCst);
        } else {
            counter.live.fetch_sub(1, Ordering::SeqCst);
        }
    };
    let start = async {
        let s = Server::start(&gw.router.config(), live).await?;
        let guard = EndOnDrop(Some(s.clone()));
        s.learn().await?;
        guard.keep();
        Ok(s)
    };
    let s = tokio::time::timeout(Duration::from_secs(30), start).await.unwrap_or(Err(Failure(504, "Codex did not answer in time".into())))?;
    *slot = Some(s.clone());
    Ok(s)
}

// ---------------------------------------------------------------- conversation -> Codex

enum Part {
    Text(String),
    Image(String),
}

/// A tool_result's parts, or a note when it holds none.
fn result_parts(b: &Value) -> Vec<Part> {
    let parts: Vec<Part> = blocks(&b["content"])
        .iter()
        .map(|b| match b["type"].as_str().unwrap_or("") {
            "image" => image_url(b).map_or_else(|| Part::Text(b.to_string()), Part::Image),
            "text" => Part::Text(b["text"].as_str().unwrap_or("").into()),
            "tool_reference" => Part::Text(format!("Tool reference: {}", b["tool_name"].as_str().unwrap_or(""))),
            _ => Part::Text(b.to_string()),
        })
        .collect();
    if parts.is_empty() { vec![Part::Text("(no output)".into())] } else { parts }
}

/// Codex keeps the "mcp__" prefix, which most of Desktop's tools carry, for itself.
fn tool_alias(name: &str) -> String {
    let plain = name.strip_prefix("mcp__").map_or(name.to_string(), |r| format!("app__{r}"));
    let alias: String = plain.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if alias.len() <= 64 { alias } else { format!("{}_{}", &alias[..55], &sha(name)[..8]) }
}

fn user_input(content: &[Value]) -> Res<Vec<Value>> {
    let text = |t: &Value| json!({ "type": "text", "text": t, "text_elements": [] });
    let mut out = Vec::new();
    for b in content {
        match b["type"].as_str().unwrap_or("unknown") {
            "text" if b["text"] == "" => {}
            "text" => out.push(text(&b["text"])),
            "tool_result" => {}
            "image" if image_url(b).is_some() => out.push(json!({ "type": "image", "url": image_url(b) })),
            "document" if b["source"]["type"] == "text" => out.push(text(&b["source"]["data"])),
            kind => return Err(invalid(format!("Codex does not support this {kind} input block"))),
        }
    }
    Ok(out)
}

/// Earlier turns as the items Codex keeps in a thread's history.
fn history_items(messages: &[Value]) -> Vec<Value> {
    fn say(items: &mut Vec<Value>, role: &str, part: Value) {
        match items.last_mut().filter(|l| l["type"] == "message" && l["role"] == role) {
            Some(l) => l["content"].as_array_mut().expect("a list").push(part),
            None => items.push(json!({ "type": "message", "role": role, "content": [part] })),
        }
    }
    let mut items = Vec::new();
    for m in messages {
        let role = m["role"].as_str().unwrap_or("user");
        let kind = if role == "assistant" { "output_text" } else { "input_text" };
        for b in blocks(&m["content"]) {
            match b["type"].as_str().unwrap_or("") {
                "text" if b["text"] != "" => say(&mut items, role, json!({ "type": kind, "text": b["text"] })),
                "image" => {
                    if let Some(url) = image_url(&b) {
                        say(&mut items, role, json!({ "type": "input_image", "image_url": url }));
                    }
                }
                "document" if b["source"]["type"] == "text" => say(&mut items, role, json!({ "type": kind, "text": b["source"]["data"] })),
                "tool_use" => {
                    let input = if b["input"].is_null() { "{}".to_string() } else { b["input"].to_string() };
                    items.push(json!({ "type": "function_call", "call_id": b["id"], "name": tool_alias(b["name"].as_str().unwrap_or("")), "arguments": input }));
                }
                "tool_result" => {
                    let mark = if b["is_error"] == true { "Tool error: " } else { "" };
                    let output: Vec<Value> = result_parts(&b)
                        .into_iter()
                        .map(|p| match p {
                            Part::Image(url) => json!({ "type": "input_image", "image_url": url }),
                            Part::Text(t) => json!({ "type": "input_text", "text": format!("{mark}{t}") }),
                        })
                        .collect();
                    items.push(json!({ "type": "function_call_output", "call_id": b["tool_use_id"], "output": output }));
                }
                _ => {}
            }
        }
    }
    items
}

/// Drops web-search citation marks (U+E200 … U+E201), which only ChatGPT can render.
#[derive(Default)]
struct Citations(String);
impl Citations {
    fn clean(&mut self, text: &str) -> String {
        self.0.push_str(text);
        let mut out = String::new();
        loop {
            let Some(open) = self.0.find('\u{E200}') else {
                out.push_str(&std::mem::take(&mut self.0));
                return out;
            };
            out.push_str(&self.0[..open]);
            match self.0[open..].find('\u{E201}') {
                Some(end) => self.0 = self.0[open + end + '\u{E201}'.len_utf8()..].to_string(),
                None => {
                    self.0 = self.0[open..].to_string();
                    return out;
                }
            }
        }
    }
}

fn pick_model(cfg: &Config, models: &[Value], requested: &str) -> Value {
    let Some(slot) = slot_for(cfg, "codex", requested).or_else(|| slots(cfg, "codex").into_iter().nth(1)) else { return Value::Null };
    let has = models.iter().find(|m| m["model"] == *slot.model);
    // A default this plan does not offer gives way to the plan's own.
    let own = || models.iter().find(|m| slot.model == slot.default && m["isDefault"] == true);
    has.or_else(own).cloned().unwrap_or_else(|| json!({ "model": slot.model }))
}

fn effort_for(req: &Value, model: &Value, one_shot: bool) -> Option<String> {
    let want = req["output_config"]["effort"].as_str().or((one_shot || req["thinking"]["type"] == "disabled").then_some("low"))?;
    let known = model["supportedReasoningEfforts"].as_array()?;
    known.iter().any(|e| [&e["reasoningEffort"], &e["effort"], e].into_iter().any(|v| v == want)).then(|| want.into())
}

// ---------------------------------------------------------------- one request

impl Session {
    fn waits_for(&self, results: &[Value]) -> bool {
        let t = lock(&self.state);
        results.iter().any(|b| b["tool_use_id"].as_str().is_some_and(|id| t.calls.contains_key(id)))
    }

    fn claim(&self) -> bool {
        let mut t = lock(&self.state);
        !std::mem::replace(&mut t.busy, true)
    }
}

struct Work<'a> {
    gw: &'a Arc<Gateway>,
    server: Arc<Server>,
    session: Option<Arc<Session>>,
}
impl Drop for Work<'_> {
    /// Whatever ended the turn before its reply was through, the thread is of no more use.
    fn drop(&mut self) {
        if let Some(s) = self.session.take() {
            self.server.drop_session(&s);
        }
    }
}

pub async fn turn(gw: Arc<Gateway>, req: Value, out: OutTx, facts: Facts) {
    let mut w = Writer::new(out.clone(), &req, "claude-sonnet-5");
    let done = tokio::select! {
        r = run(&gw, &req, &mut w, &facts) => r,
        _ = out.closed() => return,
    };
    match done {
        Ok((calls, tokens)) => w.finish(&calls, if calls.is_empty() { "end_turn" } else { "tool_use" }, tokens),
        Err(Failure(status, m)) => w.fail(status, error_type(status), &m),
    }
}

async fn run(gw: &Arc<Gateway>, req: &Value, w: &mut Writer, facts: &Facts) -> Res<(Vec<Call>, Tokens)> {
    let messages = normalize(req["messages"].as_array().map_or(&[], Vec::as_slice));
    let last = messages.last().filter(|m| m["role"] == "user").ok_or_else(|| invalid("last message must be a user message"))?;
    let last = last["content"].as_array().cloned().unwrap_or_default();
    let server = shared(gw).await?;
    let model = pick_model(&gw.router.config(), &lock(&server.models), req["model"].as_str().unwrap_or(""));
    let name = model["model"].as_str().unwrap_or("").to_string();
    facts.answered_by(&name);
    let (client, server_tools) = split_tools(&req["tools"]);
    let web = server_tools.iter().any(|t| t.contains("web_search"));
    let system = system_text(&req["system"]);
    // A thread keeps its instructions and tools for life.
    let key = sha(&json!([system, client, web]).to_string());
    let one_shot = req["stream"] != true && client.is_empty() && !web;
    let results: Vec<Value> = last.iter().filter(|b| b["type"] == "tool_result").cloned().collect();
    let mut work = Work { gw, server: server.clone(), session: None };

    let waiting = server.all().into_iter().find(|s| s.waits_for(&results));
    let kind;
    if let Some(s) = waiting {
        if !s.claim() {
            return Err(Failure(409, "conversation is busy".into()));
        }
        work.session = Some(s.clone());
        kind = "tool-result";
        let said: Vec<&str> = last.iter().filter(|b| b["type"] == "text" && b["_sys"] != true).filter_map(|b| b["text"].as_str()).filter(|t| !t.trim().is_empty()).collect();
        server.answer(&s, &results, &said.join("\n\n"));
    } else {
        let past = &messages[..messages.len() - 1];
        let mut input = user_input(&last)?;
        let fp = fingerprint(past);
        let known = server.all().into_iter().find(|s| {
            let t = lock(&s.state);
            let fits = !t.busy && t.calls.is_empty() && s.key == key && t.fp_len == past.len() && t.fp == fp;
            drop(t);
            fits && s.claim()
        });
        kind = if known.is_some() { "follow-up" } else if past.is_empty() { "new" } else { "new+history" };
        let s = match known {
            Some(s) => s,
            None => {
                let tools: Vec<Value> = client
                    .iter()
                    .map(|t| json!({ "type": "function", "name": tool_alias(t["name"].as_str().unwrap_or("")), "description": t["description"].as_str().unwrap_or(""), "inputSchema": t["input_schema"] }))
                    .collect();
                let off = lock(&server.off).clone();
                let started = server
                    .request("thread/start", json!({
                        "model": name, "cwd": core::home_dir().join("work"), "ephemeral": true, "approvalPolicy": "never", "sandbox": "read-only", "environments": [],
                        "baseInstructions": if system.is_empty() { "You are a helpful AI assistant." } else { &system },
                        "config": { "mcp_servers": off, "web_search": if web { "live" } else { "disabled" }, "project_doc_max_bytes": 0, "include_permissions_instructions": false,
                            "include_environment_context": false, "include_apps_instructions": false, "skills": { "include_instructions": false } },
                        "dynamicTools": tools,
                    }))
                    .await?;
                let thread = started["thread"]["id"].as_str().ok_or_else(|| Failure(502, "Codex did not open a conversation".into()))?.to_string();
                let (tx, rx) = mpsc::unbounded_channel();
                let names = client.iter().filter_map(|t| t["name"].as_str()).map(|n| (tool_alias(n), n.to_string())).collect();
                let s = Arc::new(Session { thread: thread.clone(), key, names, state: Mutex::new(Thread { busy: true, ..Default::default() }), events: tokio::sync::Mutex::new(rx) });
                lock(&server.sessions).insert(thread, (s.clone(), tx));
                work.session = Some(s.clone());
                let mut earlier = past.to_vec();
                if !results.is_empty() {
                    earlier.push(json!({ "role": "user", "content": results }));
                }
                let items = history_items(&earlier);
                if !items.is_empty() {
                    server.request("thread/inject_items", json!({ "threadId": s.thread, "items": items })).await?;
                }
                s
            }
        };
        work.session = Some(s.clone());
        if input.is_empty() {
            let text = if results.is_empty() { "(empty)" } else { "The tool results are in. Continue." };
            input.push(json!({ "type": "text", "text": text, "text_elements": [] }));
        }
        while s.events.lock().await.try_recv().is_ok() {} // left over from the last turn
        let mut start = json!({ "threadId": s.thread, "input": input, "model": name });
        if let Some(e) = effort_for(req, &model, one_shot) {
            start["effort"] = e.into();
        }
        let started = server.request("turn/start", start).await?;
        lock(&s.state).turn = started["turn"]["id"].as_str().map(Into::into);
    }
    let session = work.session.clone().expect("set in both branches");
    {
        let mut t = lock(&session.state);
        if t.context == 0 {
            t.context = json!([req["system"], req["messages"], client]).to_string().len() as u64 * 2 / 7; // a rough start
        }
    }
    log!("codex {kind} model={name} msgs={} tools={} stream={}{}", messages.len(), client.len(), req["stream"] == true, if one_shot { " one-shot" } else { "" });

    let (calls, tokens) = follow(&session, w, facts).await?;

    // Before the reply ends: the next request can come right behind it.
    let mut content = Vec::new();
    if !w.text.is_empty() {
        content.push(json!({ "type": "text", "text": w.text }));
    }
    content.extend(calls.iter().map(|c| json!({ "type": "tool_use", "id": c.id })));
    let mut seen = messages;
    seen.push(json!({ "role": "assistant", "content": content }));
    {
        let mut t = lock(&session.state);
        t.fp = fingerprint(&seen);
        t.fp_len = seen.len();
        t.used = Some(Instant::now());
        t.busy = false;
    }
    if !one_shot {
        work.session = None; // stays open
        work.gw.evict_codex(&server);
    }
    Ok((calls, tokens))
}

/// One reply's worth of the turn.
async fn follow(s: &Session, w: &mut Writer, facts: &Facts) -> Res<(Vec<Call>, Tokens)> {
    let mut events = s.events.lock().await;
    let mut calls: Vec<Call> = Vec::new();
    // Codex counts a call that uses tools only once their results are in. Until then the
    // client gets the size of the prompt before it, and `facts` catch up in the next reply.
    let mut tokens = Tokens { input: lock(&s.state).context, ..Default::default() };
    let mut readable = Citations::default();
    let (mut item, mut counted) = (String::new(), false);
    facts.spent(0, 0, 0);
    loop {
        // Calls made together arrive together; then Codex waits for us.
        let wait = if calls.is_empty() { 10_000 } else if counted { 60 } else { 400 };
        let m = match tokio::time::timeout(Duration::from_millis(wait), events.recv()).await {
            Ok(Some(m)) => m,
            Ok(None) => return Err(stopped()),
            Err(_) if calls.is_empty() => {
                w.start(); // a long think: pings from here on keep the client waiting
                continue;
            }
            Err(_) => break,
        };
        let p = &m["params"];
        match m["method"].as_str().unwrap_or("") {
            "item/agentMessage/delta" => {
                let id = p["itemId"].as_str().unwrap_or("");
                if !item.is_empty() && item != id {
                    w.say("\n\n");
                }
                item = id.into();
                w.say(&readable.clean(p["delta"].as_str().unwrap_or("")));
            }
            "item/tool/call" => {
                let id = format!("toolu_{}", random_hex());
                lock(&s.state).calls.insert(id.clone(), m["id"].clone());
                let tool = p["tool"].as_str().unwrap_or("");
                let arguments = if p["arguments"].is_null() { "{}".into() } else { p["arguments"].to_string() };
                calls.push(Call { id, name: s.names.get(tool).cloned().unwrap_or_else(|| tool.into()), arguments });
            }
            "thread/tokenUsage/updated" => {
                // The prompt as of the last call, so clients see how full the context is; output adds up.
                let u = |k: &str| p["tokenUsage"]["last"][k].as_u64().unwrap_or(0);
                let (input, cached, output) = (u("inputTokens"), u("cachedInputTokens"), u("outputTokens"));
                facts.spent(input.saturating_sub(cached), output, cached);
                lock(&s.state).context = input;
                tokens = Tokens { input, cached, output: tokens.output + output };
                counted = true;
            }
            "turn/completed" => {
                let mut t = lock(&s.state);
                if t.turn.as_deref().is_some_and(|id| p["turn"]["id"] != id) {
                    continue; // an earlier one
                }
                t.turn = None;
                if p["turn"]["status"] != "completed" {
                    return Err(turn_failure(&p["turn"]["error"]));
                }
                break;
            }
            _ => {}
        }
    }
    Ok((calls, tokens))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_citation_marks_split_across_pieces() {
        let mut c = Citations::default();
        assert_eq!(c.clean("a\u{E200}ci"), "a");
        assert_eq!(c.clean("te\u{E201}b\u{E200}x\u{E201}c"), "bc");
        assert_eq!(c.clean("ế"), "ế");
    }

    #[test]
    fn renames_tools_codex_would_refuse() {
        assert_eq!(tool_alias("mcp__a__b.c"), "app__a__b_c");
        assert_eq!(tool_alias("look"), "look");
        assert_eq!(tool_alias(&"x".repeat(80)).len(), 64);
    }

    #[test]
    fn history_keeps_order_and_joins_turns() {
        let h = history_items(&[
            json!({ "role": "user", "content": [{ "type": "text", "text": "a" }, { "type": "text", "text": "b" }] }),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "c" }, { "type": "tool_use", "id": "t", "name": "mcp__x", "input": { "k": 1 } }] }),
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "r", "is_error": true }, { "type": "text", "text": "d" }] }),
        ]);
        let kinds: Vec<&str> = h.iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["message", "message", "function_call", "function_call_output", "message"]);
        assert_eq!(h[0]["content"].as_array().unwrap().len(), 2);
        assert_eq!((&h[2]["name"], &h[2]["arguments"]), (&json!("app__x"), &json!("{\"k\":1}")));
        assert_eq!(h[3]["output"][0]["text"], "Tool error: r");
    }

    #[test]
    fn picks_the_plans_default_for_a_missing_one() {
        let models = [json!({ "model": "gpt-a", "isDefault": true, "supportedReasoningEfforts": [{ "reasoningEffort": "low" }] }), json!({ "model": "gpt-5.6-luna" })];
        let c = Config::new();
        assert_eq!(pick_model(&c, &models, "claude-opus-5-6")["model"], "gpt-a");
        assert_eq!(pick_model(&c, &models, "claude-haiku-5-5")["model"], "gpt-5.6-luna");
        assert_eq!(effort_for(&json!({}), &models[0], true).as_deref(), Some("low"));
        assert_eq!(effort_for(&json!({ "output_config": { "effort": "max" } }), &models[0], false), None);
    }

    #[test]
    fn turn_errors_read_well() {
        assert_eq!(turn_failure(&json!({ "message": "m", "codexErrorInfo": "usageLimitExceeded" })).0, 429);
        assert_eq!(turn_failure(&json!({ "message": "m", "codexErrorInfo": { "contextWindowExceeded": {} } })).1, "prompt is too long: m");
        assert_eq!(turn_failure(&Value::Null).0, 502);
    }
}
