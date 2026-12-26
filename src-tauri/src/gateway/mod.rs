//! The gateway: serves the Messages API to Claude Desktop through the Claude Code login
//! on this computer. `ccgw-panel --gateway` runs it as a process of its own, so that
//! closing the panel does not cut Desktop off.
//!
//! It takes over from the Node gateway (ccgw's src/server.mjs) with the same settings,
//! address, key, log and usage file.

pub mod apis;
pub mod codex;
mod conversation;
mod credential;
mod models;
mod openai;
pub mod route;
mod session;
pub mod slots;
mod usage;
mod writer;

use crate::core;
use axum::body::{to_bytes, Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::Response;
use conversation::*;
use credential::Provider;
use models::Model;
use route::{fault_of, Router};
use serde_json::{json, Value};
use usage::{Facts, Meter};
use session::{error_body, thinking_budget, Out, OutTx, Session, Sink, Wanted};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A line in gateway.log, which is where the panel starts us with stdout.
macro_rules! log {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        // Not println!: that panics once stdout is gone.
        let _ = writeln!(std::io::stdout(), "{} {}", $crate::gateway::iso(crate::gateway::now_ms()), format_args!($($t)*));
    }};
}
use log;

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// 2026-12-26T01:02:03.004Z
pub fn iso(ms: u64) -> String {
    let (days, s) = ((ms / 86_400_000) as i64, ms / 1000 % 86_400);
    // Days since 1970 to a date (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", s / 3600, s / 60 % 60, s % 60, ms % 1000)
}

pub fn random_hex() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the system has random numbers");
    b.iter().map(|b| format!("{b:02x}")).collect()
}

struct Settings {
    host: String,
    port: u16,
    api_key: String,
    max_sessions: usize,
    ttl: Duration,
    warm_pool: usize,
    expose_1m: bool,
    claude_path: Option<String>,
}

impl Settings {
    fn read(cfg: &serde_json::Map<String, Value>) -> Result<Self, String> {
        let number = |k: &str, default: u64| cfg.get(k).and_then(Value::as_f64).filter(|n| *n >= 0.0).map_or(default, |n| n as u64);
        let text = |k: &str| cfg.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
        let env = |k: &str| std::env::var(k).ok().filter(|s| !s.is_empty());
        let port = match env("CCGW_PORT") {
            Some(p) => p.parse().map_err(|_| format!("CCGW_PORT is not a port: {p}"))?,
            None => number("port", 8787),
        };
        Ok(Settings {
            host: env("CCGW_HOST").or(text("host")).unwrap_or("127.0.0.1".into()),
            port: u16::try_from(port).ok().filter(|p| *p > 0).ok_or(format!("{port} is not a port"))?,
            api_key: text("apiKey").ok_or("config.json has no apiKey")?,
            max_sessions: number("maxSessions", 12).max(1) as usize,
            ttl: Duration::from_secs(number("sessionTtlMinutes", 60) * 60),
            warm_pool: number("warmPool", 2) as usize,
            expose_1m: cfg.get("expose1m") == Some(&Value::Bool(true)),
            claude_path: text("claudePath"),
        })
    }
}

/// A process started ahead for a system prompt that is likely to come again.
struct Spare {
    id: u64,
    key: String,
    task: JoinHandle<Option<Arc<Session>>>,
}

struct Models {
    all: Vec<Model>,
    loaded: bool,
    asking: bool,
    next: u64,
}

pub struct Gateway {
    set: Settings,
    router: Router,
    codex: tokio::sync::Mutex<Option<Arc<codex::Server>>>,
    debug: bool,
    work_dir: PathBuf,
    credential: Option<Provider>,
    sessions: Mutex<Vec<Arc<Session>>>,
    spares: Mutex<VecDeque<Spare>>,
    seen: Mutex<VecDeque<(String, u32)>>,
    models: Mutex<Models>,
    models_changed: Notify,
    claude: Mutex<Option<(PathBuf, Vec<String>)>>,
    next: AtomicU64,
    /// Claude Code processes that have not gone yet.
    live: AtomicUsize,
    stopping: AtomicBool,
    stop: Notify,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const MODELS_FRESH_MS: u64 = 6 * 3_600_000; // the CLI updates itself while we run
const MODELS_RETRY_MS: u64 = 60_000;

impl Gateway {
    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// The program that runs Claude Code, and what goes before its arguments.
    fn claude(&self) -> Option<(PathBuf, Vec<String>)> {
        let mut found = lock(&self.claude);
        if found.as_ref().is_none_or(|(p, _)| p.is_absolute() && !p.exists()) {
            *found = core::find_claude(self.set.claude_path.as_deref());
        }
        found.clone()
    }

