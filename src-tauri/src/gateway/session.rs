//! One Claude Code process per Desktop conversation.
//!
//! The process is spoken to the way the Agent SDK does it: stream-json both ways, with
//! `control_request`s for the settings and an in-band MCP server ("desktop") carrying
//! the client's tools. When the model calls one, the CLI waits for our MCP answer; the
//! reply to Desktop ends with `tool_use`, and the next request's `tool_result` is it.

use super::conversation::*;
use super::usage::{self, Facts};
use super::{log, models::split_1m, Gateway};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, Notify};

const TOOL_TIMEOUT_MS: u64 = 30 * 60_000;
const INIT_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_SYSTEM: &str = "You are Claude, a helpful AI assistant made by Anthropic.";

/// What a turn sends to whoever answers the HTTP request.
pub enum Out {
    Json(u16, Value),
    Sse(String),
    End,
}
pub type OutTx = mpsc::UnboundedSender<Out>;

pub fn error_body(kind: &str, message: &str) -> Value {
    json!({ "type": "error", "error": { "type": kind, "message": message } })
}

// ---------------------------------------------------------------- response sink

const USAGE: [&str; 4] = ["input_tokens", "output_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"];

/// Merges the CLI's stream events for one Desktop request into one Messages-API reply.
/// A CLI turn may span several API messages (its own WebSearch, say); those tool blocks
/// are hidden. The reply ends at end_turn or at the first call of a client tool.
pub struct Sink {
    out: OutTx,
    facts: Facts,
    turn: u64,
    stream: bool,
    model: String,
    /// The history this turn answers.
    messages: Vec<Value>,
    /// The process has no use after this reply.
    one_shot: bool,
    started: bool,
    index: HashMap<u64, usize>, // CLI block index -> ours, for the current CLI message
    content: Vec<Value>,
    json: Vec<String>, // tool input as it comes in, per block
    usage: [u64; 4],
    prior_output: u64,
    bridged: Vec<String>, // tool calls in this CLI message that Desktop must run
    stop: Option<Value>,
    message_id: Option<String>,
    got_result: bool,
    /// The previous turn's result is still to come; it must not be taken for this one's.
    stale_result: bool,
}

impl Sink {
    pub fn new(out: OutTx, facts: Facts, turn: u64, req: &Value, messages: Vec<Value>, one_shot: bool) -> Self {
        Sink {
            out,
            facts,
            turn,
            stream: req["stream"] == true,
            model: req["model"].as_str().unwrap_or("").into(),
            messages,
            one_shot,
            started: false,
            index: HashMap::new(),
            content: vec![],
            json: vec![],
            usage: [0; 4],
            prior_output: 0,
            bridged: vec![],
            stop: None,
            message_id: None,
            got_result: false,
            stale_result: false,
        }
    }

    fn send(&self, event: &str, data: Value) {
        if self.stream {
            let _ = self.out.send(Out::Sse(format!("event: {event}\ndata: {data}\n\n")));
        }
    }

    /// Desktop sizes the context (and decides when to compact) from these numbers, so
    /// they must describe one API call, not a sum. message_delta usage is cumulative for
    /// its message; when the CLI loops over its own tools, the input side is the last
    /// call's and only output adds up.
    fn add_usage(&mut self, u: &Value, fresh: bool) {
        if !u.is_object() {
            return;
        }
        if fresh {
            self.prior_output += self.usage[1];
        }
        for (i, k) in USAGE.iter().enumerate() {
            match u[k].as_u64() {
                Some(n) => self.usage[i] = n,
                None if fresh => self.usage[i] = 0,
                None => {}
            }
        }
    }

    fn total_usage(&self) -> Value {
        let mut m = Map::new();
        for (i, k) in USAGE.iter().enumerate() {
            m.insert((*k).into(), (self.usage[i] + if i == 1 { self.prior_output } else { 0 }).into());
        }
        Value::Object(m)
    }

