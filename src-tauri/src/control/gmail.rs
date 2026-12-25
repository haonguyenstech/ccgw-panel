//! Gmail for Claude Desktop: a local MCP server over stdio on top of the Gmail REST API,
//! signed in with the user's own Google OAuth client. Google's own MCP server only serves
//! projects in a preview. The refresh token stays in gmail.json in the ccgw folder.

use super::{block_on, flag, peek, read_object, say, t, write_object, Res};
use crate::core;
use crate::gateway::apis::http;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";

fn file() -> PathBuf {
    core::home_dir().join("gmail.json")
}

/// Google's address, or a stand-in's (tests).
fn at(google: &str) -> String {
    match std::env::var("CCGW_TEST_GOOGLE") {
        Ok(base) => format!("{base}/{}", google.trim_start_matches("https://")),
        Err(_) => google.into(),
    }
}

fn api_url(path: &str) -> String {
    at("https://gmail.googleapis.com") + "/gmail/v1/users/me" + path
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

// ------------------------------------------------------------------ sign-in

async fn token(form: &[(&str, &str)]) -> Res<Value> {
    let form: Vec<_> = form.iter().filter(|(_, v)| !v.is_empty()).collect();
    let r = http().post(at("https://oauth2.googleapis.com") + "/token").form(&form).timeout(Duration::from_secs(20)).send().await.map_err(|_| t("Không kết nối được Google", "Could not reach Google"))?;
    let status = r.status();
    let v: Value = r.json().await.unwrap_or_default();
    if status.is_success() {
        return Ok(v);
    }
    let why = v["error_description"].as_str().or(v["error"].as_str()).map_or_else(|| format!("HTTP {}", status.as_u16()), Into::into);
    Err(format!("Google token endpoint: {why}"))
}

/// The client in Google's downloaded JSON (--client-json), or the one used before.
fn client(args: &[String]) -> Res<Option<(String, String)>> {
    let saved = peek(&file());
    let pair = |v: &Value, id: &str, secret: &str| (!s(v, id).is_empty()).then(|| (s(v, id).to_string(), s(v, secret).to_string()));
    let Some(f) = flag(args, "--client-json") else { return Ok(pair(&saved.into(), "clientId", "clientSecret")) };
    let v: Value = read_object(Path::new(f))?.into();
    let inner = ["installed", "web"].iter().map(|k| &v[*k]).find(|x| x.is_object()).unwrap_or(&v);
    pair(inner, "client_id", "client_secret").map(Some).ok_or_else(|| t(format!("{f}: không có client_id"), format!("{f}: no client_id found")))
}

/// Signs in unless that was done already.
pub fn ensure(args: &[String]) -> Res {
    if flag(args, "--client-json").is_none() && peek(&file()).get("refreshToken").is_some() {
        return Ok(());
    }
    login(args)
}

pub fn login(args: &[String]) -> Res {
    let (id, secret) = client(args)?.ok_or_else(|| {
        t(
            "Gmail cần OAuth client của riêng bạn: vào console.cloud.google.com, bật Gmail API, tạo OAuth client loại Desktop app rồi tải file JSON về",
            "Gmail needs your own Google OAuth client: in console.cloud.google.com enable the Gmail API, make an OAuth client of type Desktop app and download its JSON",
        )
    })?;
    let email = block_on(sign_in(&id, &secret))?;
    say!(format!("✓ Đã đăng nhập Gmail: {email}"), format!("✓ Gmail signed in as {email}"));
    Ok(())
}

fn random() -> String {
    URL_SAFE_NO_PAD.encode(format!("{}{}", crate::gateway::random_hex(), crate::gateway::random_hex()))
}

/// Google's page in the browser, which comes back to a port of ours (with PKCE).
async fn sign_in(id: &str, secret: &str) -> Res<String> {
    let (verifier, state) = (random(), random());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
    let redirect = format!("http://127.0.0.1:{}/callback", listener.local_addr().map_err(|e| e.to_string())?.port());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = reqwest::Url::parse(&(at("https://accounts.google.com") + "/o/oauth2/v2/auth")).map_err(|e| e.to_string())?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", id),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("access_type", "offline"),
        ("prompt", "consent"),
        ("state", &state),
    ]);
    say!(format!("Đang mở trang đăng nhập Google. Nếu không thấy, mở: {url}"), format!("Opening Google sign-in. If it does not open: {url}"));
    let _ = match () {
        _ if cfg!(windows) => core::quiet("rundll32").args(["url.dll,FileProtocolHandler", url.as_str()]).spawn(),
        _ if cfg!(target_os = "macos") => std::process::Command::new("/usr/bin/open").arg(url.as_str()).spawn(),
        _ => std::process::Command::new("xdg-open").arg(url.as_str()).spawn(),
    };
    let wait = async {
        loop {
            let (mut c, _) = listener.accept().await.map_err(|e| e.to_string())?;
            let mut buf = vec![0; 8192];
            let n = c.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = head.split_whitespace().nth(1).unwrap_or("");
            let Some(u) = reqwest::Url::parse(&format!("http://x{path}")).ok().filter(|u| u.path() == "/callback") else {
                let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
                continue;
            };
            let get = |k: &str| u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned());
            let code = get("code").filter(|_| get("state").as_deref() == Some(&state));
            // Google's words are not echoed into the page.
            let page = if code.is_some() { "<h3>Gmail connected to ccgw. You can close this tab.</h3>" } else { "<h3>Sign-in failed. Go back to CCGW Panel.</h3>" };
            let _ = c.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}", page.len()).as_bytes()).await;
            return code.ok_or_else(|| format!("sign-in failed: {}", get("error").unwrap_or("state mismatch".into())));
        }
    };
    let code = tokio::time::timeout(Duration::from_secs(300), wait).await.map_err(|_| t("Quá 5 phút chưa đăng nhập xong", "sign-in timed out after 5 minutes"))??;
    let tok = token(&[("code", &code), ("client_id", id), ("client_secret", secret), ("redirect_uri", &redirect), ("grant_type", "authorization_code"), ("code_verifier", &verifier)]).await?;
    let refresh = tok["refresh_token"].as_str().ok_or_else(|| t("Google không trả refresh token: gỡ ccgw ở myaccount.google.com/permissions rồi thử lại", "Google returned no refresh token: remove ccgw under myaccount.google.com/permissions and try again"))?;
    let me = Gmail::with(s(&tok, "access_token")).call("GET", "/profile", &[], None).await?;
    let mut saved = Map::new();
    for (k, v) in [("clientId", id), ("clientSecret", secret), ("refreshToken", refresh), ("email", s(&me, "emailAddress"))] {
        saved.insert(k.into(), v.into());
    }
    write_object(&file(), &saved)?;
    Ok(s(&me, "emailAddress").into())
}

