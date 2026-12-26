//! Counts what each /v1/messages reply used: one line per request in usage.jsonl (time,
//! source, model, tokens, duration, status). Never any text from the conversation.

use super::{log, models::split_1m, now_ms};
use axum::body::{to_bytes, Body, Bytes};
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Input, output, cache read, cache write.
pub type Tokens = [u64; 4];

#[derive(Clone, Default)]
struct Known {
    model: Option<String>,
    spent: Option<Tokens>,
    row: Option<(u64, String, Tokens)>,
}

/// What a source knows better than its reply says, and what was written down in the end.
#[derive(Clone, Default)]
pub struct Facts(Arc<Mutex<Known>>);

impl Facts {
    /// The model that really answers.
    pub fn answered_by(&self, model: &str) {
        super::lock(&self.0).model = Some(model.into());
    }

    /// Adds to the tokens this request used, where they differ from the reply's.
    pub fn spent(&self, input: u64, output: u64, cache_read: u64) {
        let mut f = super::lock(&self.0);
        let t = f.spent.get_or_insert([0; 4]);
        t[0] += input;
        t[1] += output;
        t[2] += cache_read;
    }
}

/// Claude Code's own count of a turn, set against the rows of its replies. What they miss
/// gets a row of its own, marked `extra`: the text of a reply that was stopped, searches the
/// CLI ran by itself, the helper models it used for them.
pub async fn settle(turn: HashMap<String, Tokens>, replies: Vec<Facts>) {
    // A row is written once its reply is through to the client.
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if replies.iter().all(|r| super::lock(&r.0).row.is_some()) {
            break;
        }
    }
    let rows: Vec<(u64, String, Tokens)> = replies.iter().filter_map(|r| super::lock(&r.0).row.clone()).collect();
    let at = rows.iter().map(|r| r.0).min().unwrap_or_else(now_ms);
    for (model, [input, output, cache_read, cache_write]) in missing(turn, &rows) {
        log!("claude {model} also used in={} out={output}", input + cache_read + cache_write);
        append(&json!({ "at": at, "provider": "claude", "model": model, "input": input, "output": output, "cacheRead": cache_read, "cacheWrite": cache_write, "ms": 0, "status": 200, "extra": true }));
    }
}

fn missing(mut turn: HashMap<String, Tokens>, rows: &[(u64, String, Tokens)]) -> Vec<(String, Tokens)> {
    for (_, model, counted) in rows {
        // The model can have been asked for by another of its names: then it is the busiest.
        let key = if turn.contains_key(model) { Some(model.clone()) } else { turn.iter().max_by_key(|(_, t)| t.iter().sum::<u64>()).map(|(k, _)| k.clone()) };
        if let Some(t) = key.and_then(|k| turn.get_mut(&k)) {
            t.iter_mut().zip(counted).for_each(|(t, c)| *t = t.saturating_sub(*c));
        }
    }
    let mut left: Vec<_> = turn.into_iter().filter(|(_, t)| t.iter().any(|n| *n > 0)).collect();
    left.sort();
    left
}

fn append(row: &Value) {
    let mut open = std::fs::OpenOptions::new();
    open.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    if let Err(e) = open.open(crate::core::usage_file()).and_then(|mut f| f.write_all(format!("{row}\n").as_bytes())) {
        log!("usage not recorded: {e}");
    }
}

type Learn = Box<dyn FnOnce(u16, Option<&str>) + Send>;

/// Watches one reply on its way out. Dropped before the reply was through means the
/// client left (499).
pub struct Meter {
    pub at: u64,
    provider: String,
    model: String,
    answered: Option<String>,
    tokens: [u64; 4],
    error: Option<String>,
    status: u16,
    line: Vec<u8>,
    pub facts: Facts,
    /// Told how it ended: the status and the error, if any.
    pub learn: Option<Learn>,
    /// The source that took over after this one failed.
    next: Option<String>,
    silent: bool,
}

const FIELDS: [&str; 4] = ["input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"];

impl Meter {
    pub fn new(provider: &str, model: &str) -> Self {
        Meter { at: now_ms(), provider: provider.into(), model: model.into(), answered: None, tokens: [0; 4], error: None, status: 499, line: Vec::new(), facts: Facts::default(), learn: None, next: None, silent: false }
    }

    fn read(&mut self, event: &Value) {
        let message = if event["type"] == "message_start" { &event["message"] } else { event };
        if let Some(m) = message["model"].as_str() {
            self.answered = Some(m.into());
        }
        for (i, f) in FIELDS.iter().enumerate() {
            if let Some(n) = message["usage"][f].as_u64() {
                self.tokens[i] = n;
            }
        }
        if event["type"] == "error" || event["error"].is_object() {
            self.error = event["error"]["message"].as_str().or(event["error"]["type"].as_str()).map(Into::into);
        }
    }