    /// Takes one stream event; true when the reply is complete.
    fn on_event(&mut self, e: &Value, alias: &HashMap<String, String>) -> bool {
        let ours = |s: &Self| e["index"].as_u64().and_then(|i| s.index.get(&i)).copied();
        match e["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.index.clear();
                self.bridged.clear();
                self.add_usage(&e["message"]["usage"], true);
                if !self.started {
                    self.started = true;
                    let mut m = e["message"].clone();
                    self.message_id = m["id"].as_str().map(Into::into);
                    if !self.model.is_empty() {
                        m["model"] = self.model.as_str().into();
                    }
                    m["content"] = json!([]);
                    self.send("message_start", json!({ "type": "message_start", "message": m }));
                }
            }
            "content_block_start" => {
                let b = &e["content_block"];
                let block = match (b["type"].as_str().unwrap_or(""), b["name"].as_str().and_then(|n| n.strip_prefix(TOOL_PREFIX))) {
                    ("text" | "thinking" | "redacted_thinking", _) => b.clone(),
                    ("tool_use", Some(exposed)) => {
                        self.bridged.push(b["id"].as_str().unwrap_or("").into());
                        let name = alias.get(exposed).map_or(exposed, String::as_str);
                        json!({ "type": "tool_use", "id": b["id"], "name": name, "input": {} })
                    }
                    _ => return false, // the CLI's own tool: hidden
                };
                let index = self.content.len();
                self.index.insert(e["index"].as_u64().unwrap_or(0), index);
                self.send("content_block_start", json!({ "type": "content_block_start", "index": index, "content_block": block }));
                self.content.push(block);
                self.json.push(String::new());
            }
            "content_block_delta" => {
                let Some(index) = ours(self) else { return false };
                let d = &e["delta"];
                let mut append = |key: &str| {
                    if let (Some(more), Value::String(s)) = (d[key].as_str(), &mut self.content[index][key]) {
                        s.push_str(more);
                    }
                };
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => append("text"),
                    "thinking_delta" => append("thinking"),
                    "signature_delta" => self.content[index]["signature"] = d["signature"].clone(),
                    "input_json_delta" => self.json[index].push_str(d["partial_json"].as_str().unwrap_or("")),
                    "citations_delta" => return false,
                    _ => {}
                }
                self.send("content_block_delta", json!({ "type": "content_block_delta", "index": index, "delta": d }));
            }
            "content_block_stop" => {
                if let Some(index) = ours(self) {
                    self.send("content_block_stop", json!({ "type": "content_block_stop", "index": index }));
                }
            }
            "message_delta" => {
                self.add_usage(&e["usage"], false);
                let is_tool = e["delta"]["stop_reason"] == "tool_use";
                if is_tool && self.bridged.is_empty() {
                    return false; // the CLI runs its own tool and carries on
                }
                self.stop = Some(e["delta"].clone());
                return is_tool;
            }
            "message_stop" => return self.stop.is_some(),
            _ => {}
        }
        false
    }

    fn stopped_for_tool(&self) -> bool {
        self.stop.as_ref().is_some_and(|d| d["stop_reason"] == "tool_use")
    }

    /// Ends the reply and returns its content.
    fn complete(&mut self) -> Vec<Value> {
        let (reason, sequence) = match &self.stop {
            Some(d) => (d["stop_reason"].clone(), d["stop_sequence"].clone()),
            None => ("end_turn".into(), Value::Null),
        };
        let usage = self.total_usage();
        self.send("message_delta", json!({ "type": "message_delta", "delta": { "stop_reason": reason, "stop_sequence": sequence }, "usage": usage }));
        self.send("message_stop", json!({ "type": "message_stop" }));
        let mut content = std::mem::take(&mut self.content);
        for (c, input) in content.iter_mut().zip(&self.json) {
            if c["type"] == "tool_use" {
                c["input"] = serde_json::from_str(input).unwrap_or_else(|_| json!({}));
            }
        }
        let _ = self.out.send(if self.stream {
            Out::End
        } else {
            let id = self.message_id.clone().unwrap_or_else(|| format!("msg_{}", super::random_hex()));
            Out::Json(200, json!({ "id": id, "type": "message", "role": "assistant", "model": self.model, "content": content,
                "stop_reason": reason, "stop_sequence": sequence, "usage": usage }))
        });
        content
    }

    /// A failure before any output is a real HTTP status that clients know to retry.
    fn fail(self, message: &str) {
        let (status, kind) = classify_error(message);
        let body = error_body(kind, message);
        if self.stream && self.started {
            self.send("error", body);
            let _ = self.out.send(Out::End);
        } else {
            let _ = self.out.send(Out::Json(status, body));
        }
    }
}

// ---------------------------------------------------------------- session

/// A tool call the CLI is waiting on: the control request and the MCP request in it.
struct Waiting {
    request: Value,
    rpc: Value,
}