// ------------------------------------------------------------------ API

#[derive(Default)]
struct Gmail(tokio::sync::Mutex<Option<(String, Instant)>>);

impl Gmail {
    fn with(token: &str) -> Self {
        Gmail(tokio::sync::Mutex::new(Some((token.into(), Instant::now() + Duration::from_secs(60)))))
    }

    async fn access(&self) -> Res<String> {
        let mut held = self.0.lock().await;
        if let Some((tok, _)) = held.as_ref().filter(|(_, until)| Instant::now() < *until) {
            return Ok(tok.clone());
        }
        let g: Value = peek(&file()).into();
        if s(&g, "refreshToken").is_empty() {
            return Err("Gmail is not signed in. Add the Gmail connector again in CCGW Panel.".into());
        }
        let tok = token(&[("client_id", s(&g, "clientId")), ("client_secret", s(&g, "clientSecret")), ("refresh_token", s(&g, "refreshToken")), ("grant_type", "refresh_token")]).await?;
        let access = s(&tok, "access_token").to_string();
        *held = Some((access.clone(), Instant::now() + Duration::from_secs(tok["expires_in"].as_u64().unwrap_or(3600).saturating_sub(60))));
        Ok(access)
    }

    async fn call(&self, method: &str, path: &str, query: &[(&str, &str)], body: Option<Value>) -> Res<Value> {
        let mut url = reqwest::Url::parse(&api_url(path)).map_err(|e| e.to_string())?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut r = if method == "GET" { http().get(url) } else { http().post(url) }.bearer_auth(self.access().await?).timeout(Duration::from_secs(30));
        r = match body {
            Some(b) => r.json(&b),
            None if method != "GET" => r.header("content-length", "0"),
            None => r,
        };
        let r = r.send().await.map_err(|_| "Could not reach the Gmail API".to_string())?;
        let status = r.status();
        let v: Value = r.json().await.unwrap_or_else(|_| json!({}));
        if status.is_success() { Ok(v) } else { Err(format!("Gmail API {}: {}", status.as_u16(), v["error"]["message"].as_str().unwrap_or("error"))) }
    }
}