    // ------------------------------------------------------------ models

    /// Every process says on starting which models the account can use.
    fn learn_models(&self, infos: &Value) {
        let all = models::parse(infos);
        let ok = all.iter().any(|m| m.current);
        {
            let mut m = lock(&self.models);
            m.asking = false;
            m.next = now_ms() + if ok { MODELS_FRESH_MS } else { MODELS_RETRY_MS };
            if ok {
                m.loaded = true;
                if m.all != all {
                    log!("models: {}", models::offered(&all).iter().map(|m| m.id.as_str()).collect::<Vec<_>>().join(", "));
                    m.all = all;
                }
            }
        }
        self.models_changed.notify_waiters();
    }

    /// Asks Claude Code again when the list is old. No message is sent: this costs no usage.
    fn refresh_models(self: &Arc<Self>) {
        {
            let mut m = lock(&self.models);
            if m.asking || now_ms() < m.next {
                return;
            }
            m.asking = true;
        }
        let gw = self.clone();
        tokio::spawn(async move {
            if let Ok(s) = gw.start_session("", "", &[]).await {
                s.close(&gw);
            }
        });
    }

    async fn list_models(self: &Arc<Self>) -> Vec<Model> {
        self.refresh_models();
        let changed = self.models_changed.notified();
        // Desktop asks right after a start: give the first answer a moment to arrive.
        let wait = { let m = lock(&self.models); m.asking && !m.loaded };
        if wait {
            let _ = tokio::time::timeout(Duration::from_secs(6), changed).await;
        }
        models::offered(&lock(&self.models).all)
    }

    // ------------------------------------------------------------ processes

    async fn start_session(self: &Arc<Self>, key: &str, system: &str, builtins: &[&str]) -> Result<Arc<Session>, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let started = Session::start(self, id, key, system, builtins).await;
        if let Err(e) = &started {
            log!("Claude Code did not start: {e}");
            self.learn_models(&Value::Null); // nobody should wait for a list from it
        }
        started
    }

