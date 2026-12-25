//! Writes one Messages-API reply for sources that speak another protocol.

use super::random_hex;
use super::session::{error_body, Out, OutTx};
use serde_json::{json, Value};

pub struct Call {
    pub id: String,
    pub name: String,
    /// JSON text.
    pub arguments: String,
}

#[derive(Default, Clone, Copy)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

pub struct Writer {
    pub out: OutTx,
    stream: bool,
    message: Value,
    started: bool,
    /// Everything said so far.
    pub text: String,
}

impl Writer {
    pub fn new(out: OutTx, req: &Value, fallback_model: &str) -> Self {
        let model = req["model"].as_str().filter(|m| !m.is_empty()).unwrap_or(fallback_model);
        let message = json!({ "id": format!("msg_{}", random_hex()), "type": "message", "role": "assistant", "model": model, "content": [], "stop_reason": null, "stop_sequence": null });
        Writer { out, stream: req["stream"] == true, message, started: false, text: String::new() }
    }

    fn emit(&self, kind: &str, mut data: Value) {
        if self.stream {
            data["type"] = kind.into();
            let _ = self.out.send(Out::Sse(format!("event: {kind}\ndata: {data}\n\n")));
        }
    }

    fn usage(t: Tokens) -> Value {
        // OpenAI counts cached tokens inside the prompt, Anthropic next to it.
        let mut u = json!({ "input_tokens": t.input.saturating_sub(t.cached), "output_tokens": t.output });
        if t.cached > 0 {
            u["cache_read_input_tokens"] = t.cached.into();
        }
        u
    }

    /// Commits to a reply: after this a failure can only be an event in the stream.
    pub fn start(&mut self) {
        if !self.started && self.stream {
            self.started = true;
            let mut m = self.message.clone();
            m["usage"] = Self::usage(Tokens::default());
            self.emit("message_start", json!({ "message": m }));
        }
    }

    pub fn say(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.start();
        if self.text.is_empty() {
            self.emit("content_block_start", json!({ "index": 0, "content_block": { "type": "text", "text": "" } }));
        }
        self.text.push_str(text);
        self.emit("content_block_delta", json!({ "index": 0, "delta": { "type": "text_delta", "text": text } }));
    }

    pub fn finish(mut self, calls: &[Call], reason: &str, tokens: Tokens) {
        let mut inputs = Vec::new();
        for c in calls {
            match serde_json::from_str::<Value>(if c.arguments.is_empty() { "{}" } else { &c.arguments }) {
                Ok(v) => inputs.push(v),
                Err(_) => return self.fail(502, "api_error", "The model sent a tool call that is not valid JSON"),
            }
        }
        self.start();
        let mut content = Vec::new();
        if !self.text.is_empty() {
            self.emit("content_block_stop", json!({ "index": 0 }));
            content.push(json!({ "type": "text", "text": self.text }));
        }
        for (c, input) in calls.iter().zip(inputs) {
            let index = content.len();
            self.emit("content_block_start", json!({ "index": index, "content_block": { "type": "tool_use", "id": c.id, "name": c.name, "input": {} } }));
            self.emit("content_block_delta", json!({ "index": index, "delta": { "type": "input_json_delta", "partial_json": input.to_string() } }));
            self.emit("content_block_stop", json!({ "index": index }));
            content.push(json!({ "type": "tool_use", "id": c.id, "name": c.name, "input": input }));
        }
        let usage = Self::usage(tokens);
        self.emit("message_delta", json!({ "delta": { "stop_reason": reason, "stop_sequence": null }, "usage": usage }));
        self.emit("message_stop", json!({}));
        let _ = self.out.send(if self.stream {
            Out::End
        } else {
            self.message["content"] = content.into();
            self.message["stop_reason"] = reason.into();
            self.message["usage"] = usage;
            Out::Json(200, self.message)
        });
    }

    pub fn fail(self, status: u16, kind: &str, message: &str) {
        let body = error_body(kind, message);
        if self.started {
            self.emit("error", body);
            let _ = self.out.send(Out::End);
        } else {
            let _ = self.out.send(Out::Json(status, body));
        }
    }
}
