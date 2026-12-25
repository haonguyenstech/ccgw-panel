//! Counts what each /v1/messages reply used: one line per request in usage.jsonl (time,
//! source, model, tokens, duration, status). Never any text from the conversation.

use super::{log, models::split_1m, now_ms};
use axum::body::{to_bytes, Body, Bytes};
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::io::Write;
use std::sync::{Arc, Mutex};

/// What a source knows better than its reply says.
#[derive(Clone, Default)]
pub struct Facts(Arc<Mutex<(Option<String>, Option<[u64; 4]>)>>);

impl Facts {
    /// The model that really answers.
    pub fn answered_by(&self, model: &str) {
        super::lock(&self.0).0 = Some(model.into());
    }

    /// Adds to the tokens this request used, where they differ from the reply's.
    pub fn spent(&self, input: u64, output: u64, cache_read: u64) {
        let mut f = super::lock(&self.0);
        let t = f.1.get_or_insert([0; 4]);
        t[0] += input;
        t[1] += output;
        t[2] += cache_read;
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
        let (real, spent) = super::lock(&self.facts.0).clone();
        let model = split_1m(real.as_deref().or(self.answered.as_deref()).filter(|m| !m.is_empty()).unwrap_or(&self.model)).0;
        let model = if model.is_empty() { "?" } else { model };
        let [input, output, cache_read, cache_write] = spent.unwrap_or(self.tokens);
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
        let mut open = std::fs::OpenOptions::new();
        open.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        if let Some(learn) = self.learn.take() {
            learn(self.status, self.error.as_deref());
        }
        let file = crate::core::usage_file();
        if let Err(e) = open.open(file).and_then(|mut f| f.write_all(format!("{row}\n").as_bytes())) {
            log!("usage not recorded: {e}");
        }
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
    fn names_a_failure_and_a_cancel() {
        let mut m = Meter::new("claude", "claude-x");
        assert_eq!(m.row(1).0, "claude claude-x 499 cancelled in=0 out=0 1ms");
        m.read(&json!({ "type": "error", "error": { "type": "api_error", "message": "a\n b" } }));
        m.status = 502;
        assert_eq!(m.row(1).0, "claude claude-x 502 error: a b in=0 out=0 1ms");
        std::mem::forget(m);
    }
}