    fn refill_spare(self: &Arc<Self>, key: String, system: String, builtins: Vec<&'static str>) {
        let mut spares = lock(&self.spares);
        if self.set.warm_pool == 0 || self.stopping() || spares.iter().any(|s| s.key == key) {
            return;
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (gw, k) = (self.clone(), key.clone());
        let task = tokio::spawn(async move {
            let started = gw.start_session(&k, &system, &builtins).await.ok();
            if started.is_none() {
                lock(&gw.spares).retain(|s| s.id != id);
            }
            started
        });
        spares.push_back(Spare { id, key, task });
        while spares.len() > self.set.warm_pool {
            let old = spares.pop_front().expect("not empty");
            self.drop_spare(old);
        }
    }

    fn drop_spare(self: &Arc<Self>, spare: Spare) {
        let gw = self.clone();
        tokio::spawn(async move {
            if let Ok(Some(s)) = spare.task.await {
                s.close(&gw);
            }
        });
    }

    /// A process for a new conversation, claimed for its request.
    async fn new_session(self: &Arc<Self>, system: &str, builtins: &[&'static str], one_shot: bool) -> Result<Arc<Session>, String> {
        let key = session_key(system, builtins);
        let spare = {
            let mut spares = lock(&self.spares);
            spares.iter().position(|s| s.key == key).and_then(|i| spares.remove(i))
        };
        let ready = match spare {
            Some(s) => s.task.await.ok().flatten().filter(|s| !s.is_dead()),
            None => None,
        };
        let session = match ready {
            Some(s) => s,
            None => self.start_session(&key, system, builtins).await?,
        };
        // Keep a spare only for prompts that come back (Cowork's subagents, one-off
        // prompts and title requests would each cost an idle process).
        let count = {
            let mut seen = lock(&self.seen);
            let before = seen.iter().position(|(k, _)| *k == key).and_then(|i| seen.remove(i)).map_or(0, |(_, n)| n);
            seen.push_back((key.clone(), before + 1));
            if seen.len() > 100 {
                seen.pop_front();
            }
            before + 1
        };
        if !one_shot && count > 1 {
            self.refill_spare(key, system.into(), builtins.to_vec());
        }
        if !session.claim() {
            return Err("Claude Code session ended".into());
        }
        lock(&self.sessions).push(session.clone());
        self.evict();
        Ok(session)
    }

    fn forget(&self, id: u64) {
        lock(&self.sessions).retain(|s| s.id != id);
    }

    /// Closes what has been idle too long, then the longest idle beyond the limit. One
    /// that waits on Desktop's tools is a conversation in full swing (its subagents may
    /// well be what fills the slots): only a great many of those are too many.
    fn evict(&self) {
        let all: Vec<Arc<Session>> = lock(&self.sessions).clone();
        let mut open = all.len();
        let mut idle: Vec<_> = all.into_iter().filter_map(|s| s.idle().map(|(t, waits)| (t, waits, s))).collect();
        idle.sort_by_key(|(t, ..)| std::cmp::Reverse(*t));
        let mut waiting = idle.iter().filter(|(_, waits, _)| *waits).count();
        for (t, waits, s) in idle {
            let too_many = if waits { waiting > self.set.max_sessions * 4 } else { open > self.set.max_sessions };
            if (t > self.set.ttl || too_many) && s.retire() {
                s.close(self);
                open -= 1;
                waiting -= waits as usize;
            }
        }
    }

    // ------------------------------------------------------------ /v1/messages

    async fn turn(self: &Arc<Self>, req: Value, model: String, out: OutTx, facts: Facts) {
        let invalid = |m: &str| drop(out.send(Out::Json(400, error_body("invalid_request_error", m))));
        let messages = normalize(req["messages"].as_array().map_or(&[], Vec::as_slice));
        let Some(last) = messages.last().filter(|m| m["role"] == "user") else {
            return invalid("last message must be a user message");
        };
        let last: Vec<Value> = last["content"].as_array().cloned().unwrap_or_default();
        let results: Vec<Value> = last.iter().filter(|b| b["type"] == "tool_result").cloned().collect();
        let system = system_text(&req["system"]);
        let (client, server) = split_tools(&req["tools"]);
        let builtins = builtins_for(&server);
        let key = session_key(&system, &builtins);
        let all: Vec<Arc<Session>> = lock(&self.sessions).clone();
        let busy = || drop(out.send(Out::Json(409, error_body("invalid_request_error", "conversation is busy"))));

        // 1) tool results for a session that waits on them
        let mut session = all.iter().find(|s| s.waits_for(&results)).cloned();
        if session.as_ref().is_some_and(|s| !s.claim()) {
            if !session.take().expect("just checked").is_dead() {
                return busy();
            }
        }
        let resume = session.is_some();
        // 2) a follow-up in a conversation we hold. After a stop, the history also has
        // turns the session has not seen (the cut-off reply, the interruption note):
        // those go ahead of the new message.
        let mut unseen: &[Value] = &[];
        if session.is_none() {
            let mut known: Vec<_> = all.iter().filter_map(|s| s.seen_of(&key, &messages).map(|n| (n, s))).collect();
            known.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
            if let Some((n, s)) = known.first() {
                s.wait_settled().await;
                if s.seen_of(&key, &messages) == Some(*n) && s.claim() {
                    session = Some((*s).clone());
                    unseen = &messages[*n..messages.len() - 1];
                }
            }
        }

        // Desktop's side requests (chat titles and the like) are one non-streamed turn
        // with no tools; their process is closed as soon as they answer.
        let is_side = req["stream"] != true && client.is_empty() && server.is_empty() && !resume;
        // So is each web search: Desktop sends it as its own conversation, and subagents
        // searching in parallel would otherwise fill every slot.
        let is_web = !resume && messages.len() == 1 && !builtins.is_empty() && client.is_empty();
        let fresh = session.is_none();
        let session = match session {
            Some(s) => s,
            None => match self.new_session(&system, &builtins, is_side).await {
                Ok(s) => s,
                Err(e) => {
                    let (status, kind) = classify_error(&e);
                    return drop(out.send(Out::Json(status, error_body(kind, &e))));
                }
            },
        };
        let one_shot = fresh && (is_side || is_web);

        let kind = match (resume, fresh, unseen.len()) {
            (true, ..) => "tool-result".into(),
            (_, true, _) if messages.len() > 1 => "new+history".into(),
            (_, true, _) => "new".into(),
            (.., 0) => "follow-up".into(),
            (.., n) => format!("follow-up+{n}"),
        };
        log!("s{} {kind} model={model} msgs={} tools={} stream={} sys={}{}", session.id, messages.len(), client.len() + server.len(),
            req["stream"] == true, &key[..8], if one_shot { " one-shot" } else { "" });
        session.configure(Wanted { model, thinking: thinking_budget(&req), tools: client }).await;
        if out.is_closed() {
            // Gone before anything was asked.
            return if fresh { session.close(self) } else { session.release() };
        }

        let turn = self.next.fetch_add(1, Ordering::Relaxed);
        let sink = Sink::new(out.clone(), facts, turn, &req, messages.clone(), one_shot);
        if resume {
            // Text sent along with tool results is the next prompt. Folded reminders are
            // not: pushing them would read as an empty extra turn of the user's.
            let extra = last.iter().filter(|b| b["_sys"] != true && !(b["type"] == "text" && b["text"].as_str().unwrap_or("").trim().is_empty()));
            session.resume(sink, &results, cli_content(extra));
        } else {
            let past = if fresh { &messages[..messages.len() - 1] } else { unseen };
            let mut content = cli_content(&last);
            if !results.is_empty() {
                // The session that made these calls is gone, and a prompt takes no
                // tool_result: they go in as the end of the history.
                let mut past = past.to_vec();
                past.push(json!({ "role": "user", "content": results }));
                content = with_history(&past, "The tool results at the end of the conversation above have just come in. Carry on from them; do not repeat those calls.", content);
            } else if fresh && !past.is_empty() {
                content = with_history(past, "Continue the conversation above. The user's new message follows.", content);
            } else if !past.is_empty() {
                content = with_history(past, "These turns came after your last reply (it was cut off, so they include what the user saw of it). The user's new message follows.", content);
            }
            if content.is_empty() {
                content.push(json!({ "type": "text", "text": "(empty)" }));
            }
            session.prompt(sink, content);
        }
        out.closed().await; // answered, or the client left
        session.client_gone(self, turn);
        if one_shot {
            session.close_soon(self).await;
        }
        self.evict(); // a burst may have left more than the limit
    }

    /// Runs a turn on its own: it must tidy up even when the client leaves and the
    /// request's future is dropped, which it notices by `out` closing.
    async fn respond<F: std::future::Future<Output = ()> + Send + 'static>(turn: impl FnOnce(OutTx) -> F) -> Response {
        let (out, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(turn(out));
        let first = match rx.recv().await {
            Some(Out::Json(status, body)) => return reply(status, body),
            Some(Out::Sse(s)) => s,
            _ => return reply(500, error_body("api_error", "the request failed inside the gateway")),
        };
        let stream = futures_util::stream::unfold((Some(first), rx), |(first, mut rx)| async move {
            let text = match first {
                Some(s) => s,
                None => match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                    Ok(Some(Out::Sse(s))) => s,
                    Ok(_) => return None,
                    Err(_) => "event: ping\ndata: {\"type\":\"ping\"}\n\n".into(),
                },
            };
            Some((Ok::<_, std::convert::Infallible>(Bytes::from(text)), (None, rx)))
        });
        Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from_stream(stream))
            .expect("valid headers")
    }