#[derive(Default)]
struct Inner {
    stdin: Option<mpsc::UnboundedSender<String>>,
    tools: Vec<Value>,
    offered: String, // the client's tools as JSON, to notice a change
    alias: HashMap<String, String>,
    waiting: HashMap<String, Waiting>, // tool_use id -> the CLI's call
    handed: HashSet<String>,           // calls handed to Desktop, not yet answered
    results: HashMap<String, Value>,   // results that came before the CLI asked
    sink: Option<Sink>,
    busy: bool,
    dead: bool,
    last_used: Option<Instant>,
    model: String,
    thinking: Option<Option<u64>>,
    fp: String, // fingerprint of the history this session has seen
    fp_len: usize,
    awaiting_result: bool,
    /// Results still owed after an interrupt; busy until they are in.
    owed: u8,
    stopped_turn: u64,
    /// Its one reply is out; it only stays until Claude Code has said what that used.
    closing: bool,
    /// Replies since the last result, and the process's token counts as of then.
    replies: Vec<Facts>,
    counts: HashMap<String, usage::Tokens>,
}

pub struct Session {
    pub id: u64,
    /// System prompt and built-in tools, which a process is started with.
    pub key: String,
    inner: Mutex<Inner>,
    init: Mutex<Option<oneshot::Sender<Result<Value, String>>>>,
    next: AtomicU64,
    end: Notify,
    listed: Notify,
    settled: Notify,
}

/// What a request needs a session set to.
pub struct Wanted {
    pub model: String,
    pub thinking: Option<u64>,
    pub tools: Vec<Value>,
}

/// None leaves it to the CLI (adaptive thinking).
pub fn thinking_budget(req: &Value) -> Option<u64> {
    match req["thinking"]["type"].as_str() {
        None | Some("disabled") => Some(0),
        Some("enabled") => Some(req["thinking"]["budget_tokens"].as_u64().filter(|n| *n > 0).unwrap_or(8000)),
        Some(_) => None,
    }
}

/// Settings of a Claude Code session the gateway itself was started from.
const NOT_OURS: &[&str] = &[
    "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_EFFORT_LEVEL", "CLAUDE_EFFORT", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED", "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_CHILD_NOTES_DIR", "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_CODE_EXECPATH", "CLAUDE_PID", "NODE_OPTIONS",
];