/// An id from the model goes into a path: only what Gmail's ids are made of.
fn id_of<'a>(args: &'a Value, k: &str) -> Res<&'a str> {
    let id = s(args, k);
    if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') { Ok(id) } else { Err(format!("\"{k}\" is missing or not a Gmail id")) }
}

fn header<'a>(m: &'a Value, name: &str) -> &'a str {
    m["payload"]["headers"].as_array().into_iter().flatten().find(|h| s(h, "name").eq_ignore_ascii_case(name)).map_or("", |h| s(h, "value"))
}

fn decode(data: &str) -> String {
    let bytes = URL_SAFE_NO_PAD.decode(data.trim_end_matches('=')).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn strip_html(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let name: String = rest[1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '/').collect::<String>().to_lowercase();
        if let Some(skip) = ["style", "script"].iter().find(|t| **t == name) {
            // ASCII lowering keeps every byte in its place.
            let close = format!("</{skip}");
            rest = rest.to_ascii_lowercase().find(&close).map_or("", |j| &rest[j..]);
        }
        if matches!(name.trim_end_matches('/'), "br") || matches!(name.as_str(), "/p" | "/div") {
            out.push('\n');
        }
        rest = rest.find('>').map_or("", |j| &rest[j + 1..]);
    }
    out.push_str(rest);
    for (a, b) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&amp;", "&")] {
        out = out.replace(a, b);
    }
    let lines: Vec<String> = out.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let mut text = lines.join("\n");
    while text.contains("\n\n\n") {
        text = text.replace("\n\n\n", "\n\n");
    }
    text.trim().into()
}

fn parts(p: &Value) -> Vec<&Value> {
    let mut out = vec![p];
    for c in p["parts"].as_array().into_iter().flatten() {
        out.extend(parts(c));
    }
    out
}

fn summary(m: &Value) -> Value {
    json!({ "id": m["id"], "threadId": m["threadId"], "date": header(m, "Date"), "from": header(m, "From"), "to": header(m, "To"),
        "subject": header(m, "Subject"), "snippet": m["snippet"], "labels": m["labelIds"] })
}

fn full(m: &Value, max: usize) -> Value {
    let all = parts(&m["payload"]);
    let body = |kind: &str| all.iter().find(|p| p["mimeType"] == kind && !s(&p["body"], "data").is_empty()).map(|p| decode(s(&p["body"], "data")));
    let text = body("text/plain").or_else(|| body("text/html").map(|h| strip_html(&h))).unwrap_or_default();
    let n = text.chars().count();
    let mut v = summary(m);
    if !header(m, "Cc").is_empty() {
        v["cc"] = header(m, "Cc").into();
    }
    v["attachments"] = all.iter().filter(|p| !s(p, "filename").is_empty()).map(|p| format!("{} ({}, {} bytes)", s(p, "filename"), s(p, "mimeType"), p["body"]["size"].as_u64().unwrap_or(0))).collect::<Vec<_>>().into();
    v["body"] = if n > max { format!("{}\n…[truncated, {n} chars]", text.chars().take(max).collect::<String>()) } else { text }.into();
    v
}