    /// One source's answer, with the settings of the moment.
    async fn ask(self: &Arc<Self>, source: &str, req: &Value, raw: &str, query: &str, headers: &HeaderMap, facts: Facts) -> Response {
        match source {
            "claude" => self.ask_claude(req.clone(), headers, facts).await,
            "codex" => {
                let (gw, req) = (self.clone(), req.clone());
                Self::respond(move |out| codex::turn(gw, req, out, facts)).await
            }
            "openai" => {
                let (cfg, req) = ((*self.router.config()).clone(), req.clone());
                Self::respond(move |out| openai::turn(cfg, req, out, facts)).await
            }
            "deepseek" => apis::deepseek(&self.router.config(), req, headers).await,
            _ => apis::proxy("anthropic", Method::POST, &format!("/v1/messages{query}"), headers, Some(apis::upstream_text(raw))).await,
        }
    }

    /// Answers with the chosen source or, with auto route on, the first one able to.
    async fn messages(self: &Arc<Self>, req: Option<Value>, raw: &str, query: &str, headers: &HeaderMap) -> Response {
        let model = req.as_ref().and_then(|v| v["model"].as_str()).unwrap_or("").to_string();
        let meter = |source: &str| {
            let mut m = Meter::new(source, &model);
            let (gw, id) = (self.clone(), source.to_string());
            m.learn = Some(Box::new(move |status, error| match error {
                // A reply that broke off says it too, though too late for this request.
                Some(e) if status != 499 => {
                    if let Some(why) = fault_of(if status == 200 { 0 } else { status }, e) {
                        gw.router.rest(&id, why, None);
                    }
                }
                None if status == 200 => gw.router.worked(&id),
                _ => {}
            }));
            m
        };
        let chosen = self.router.chosen;
        let Some(req) = req else {
            let m = meter(chosen);
            // A body that cannot be read is for the API to explain.
            let answer = match chosen {
                "anthropic" => self.ask(chosen, &Value::Null, raw, query, headers, m.facts.clone()).await,
                _ => reply(400, error_body("invalid_request_error", "the request body is not a JSON object")),
            };
            return m.watch(answer).await;
        };
        if !self.router.on() {
            let m = meter(chosen);
            let answer = self.ask(chosen, &req, raw, query, headers, m.facts.clone()).await;
            return m.watch(answer).await;
        }

        // Tool results go back to the source that made the calls.
        let last = req["messages"].as_array().and_then(|m| m.last()).map(|m| blocks(&m["content"])).unwrap_or_default();
        let results: Vec<Value> = last.into_iter().filter(|b| b["type"] == "tool_result").collect();
        let codex = self.codex.lock().await.clone();
        let holder = if results.is_empty() {
            None
        } else if codex.is_some_and(|c| c.waits_for(&results)) {
            Some("codex")
        } else {
            lock(&self.sessions).iter().any(|s| s.waits_for(&results)).then_some("claude")
        };
        let gw = self.clone();
        let order = tokio::task::spawn_blocking(move || gw.router.order(holder)).await.unwrap_or(vec![chosen]);
        let mut first: Option<(StatusCode, HeaderMap, Bytes, &str, u64)> = None;
        let mut others: Vec<String> = Vec::new();
        for (i, id) in order.iter().enumerate() {
            let m = meter(id);
            let at = now_ms();
            let answer = self.ask(id, &req, raw, query, headers, m.facts.clone()).await;
            if answer.status().as_u16() < 400 {
                return m.watch(answer).await;
            }
            let (head, body) = answer.into_parts();
            let body = to_bytes(body, usize::MAX).await.unwrap_or_default();
            let status = head.status.as_u16();
            let message = message_of(&body);
            let why = fault_of(status, &message);
            // What the first source calls a bad request is one. A stand-in may just not take it.
            if why.is_none() && first.is_none() {
                return m.watch(Response::from_parts(head, Body::from(body))).await;
            }
            if let Some(why) = why {
                self.router.rest(id, why, head.headers.get("retry-after").and_then(|v| v.to_str().ok()));
            }
            let brief: String = message.chars().take(120).collect();
            match order.get(i + 1) {
                Some(next) if first.is_some() => m.passed_on(status, &message, next),
                Some(next) => {
                    first = Some((head.status, head.headers, body, id, at));
                    m.passed_on(status, &message, next);
                    continue;
                }
                None if first.is_some() => m.discard(), // the first one's row stands for the request
                None => return m.watch(Response::from_parts(head, Body::from(body))).await,
            }
            others.push(format!("{id}: {brief}"));
        }
        // Nobody could: the first answer is about the source the user chose.
        let Some((status, headers, body, id, at)) = first else { return reply(500, error_body("api_error", "no source to ask")) };
        let mut m = Meter::new(id, &model); // teaches the router nothing: it rests already, for as long as it asked
        m.at = at;
        let mut v: Value = serde_json::from_slice(&body).unwrap_or_else(|_| error_body("api_error", &message_of(&body)));
        if !others.is_empty() {
            v["error"]["message"] = format!("{} (ccgw also tried {})", v["error"]["message"].as_str().unwrap_or(""), others.join("; ")).into();
        }
        let mut r = reply(status.as_u16(), v);
        if let Some(after) = headers.get("retry-after") {
            r.headers_mut().insert("retry-after", after.clone());
        }
        m.watch(r).await
    }

