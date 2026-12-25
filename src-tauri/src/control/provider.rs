//! Which source answers, which of its models, and whether it works.

use super::{block_on, say, t, update_config, Res};
use crate::core;
use crate::gateway::{apis, codex, route, slots};
use serde_json::{json, Value};
use std::process::Command;
use std::time::Duration;

fn cli(found: Option<(std::path::PathBuf, Vec<String>)>, args: &[&str]) -> Option<Command> {
    let (program, prefix) = found?;
    let mut c = core::quiet(program);
    c.args(prefix).args(args).env("PATH", core::login_path());
    Some(c)
}

fn path_of(key: &str) -> Option<String> {
    core::read_config().get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(Into::into)
}

fn no(code: &str, message: String) -> Value {
    json!({ "ok": false, "code": code, "message": message })
}

/// { ok, detail } or { ok: false, code, message, status }. `key`: one still being typed.
pub fn test(id: &str, key: Option<&str>) -> Value {
    match id {
        "claude" => {
            let Some(mut c) = cli(core::find_claude(path_of("claudePath").as_deref()), &["auth", "status"]) else {
                return no("not_installed", t("Chưa cài Claude Code", "Claude Code CLI not found"));
            };
            // It answers in JSON whether signed in or not, with another exit code.
            let said = super::output(&mut c, 20).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            let v: Value = serde_json::from_str(said.trim()).unwrap_or_default();
            if v["loggedIn"] == true {
                return json!({ "ok": true, "detail": v["email"].as_str().or(v["authMethod"].as_str()) });
            }
            no("not_logged_in", t("Claude Code chưa đăng nhập", "Claude Code CLI is not logged in"))
        }
        "codex" => {
            let Some(mut c) = cli(core::find_codex(path_of("codexPath").as_deref()), &["login", "status"]) else {
                return no("not_installed", t("Chưa cài Codex CLI (npm i -g @openai/codex)", "Codex CLI not found (install it with: npm i -g @openai/codex)"));
            };
            match super::output(&mut c, 20) {
                Ok(o) if o.status.success() => {
                    let said = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
                    let how = ["ChatGPT", "an API key"].into_iter().find(|h| said.contains(&format!("Logged in using {h}"))).unwrap_or("Codex");
                    json!({ "ok": true, "detail": how })
                }
                _ => no("not_logged_in", t("Codex CLI chưa đăng nhập (chạy: codex login)", "Codex CLI is not signed in (run: codex login)")),
            }
        }
        _ => match key.map(String::from).or_else(|| core::read_api_key(id)) {
            Some(k) => block_on(test_key(id, &k)),
            None => no("no_key", t("chưa có API key", "no API key is configured")),
        },
    }
}

/// OpenAI and Anthropic only reveal an empty balance or a spend limit when asked for a
/// reply, so those get one tiny message; DeepSeek says for free.
async fn test_key(id: &str, key: &str) -> Value {
    let (http, base) = (apis::http(), apis::origin(id));
    let hi = json!([{ "role": "user", "content": "hi" }]);
    let ask = match id {
        "anthropic" => http
            .post(format!("{base}/v1/messages"))
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({ "model": "claude-haiku-4-5-20251001", "max_tokens": 1, "messages": hi })),
        "openai" => http.post(format!("{base}/v1/chat/completions")).bearer_auth(key).json(&json!({ "model": "gpt-5.4-mini", "max_completion_tokens": 32, "messages": hi })),
        "deepseek" => http.get(format!("{base}/user/balance")).bearer_auth(key),
        _ => return no("unknown", t("nguồn không có API key", "this source has no API key")),
    };
    let Ok(r) = ask.timeout(Duration::from_secs(20)).send().await else { return no("network", t("không kết nối được máy chủ", "could not reach the server")) };
    let status = r.status().as_u16();
    let body: Value = r.json().await.unwrap_or_default();
    if status >= 400 {
        let e = &body["error"];
        let code = e["code"].as_str().or(e["type"].as_str()).unwrap_or("");
        let message = e["message"].as_str().map_or_else(|| format!("HTTP {status}"), Into::into);
        return json!({ "ok": false, "status": status, "code": code, "message": message });
    }
    if id == "deepseek" && body["is_available"] != true {
        return json!({ "ok": false, "status": 402, "code": "insufficient_balance", "message": t("hết số dư", "insufficient balance") });
    }
    json!({ "ok": true })
}

/// Whether the gateway can start on this source.
pub fn ready(id: &str) -> Res {
    // Only what can be told at once. Asking Claude Code whether it is signed in takes up to
    // some seconds, all with the gateway down; without a sign-in its replies say so.
    match id {
        "claude" if core::find_claude(path_of("claudePath").as_deref()).is_none() => return Err(t("Chưa cài Claude Code", "Claude Code CLI not found")),
        "codex" if core::find_codex(path_of("codexPath").as_deref()).is_none() => return Err(t("Chưa cài Codex CLI (npm i -g @openai/codex)", "Codex CLI not found (install it with: npm i -g @openai/codex)")),
        "codex" if !core::codex_signed_in() => return Err(t("Codex CLI chưa đăng nhập (chạy: codex login)", "Codex CLI is not signed in (run: codex login)")),
        "claude" | "codex" => return Ok(()),
        _ => {}
    }
    match core::read_api_key(id) {
        Some(_) => Ok(()),
        None => Err(t(format!("Chưa có API key cho {}", core::provider_label(id)), format!("No API key for {}", core::provider_label(id)))),
    }
}