/// An RFC 2822 message; headers that are not ASCII become RFC 2047 encoded words. A line
/// break in a value would start a header of its own, so there is none.
fn mime(fields: &[(&str, &str)], body: &str) -> String {
    let mut m = String::new();
    for (name, value) in fields.iter().filter(|(n, v)| !v.is_empty() || *n == "Subject") {
        let value = value.split(['\r', '\n']).collect::<Vec<_>>().join(" ");
        let value = if *name == "Subject" && !value.is_ascii() { format!("=?UTF-8?B?{}?=", STANDARD.encode(&value)) } else { value };
        m += &format!("{name}: {value}\r\n");
    }
    m += "MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n";
    m += &STANDARD.encode(body);
    URL_SAFE_NO_PAD.encode(m)
}

async fn compose(g: &Gmail, a: &Value) -> Res<Value> {
    let (mut to, mut subject) = (s(a, "to").to_string(), s(a, "subject").to_string());
    let (mut thread, mut reply, mut references) = (Value::Null, String::new(), String::new());
    if !a["replyToMessageId"].is_null() {
        let o = g.call("GET", &format!("/messages/{}", id_of(a, "replyToMessageId")?), &[("format", "metadata")], None).await?;
        thread = o["threadId"].clone();
        reply = header(&o, "Message-ID").into();
        references = format!("{} {reply}", header(&o, "References")).trim().into();
        if to.is_empty() {
            to = Some(header(&o, "Reply-To")).filter(|r| !r.is_empty()).unwrap_or(header(&o, "From")).into();
        }
        if subject.is_empty() {
            let was = header(&o, "Subject");
            subject = if was.to_lowercase().starts_with("re:") { was.into() } else { format!("Re: {was}") };
        }
    }
    if to.is_empty() {
        return Err("\"to\" is required (or pass replyToMessageId)".into());
    }
    let raw = mime(&[("To", &to), ("Cc", s(a, "cc")), ("Bcc", s(a, "bcc")), ("Subject", &subject), ("In-Reply-To", &reply), ("References", &references)], s(a, "body"));
    let mut v = json!({ "raw": raw });
    if !thread.is_null() {
        v["threadId"] = thread;
    }
    Ok(v)
}

// ------------------------------------------------------------------ tools

fn tools() -> Value {
    let text = |d: &str| json!({ "type": "string", "description": d });
    let one = |name: &str, d: &str| json!({ "type": "object", "properties": { name: text(d) }, "required": [name] });
    let ids = json!({ "type": "array", "items": { "type": "string" } });
    let mail = json!({ "type": "object", "required": ["body"], "properties": { "to": text("comma-separated recipients"), "cc": text("cc"), "bcc": text("bcc"), "subject": text("subject"),
        "body": text("plain-text body"), "replyToMessageId": text("message id to reply to") } });
    json!([
        { "name": "search_messages", "description": "Search Gmail with Gmail search syntax (e.g. \"is:unread newer_than:1d\", \"from:alice subject:invoice\"). Returns id, thread, date, from, subject and snippet for each message.",
          "inputSchema": { "type": "object", "properties": { "query": text("Gmail search query; empty lists the newest mail"), "maxResults": { "type": "integer", "description": "1-50, default 10" } } },
          "annotations": { "title": "Search messages", "readOnlyHint": true } },
        { "name": "read_message", "description": "Read one message: headers, plain-text body (HTML converted to text) and attachment names.", "inputSchema": one("id", "message id"),
          "annotations": { "title": "Read message", "readOnlyHint": true } },
        { "name": "read_thread", "description": "Read a whole conversation (all messages in a thread), oldest first.", "inputSchema": one("threadId", "thread id"),
          "annotations": { "title": "Read thread", "readOnlyHint": true } },
        { "name": "send_message", "description": "Send an email now. Plain-text body. To reply in an existing thread pass replyToMessageId (to and subject then default to the original sender and \"Re: …\").", "inputSchema": mail,
          "annotations": { "title": "Send email", "destructiveHint": true, "openWorldHint": true } },
        { "name": "create_draft", "description": "Save an email as a draft without sending it. Same fields as send_message.", "inputSchema": mail, "annotations": { "title": "Create draft" } },
        { "name": "list_labels", "description": "List Gmail labels (system and user labels) with their ids.", "inputSchema": { "type": "object", "properties": {} },
          "annotations": { "title": "List labels", "readOnlyHint": true } },
        { "name": "modify_labels", "description": "Add or remove labels on a message, by label id (see list_labels). Mark read: remove UNREAD. Archive: remove INBOX. Star: add STARRED.",
          "inputSchema": { "type": "object", "properties": { "id": text("message id"), "add": ids, "remove": ids }, "required": ["id"] }, "annotations": { "title": "Modify labels", "idempotentHint": true } },
        { "name": "trash_message", "description": "Move a message to Trash (recoverable for 30 days).", "inputSchema": one("id", "message id"), "annotations": { "title": "Trash message", "destructiveHint": true } }
    ])
}