    fn evict_codex(&self, server: &codex::Server) {
        server.evict(self.set.max_sessions, self.set.ttl);
    }

    async fn ask_claude(self: &Arc<Self>, req: Value, headers: &HeaderMap, facts: Facts) -> Response {
        if self.credential.is_some() {
            let gw = self.clone();
            let problem = tokio::task::spawn_blocking(move || gw.credential.as_ref()?.problem()).await.ok().flatten();
            if let Some(p) = problem {
                // Not 401: Desktop's CLI turns that into a generic "run /login" and drops the message.
                return reply(400, error_body("invalid_request_error", &p));
            }
        }
        let beta = headers.get("anthropic-beta").and_then(|v| v.to_str().ok()).unwrap_or("");
        let model = models::cli_model(req["model"].as_str().unwrap_or(""), beta, self.set.expose_1m);
        let gw = self.clone();
        Self::respond(move |out| async move { gw.turn(req, model, out, facts).await }).await
    }

    // ------------------------------------------------------------ http

    fn authorized(&self, h: &HeaderMap) -> bool {
        let text = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("");
        let auth = text("authorization");
        let bearer = if auth.get(..7).is_some_and(|b| b.eq_ignore_ascii_case("bearer ")) { auth[7..].trim_start() } else { auth };
        let key = Some(text("x-api-key")).filter(|k| !k.is_empty()).unwrap_or(bearer).as_bytes();
        let ours = self.set.api_key.as_bytes();
        // In constant time, so that the key cannot be guessed byte by byte.
        key.len() == ours.len() && key.iter().zip(ours).fold(0, |d, (a, b)| d | (a ^ b)) == 0
    }

