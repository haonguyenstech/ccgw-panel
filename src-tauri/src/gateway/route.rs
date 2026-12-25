//! Which source answers. With auto route on, when the chosen source fails for a reason of
//! its own (used up, out of credit, signed out, down), the same request goes to the next
//! one, and the failing one rests for a while. The chosen source is tried again once its
//! rest is over.

use super::slots::Config;
use super::{lock, now_ms};
use crate::core;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

pub const SOURCES: [&str; 5] = ["claude", "codex", "anthropic", "openai", "deepseek"];

/// The stand-ins for `chosen`, in the order they are tried.
pub fn stand_ins(cfg: &Config, chosen: &str) -> Vec<&'static str> {
    let order: Vec<&str> = match cfg.get("autoRouteOrder").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_str).collect(),
        None => SOURCES.to_vec(),
    };
    let mut out = Vec::new();
    for id in order {
        if let Some(s) = SOURCES.into_iter().find(|s| *s == id && *s != chosen) {
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

/// Whether a source is set up at all. Whether it works shows when it is used.
pub fn is_ready(cfg: &Config, id: &str) -> bool {
    let path = |k: &str| cfg.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
    match id {
        "claude" => core::find_claude(path("claudePath").as_deref()).is_some(),
        "codex" => path("codexPath").is_some() || core::codex_signed_in() && core::find_codex(None).is_some(),
        _ => core::read_api_key(id).is_some(),
    }
}

/// Why a failure is the source's own fault, so that another may do better. None when the
/// request itself is at fault.
pub fn fault_of(status: u16, message: &str) -> Option<&'static str> {
    let m = message.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| m.contains(w));
    // "insufficient balance", "insufficient_quota" and the like
    let short_of = m.find("insufficient").is_some_and(|i| m[i..].chars().take(32).collect::<String>().split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "balance" | "quota" | "credit" | "credits")));
    let model_gone = m.find("model").is_some_and(|i| ["not supported", "not found", "not available", "does not exist"].iter().any(|w| m[i..].contains(w)));
    if status == 402 || short_of || says(&["credit balance", "billing", "spend limit", "spendlimit", "spend-limit", "spend_limit", "out of credit"]) {
        Some("credit")
    } else if status == 429 || says(&["usage limit", "usage_limit", "usagelimit", "rate limit", "rate_limit", "rate-limit", "ratelimit", "quota", "hit your limit", "limit reached"]) {
        Some("limit")
    } else if matches!(status, 401 | 403)
        || says(&["login expired", "not signed in", "not logged in", "sign in again", "authentication", "invalid api key", "invalid x-api-key", "invalid api-key", "invalid apikey", "could not read the configured"])
        || m.starts_with("configure ")
    {
        Some("auth")
    } else if status == 408 || status >= 500 {
        Some("down")
    } else if status == 404 || model_gone {
        Some("model")
    } else {
        None
    }
}

fn rest_ms(why: &str) -> u64 {
    match why {
        "limit" | "credit" => 600_000,
        "auth" => 120_000,
        _ => 60_000,
    }
}

#[derive(Default)]
struct State {
    cfg: Arc<Config>,
    stamp: Option<SystemTime>,
    resting: BTreeMap<&'static str, (&'static str, u64)>,
}

pub struct Router {
    pub chosen: &'static str,
    state: Mutex<State>,
}

impl Router {
    pub fn new(chosen: &'static str) -> Self {
        Router { chosen, state: Mutex::default() }
    }

    /// The settings as they are now, so a new key or model needs no restart.
    pub fn config(&self) -> Arc<Config> {
        let stamp = std::fs::metadata(core::config_file()).and_then(|m| m.modified()).ok();
        let mut s = lock(&self.state);
        if s.cfg.is_empty() || s.stamp != stamp {
            s.cfg = Arc::new(core::read_config());
            s.stamp = stamp;
            s.resting.clear(); // whatever was wrong may have just been put right
        }
        s.cfg.clone()
    }

    pub fn on(&self) -> bool {
        self.config().get("autoRoute") == Some(&Value::Bool(true))
    }

    fn awake(&self, id: &str) -> bool {
        let mut s = lock(&self.state);
        s.resting.retain(|_, (_, until)| *until > now_ms());
        !s.resting.contains_key(id)
    }

    /// Sources to try for one request. `holder` already has this turn in hand.
    pub fn order(&self, holder: Option<&'static str>) -> Vec<&'static str> {
        let cfg = self.config();
        let mut all = vec![self.chosen];
        all.extend(stand_ins(&cfg, self.chosen).into_iter().filter(|id| is_ready(&cfg, id)));
        let awake: Vec<_> = all.iter().copied().filter(|id| self.awake(id)).collect();
        let mut list = if awake.is_empty() { all.clone() } else { awake }; // all resting: better to try than to give up
        if let Some(h) = holder.filter(|h| all.contains(h)) {
            list.retain(|id| *id != h);
            list.insert(0, h);
        }
        list
    }

    pub fn rest(&self, id: &str, why: &'static str, retry_after: Option<&str>) {
        let Some(id) = SOURCES.into_iter().find(|s| *s == id) else { return };
        let asked = retry_after.and_then(|s| s.trim().parse::<f64>().ok()).filter(|s| *s > 0.0);
        let ms = asked.map_or(rest_ms(why), |s| ((s * 1000.0) as u64).clamp(5000, 6 * 3_600_000));
        lock(&self.state).resting.insert(id, (why, now_ms() + ms));
    }

    pub fn worked(&self, id: &str) {
        lock(&self.state).resting.remove(id);
    }

    pub fn state(&self) -> Value {
        if !self.on() {
            return json!({ "on": false });
        }
        let serving = self.order(None)[0];
        let resting: serde_json::Map<String, Value> = lock(&self.state).resting.iter().map(|(id, (why, until))| (id.to_string(), json!({ "why": why, "until": until }))).collect();
        json!({ "on": true, "serving": serving, "resting": resting })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_whose_fault_it_is() {
        for (status, message, want) in [
            (400, "Your credit balance is too low", Some("credit")),
            (400, "Error: insufficient_quota", Some("credit")),
            (429, "", Some("limit")),
            (400, "You've hit your limit", Some("limit")),
            (400, "The Claude Code login expired. Sign in…", Some("auth")),
            (400, "Codex is not signed in. Run: codex login", Some("auth")),
            (503, "Configure OPENAI_API_KEY for ccgw", Some("auth")),
            (502, "x", Some("down")),
            (400, "The model gpt-9 is not supported", Some("model")),
            (400, "prompt is too long", None),
            (400, "max_tokens: insufficient detail about the balancer", None),
        ] {
            assert_eq!(fault_of(status, message), want, "{status} {message}");
        }
    }

    #[test]
    fn orders_the_stand_ins() {
        let c = |v: Value| v.as_object().unwrap().clone();
        assert_eq!(stand_ins(&c(json!({})), "claude"), ["codex", "anthropic", "openai", "deepseek"]);
        assert_eq!(stand_ins(&c(json!({ "autoRouteOrder": ["openai", "claude", "x", "openai", "codex"] })), "claude"), ["openai", "codex"]);
        assert!(stand_ins(&c(json!({ "autoRouteOrder": [] })), "claude").is_empty());
    }
}