/// OpenAI's models that can stand in for a Claude model, newest first: text chat only, and
/// no dated snapshot when the model it belongs to is listed too.
fn chat_models(ids: &[&str]) -> Vec<String> {
    let takes_chat = |id: &str| {
        let digit = |p: &str| id.strip_prefix(p).is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()));
        (digit("gpt-") || digit("o") || id.starts_with("chat-") || id.starts_with("ft:gpt"))
            && !["audio", "realtime", "transcribe", "tts", "image", "search", "instruct", "codex"].iter().any(|w| id.contains(w))
            && !id.split('-').skip(1).any(|w| w == "pro")
    };
    fn undated(id: &str) -> Option<&str> {
        let cut = id.len().checked_sub(11)?;
        let end = id.get(cut..)?.as_bytes();
        let dated = end.iter().enumerate().all(|(i, b)| if matches!(i, 0 | 5 | 8) { *b == b'-' } else { b.is_ascii_digit() });
        dated.then(|| &id[..cut])
    }
    let usable: Vec<&str> = ids.iter().copied().filter(|id| takes_chat(id)).collect();
    let mut out: Vec<String> = usable.iter().filter(|id| undated(id).is_none_or(|base| !usable.contains(&base))).map(|s| s.to_string()).collect();
    out.sort_by(|a, b| natural(b).cmp(&natural(a)));
    out
}

/// A sort key in which 10 comes after 9.
fn natural(s: &str) -> Vec<(u8, u64, String)> {
    let mut out: Vec<(u8, u64, String)> = Vec::new();
    for c in s.chars() {
        match (c.to_digit(10), out.last_mut()) {
            (Some(d), Some((1, n, _))) => *n = n.saturating_mul(10).saturating_add(d.into()),
            (Some(d), _) => out.push((1, d.into(), String::new())),
            (None, Some((2, _, w))) => w.push(c),
            (None, _) => out.push((2, 0, c.into())),
        }
    }
    out
}

async fn list(id: &str) -> Res<Vec<String>> {
    if id == "codex" {
        return codex::list_models(&core::read_config()).await;
    }
    let name = core::provider_label(id);
    let key = core::read_api_key(id).ok_or_else(|| t(format!("Chưa có API key cho {name}"), format!("No {name} API key is configured")))?;
    let url = apis::origin(id) + if id == "openai" { "/v1/models" } else { "/models" };
    let r = apis::http().get(url).bearer_auth(key).timeout(Duration::from_secs(15)).send().await.map_err(|_| t(format!("Không kết nối được {name}"), format!("Could not reach {name}")))?;
    if !r.status().is_success() {
        return Err(t(format!("{name} trả về HTTP {}", r.status().as_u16()), format!("{name} returned HTTP {}", r.status().as_u16())));
    }
    let v: Value = r.json().await.unwrap_or_default();
    let ids: Vec<&str> = v["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()).collect();
    Ok(if id == "openai" { chat_models(&ids) } else { ids.into_iter().map(Into::into).collect() })
}

/// The slots of a source and the models that can go behind them.
pub fn models(id: &str) -> Value {
    let slots: Vec<Value> = slots::slots(&core::read_config(), id)
        .into_iter()
        .map(|s| json!({ "id": s.id, "name": s.name, "tier": s.tier, "default": s.default, "model": s.model }))
        .collect();
    match block_on(list(id)) {
        Ok(models) => json!({ "slots": slots, "models": models }),
        Err(error) => json!({ "slots": slots, "models": [], "error": error }),
    }
}

pub fn run(args: &[String]) -> Res {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["auto", "on"] => update_config(|c| drop(c.insert("autoRoute".into(), true.into())))?,
        ["auto", "off"] => update_config(|c| drop(c.shift_remove("autoRoute")))?,
        ["auto", "order", list] => {
            let mut order: Vec<&str> = Vec::new();
            for id in list.split(',').map(str::trim).filter(|s| !s.is_empty() && *s != "none") {
                if !route::SOURCES.contains(&id) {
                    return Err(t(format!("Không có nguồn: {id}"), format!("Unknown source: {id}")));
                }
                if !order.contains(&id) {
                    order.push(id);
                }
            }
            update_config(|c| drop(c.insert("autoRouteOrder".into(), json!(order))))?;
        }
        ["map", id, pairs @ ..] if !pairs.is_empty() => {
            let mut cfg = super::read_object(&core::config_file())?;
            for p in pairs {
                let ok = p.split_once('=').is_some_and(|(slot, model)| {
                    model.chars().all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c)) && slots::map_slot(&mut cfg, id, slot, model)
                });
                if !ok {
                    return Err(t(format!("Không map được: {p}"), format!("Cannot map: {p}")));
                }
            }
            super::write_object(&core::config_file(), &cfg)?;
        }
        [id] if route::SOURCES.contains(id) => {
            if !matches!(*id, "claude" | "codex") {
                ready(id)?;
            }
            update_config(|c| drop(c.insert("inferenceProvider".into(), (*id).into())))?;
        }
        _ => return Err(t(format!("Lệnh sai: provider {}", args.join(" ")), format!("Wrong command: provider {}", args.join(" ")))),
    }
    say!("✓ Đã lưu", "✓ saved");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_chat_models_newest_first() {
        let ids = ["gpt-5.4-mini", "gpt-10", "gpt-9", "gpt-9-2026-01-02", "gpt-8-2025-01-02", "gpt-9-pro", "gpt-4o-audio", "whisper-1", "o3", "gpt-5-codex", "omni"];
        assert_eq!(chat_models(&ids), ["o3", "gpt-10", "gpt-9", "gpt-8-2025-01-02", "gpt-5.4-mini"]);
    }
}