    async fn handle(self: Arc<Self>, req: Request) -> Response {
        let (head, body) = req.into_parts();
        let path = head.uri.path().trim_end_matches('/');
        let get = head.method == Method::GET;
        let post = head.method == Method::POST;
        if path.is_empty() || path == "/health" {
            return reply(200, json!({ "ok": true, "name": "ccgw", "version": VERSION, "provider": self.router.chosen, "sessions": lock(&self.sessions).len() + self.codex_sessions(),
                "warm": lock(&self.spares).len(), "counts": true, "auto": self.router.state() }));
        }
        if !self.authorized(&head.headers) {
            return reply(401, error_body("authentication_error", "invalid api key"));
        }
        if post && path == "/admin/shutdown" {
            self.stop.notify_one();
            return reply(200, json!({ "ok": true }));
        }
        let chosen = self.router.chosen;
        let query = head.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
        if chosen == "anthropic" {
            if !apis::is_anthropic_route(&head.method, path) {
                return reply(404, error_body("not_found_error", "This endpoint is unavailable in Anthropic API mode."));
            }
            if get {
                return self.anthropic_or_ours(apis::proxy(chosen, Method::GET, &format!("{path}{query}"), &head.headers, None).await, || None).await;
            }
        }
        if let Some(slots) = slots::api_models(&self.router.config(), chosen).filter(|_| get && path.starts_with("/v1/models")) {
            return list_or_one(path, slots.clone(), &slots);
        }
        if get && path == "/v1/models" {
            let data: Vec<Value> = self.list_models().await.iter().map(|m| models::to_api(m, self.set.expose_1m)).collect();
            return list_or_one(path, data, &[]);
        }
        if get && path.starts_with("/v1/models/") {
            self.list_models().await;
            // Older chats can still name a model that is no longer listed.
            let all: Vec<Value> = lock(&self.models).all.iter().map(|m| models::to_api(m, self.set.expose_1m)).collect();
            return list_or_one(path, vec![], &all);
        }
        if post && matches!(path, "/v1/messages" | "/v1/messages/count_tokens") {
            let counting = path.ends_with("count_tokens");
            // No size limit: a chat with a few screenshots is well past axum's 2 MB.
            let Ok(bytes) = to_bytes(body, usize::MAX).await else {
                return reply(400, error_body("invalid_request_error", "the request was cut off"));
            };
            let raw = String::from_utf8_lossy(&bytes).into_owned();
            drop(bytes);
            let parsed = serde_json::from_str::<Value>(&raw).ok().filter(Value::is_object);
            if !counting {
                return self.messages(parsed, &raw, &query, &head.headers).await;
            }
            let v = parsed.unwrap_or_default();
            let count = move || {
                let or = |k: &str, d: Value| v.get(k).cloned().unwrap_or(d);
                let text = json!([or("system", "".into()), or("messages", json!([])), or("tools", json!([]))]).to_string();
                Some(reply(200, json!({ "input_tokens": (text.encode_utf16().count() as f64 / 3.5).ceil() as u64 })))
            };
            if chosen == "anthropic" {
                let answer = apis::proxy(chosen, Method::POST, &format!("{path}{query}"), &head.headers, Some(apis::upstream_text(&raw))).await;
                return self.anthropic_or_ours(answer, count).await;
            }
            return count().expect("always counts");
        }
        log!("unhandled {} {}", head.method, head.uri);
        reply(404, error_body("not_found_error", &format!("{} {path} is not supported by ccgw", head.method)))
    }

