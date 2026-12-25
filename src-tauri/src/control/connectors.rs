//! MCP connectors of the gateway Desktop (in our profile) and local ones of the official
//! Desktop (in its own config; its remote ones belong to the claude.ai account).

use super::desktop::{self, while_closed, write_profile};
use super::{block_on, flag, gmail, has, own_exe, peek, read_object, say, t, update_config, write_object, Res};
use crate::core;
use crate::gateway::apis::http;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::time::Duration;

/// Servers that let Desktop register itself and open their sign-in page on Connect. Figma
/// only lets in names it knows, "Claude Code" among them; Gmail runs in this program.
const PRESETS: [(&str, &str); 7] = [
    ("clickup", "https://mcp.clickup.com/mcp"),
    ("linear", "https://mcp.linear.app/mcp"),
    ("notion", "https://mcp.notion.com/mcp"),
    ("atlassian", "https://mcp.atlassian.com/v1/mcp"),
    ("sentry", "https://mcp.sentry.dev/mcp"),
    ("figma", "https://mcp.figma.com/mcp"),
    ("gmail", ""),
];

fn official_file() -> PathBuf {
    desktop::official_dir().join("claude_desktop_config.json")
}

fn list(official: bool) -> Vec<Value> {
    if !official {
        return desktop::profile().get("managedMcpServers").and_then(Value::as_array).cloned().unwrap_or_default();
    }
    let servers = peek(&official_file()).get("mcpServers").and_then(Value::as_object).cloned().unwrap_or_default();
    servers
        .into_iter()
        .map(|(name, s)| {
            let mut o = Map::new();
            o.insert("name".into(), name.into());
            o.extend(s.as_object().cloned().unwrap_or_default());
            o.into()
        })
        .collect()
}

fn bypass_all() -> bool {
    core::read_config().get("bypassPermissions") == Some(&Value::Bool(true))
}

pub fn view(official: bool) -> Value {
    let items: Vec<Value> = list(official)
        .iter()
        .map(|c| {
            let command = || {
                let args = c["args"].as_array().into_iter().flatten().filter_map(Value::as_str);
                std::iter::once(c["command"].as_str().unwrap_or("")).chain(args).collect::<Vec<_>>().join(" ")
            };
            let kind = if !c["command"].is_null() { "local" } else if c["oauth"].is_null() || c["oauth"] == false { "remote" } else { "oauth" };
            json!({ "name": c["name"], "target": c["url"].as_str().map_or_else(command, Into::into), "kind": kind, "noPrompts": c["toolPolicy"]["*"] == "allow" })
        })
        .collect();
    json!({ "items": items, "presets": PRESETS.map(|(n, _)| n), "bypassAll": !official && bypass_all() })
}

fn gmail_entry() -> Res<Value> {
    let mut e = json!({ "name": "gmail", "transport": "stdio", "command": own_exe()?.display().to_string(), "args": ["--ctl", "gmail", "mcp"] });
    if std::env::var_os("CCGW_HOME").is_some() {
        e["env"] = json!({ "CCGW_HOME": core::home_dir().display().to_string() });
    }
    Ok(e)
}

/// Whether a connector runs through the Node ccgw that this program replaces.
fn is_old_gmail(c: &Value) -> bool {
    let args: Vec<&str> = c["args"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    args.iter().any(|a| a.ends_with("ccgw.mjs")) && args.ends_with(&["gmail", "mcp"])
}

/// Points a Gmail connector of the Node ccgw at this program; its other settings stay.
pub fn adopt(list: &mut [Value]) -> Res {
    for c in list.iter_mut().filter(|c| is_old_gmail(c)) {
        let new = gmail_entry()?;
        c["command"] = new["command"].clone();
        c["args"] = new["args"].clone();
    }
    Ok(())
}

fn apply(mut list: Vec<Value>, args: &[String]) -> Res {
    let restart = !has(args, "--no-restart");
    if has(args, "--official") {
        let mut servers = Map::new();
        for c in &list {
            let mut o = c.as_object().cloned().unwrap_or_default();
            let name = o.shift_remove("name").and_then(|n| n.as_str().map(String::from)).unwrap_or_default();
            o.shift_remove("transport");
            o.shift_remove("toolPolicy");
            servers.insert(name, o.into());
        }
        let write = || {
            let mut c = read_object(&official_file())?;
            c.insert("mcpServers".into(), servers.into());
            write_object(&official_file(), &c)
        };
        // It rewrites its config on quitting: closed for the change, then opened again.
        if !restart || !desktop::quit(true) {
            return write();
        }
        let done = write();
        if !desktop::start_official() {
            say!("  (không mở lại được bản Official)", "  (could not reopen the official Claude Desktop)");
        }
        return done;
    }
    if bypass_all() {
        list.iter_mut().for_each(|c| c["toolPolicy"] = json!({ "*": "allow" }));
    }
    let mut extra = Map::new();
    extra.insert("managedMcpServers".into(), list.into());
    if restart { while_closed(|| write_profile(extra)) } else { write_profile(extra) }
}

/// Registers with Figma by a name it lets in, for Desktop to use.
async fn register_figma() -> Res<Value> {
    let port = 53282;
    let fail = |e: String| t(format!("Figma không nhận đăng ký: {e}"), format!("client registration failed: {e}"));
    let r = http()
        .post("https://api.figma.com/v1/oauth/mcp/register")
        .json(&json!({ "client_name": "Claude Code", "redirect_uris": [format!("http://127.0.0.1:{port}/callback")], "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"], "token_endpoint_auth_method": "client_secret_post", "scope": "mcp:connect" }))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| fail(e.to_string()))?;
    let status = r.status();
    let b: Value = r.json().await.unwrap_or_default();
    if !status.is_success() || !b["client_id"].is_string() {
        return Err(fail(format!("HTTP {}", status.as_u16())));
    }
    // Desktop drops an entry with a client secret unless it names the issuer.
    Ok(json!({ "clientId": b["client_id"], "clientSecret": b["client_secret"], "authorizationServer": ["https://api.figma.com"], "callbackPort": port, "scope": "mcp:connect" }))
}