impl Session {
    /// Starts a process and waits until it is ready for a prompt.
    pub async fn start(gw: &Arc<Gateway>, id: u64, key: &str, system: &str, builtins: &[&str]) -> Result<Arc<Session>, String> {
        let t0 = Instant::now();
        let Some((program, prefix)) = gw.claude() else {
            return Err("Claude Code CLI not found. Install it (https://claude.com/claude-code), run `claude` and log in, then retry.".into());
        };
        let mut allowed = vec!["mcp__desktop"];
        allowed.extend(builtins);
        let mut cmd = std::process::Command::new(program);
        cmd.args(prefix)
            .args(["--output-format", "stream-json", "--verbose", "--input-format", "stream-json"])
            .args(["--allowedTools", &allowed.join(","), "--tools", &builtins.join(",")])
            .args(["--setting-sources=", "--strict-mcp-config", "--permission-mode", "bypassPermissions"])
            .args(["--include-partial-messages", "--no-session-persistence"])
            .current_dir(&gw.work_dir)
            .env("PATH", crate::core::login_path())
            .env("CLAUDE_AGENT_SDK_CLIENT_APP", "ccgw/1.0")
            .env("MCP_TOOL_TIMEOUT", TOOL_TIMEOUT_MS.to_string());
        if gw.router.on() {
            cmd.env("CLAUDE_CODE_MAX_RETRIES", "2"); // another source can take over: do not keep trying for minutes
        }
        for name in NOT_OURS {
            cmd.env_remove(name);
        }
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
        let mut child = tokio::process::Command::from(cmd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("could not run Claude Code: {e}"))?;

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let (init_tx, init_rx) = oneshot::channel();
        let session = Arc::new(Session {
            id,
            key: key.into(),
            inner: Mutex::new(Inner { stdin: Some(stdin_tx), offered: "[]".into(), last_used: Some(t0), ..Default::default() }),
            init: Mutex::new(Some(init_tx)),
            next: AtomicU64::new(1),
            end: Notify::new(),
            listed: Notify::new(),
            settled: Notify::new(),
        });

        let mut stdin = child.stdin.take().expect("piped");
        tokio::spawn(async move {
            while let Some(mut line) = stdin_rx.recv().await {
                line.push('\n');
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        let stderr = child.stderr.take().expect("piped");
        let said = Arc::new(Mutex::new(String::new())); // its last words, for the error message
        let words = said.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).split(b'\n');
            while let Ok(Some(l)) = lines.next_segment().await {
                let l = String::from_utf8_lossy(&l).trim().to_string();
                if !l.is_empty() {
                    *words.lock().unwrap_or_else(|e| e.into_inner()) = l.chars().take(400).collect();
                }
            }
        });

        let (me, owner) = (session.clone(), gw.clone());
        gw.live.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
            let mut lines = BufReader::new(child.stdout.take().expect("piped")).split(b'\n');
            loop {
                let line = tokio::select! {
                    l = lines.next_segment() => l,
                    _ = me.end.notified() => break,
                };
                let Ok(Some(line)) = line else { break };
                if let Ok(m) = serde_json::from_slice::<Value>(&line) {
                    me.on_message(&owner, m);
                }
            }
            let last = said.lock().unwrap_or_else(|e| e.into_inner()).clone();
            me.finish_off(&owner, &if last.is_empty() { "Claude Code session ended".into() } else { format!("Claude Code session ended: {last}") });
            // Its input is closed now, which ends it; insist if it does not go.
            if owner.stopping() || tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
            owner.live.fetch_sub(1, Ordering::SeqCst);
        });

        session.control(&mut session.lock(), "init", json!({
            "subtype": "initialize",
            "sdkMcpServers": ["desktop"],
            "sdkMcpServerConfigs": { "desktop": { "timeout": TOOL_TIMEOUT_MS } },
            "sdkMcpServerManifests": { "desktop": { "initializeResult": mcp_hello("2025-11-25"), "toolsListResult": { "tools": [] } } },
            "systemPrompt": [if system.is_empty() { DEFAULT_SYSTEM } else { system }],
        }));
        // Dropped half way (its spare is no longer wanted), the process must go too.
        let guard = CloseOnDrop(Some((session.clone(), gw.clone())));
        match tokio::time::timeout(INIT_TIMEOUT, init_rx).await {
            Ok(Ok(Ok(info))) => {
                gw.learn_models(&info["models"]);
                log!("warm process ready in {} ms", t0.elapsed().as_millis());
                guard.keep();
                Ok(session)
            }
            Ok(Ok(Err(e))) => Err(e),
            Ok(Err(_)) => Err("Claude Code session ended".into()),
            Err(_) => Err("Claude Code did not start in time".into()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write(inner: &Inner, message: Value) {
        if let Some(tx) = &inner.stdin {
            let _ = tx.send(message.to_string());
        }
    }

    fn control(&self, inner: &mut Inner, what: &str, request: Value) {
        let id = format!("{what}-{}", self.next.fetch_add(1, Ordering::Relaxed));
        Self::write(inner, json!({ "request_id": id, "type": "control_request", "request": request }));
    }

    fn answer(inner: &Inner, request: &Value, rpc: Value) {
        Self::write(inner, json!({ "type": "control_response", "response": { "subtype": "success", "request_id": request, "response": { "mcp_response": rpc } } }));
    }

    fn answer_call(inner: &Inner, w: Waiting, result: Value) {
        Self::answer(inner, &w.request, json!({ "result": result, "jsonrpc": "2.0", "id": w.rpc }));
    }

    pub fn is_dead(&self) -> bool {
        self.lock().dead
    }

    /// Takes the session for a request, if it is free.
    pub fn claim(&self) -> bool {
        let mut i = self.lock();
        let free = !i.busy && !i.dead;
        if free {
            i.busy = true;
            i.last_used = Some(Instant::now());
        }
        free
    }

    /// Takes the session out of service, unless a request has just claimed it.
    pub fn retire(&self) -> bool {
        let mut i = self.lock();
        let free = !i.busy && !i.dead;
        i.dead |= free;
        free
    }

    /// Gives back a claimed session that was not prompted after all.
    pub fn release(&self) {
        self.lock().busy = false;
    }

    /// For eviction: how long it has been idle, and whether it waits on Desktop's tools.
    pub fn idle(&self) -> Option<(Duration, bool)> {
        let i = self.lock();
        (!i.busy).then(|| (i.last_used.map_or(Duration::ZERO, |t| t.elapsed()), !i.handed.is_empty()))
    }

    pub fn waits_for(&self, tool_results: &[Value]) -> bool {
        let i = self.lock();
        !i.dead && tool_results.iter().any(|b| b["tool_use_id"].as_str().is_some_and(|id| i.handed.contains(id)))
    }

    /// How much of this conversation the session has already seen.
    pub fn seen_of(&self, key: &str, messages: &[Value]) -> Option<usize> {
        let i = self.lock();
        let open = !i.dead && (!i.busy || i.owed > 0) && self.key == key && i.handed.is_empty();
        (open && i.fp_len > 0 && i.fp_len < messages.len() && i.fp == fingerprint(&messages[..i.fp_len])).then_some(i.fp_len)
    }

    /// Just stopped: gives the interrupted turn a moment to wind down.
    pub async fn wait_settled(&self) {
        let settled = self.settled.notified();
        if self.lock().owed > 0 {
            let _ = tokio::time::timeout(Duration::from_secs(5), settled).await;
        }
    }

    /// Live settings: the CLI takes them mid-conversation.
    pub async fn configure(&self, want: Wanted) {
        let listed = self.listed.notified();
        {
            let mut i = self.lock();
            // Not waited for: a fresh process acknowledges only after its first prompt.
            if !want.model.is_empty() && want.model != i.model {
                self.control(&mut i, "model", json!({ "subtype": "set_model", "model": want.model }));
                i.model = want.model;
            }
            if i.thinking != Some(want.thinking) {
                let display = want.thinking.filter(|n| *n > 0).map(|_| "summarized");
                self.control(&mut i, "thinking", json!({ "subtype": "set_max_thinking_tokens", "max_thinking_tokens": want.thinking, "thinking_display": display }));
                i.thinking = Some(want.thinking);
            }
            let offered = Value::Array(want.tools).to_string();
            if offered == i.offered {
                return;
            }
            let Ok(Value::Array(tools)) = serde_json::from_str(&offered) else { return };
            (i.tools, i.alias) = mcp_tools(&tools);
            i.offered = offered;
            self.control(&mut i, "tools", json!({ "subtype": "mcp_message", "server_name": "desktop",
                "message": { "method": "notifications/tools/list_changed", "jsonrpc": "2.0" } }));
        }
        // Prompted before it has the new list, the model would not know the tools.
        if tokio::time::timeout(Duration::from_secs(2), listed).await.is_err() {
            log!("s{} did not ask for the new tools", self.id);
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    /// Prompts a claimed session; the reply goes to the sink.
    pub fn prompt(&self, mut sink: Sink, content: Vec<Value>) {
        let mut i = self.lock();
        if i.dead {
            return sink.fail("Claude Code session ended");
        }
        sink.stale_result = i.awaiting_result;
        i.replies.push(sink.facts.clone());
        i.sink = Some(sink);
        Self::write(&i, json!({ "type": "user", "message": { "role": "user", "content": content }, "parent_tool_use_id": null }));
    }

    /// Continues a turn that waits on tools with their results, and with any text that
    /// came along as the next prompt.
    pub fn resume(&self, sink: Sink, tool_results: &[Value], extra: Vec<Value>) {
        let mut i = self.lock();
        if i.dead {
            return sink.fail("Claude Code session ended");
        }
        i.replies.push(sink.facts.clone());
        i.sink = Some(sink);
        for b in tool_results {
            let id = b["tool_use_id"].as_str().unwrap_or("");
            if i.handed.remove(id) {
                match i.waiting.remove(id) {
                    Some(w) => Self::answer_call(&i, w, to_mcp_result(b)),
                    None => drop(i.results.insert(id.into(), to_mcp_result(b))),
                }
            }
        }
        if !extra.is_empty() {
            Self::write(&i, json!({ "type": "user", "message": { "role": "user", "content": extra }, "parent_tool_use_id": null, "priority": "next" }));
        }
    }

    // ------------------------------------------------------------ from the CLI

    fn on_message(self: &Arc<Self>, gw: &Arc<Gateway>, m: Value) {
        if gw.debug {
            log!("s{} cli> {}", self.id, m.to_string().chars().take(300).collect::<String>());
        }
        let mut i = self.lock();
        i.last_used = Some(Instant::now());
        let close = match m["type"].as_str().unwrap_or("") {
            "stream_event" if m["parent_tool_use_id"].is_null() => {
                let i = &mut *i;
                i.sink.as_mut().is_some_and(|sink| sink.on_event(&m["event"], &i.alias)) && self.finish(i)
            }
            "result" => self.on_result(&mut i, &m),
            "assistant" if !m["error"].is_null() => {
                let text: Vec<&str> = m["message"]["content"].as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect();
                let kind = m["error"].as_str().map_or_else(|| m["error"].to_string(), Into::into);
                let text = text.join(" ").trim().to_string();
                let failed = i.sink.is_some();
                let close = self.fail(&mut i, &if text.is_empty() { kind } else { format!("{kind}: {text}") });
                i.awaiting_result |= failed; // the turn's result follows
                close
            }
            "control_request" => {
                self.on_request(&mut i, &m);
                false
            }
            "control_cancel_request" => {
                i.waiting.retain(|_, w| w.request != m["request_id"]);
                false
            }
            "control_response" => self.on_response(&m["response"]),
            _ => false,
        };
        drop(i);
        if close {
            self.close(gw);
        }
    }

    fn on_response(&self, r: &Value) -> bool {
        let id = r["request_id"].as_str().unwrap_or("");
        let error = (r["subtype"] == "error").then(|| r["error"].as_str().unwrap_or("unknown error").to_string());
        if id.starts_with("init-") {
            if let Some(tx) = self.init.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = tx.send(error.map_or_else(|| Ok(r["response"].clone()), Err));
            }
            return false;
        }
        if let Some(e) = &error {
            log!("s{} {id} failed: {e}", self.id);
        }
        error.is_some() && id.starts_with("interrupt-")
    }

    fn on_request(&self, i: &mut Inner, m: &Value) {
        let (request, body) = (&m["request_id"], &m["request"]);
        if body["subtype"] != "mcp_message" {
            let error = format!("Unsupported control request subtype: {}", body["subtype"].as_str().unwrap_or("?"));
            return Self::write(i, json!({ "type": "control_response", "response": { "subtype": "error", "request_id": request, "error": error } }));
        }
        let rpc = &body["message"];
        let id = &rpc["id"];
        if id.is_null() || rpc["method"].is_null() {
            return Self::answer(i, request, json!({ "jsonrpc": "2.0", "result": {}, "id": 0 })); // a notification
        }
        let result = match rpc["method"].as_str().unwrap_or("") {
            "tools/call" => {
                let call = rpc["params"]["_meta"]["claudecode/toolUseId"].as_str().map_or_else(super::random_hex, Into::into);
                let w = Waiting { request: request.clone(), rpc: id.clone() };
                match i.results.remove(&call) {
                    Some(result) => Self::answer_call(i, w, result),
                    None => drop(i.waiting.insert(call, w)),
                }
                return;
            }
            "tools/list" => {
                self.listed.notify_waiters();
                json!({ "tools": i.tools })
            }
            "initialize" => mcp_hello(rpc["params"]["protocolVersion"].as_str().unwrap_or("2025-11-25")),
            "ping" => json!({}),
            _ => return Self::answer(i, request, json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } })),
        };
        Self::answer(i, request, json!({ "result": result, "jsonrpc": "2.0", "id": id }));
    }

    /// Claude Code counts per process, all turns together: this turn is what was added.
    fn count(&self, i: &mut Inner, m: &Value) {
        // The next turn can have begun already; its reply is not part of this result.
        let begun = i.sink.as_ref().is_some_and(|s| s.stale_result) as usize;
        let replies: Vec<Facts> = i.replies.drain(..i.replies.len().saturating_sub(begun)).collect();
        let Some(models) = m["modelUsage"].as_object() else { return };
        let mut turn = HashMap::new();
        for (name, u) in models {
            let now = ["inputTokens", "outputTokens", "cacheReadInputTokens", "cacheCreationInputTokens"].map(|k| u[k].as_u64().unwrap_or(0));
            let before = i.counts.insert(name.clone(), now).unwrap_or_default();
            let sum: &mut usage::Tokens = turn.entry(split_1m(name).0.to_string()).or_default();
            (0..4).for_each(|k| sum[k] += now[k].saturating_sub(before[k]));
        }
        tokio::spawn(usage::settle(turn, replies));
    }

    fn on_result(&self, i: &mut Inner, m: &Value) -> bool {
        self.count(i, m);
        self.take_result(i, m) || i.closing
    }

    fn take_result(&self, i: &mut Inner, m: &Value) -> bool {
        i.awaiting_result = false;
        if i.owed > 0 {
            i.owed -= 1;
            if i.owed == 0 {
                i.busy = false;
                i.last_used = Some(Instant::now());
                self.settled.notify_waiters();
            }
            return false;
        }
        let Some(sink) = &mut i.sink else { return false };
        if std::mem::take(&mut sink.stale_result) {
            return false;
        }
        sink.got_result = true;
        if m["is_error"] == true || m["subtype"] != "success" {
            let errors: Vec<&str> = m["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
            let message = text(&errors.join("; ").into()).or(text(&m["result"])).or(text(&m["subtype"])).unwrap_or_else(|| "Claude Code failed".into());
            return self.fail(i, &message);
        }
        if !sink.started {
            // A prompt the CLI handled itself, a slash command say: pass on what it said.
            let id = format!("msg_{}", super::random_hex());
            let said = m["result"].as_str().unwrap_or("");
            for e in [
                json!({ "type": "message_start", "message": { "id": id, "type": "message", "role": "assistant", "content": [], "usage": { "input_tokens": 0, "output_tokens": 0 } } }),
                json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": said } }),
                json!({ "type": "content_block_stop", "index": 0 }),
            ] {
                sink.on_event(&e, &i.alias);
            }
        }
        self.finish(i)
    }

    /// Ends the current reply.
    fn finish(&self, i: &mut Inner) -> bool {
        let Some(mut sink) = i.sink.take() else { return false };
        let content = sink.complete();
        i.busy = sink.one_shot; // nothing else is to go to it
        i.closing = sink.one_shot;
        i.last_used = Some(Instant::now());
        if sink.stopped_for_tool() {
            i.handed.extend(std::mem::take(&mut sink.bridged));
        } else if !sink.got_result {
            i.awaiting_result = true; // ended before the CLI's result came
        }
        let mut seen = std::mem::take(&mut sink.messages);
        seen.push(json!({ "role": "assistant", "content": content }));
        i.fp = fingerprint(&seen);
        i.fp_len = seen.len();
        false
    }

    fn fail(&self, i: &mut Inner, message: &str) -> bool {
        let Some(sink) = i.sink.take() else { return false };
        log!("s{} error: {message}", self.id);
        i.busy = false;
        let one_shot = sink.one_shot;
        sink.fail(message);
        one_shot
    }

    /// The client went away mid-reply (the user pressed stop). Interrupts the turn but
    /// keeps the session, so the next message picks up here instead of replaying the
    /// whole conversation. It stays busy until the interrupted turn's result is in.
    pub fn client_gone(self: &Arc<Self>, gw: &Arc<Gateway>, turn: u64) {
        let mut i = self.lock();
        if i.sink.as_ref().is_none_or(|s| s.turn != turn) {
            return; // it had its reply
        }
        let sink = i.sink.take().expect("just checked");
        log!("s{} client disconnected, interrupting", self.id);
        i.closing = sink.one_shot;
        let calls: Vec<Waiting> = i.waiting.drain().map(|(_, w)| w).collect();
        for w in calls {
            Self::answer_call(&i, w, json!({ "content": [{ "type": "text", "text": "cancelled" }], "isError": true }));
        }
        i.handed.clear();
        i.results.clear();
        i.fp = fingerprint(&sink.messages);
        i.fp_len = sink.messages.len();
        i.stopped_turn = turn;
        i.owed = 1 + i.awaiting_result as u8; // an earlier turn's result may still be on its way too
        self.control(&mut i, "interrupt", json!({ "subtype": "interrupt" }));
        drop(i);
        let (me, gw) = (self.clone(), gw.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let stuck = {
                let i = me.lock();
                !i.dead && i.owed > 0 && i.stopped_turn == turn
            };
            if stuck {
                log!("s{} no result after interrupt, closing", me.id);
                me.close(&gw);
            }
        });
    }

    fn finish_off(&self, gw: &Gateway, why: &str) {
        {
            let mut i = self.lock();
            i.dead = true;
            i.stdin = None;
            i.owed = 0;
            i.waiting.clear();
            self.fail(&mut i, why);
        }
        self.init.lock().unwrap_or_else(|e| e.into_inner()).take().map(|tx| tx.send(Err(why.into())));
        self.settled.notify_waiters();
        gw.forget(self.id);
    }

    /// The process of a single request ends by itself with its result; this is for when none comes.
    pub async fn close_soon(&self, gw: &Gateway) {
        for _ in 0..60 {
            if self.is_dead() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.close(gw);
    }

    pub fn close(&self, gw: &Gateway) {
        self.finish_off(gw, "Claude Code session ended");
        self.end.notify_one();
    }
}