    fn codex_sessions(&self) -> usize {
        self.codex.try_lock().ok().and_then(|c| c.as_ref().map(|c| c.sessions())).unwrap_or(0)
    }

    /// With auto route on, the chat can go on elsewhere while Anthropic's API fails;
    /// Desktop must not lose its model list and token counts meanwhile.
    async fn anthropic_or_ours(self: &Arc<Self>, answer: Response, ours: impl FnOnce() -> Option<Response>) -> Response {
        if answer.status().as_u16() < 400 || !self.router.on() {
            return answer;
        }
        let (head, body) = answer.into_parts();
        let body = to_bytes(body, usize::MAX).await.unwrap_or_default();
        if fault_of(head.status.as_u16(), &message_of(&body)).is_none() {
            return Response::from_parts(head, Body::from(body));
        }
        if let Some(r) = ours() {
            return r;
        }
        let data: Vec<Value> = lock(&self.models).all.iter().map(|m| models::to_api(m, false)).collect();
        list_or_one("/v1/models", data, &[])
    }

    /// Ends every process; they must not outlive us.
    async fn shut_down(self: &Arc<Self>) {
        log!("shutting down");
        self.stopping.store(true, Ordering::SeqCst);
        let spares: Vec<Spare> = lock(&self.spares).drain(..).collect();
        for s in spares {
            if s.task.is_finished() { self.drop_spare(s) } else { s.task.abort() }
        }
        if let Some(c) = self.codex.lock().await.take() {
            c.close();
        }
        let open = lock(&self.sessions).clone(); // not in the loop: closing takes the lock again
        for s in open {
            s.close(self);
        }
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if self.live.load(Ordering::SeqCst) == 0 {
                break;
            }
        }
    }
}

/// The answer to /v1/models, or to /v1/models/ID out of `all`.
fn list_or_one(path: &str, data: Vec<Value>, all: &[Value]) -> Response {
    let Some(id) = path.strip_prefix("/v1/models/") else {
        let id = |m: Option<&Value>| m.map_or(Value::Null, |m| m["id"].clone());
        return reply(200, json!({ "first_id": id(data.first()), "last_id": id(data.last()), "has_more": false, "data": data }));
    };
    let id = percent_decode(id);
    let found = all.iter().find(|m| m["id"] == *id || m["id"] == *format!("{id}[1m]"));
    found.map_or_else(|| reply(404, error_body("not_found_error", "model not found")), |m| reply(200, m.clone()))
}

fn message_of(body: &[u8]) -> String {
    match serde_json::from_slice::<Value>(body) {
        Ok(v) => v["error"]["message"].as_str().unwrap_or("").into(),
        Err(_) => String::from_utf8_lossy(body).chars().take(300).collect(),
    }
}

fn session_key(system: &str, builtins: &[&str]) -> String {
    format!("{}:{}", sha(system), builtins.join(","))
}

fn reply(status: u16, body: Value) -> Response {
    let mut r = Response::new(Body::from(body.to_string()));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    r.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("application/json"));
    r
}

fn percent_decode(s: &str) -> String {
    let mut out = Vec::new();
    let mut rest = s.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        let hex = (b == b'%').then(|| tail.get(..2)).flatten().and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(hex.unwrap_or(b));
        rest = if hex.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn asked_to_stop(gw: &Gateway) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {}, _ = gw.stop.notified() => {} }
            return;
        }
    }
    tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = gw.stop.notified() => {} }
}