pub fn run(args: &[String]) -> Res {
    let official = has(args, "--official");
    let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a != "--official").collect();
    let mut list = list(official);
    match words.as_slice() {
        ["remove", name, ..] => {
            let before = list.len();
            list.retain(|c| c["name"] != *name);
            if list.len() == before {
                return Err(t(format!("Không có connector \"{name}\""), format!("no connector named \"{name}\"")));
            }
            apply(list, args)?;
            say!(format!("✓ Đã gỡ connector \"{name}\""), format!("✓ connector \"{name}\" removed"));
        }
        ["add", name, ..] => {
            let name = name.to_lowercase();
            let preset = PRESETS.iter().find(|(n, _)| *n == name).map(|(_, u)| *u);
            let given = flag(args, "--url");
            let mut entry = if name == "gmail" && given.is_none() {
                gmail::ensure(args)?;
                gmail_entry()?
            } else {
                if official {
                    return Err(t("Bản Official nhận connector từ xa trong Settings → Connectors của nó.", "The official Desktop takes remote connectors in its own Settings → Connectors."));
                }
                let url = given.or(preset).ok_or_else(|| t(format!("Không có preset \"{name}\", hãy nhập URL"), format!("unknown preset \"{name}\": give a URL")))?;
                if !url.starts_with("https://") {
                    return Err(t("URL phải bắt đầu bằng https://", "The URL must start with https://"));
                }
                let oauth = match list.iter().find(|c| c["name"] == *name && c["url"] == url).map(|c| c["oauth"].clone()) {
                    _ if name != "figma" || given.is_some() => true.into(),
                    // The client from before, so that Desktop keeps its sign-in.
                    Some(o) if o["clientId"].is_string() => o,
                    _ => block_on(register_figma())?,
                };
                json!({ "name": name, "transport": "http", "url": url, "oauth": oauth })
            };
            if let Some(old) = list.iter().find(|c| c["name"] == *name).filter(|c| !c["toolPolicy"].is_null()) {
                entry["toolPolicy"] = old["toolPolicy"].clone();
            }
            list.retain(|c| c["name"] != *name);
            list.push(entry);
            apply(list, args)?;
            say!(format!("✓ Đã thêm connector \"{name}\""), format!("✓ connector \"{name}\" added"));
        }
        _ => return Err(t("Lệnh connector sai", "Wrong connector command")),
    }
    Ok(())
}

/// Whether Desktop asks before a connector's tools run: for one, or for all, later ones included.
pub fn permissions(args: &[String]) -> Res {
    let allow = match args.first().map(String::as_str) {
        Some("bypass") => true,
        Some("ask") => false,
        _ => return Err(t("Lệnh permissions sai", "Wrong permissions command")),
    };
    let name = args.get(1).filter(|a| !a.starts_with("--"));
    let mut list = list(false);
    match name {
        Some(n) if !list.iter().any(|c| c["name"] == **n) => return Err(t(format!("Không có connector \"{n}\""), format!("no connector named \"{n}\""))),
        Some(_) if !allow && bypass_all() => return Err(t("Đang bỏ hỏi quyền cho mọi connector, hãy tắt mục đó trước", "Prompts are bypassed for every connector: turn that off first")),
        Some(_) => {}
        None => update_config(|c| drop(c.insert("bypassPermissions".into(), allow.into())))?,
    }
    for c in list.iter_mut().filter(|c| name.is_none_or(|n| c["name"] == **n)) {
        if allow {
            c["toolPolicy"] = json!({ "*": "allow" });
        } else if let Some(o) = c.as_object_mut() {
            o.shift_remove("toolPolicy");
        }
    }
    apply(list, args)?;
    if allow {
        say!("✓ Tool sẽ chạy mà không hỏi", "✓ tools now run without asking");
    } else {
        say!("✓ Claude sẽ hỏi trước khi dùng tool", "✓ Claude asks before each tool again");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_over_only_the_node_gmail() {
        let mut l = vec![
            json!({ "name": "gmail", "command": "/opt/node", "args": ["/x/bin/ccgw.mjs", "gmail", "mcp"], "toolPolicy": { "*": "allow" } }),
            json!({ "name": "clickup", "url": "https://mcp.clickup.com/mcp", "oauth": true }),
            json!({ "name": "figma-local", "command": "/opt/node", "args": ["/x/bin/ccgw.mjs", "figma", "mcp"] }),
        ];
        let before = l.clone();
        adopt(&mut l).unwrap();
        assert_eq!(l[0]["args"], json!(["--ctl", "gmail", "mcp"]));
        assert_eq!(l[0]["toolPolicy"], before[0]["toolPolicy"]);
        assert_ne!(l[0]["command"], "/opt/node");
        assert_eq!(l[1..], before[1..]);
    }
}