    fn see(&mut self, chunk: &[u8]) {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                let Some(data) = line.strip_prefix(b"data:") else { continue };
                let has = |w: &[u8]| data.windows(w.len()).any(|x| x == w);
                if has(b"\"usage\"") || has(b"\"error\"") {
                    if let Ok(v) = serde_json::from_slice(data) {
                        self.read(&v);
                    }
                }
            }
        }
    }

    fn row(&self, ms: u64) -> (String, Value) {
        let known = super::lock(&self.facts.0).clone();
        let model = split_1m(known.model.as_deref().or(self.answered.as_deref()).filter(|m| !m.is_empty()).unwrap_or(&self.model)).0;
        let model = if model.is_empty() { "?" } else { model };
        let [input, output, cache_read, cache_write] = known.spent.unwrap_or(self.tokens);
        let brief = self.error.as_ref().map(|e| e.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect::<String>());
        let what = match &brief {
            Some(b) => format!(" error: {b}"),
            None if self.status == 499 => " cancelled".into(),
            None => String::new(),
        };
        if let Some(next) = &self.next {
            let line = format!("{} {model} {}{what} {ms}ms, passed on to {next}", self.provider, self.status);
            let row = json!({ "at": self.at, "provider": self.provider, "model": model, "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
                "ms": ms, "status": self.status, "error": brief, "next": next });
            return (line, row);
        }
        let line = format!("{} {model} {}{what} in={} out={output} {ms}ms", self.provider, self.status, input + cache_read + cache_write);
        let mut row = json!({ "at": self.at, "provider": self.provider, "model": model, "input": input, "output": output,
            "cacheRead": cache_read, "cacheWrite": cache_write, "ms": ms, "status": self.status });
        if let Some(b) = brief {
            row["error"] = b.into();
        }
        (line, row)
    }

    /// Records a try that failed and was passed on to another source.
    pub fn passed_on(mut self, status: u16, error: &str, next: &str) {
        self.status = status;
        self.error = Some(if error.is_empty() { format!("HTTP {status}") } else { error.into() });
        self.next = Some(next.into());
        self.learn = None; // the caller knows more: how long to rest
    }

    /// Ends without a row.
    pub fn discard(mut self) {
        self.silent = true;
    }

    /// Hands the reply on, counting as it goes by.
    pub async fn watch(mut self, response: Response) -> Response {
        let (head, body) = response.into_parts();
        let is_sse = head.headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("text/event-stream"));
        if !is_sse {
            let bytes = to_bytes(body, usize::MAX).await.unwrap_or_default();
            if let Ok(v) = serde_json::from_slice(&bytes) {
                self.read(&v);
            }
            self.status = head.status.as_u16();
            return Response::from_parts(head, Body::from(bytes));
        }
        let status = head.status.as_u16();
        let stream = futures_util::stream::unfold((body.into_data_stream(), Some(self)), move |(mut body, mut meter)| async move {
            let next: Option<Result<Bytes, axum::Error>> = body.next().await;
            match (&next, &mut meter) {
                (Some(Ok(chunk)), Some(m)) => m.see(chunk),
                (None, Some(m)) => {
                    m.status = status;
                    meter = None; // records it
                }
                _ => {}
            }
            next.map(|n| (n, (body, meter)))
        });
        Response::from_parts(head, Body::from_stream(stream))
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        if self.silent {
            return;
        }
        let (line, row) = self.row(now_ms().saturating_sub(self.at));
        log!("{line}");
        let n = |k: &str| row[k].as_u64().unwrap_or(0);
        super::lock(&self.facts.0).row = Some((self.at, row["model"].as_str().unwrap_or("").into(), [n("input"), n("output"), n("cacheRead"), n("cacheWrite")]));
        if let Some(learn) = self.learn.take() {
            learn(self.status, self.error.as_deref());
        }
        append(&row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tokens_from_a_split_stream() {
        let mut m = Meter::new("claude", "claude-x[1m]");
        let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-y[1m]\",\"usage\":{\"input_tokens\":7,\"cache_read_input_tokens\":100}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":42}}\n\n";
        for part in sse.as_bytes().chunks(5) {
            m.see(part);
        }
        m.status = 200;
        let (line, row) = m.row(12);
        assert_eq!(line, "claude claude-y 200 in=107 out=42 12ms");
        assert_eq!((row["input"].as_u64(), row["cacheRead"].as_u64(), row.get("error")), (Some(7), Some(100), None));
        std::mem::forget(m); // do not record a test
    }

    #[test]
    fn finds_what_the_replies_missed() {
        let turn = |l: &[(&str, Tokens)]| l.iter().map(|(m, t)| (m.to_string(), *t)).collect::<HashMap<_, _>>();
        let row = |m: &str, t: Tokens| (0, m.to_string(), t);
        assert_eq!(missing(turn(&[("a", [10, 180, 5, 0])]), &[row("a", [10, 4, 5, 0])]), [("a".into(), [0, 176, 0, 0])]);
        assert!(missing(turn(&[("a", [3, 3, 3, 3])]), &[row("a", [1, 1, 1, 1]), row("a", [2, 2, 2, 2])]).is_empty());
        assert_eq!(missing(turn(&[("a", [18, 192, 0, 0]), ("helper", [13, 6, 0, 0])]), &[row("a-old-name", [18, 192, 0, 0])]), [("helper".into(), [13, 6, 0, 0])]);
        assert!(missing(turn(&[]), &[row("a", [1, 0, 0, 0])]).is_empty());
    }

    #[test]
    fn names_a_failure_and_a_cancel() {
        let mut m = Meter::new("claude", "claude-x");
        assert_eq!(m.row(1).0, "claude claude-x 499 cancelled in=0 out=0 1ms");
        m.read(&json!({ "type": "error", "error": { "type": "api_error", "message": "a\n b" } }));
        m.status = 502;
        assert_eq!(m.row(1).0, "claude claude-x 502 error: a b in=0 out=0 1ms");
        std::mem::forget(m);
    }
}