async fn call_tool(g: &Gmail, name: &str, a: &Value) -> Res<Value> {
    match name {
        "search_messages" => {
            let max = a["maxResults"].as_i64().unwrap_or(10).clamp(1, 50).to_string();
            let list = g.call("GET", "/messages", &[("q", s(a, "query")), ("maxResults", &max)], None).await?;
            let want = [("format", "metadata"), ("metadataHeaders", "From"), ("metadataHeaders", "To"), ("metadataHeaders", "Subject"), ("metadataHeaders", "Date")];
            let each = list["messages"].as_array().into_iter().flatten().map(|m| {
                let path = format!("/messages/{}", s(m, "id"));
                async move { g.call("GET", &path, &want, None).await }
            });
            let found = futures_util::future::try_join_all(each).await?;
            Ok(json!({ "resultSizeEstimate": list["resultSizeEstimate"], "messages": found.iter().map(summary).collect::<Vec<_>>() }))
        }
        "read_message" => Ok(full(&g.call("GET", &format!("/messages/{}", id_of(a, "id")?), &[("format", "full")], None).await?, 20_000)),
        "read_thread" => {
            let v = g.call("GET", &format!("/threads/{}", id_of(a, "threadId")?), &[("format", "full")], None).await?;
            Ok(json!({ "id": v["id"], "messages": v["messages"].as_array().into_iter().flatten().map(|m| full(m, 8000)).collect::<Vec<_>>() }))
        }
        "send_message" => {
            let m = g.call("POST", "/messages/send", &[], Some(compose(g, a).await?)).await?;
            Ok(json!({ "sent": true, "id": m["id"], "threadId": m["threadId"] }))
        }
        "create_draft" => {
            let d = g.call("POST", "/drafts", &[], Some(json!({ "message": compose(g, a).await? }))).await?;
            let id = s(&d["message"], "id");
            Ok(json!({ "draftId": d["id"], "messageId": id, "url": format!("https://mail.google.com/mail/u/0/#drafts?compose={id}") }))
        }
        "list_labels" => {
            let v = g.call("GET", "/labels", &[], None).await?;
            Ok(v["labels"].as_array().into_iter().flatten().map(|l| json!({ "id": l["id"], "name": l["name"], "type": l["type"] })).collect::<Vec<_>>().into())
        }
        "modify_labels" => {
            let list = |k: &str| if a[k].is_array() { a[k].clone() } else { json!([]) };
            let m = g.call("POST", &format!("/messages/{}/modify", id_of(a, "id")?), &[], Some(json!({ "addLabelIds": list("add"), "removeLabelIds": list("remove") }))).await?;
            Ok(json!({ "id": m["id"], "labels": m["labelIds"] }))
        }
        "trash_message" => {
            let id = id_of(a, "id")?;
            g.call("POST", &format!("/messages/{id}/trash"), &[], None).await?;
            Ok(json!({ "trashed": true, "id": id }))
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}

// ------------------------------------------------------------------ MCP over stdio

const PROTOCOLS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

async fn handle(g: &Gmail, m: &Value) -> Option<Value> {
    let id = m.get("id").filter(|i| !i.is_null())?; // notifications need no reply
    let p = &m["params"];
    let result = match s(m, "method") {
        "initialize" => {
            let version = PROTOCOLS.into_iter().find(|v| *v == s(p, "protocolVersion")).unwrap_or(PROTOCOLS[0]);
            let account = peek(&file()).get("email").and_then(Value::as_str).unwrap_or("not signed in").to_string();
            json!({ "protocolVersion": version, "capabilities": { "tools": { "listChanged": false } }, "serverInfo": { "name": "ccgw-gmail", "version": super::VERSION }, "instructions": format!("Gmail account: {account}") })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => match call_tool(g, s(p, "name"), &p["arguments"]).await {
            Ok(v) => json!({ "content": [{ "type": "text", "text": v.to_string() }] }),
            Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
        },
        other => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("method not found: {other}") } })),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// Serves until the client closes stdin, and finishes the calls it still has.
pub fn serve() -> Res {
    block_on(async {
        let g = Arc::new(Gmail::default());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let writer = tokio::spawn(async move {
            let mut out = tokio::io::stdout();
            while let Some(v) = rx.recv().await {
                if out.write_all(format!("{v}\n").as_bytes()).await.is_err() || out.flush().await.is_err() {
                    break;
                }
            }
        });
        let mut lines = BufReader::new(tokio::io::stdin()).split(b'\n');
        while let Ok(Some(l)) = lines.next_segment().await {
            if l.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let list = match serde_json::from_slice(&l) {
                Ok(Value::Array(a)) => a,
                Ok(v) => vec![v],
                Err(_) => {
                    let _ = tx.send(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } }));
                    continue;
                }
            };
            for m in list {
                let (g, tx) = (g.clone(), tx.clone());
                tokio::spawn(async move {
                    if let Some(r) = handle(&g, &m).await {
                        let _ = tx.send(r);
                    }
                });
            }
        }
        drop(tx);
        let _ = writer.await;
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_reads_as_text() {
        assert_eq!(strip_html("<STYLE>p{}</STYLE><p>Xin&nbsp;chào  <b>bạn</b></p><div>a &lt;b&gt; &amp;lt;</div><br/>c<script>x"), "Xin chào bạn\na <b> &lt;\n\nc");
        assert_eq!(strip_html("a < b <"), "a");
    }

    #[test]
    fn a_message_cannot_smuggle_headers_in() {
        let raw = decode(&mime(&[("To", "a@b.c\r\nBcc: evil@x.y"), ("Cc", ""), ("Subject", "Chào")], "thân"));
        assert!(raw.starts_with("To: a@b.c  Bcc: evil@x.y\r\nSubject: =?UTF-8?B?"), "{raw}");
        assert!(!raw.contains("\r\nBcc:") && !raw.contains("Cc:\u{20}\r\n"));
        assert!(raw.ends_with(&STANDARD.encode("thân")));
    }

    #[test]
    fn ids_stay_ids() {
        assert!(id_of(&json!({ "id": "18c-f_A" }), "id").is_ok());
        assert!(id_of(&json!({ "id": "../drafts" }), "id").is_err());
        assert!(id_of(&json!({}), "id").is_err());
    }

    #[test]
    fn a_long_body_is_cut() {
        let data = URL_SAFE_NO_PAD.encode("ế".repeat(30));
        let m = json!({ "id": "1", "payload": { "headers": [{ "name": "SUBJECT", "value": "s" }], "parts": [{ "mimeType": "text/plain", "body": { "data": data } }, { "filename": "f.pdf", "mimeType": "application/pdf", "body": { "size": 3 } }] } });
        let v = full(&m, 10);
        assert_eq!((v["subject"].as_str(), v["attachments"][0].as_str()), (Some("s"), Some("f.pdf (application/pdf, 3 bytes)")));
        assert!(v["body"].as_str().unwrap().ends_with("[truncated, 30 chars]"));
    }
}