struct CloseOnDrop(Option<(Arc<Session>, Arc<Gateway>)>);
impl CloseOnDrop {
    fn keep(mut self) {
        self.0 = None;
    }
}
impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if let Some((s, gw)) = self.0.take() {
            s.close(&gw);
        }
    }
}

fn mcp_hello(version: &str) -> Value {
    json!({ "protocolVersion": version, "capabilities": { "tools": { "listChanged": true } }, "serverInfo": { "name": "desktop", "version": "1.0.0" } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(stream: bool) -> (Sink, mpsc::UnboundedReceiver<Out>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Sink::new(tx, Facts::default(), 1, &json!({ "stream": stream, "model": "claude-x[1m]" }), vec![], false), rx)
    }
    fn start(input: u64) -> Value {
        json!({ "type": "message_start", "message": { "id": "m1", "model": "claude-x", "usage": { "input_tokens": input, "output_tokens": 1 } } })
    }
    fn stop(reason: &str, output: u64) -> Value {
        json!({ "type": "message_delta", "delta": { "stop_reason": reason }, "usage": { "output_tokens": output } })
    }

    #[test]
    fn hides_the_clis_own_tools_and_adds_up_output() {
        let (mut s, mut rx) = sink(false);
        let none = HashMap::new();
        let events = [
            start(10),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "w", "name": "WebSearch", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{}" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            stop("tool_use", 5),
            json!({ "type": "message_stop" }),
            start(20),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Chào" } }),
            stop("end_turn", 7),
        ];
        for e in &events {
            assert!(!s.on_event(e, &none), "{e}");
        }
        assert!(s.on_event(&json!({ "type": "message_stop" }), &none));
        s.complete();
        let Some(Out::Json(200, m)) = rx.try_recv().ok() else { panic!("no reply") };
        assert_eq!(m["content"], json!([{ "type": "text", "text": "Chào" }]));
        assert_eq!((&m["usage"]["input_tokens"], &m["usage"]["output_tokens"]), (&json!(20), &json!(12)));
        assert_eq!((&m["model"], &m["stop_reason"]), (&json!("claude-x[1m]"), &json!("end_turn")));
    }

    #[test]
    fn ends_at_a_client_tool_under_its_own_name() {
        let (mut s, mut rx) = sink(true);
        let alias = HashMap::from([("short".to_string(), "the long name".to_string())]);
        s.on_event(&start(1), &alias);
        s.on_event(&json!({ "type": "content_block_start", "index": 3, "content_block": { "type": "tool_use", "id": "t1", "name": "mcp__desktop__short", "input": {} } }), &alias);
        s.on_event(&json!({ "type": "content_block_delta", "index": 3, "delta": { "type": "input_json_delta", "partial_json": "{\"a\":1}" } }), &alias);
        assert!(s.on_event(&stop("tool_use", 2), &alias));
        assert!(s.stopped_for_tool());
        assert_eq!(s.bridged, ["t1"]);
        assert_eq!(s.complete(), vec![json!({ "type": "tool_use", "id": "t1", "name": "the long name", "input": { "a": 1 } })]);
        let mut text = String::new();
        let mut ended = false;
        while let Ok(o) = rx.try_recv() {
            match o {
                Out::Sse(s) => text += &s,
                Out::End => ended = true,
                Out::Json(..) => panic!(),
            }
        }
        assert!(ended && text.contains("\"index\":0") && !text.contains("\"index\":3") && text.ends_with("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"));
    }

    #[test]
    fn a_failure_has_a_status_until_something_was_sent() {
        let (s, mut rx) = sink(true);
        s.fail("rate limit");
        assert!(matches!(rx.try_recv(), Ok(Out::Json(429, _))));
        let (mut s, mut rx) = sink(true);
        s.on_event(&start(1), &HashMap::new());
        s.fail("boom");
        assert!(matches!(rx.try_recv(), Ok(Out::Sse(_))));
        assert!(matches!(rx.try_recv(), Ok(Out::Sse(e)) if e.starts_with("event: error")));
        assert!(matches!(rx.try_recv(), Ok(Out::End)));
    }

    #[test]
    fn thinking_follows_the_request() {
        assert_eq!(thinking_budget(&json!({})), Some(0));
        assert_eq!(thinking_budget(&json!({ "thinking": { "type": "enabled", "budget_tokens": 2048 } })), Some(2048));
        assert_eq!(thinking_budget(&json!({ "thinking": { "type": "enabled" } })), Some(8000));
        assert_eq!(thinking_budget(&json!({ "thinking": { "type": "adaptive" } })), None);
    }
}