async fn serve() -> Result<(), String> {
    core::ensure_api_key()?;
    let cfg = core::read_config();
    let source = cfg.get("inferenceProvider").and_then(Value::as_str).unwrap_or("claude");
    let chosen = route::SOURCES.into_iter().find(|s| *s == source).ok_or_else(|| format!("config.json asks for an unknown source: {source}"))?;
    let set = Settings::read(&cfg)?;
    let work_dir = core::home_dir().join("work");
    std::fs::create_dir_all(&work_dir).map_err(|e| format!("{}: {e}", work_dir.display()))?;
    let (host, port) = (set.host.clone(), set.port);
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await.map_err(|e| match e.kind() {
        std::io::ErrorKind::AddrInUse => format!("port {port} is already in use"),
        _ => format!("{host}:{port}: {e}"),
    })?;
    let gw = Arc::new(Gateway {
        set,
        router: Router::new(chosen),
        codex: Default::default(),
        debug: std::env::var_os("CCGW_DEBUG").is_some(),
        work_dir,
        credential: cfg.get("credential").and_then(Provider::from_config),
        sessions: Mutex::default(),
        spares: Mutex::default(),
        seen: Mutex::default(),
        models: Mutex::new(Models { all: models::fallback(), loaded: false, asking: true, next: 0 }),
        models_changed: Notify::new(),
        claude: Mutex::default(),
        next: AtomicU64::new(1),
        live: AtomicUsize::new(0),
        stopping: AtomicBool::new(false),
        stop: Notify::new(),
    });

    let on = if gw.router.on() { " · auto route on" } else { "" };
    let backend = match chosen {
        "claude" => format!("claude: {}", gw.claude().map_or("not found".into(), |(p, _)| p.display().to_string())),
        other => other.to_string(),
    };
    log!("ccgw v{VERSION} listening on http://{host}:{port} ({backend}){on}");
    if chosen == "codex" {
        let gw = gw.clone();
        tokio::spawn(async move {
            let t = std::time::Instant::now();
            match codex::shared(&gw).await {
                Ok(_) => log!("Codex ready in {} ms", t.elapsed().as_millis()),
                Err(e) => log!("Codex did not start: {e:?}"),
            }
        });
    }
    if chosen != "claude" {
        lock(&gw.models).asking = false; // asked for when a chat first gets there
    } else {
        // One process for no system prompt up front, which also names the models.
        lock(&gw.seen).push_back((session_key("", &[]), 1));
        if gw.set.warm_pool > 0 {
            gw.refill_spare(session_key("", &[]), String::new(), vec![]);
        } else {
            lock(&gw.models).asking = false;
            gw.refresh_models();
        }
    }
    let minutely = gw.clone();
    tokio::spawn(async move {
        let describe = minutely.clone();
        let ours = minutely.router.chosen == "claude"; // or the sign-in is no concern of ours
        let _ = tokio::task::spawn_blocking(move || describe.credential.as_ref().filter(|_| ours).map(|c| log!("{}", c.describe()))).await;
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            minutely.evict();
            if let Some(c) = minutely.codex.lock().await.clone() {
                minutely.evict_codex(&c);
            }
            let gw = minutely.clone();
            let _ = tokio::task::spawn_blocking(move || gw.credential.as_ref().filter(|_| ours).map(|c| c.check())).await;
        }
    });

    let app = axum::Router::new().fallback(|State(gw): State<Arc<Gateway>>, req: Request| gw.handle(req)).with_state(gw.clone());
    tokio::select! {
        r = async { axum::serve(listener, app).await } => r.map_err(|e| e.to_string())?,
        _ = asked_to_stop(&gw) => {}
    }
    gw.shut_down().await;
    Ok(())
}

/// `ccgw-panel --gateway`
pub fn run() -> i32 {
    let ended = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().map_err(|e| e.to_string()).and_then(|rt| {
        let ended = rt.block_on(serve());
        rt.shutdown_timeout(Duration::from_millis(500));
        ended
    });
    match ended {
        Ok(()) => 0,
        Err(e) => {
            log!("server error: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_ids() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_709_210_096_007), "2024-02-29T12:34:56.007Z");
        assert_eq!(iso(1_798_219_219_067), "2026-12-25T17:20:19.067Z");
        assert_eq!(percent_decode("claude-x%5B1m%5D%"), "claude-x[1m]%");
        assert_eq!(random_hex().len(), 32);
    }
}
