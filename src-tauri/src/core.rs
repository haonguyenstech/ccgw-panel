//! Everything the panel knows about ccgw, kept free of Tauri so it can be tested.
//!
//! Reads are done directly (config.json, /health, the log file) because they run
//! every couple of seconds; every change goes through the `ccgw` CLI so the panel
//! never drifts from what the CLI does.

use serde::Serialize;
use serde_json::{Map, Value};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

// ------------------------------------------------------------------ paths

pub fn home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("CCGW_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(h);
    }
    user_home().join(".ccgw")
}

pub fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_file() -> PathBuf {
    home_dir().join("config.json")
}

pub fn log_file() -> PathBuf {
    home_dir().join("gateway.log")
}

/// One line of JSON per request, written by src/usage.mjs.
pub fn usage_file() -> PathBuf {
    home_dir().join("usage.jsonl")
}

// ------------------------------------------------------------------ config

/// The config as the CLI stores it, with the CLI's defaults filled in.
pub fn read_config() -> Map<String, Value> {
    let mut cfg = Map::new();
    for (k, v) in [
        ("host", Value::from("127.0.0.1")),
        ("inferenceProvider", Value::from("claude")),
        ("port", Value::from(8787)),
    ] {
        cfg.insert(k.into(), v);
    }
    if let Ok(text) = std::fs::read_to_string(config_file()) {
        if let Ok(Value::Object(file)) = serde_json::from_str::<Value>(&text) {
            for (k, v) in file {
                cfg.insert(k, v);
            }
        }
    }
    cfg
}

/// Makes the gateway's own key on the very first run, leaving other settings alone.
pub fn ensure_api_key() -> Result<(), String> {
    let mut cfg = match std::fs::read_to_string(config_file()) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(Value::Object(m)) => m,
            // Never write over settings we merely failed to read.
            _ => return Err(format!("{} is not valid JSON", config_file().display())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(format!("{}: {e}", config_file().display())),
    };
    if str_of(&cfg, "apiKey").is_some() {
        return Ok(());
    }
    cfg.insert("apiKey".into(), format!("sk-ccgw-{}", crate::gateway::random_hex()).into());
    std::fs::create_dir_all(home_dir()).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())? + "\n";
    write_private(&config_file(), text.as_bytes())
}

fn str_of<'a>(cfg: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    cfg.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

pub fn provider_label(id: &str) -> &'static str {
    match id {
        "openai" => "OpenAI API",
        "anthropic" => "Anthropic API",
        "deepseek" => "DeepSeek",
        "claude" => "Claude Code",
        "codex" => "Codex CLI",
        _ => "Không rõ",
    }
}

/// The browser-facing host: the gateway listens on 0.0.0.0 when asked to, but you
/// still reach it through loopback.
fn connect_host(host: &str) -> &str {
    match host {
        "" | "0.0.0.0" | "::" => "127.0.0.1",
        h => h,
    }
}

// ------------------------------------------------------------------ health

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Health {
    pub version: String,
    pub provider: String,
    pub sessions: u64,
    pub warm: u64,
    /// Whether this gateway writes usage.jsonl (older ones do not).
    pub counts: bool,
    /// Auto route as the gateway sees it: { on, serving, resting }; null on older ones.
    pub auto: Value,
}

/// GET /health over a plain socket: no HTTP client in the binary, and it answers in
/// well under a millisecond when the gateway is up.
pub fn health(host: &str, port: u16, timeout: Duration) -> Option<Health> {
    let addr = (connect_host(host), port).to_socket_addrs().ok()?.next()?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    let req = format!("GET /health HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n", connect_host(host), port);
    s.write_all(req.as_bytes()).ok()?;
    let mut buf = Vec::new();
    s.take(256 * 1024).read_to_end(&mut buf).ok()?;
    parse_health_response(&String::from_utf8_lossy(&buf))
}

pub fn parse_health_response(raw: &str) -> Option<Health> {
    let (head, body) = raw.split_once("\r\n\r\n")?;
    let status_ok = head.lines().next()?.split_whitespace().nth(1) == Some("200");
    if !status_ok {
        return None;
    }
    let chunked = head
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    let body = if chunked { dechunk(body) } else { body.to_string() };
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    if v.get("name")?.as_str()? != "ccgw" {
        return None;
    }
    Some(Health {
        version: v.get("version").and_then(Value::as_str).unwrap_or("?").into(),
        provider: v.get("provider").and_then(Value::as_str).unwrap_or("claude").into(),
        sessions: v.get("sessions").and_then(Value::as_u64).unwrap_or(0),
        warm: v.get("warm").and_then(Value::as_u64).unwrap_or(0),
        counts: v.get("counts").and_then(Value::as_bool).unwrap_or(false),
        auto: v.get("auto").cloned().unwrap_or(Value::Null),
    })
}

fn dechunk(mut body: &str) -> String {
    let mut out = String::new();
    while let Some((size_line, rest)) = body.split_once("\r\n") {
        let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        if size == 0 || rest.len() < size {
            break;
        }
        out.push_str(&rest[..size]);
        body = rest[size..].trim_start_matches("\r\n");
    }
    out
}

// ------------------------------------------------------------------ snapshot

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub running: bool,
    pub version: Option<String>,
    pub pid: Option<u32>,
    pub sessions: u64,
    pub warm: u64,
    pub counts: bool,
    pub auto: Value,
    /// The settings behind it, which hold while the gateway is stopped too.
    pub auto_route: bool,
    pub auto_order: Option<Vec<String>>,
    pub port: u16,
    pub base_url: String,
    pub api_key: String,
    pub provider: String,
    pub provider_label: String,
    pub running_provider: Option<String>,
    pub openai_key: bool,
    pub anthropic_key: bool,
    pub deepseek_key: bool,
    pub codex_key: bool,
    pub credential: Option<String>,
    pub config_path: String,
}

fn base_url(cfg: &Map<String, Value>) -> String {
    let port = cfg.get("port").and_then(Value::as_u64).unwrap_or(8787);
    format!("http://{}:{port}", connect_host(str_of(cfg, "host").unwrap_or("127.0.0.1")))
}

pub fn snapshot() -> Snapshot {
    let cfg = read_config();
    let host = str_of(&cfg, "host").unwrap_or("127.0.0.1").to_string();
    let port = cfg
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(8787);
    let h = health(&host, port, Duration::from_millis(600));
    let provider = str_of(&cfg, "inferenceProvider").unwrap_or("claude").to_string();
    let pid = h.as_ref().and_then(|_| {
        std::fs::read_to_string(home_dir().join("gateway.pid")).ok()?.trim().parse().ok()
    });
    Snapshot {
        running: h.is_some(),
        version: h.as_ref().map(|h| h.version.clone()),
        pid,
        sessions: h.as_ref().map_or(0, |h| h.sessions),
        warm: h.as_ref().map_or(0, |h| h.warm),
        counts: h.as_ref().is_some_and(|h| h.counts),
        auto: h.as_ref().map_or(Value::Null, |h| h.auto.clone()),
        auto_route: cfg.get("autoRoute").and_then(Value::as_bool).unwrap_or(false),
        auto_order: cfg.get("autoRouteOrder").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(Into::into)).collect()),
        port,
        base_url: base_url(&cfg),
        api_key: str_of(&cfg, "apiKey").unwrap_or("").into(),
        provider_label: provider_label(&provider).into(),
        running_provider: h.map(|h| h.provider),
        provider,
        openai_key: key_available(&cfg, "openai", "openAI"),
        anthropic_key: key_available(&cfg, "anthropic", "anthropic"),
        deepseek_key: key_available(&cfg, "deepseek", "deepseek"),
        codex_key: codex_signed_in(),
        credential: cfg
            .get("credential")
            .and_then(|c| c.get("name"))
            .and_then(Value::as_str)
            .map(Into::into),
        config_path: config_file().display().to_string(),
    }
}

/// Codex keeps its sign-in in auth.json, or in the system keyring when told to, where
/// only `codex login status` could tell; that case counts as signed in.
pub fn codex_signed_in() -> bool {
    let dir = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()).map_or_else(|| user_home().join(".codex"), PathBuf::from);
    dir.join("auth.json").is_file()
        || std::fs::read_to_string(dir.join("config.toml")).is_ok_and(|t| t.contains("cli_auth_credentials_store"))
}

/// Whether the CLI would find a key: a saved one, or an env file it points at.
fn key_available(cfg: &Map<String, Value>, provider: &str, setting: &str) -> bool {
    if str_of(cfg, &format!("{setting}KeySource")) == Some("saved") {
        return home_dir().join(format!("{provider}.key")).is_file();
    }
    match str_of(cfg, &format!("{setting}EnvFile")) {
        Some(f) => Path::new(f).is_file(),
        None => std::env::var_os(format!("{}_API_KEY", provider.to_uppercase())).is_some_and(|v| !v.is_empty()),
    }
}

// ------------------------------------------------------------------ API keys

pub fn key_prefix(provider: &str) -> Option<(&'static str, &'static str)> {
    match provider {
        "openai" => Some(("sk-", "openAI")),
        "anthropic" => Some(("sk-ant-", "anthropic")),
        "deepseek" => Some(("sk-", "deepseek")),
        _ => None,
    }
}

pub fn validate_key(provider: &str, key: &str) -> Result<(), String> {
    let (prefix, _) = key_prefix(provider).ok_or("Nhà cung cấp không hỗ trợ API key")?;
    let ok_chars = key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !key.starts_with(prefix) || !ok_chars || key.len() < prefix.len() + 8 {
        return Err(format!("Key phải bắt đầu bằng {prefix} và chỉ gồm chữ, số, - và _"));
    }
    Ok(())
}

/// The key ccgw would use, for showing it to its owner: the saved file, or the
/// NAME=value line of the env file it points at (same rules as src/api-key.mjs).
pub fn read_api_key(provider: &str) -> Option<String> {
    let (_, setting) = key_prefix(provider)?;
    let cfg = read_config();
    let key = if str_of(&cfg, &format!("{setting}KeySource")) == Some("saved") {
        std::fs::read_to_string(home_dir().join(format!("{provider}.key"))).ok()?.trim().to_string()
    } else {
        let name = format!("{}_API_KEY", provider.to_uppercase());
        match str_of(&cfg, &format!("{setting}EnvFile")) {
            Some(f) => env_value(&std::fs::read_to_string(f).ok()?, &name)?,
            None => std::env::var(name).ok()?.trim().to_string(),
        }
    };
    Some(key).filter(|k| !k.is_empty())
}

fn env_value(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let l = l.trim_start();
        let l = l.strip_prefix("export").filter(|r| r.starts_with([' ', '\t'])).map_or(l, str::trim_start);
        let v = l.strip_prefix(name)?.trim_start().strip_prefix('=')?.trim_start();
        let quoted = v.chars().next().filter(|c| matches!(c, '"' | '\'')).and_then(|q| v[1..].split_once(q));
        Some(match quoted {
            Some((inner, _)) => inner.trim().to_string(),
            None => v.split(|c: char| c.is_whitespace() || c == '#').next().unwrap_or("").to_string(),
        })
    })
}

/// Same file and mode as `ccgw provider key`: ~/.ccgw/<provider>.key (0600), and the
/// config's `<setting>KeySource` set to "saved". Other config fields keep their order.
pub fn save_api_key(provider: &str, key: &str) -> Result<(), String> {
    let key = key.trim();
    validate_key(provider, key)?;
    let (_, setting) = key_prefix(provider).unwrap();
    let dir = home_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{provider}-{}.tmp", std::process::id()));
    write_private(&tmp, format!("{key}\n").as_bytes())?;
    std::fs::rename(&tmp, dir.join(format!("{provider}.key"))).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;

    let mut cfg: Map<String, Value> = std::fs::read_to_string(config_file())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    cfg.insert(format!("{setting}KeySource"), Value::from("saved"));
    let text = serde_json::to_string_pretty(&Value::Object(cfg)).map_err(|e| e.to_string())? + "\n";
    let tmp = dir.join(format!("config-{}.tmp", std::process::id()));
    write_private(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, config_file()).map_err(|e| e.to_string())
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path).map_err(|e| e.to_string())?;
    f.write_all(bytes).map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ log

/// The last `max_bytes` of the log, starting at a line boundary, and the offset to
/// poll from next.
pub fn log_tail(max_bytes: u64) -> (u64, String) {
    let Ok(mut f) = std::fs::File::open(log_file()) else { return (0, String::new()) };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(max_bytes);
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut buf).is_err() {
        return (0, String::new());
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        if let Some(i) = text.find('\n') {
            text.drain(..=i);
        }
    }
    (len, strip_ansi(&text))
}

/// What was appended after `offset`. A log that shrank was rotated: start over.
pub fn log_since(offset: u64) -> (u64, String, bool) {
    let len = std::fs::metadata(log_file()).map(|m| m.len()).unwrap_or(0);
    if len < offset {
        let (o, t) = log_tail(256 * 1024);
        return (o, t, true);
    }
    if len == offset {
        return (len, String::new(), false);
    }
    let Ok(mut f) = std::fs::File::open(log_file()) else { return (offset, String::new(), false) };
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(offset)).is_err() || f.take(1024 * 1024).read_to_end(&mut buf).is_err() {
        return (offset, String::new(), false);
    }
    (offset + buf.len() as u64, strip_ansi(&String::from_utf8_lossy(&buf)), false)
}

/// The whole lines added to usage.jsonl after `offset`, at most 1 MiB at a time, and the
/// offset to go on from. `true` when the file was replaced and is read from the start.
pub fn usage_since(offset: u64) -> (u64, String, bool) {
    let Ok(mut f) = std::fs::File::open(usage_file()) else { return (0, String::new(), offset > 0) };
    let reset = f.metadata().map_or(0, |m| m.len()) < offset;
    let start = if reset { 0 } else { offset };
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(start)).is_err() || f.take(1024 * 1024).read_to_end(&mut buf).is_err() {
        return (start, String::new(), reset);
    }
    buf.truncate(buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)); // a line still being written waits
    (start + buf.len() as u64, String::from_utf8_lossy(&buf).into_owned(), reset)
}

// ------------------------------------------------------------------ CLI output parsing

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            match it.peek() {
                Some('[') => {
                    it.next();
                    // CSI: parameters, then one final byte in @..~
                    for n in it.by_ref() {
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    // OSC: up to BEL or ESC \
                    it.next();
                    while let Some(n) = it.next() {
                        if n == '\u{7}' {
                            break;
                        }
                        if n == '\u{1b}' && it.peek() == Some(&'\\') {
                            it.next();
                            break;
                        }
                    }
                }
                _ => {
                    it.next();
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Connector {
    pub name: String,
    pub target: String,
    pub kind: String,
    pub no_prompts: bool,
}

/// Rows of `ccgw connector list [--official]`:
/// `  clickup      https://mcp.clickup.com/mcp (OAuth) no prompts`
pub fn parse_connectors(text: &str) -> Vec<Connector> {
    let text = strip_ansi(text);
    let mut out = Vec::new();
    for line in text.lines() {
        if !line.starts_with("  ") || line.starts_with("   ") {
            continue;
        }
        let t = line.trim();
        if t.is_empty() || t.starts_with("presets:") || t.starts_with("No ") {
            continue;
        }
        let Some((name, rest)) = t.split_once(char::is_whitespace) else { continue };
        let mut rest = rest.trim().to_string();
        let no_prompts = rest.ends_with("no prompts");
        if no_prompts {
            rest.truncate(rest.len() - "no prompts".len());
            rest = rest.trim_end().to_string();
        }
        let mut kind = "remote";
        for (suffix, k) in [("(OAuth)", "oauth"), ("(local)", "local")] {
            if rest.ends_with(suffix) {
                rest.truncate(rest.len() - suffix.len());
                rest = rest.trim_end().to_string();
                kind = k;
            }
        }
        out.push(Connector { name: name.into(), target: rest, kind: kind.into(), no_prompts });
    }
    out
}

/// `presets: clickup, linear, …` from the same listing.
pub fn parse_presets(text: &str) -> Vec<String> {
    strip_ansi(text)
        .lines()
        .find_map(|l| l.trim().strip_prefix("presets:").map(str::to_string))
        .map(|p| p.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopState {
    /// "gateway", "login" or "unknown"
    pub mode: String,
    pub profile: Option<String>,
    pub official_running: Option<bool>,
    pub official_signed_in: Option<bool>,
    pub supported: bool,
    pub raw: String,
}

pub fn parse_desktop(text: &str) -> DesktopState {
    let raw = strip_ansi(text);
    let mut s = DesktopState {
        mode: "unknown".into(),
        profile: None,
        official_running: None,
        official_signed_in: None,
        supported: !raw.contains("only available on macOS and Windows"),
        raw: raw.trim().to_string(),
    };
    for line in raw.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Claude Desktop:") {
            let rest = rest.trim();
            s.mode = if rest.starts_with("gateway") {
                "gateway".into()
            } else if rest.starts_with("login") {
                "login".into()
            } else {
                "unknown".into()
            };
            if let Some(i) = rest.find("(profile:") {
                let p = rest[i + 9..].trim();
                s.profile = Some(p.strip_suffix(')').unwrap_or(p).trim().to_string());
            }
        } else if let Some(rest) = l.strip_prefix("Official Claude Desktop:") {
            let rest = rest.to_lowercase();
            s.official_running = Some(!rest.contains("not running"));
            s.official_signed_in = Some(rest.contains("signed in") && !rest.contains("not signed in"));
        }
    }
    s
}

/// `ccgw provider test <id> --json`. A key still being typed goes in the environment,
/// where the process list does not show it.
pub fn test_provider(provider: &str, key: Option<&str>) -> Result<Value, String> {
    let args = ["provider", "test", provider, "--json"].map(String::from);
    let mut cmd = ccgw_command(&args)?;
    cmd.env_remove("CCGW_TEST_KEY");
    if let Some(k) = key.map(str::trim).filter(|k| !k.is_empty()) {
        validate_key(provider, k)?;
        cmd.env("CCGW_TEST_KEY", k);
    }
    let o = cmd.output().map_err(|e| e.to_string())?;
    json_line(&String::from_utf8_lossy(&o.stdout), |v| v.get("ok").is_some_and(Value::is_boolean))
        .ok_or_else(|| "Bản ccgw đang cài chưa hỗ trợ kiểm tra kết nối, hãy cập nhật ccgw".into())
}

fn json_line(text: &str, is: impl Fn(&Value) -> bool) -> Option<Value> {
    text.lines().find_map(|l| serde_json::from_str::<Value>(l.trim()).ok().filter(|v| is(v)))
}

/// `ccgw provider models <id> --json`: { slots, models, error? }. The JSON is one line.
pub fn parse_models(text: &str) -> Result<Value, String> {
    json_line(text, |v| v.get("slots").is_some_and(Value::is_array))
        .ok_or_else(|| "Bản ccgw đang cài chưa hỗ trợ map model, hãy cập nhật ccgw".into())
}

/// `ccgw permissions`: whether every connector skips the prompts.
pub fn parse_bypass_all(text: &str) -> bool {
    strip_ansi(text)
        .lines()
        .next()
        .is_some_and(|l| l.contains("bypassed"))
}

// ------------------------------------------------------------------ running ccgw

// ------------------------------------------------------------------ playground
//
// Talks to the running gateway exactly as Desktop does (/v1/models and a streamed
// /v1/messages). HTTP/1.0 on purpose: the reply is then never chunked.

fn gateway_request(method: &str, path: &str, body: &str) -> Result<TcpStream, String> {
    let cfg = read_config();
    let host = connect_host(str_of(&cfg, "host").unwrap_or("127.0.0.1")).to_string();
    let port = cfg.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).unwrap_or(8787);
    let off = |_| "ccgw đang tắt hoặc không trả lời".to_string();
    let addr = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(off)?
        .next()
        .ok_or("Địa chỉ ccgw không hợp lệ")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(off)?;
    s.set_read_timeout(Some(Duration::from_secs(180))).map_err(off)?;
    s.set_write_timeout(Some(Duration::from_secs(10))).map_err(off)?;
    let req = format!(
        "{method} {path} HTTP/1.0\r\nHost: {host}:{port}\r\nAuthorization: Bearer {}\r\nanthropic-version: 2023-06-01\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        str_of(&cfg, "apiKey").unwrap_or(""),
        body.len()
    );
    s.write_all(req.as_bytes()).map_err(off)?;
    Ok(s)
}

/// Reads the status line and headers, leaving the reader at the body.
fn read_head(r: &mut impl BufRead) -> Result<u16, String> {
    let mut line = String::new();
    r.read_line(&mut line).map_err(|e| format!("Không đọc được phản hồi: {e}"))?;
    let status = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or("ccgw trả về phản hồi lạ")?;
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) if line.trim().is_empty() => break,
            Ok(_) => {}
            Err(e) => return Err(format!("Không đọc được phản hồi: {e}")),
        }
    }
    Ok(status)
}

fn error_message(v: &Value) -> Option<String> {
    v.get("error")?.get("message")?.as_str().map(Into::into)
}

fn read_error(status: u16, r: &mut impl Read) -> String {
    let mut body = String::new();
    let _ = r.take(64 * 1024).read_to_string(&mut body);
    let msg = serde_json::from_str::<Value>(&body).ok().as_ref().and_then(error_message);
    format!("HTTP {status}: {}", msg.unwrap_or_else(|| body.trim().chars().take(300).collect()))
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
}

pub fn models() -> Result<Vec<Model>, String> {
    let mut r = BufReader::new(gateway_request("GET", "/v1/models", "")?);
    let status = read_head(&mut r)?;
    if status != 200 {
        return Err(read_error(status, &mut r));
    }
    let v: Value = serde_json::from_reader(r.take(1024 * 1024)).map_err(|e| format!("Danh sách model không đọc được: {e}"))?;
    let list = v.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(list
        .iter()
        .filter_map(|m| {
            let id = m.get("id")?.as_str()?.to_string();
            let name = m.get("display_name").and_then(Value::as_str).unwrap_or(&id).to_string();
            Some(Model { id, name })
        })
        .collect())
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatDone {
    pub text: String,
    pub stop_reason: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Time to the first visible text, and to the end of the reply.
    pub first_ms: Option<u64>,
    pub total_ms: u64,
}

/// Sends one turn and calls `on_text` for each piece of the reply. `opened` gets a
/// handle on the socket; shutting it down cancels the request.
pub fn chat(model: &str, messages: &Value, opened: impl FnOnce(TcpStream), mut on_text: impl FnMut(&str)) -> Result<ChatDone, String> {
    let t0 = std::time::Instant::now();
    let body = serde_json::json!({ "model": model, "max_tokens": 4096, "stream": true, "messages": messages }).to_string();
    let s = gateway_request("POST", "/v1/messages", &body)?;
    opened(s.try_clone().map_err(|e| e.to_string())?);
    let mut r = BufReader::new(s);
    let status = read_head(&mut r)?;
    if status != 200 {
        return Err(read_error(status, &mut r));
    }
    let mut done = ChatDone::default();
    let ms = || t0.elapsed().as_millis() as u64;
    for line in r.lines() {
        let line = line.map_err(|e| format!("Mất kết nối với ccgw: {e}"))?;
        let Some(v) = line.strip_prefix("data:").and_then(|d| serde_json::from_str::<Value>(d.trim()).ok()) else { continue };
        let usage = v.get("usage").or_else(|| v.get("message").and_then(|m| m.get("usage")));
        let count = |k: &str| usage.and_then(|u| u.get(k)).and_then(Value::as_u64);
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "content_block_delta" => {
                if let Some(t) = v.get("delta").and_then(|d| d.get("text")).and_then(Value::as_str) {
                    done.first_ms.get_or_insert_with(ms);
                    done.text.push_str(t);
                    on_text(t);
                }
            }
            "message_start" | "message_delta" => {
                let cached = count("cache_read_input_tokens").unwrap_or(0) + count("cache_creation_input_tokens").unwrap_or(0);
                done.input_tokens = done.input_tokens.max(count("input_tokens").unwrap_or(0) + cached);
                done.output_tokens = done.output_tokens.max(count("output_tokens").unwrap_or(0));
                if let Some(r) = v.get("delta").and_then(|d| d.get("stop_reason")).and_then(Value::as_str) {
                    done.stop_reason = Some(r.into());
                }
            }
            "message_stop" => {
                done.total_ms = ms();
                return Ok(done);
            }
            "error" => return Err(error_message(&v).unwrap_or_else(|| "Nguồn AI báo lỗi".into())),
            _ => {}
        }
    }
    Err("Kết nối bị đóng trước khi trả lời xong".into())
}

// ------------------------------------------------------------------ topology
//
// What the connection diagram needs, read without spawning Node so it can be
// polled: Desktop's mode from its 3p config file, and which Desktop instances
// are open from the process list (the same rules ccgw's platform.mjs uses).

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Topology {
    /// "gateway" (deploymentMode 3p: Desktop talks to ccgw) or "login" (claude.ai).
    pub desktop_mode: String,
    /// The gateway Desktop (the normal Claude.app instance). None = cannot tell.
    pub main_running: Option<bool>,
    /// The second, claude.ai-signed-in instance ccgw opens with `desktop official`.
    pub official_running: Option<bool>,
    /// ccgw's profile in Desktop: "applied", "outdated" (other address or key) or "missing".
    pub desktop_profile: &'static str,
    pub supported: bool,
}

fn desktop_3p_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("CCGW_DESKTOP_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d));
    }
    if cfg!(target_os = "macos") {
        return Some(user_home().join("Library/Application Support/Claude-3p"));
    }
    if cfg!(windows) {
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| user_home().join("AppData/Local"));
        return Some(base.join("Claude-3p"));
    }
    None
}

fn official_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("CCGW_DESKTOP_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(d).join("official/Claude-Official");
    }
    user_home().join("Library/Application Support/Claude-Official")
}

/// ccgw's getMode(): "3p" means gateway; anything else (or no file) is claude.ai.
pub fn desktop_mode() -> String {
    let Some(dir) = desktop_3p_dir() else { return "unknown".into() };
    let mode = std::fs::read_to_string(dir.join("claude_desktop_config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("deploymentMode").and_then(Value::as_str).map(str::to_owned));
    if mode.as_deref() == Some("3p") { "gateway".into() } else { "login".into() }
}

/// Splits `ps -o pid=,command=` lines of Claude processes into (gateway, official).
pub fn classify_desktop_procs(ps: &str, official_dir: &str) -> (bool, bool) {
    let flag = format!("--user-data-dir={official_dir}");
    let (mut main, mut official) = (false, false);
    for line in ps.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.contains(&flag) { official = true } else { main = true }
    }
    (main, official)
}

#[cfg(target_os = "macos")]
fn desktop_procs() -> Option<(bool, bool)> {
    if std::env::var_os("CCGW_DESKTOP_DIR").is_some() {
        return Some((false, false)); // tests: never look at the real Desktop
    }
    let out = Command::new("/usr/bin/pgrep").args(["-x", "Claude"]).output().ok()?;
    let pids: Vec<String> = String::from_utf8_lossy(&out.stdout).split_whitespace().map(str::to_owned).collect();
    if pids.is_empty() {
        return Some((false, false));
    }
    let ps = Command::new("/bin/ps").args(["-o", "pid=,command=", "-p", &pids.join(",")]).output().ok()?;
    Some(classify_desktop_procs(&String::from_utf8_lossy(&ps.stdout), &official_dir().display().to_string()))
}

/// Claude Desktop's processes, by the rules of platform.mjs: its data dir is on the
/// command line of its children, and any dir but Claude-3p is the official instance.
#[cfg(windows)]
fn desktop_procs() -> Option<(bool, bool)> {
    if std::env::var_os("CCGW_DESKTOP_DIR").is_some() {
        return Some((false, false)); // tests: never look at the real Desktop
    }
    let cmds: Vec<String> = win::claude_desktop_commands();
    Some(classify_windows_cmds(&cmds))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn desktop_procs() -> Option<(bool, bool)> {
    None
}

/// (gateway, official) from the command lines of every Claude Desktop process.
#[cfg(any(windows, test))]
pub fn classify_windows_cmds(cmds: &[String]) -> (bool, bool) {
    let (mut main, mut official) = (false, false);
    for cmd in cmds.iter().filter(|c| c.contains("--type=") && !c.contains("crashpad")) {
        let Some((_, rest)) = cmd.split_once("--user-data-dir=") else { continue };
        let dir = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next(),
            None => rest.split_whitespace().next(),
        };
        // The whole argument can be quoted too: "--user-data-dir=C:\\Users\\A B\\…"
        let dir = if cmd.contains("\"--user-data-dir=") { rest.split('"').next() } else { dir };
        let name = dir.unwrap_or("").trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or("");
        if name.eq_ignore_ascii_case("Claude-3p") { main = true } else if !name.is_empty() { official = true }
    }
    (main, official)
}

#[cfg(windows)]
mod win {
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, UNICODE_STRING};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};

    /// Command lines of the claude.exe processes that belong to Desktop; the Claude Code
    /// CLI has the same file name. PowerShell can list them too, but takes seconds.
    pub fn claude_desktop_commands() -> Vec<String> {
        let mut pids = Vec::new();
        // SAFETY: a snapshot handle we own, and an entry with its size set as required.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return Vec::new();
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snap, &mut e);
            while more != 0 {
                let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                if String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case("claude.exe") {
                    pids.push(e.th32ProcessID);
                }
                more = Process32NextW(snap, &mut e);
            }
            CloseHandle(snap);
        }
        pids.into_iter().filter_map(desktop_command).collect()
    }

    fn desktop_command(pid: u32) -> Option<String> {
        // SAFETY: the handle is closed on every path; buffers are as long as we say, and
        // the UNICODE_STRING points into `buf`, which outlives its use.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut path = [0u16; 1024];
            let mut n = path.len() as u32;
            let named = QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut n) != 0;
            let path = String::from_utf16_lossy(&path[..if named { n as usize } else { 0 }]);
            let mut out = None;
            if path.contains("\\AnthropicClaude\\") || path.contains("\\WindowsApps\\") {
                let mut buf = vec![0u64; 8192]; // u64 keeps the struct aligned
                let mut used = 0u32;
                let bytes = (buf.len() * 8) as u32;
                if NtQueryInformationProcess(h, ProcessCommandLineInformation, buf.as_mut_ptr().cast(), bytes, &mut used) >= 0 {
                    let s = &*buf.as_ptr().cast::<UNICODE_STRING>();
                    out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(s.Buffer, s.Length as usize / 2)));
                }
            }
            CloseHandle(h);
            out
        }
    }
}

/// The check behind `ccgw desktop open`: is our profile the one Desktop uses, and
/// does it hold the current address and key?
pub fn desktop_profile() -> &'static str {
    let read = |p: PathBuf| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let Some(lib) = desktop_3p_dir().map(|d| d.join("configLibrary")) else { return "missing" };
    let applied = read(lib.join("_meta.json")).and_then(|m| {
        let id = m.get("appliedId")?.as_str()?.to_string();
        let ours = m.get("entries")?.as_array()?.iter().any(|e| {
            e.get("id").and_then(Value::as_str) == Some(&id) && e.get("name").and_then(Value::as_str) == Some("Claude Code (ccgw)")
        });
        (ours && !id.contains(['/', '\\'])).then_some(id)
    });
    let Some(id) = applied else { return "missing" };
    let profile = read(lib.join(format!("{id}.json"))).unwrap_or_default();
    let field = |k: &str| profile.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let cfg = read_config();
    // Exactly what the CLI writes: the configured host, not the one we connect to.
    let port = cfg.get("port").and_then(Value::as_u64).unwrap_or(8787);
    let url = format!("http://{}:{port}", str_of(&cfg, "host").unwrap_or("127.0.0.1"));
    let key = str_of(&cfg, "apiKey").unwrap_or("");
    let stored = field("inferenceGatewayApiKey");
    // Desktop encrypts the key once it has read it; ccgw then goes by the end of the
    // key it last wrote (profileHasKey in bin/ccgw.mjs).
    let same_key = stored == key
        || (!stored.is_empty() && !stored.starts_with("sk-") && {
            let noted = read(home_dir().join("desktop-applied.json")).and_then(|n| Some(n.get("keyMark")?.as_str()?.to_string()));
            noted.is_none_or(|n| !n.is_empty() && key.ends_with(&n))
        });
    if field("inferenceGatewayBaseUrl") == url && same_key { "applied" } else { "outdated" }
}

pub fn topology() -> Topology {
    let procs = desktop_procs();
    Topology {
        desktop_mode: desktop_mode(),
        desktop_profile: desktop_profile(),
        main_running: procs.map(|p| p.0),
        official_running: procs.map(|p| p.1),
        supported: desktop_3p_dir().is_some(),
    }
}

/// A GUI app starts with launchd's bare PATH, where neither `ccgw` nor `node` is.
/// Ask the login shell once and keep its PATH.
pub fn login_path() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        let mut parts: Vec<String> = Vec::new();
        #[cfg(unix)]
        {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
            if let Ok(o) = Command::new(shell)
                .args(["-lc", "printf '__CCGW_PATH__%s' \"$PATH\""])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
            {
                let s = String::from_utf8_lossy(&o.stdout);
                if let Some(p) = s.rsplit("__CCGW_PATH__").next().filter(|_| s.contains("__CCGW_PATH__")) {
                    parts.extend(p.trim().split(':').map(str::to_string));
                }
            }
            let home = user_home();
            for extra in [
                "/opt/homebrew/bin".to_string(),
                "/usr/local/bin".to_string(),
                home.join(".local/bin").display().to_string(),
                home.join(".volta/bin").display().to_string(),
            ] {
                parts.push(extra);
            }
        }
        if let Ok(p) = std::env::var("PATH") {
            parts.extend(std::env::split_paths(&p).map(|x| x.display().to_string()));
        }
        // npm's global commands; Windows does not always have them on PATH.
        #[cfg(windows)]
        if let Some(d) = std::env::var_os("APPDATA") {
            parts.push(PathBuf::from(d).join("npm").display().to_string());
        }
        let mut seen = std::collections::HashSet::new();
        parts.retain(|p| !p.is_empty() && seen.insert(p.clone()));
        let sep = if cfg!(windows) { ";" } else { ":" };
        parts.join(sep)
    })
}

/// `CCGW_BIN` wins (tests point it at a fake), otherwise `ccgw` on the login PATH.
pub fn ccgw_bin() -> Option<PathBuf> {
    if let Some(b) = std::env::var_os("CCGW_BIN").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(b));
    }
    let names: &[&str] = if cfg!(windows) { &["ccgw.cmd", "ccgw.exe", "ccgw"] } else { &["ccgw"] };
    for dir in std::env::split_paths(login_path()) {
        for n in names {
            let p = dir.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

type Runs = (PathBuf, Vec<String>);

/// How to run a program that may be a script of node's: it and what goes before its arguments.
fn runs(p: PathBuf) -> Option<Runs> {
    if p.extension().is_none_or(|e| e != "js" && e != "mjs") {
        return Some((p, vec![]));
    }
    let node = on_path(if cfg!(windows) { "node.exe" } else { "node" })?;
    Some((node, vec![p.display().to_string()]))
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(login_path()).map(|d| d.join(name)).find(|p| p.is_file())
}

/// `chosen`, or `name` on the PATH. On Windows only a real .exe can be started directly;
/// npm's .cmd is resolved to one of `files` in its package.
fn find_cli(chosen: Option<&str>, name: &str, package: &str, files: &[&str]) -> Option<Runs> {
    if let Some(p) = chosen {
        return runs(p.into());
    }
    if !cfg!(windows) {
        return on_path(name).and_then(runs);
    }
    let own = user_home().join(".local/bin").join(format!("{name}.exe"));
    let packaged = || {
        std::env::split_paths(login_path())
            .filter(|d| d.join(format!("{name}.cmd")).is_file())
            .flat_map(|d| files.iter().map(move |f| d.join("node_modules").join(package).join(f)))
            .find(|p| p.is_file())
    };
    on_path(&format!("{name}.exe")).or(Some(own).filter(|p| p.is_file())).or_else(packaged).and_then(runs)
}

/// The user's own Claude Code, which its updater keeps current. `chosen` is config.json's claudePath.
pub fn find_claude(chosen: Option<&str>) -> Option<Runs> {
    find_cli(chosen, "claude", "@anthropic-ai/claude-code", &["bin/claude.exe", "claude.exe", "cli.js"])
}

pub fn find_codex(chosen: Option<&str>) -> Option<Runs> {
    find_cli(chosen, "codex", "@openai/codex", &["bin/codex.js"])
}

/// A command that does not flash a console window on Windows.
pub fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

pub fn ccgw_command(args: &[String]) -> Result<Command, String> {
    let bin = ccgw_bin().ok_or("Không tìm thấy lệnh ccgw. Cài ccgw trước (xem README của ccgw).")?;
    let mut c = quiet(bin);
    c.args(args)
        .env("PATH", login_path())
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .env("CCGW_NO_UPDATE_CHECK", "1")
        .stdin(Stdio::null());
    Ok(c)
}

/// Runs a quick, read-only ccgw command and returns (exit code, plain output).
pub fn ccgw_capture(args: &[&str]) -> Result<(i32, String), String> {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let o = ccgw_command(&args)?.output().map_err(|e| e.to_string())?;
    let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&o.stderr));
    Ok((o.status.code().unwrap_or(-1), strip_ansi(&text)))
}

/// The CLI subcommands the window may run. Anything else is refused.
pub fn allowed(args: &[String]) -> bool {
    const TOP: &[&str] = &[
        "start", "stop", "restart", "rotate-key", "desktop", "connector", "permissions", "provider", "update",
        "sync", "handoff", "credential", "version",
    ];
    args.first().is_some_and(|a| TOP.contains(&a.as_str()))
        && args.iter().all(|a| !a.contains('\0') && a.len() < 2048)
}

// ------------------------------------------------------------------ clipboard

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("pbcopy");
    #[cfg(windows)]
    let mut cmd = quiet("clip");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = Command::new("xclip");
    #[cfg(all(unix, not(target_os = "macos")))]
    cmd.args(["-selection", "clipboard"]);
    let mut child = cmd.stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    child.stdin.take().unwrap().write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    child.wait().map_err(|e| e.to_string())?;
    Ok(())
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV: Mutex<()> = Mutex::new(());

    fn temp_home(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ccgw-panel-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn strips_ansi_and_cr() {
        assert_eq!(strip_ansi("\u{1b}[32m● running\u{1b}[0m\r\n"), "● running\n");
        assert_eq!(strip_ansi("a\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{1b}\\b"), "alinkb");
        assert_eq!(strip_ansi("plain ✓"), "plain ✓");
    }

    #[test]
    fn parses_health() {
        let raw = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true,\"name\":\"ccgw\",\"version\":\"0.3.29\",\"provider\":\"anthropic\",\"sessions\":2,\"warm\":1}";
        let h = parse_health_response(raw).unwrap();
        assert_eq!(h, Health { version: "0.3.29".into(), provider: "anthropic".into(), sessions: 2, warm: 1, counts: false, auto: Value::Null });
        let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1a\r\n{\"name\":\"ccgw\",\"warm\":3}\r\n0\r\n\r\n";
        assert_eq!(parse_health_response(chunked).unwrap().warm, 3);
        assert!(parse_health_response("HTTP/1.1 200 OK\r\n\r\n{\"name\":\"ccgw\",\"counts\":true}").unwrap().counts);
        let auto = parse_health_response("HTTP/1.1 200 OK\r\n\r\n{\"name\":\"ccgw\",\"auto\":{\"on\":true,\"serving\":\"codex\"}}").unwrap().auto;
        assert_eq!(auto["serving"], "codex");
        assert!(parse_health_response("HTTP/1.1 404 Not Found\r\n\r\n{}").is_none());
        assert!(parse_health_response("HTTP/1.1 200 OK\r\n\r\n{\"name\":\"other\"}").is_none());
        assert!(parse_health_response("garbage").is_none());
    }

    #[test]
    fn health_against_a_real_socket() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut b = [0u8; 512];
            let _ = s.read(&mut b);
            let body = r#"{"ok":true,"name":"ccgw","version":"9.9.9","provider":"openai","sessions":0,"warm":2}"#;
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}", body.len(), body);
        });
        let h = health("0.0.0.0", port, Duration::from_millis(500)).unwrap();
        assert_eq!(h.version, "9.9.9");
        assert_eq!(h.provider, "openai");
        t.join().unwrap();
        // Nothing listening any more
        assert!(health("127.0.0.1", port, Duration::from_millis(200)).is_none());
    }

    #[test]
    fn tells_windows_desktops_apart() {
        let c = |v: &[&str]| classify_windows_cmds(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let gw = r#""C:\Program Files\WindowsApps\Claude_1\app\claude.exe" --type=renderer --user-data-dir="C:\Users\A B\AppData\Local\Claude-3p" --x"#;
        let gw2 = r#"claude.exe --type=gpu-process "--user-data-dir=C:\Users\A B\AppData\Local\Claude-3p" --x"#;
        let of = r#"claude.exe --type=renderer --user-data-dir="C:\Users\A B\AppData\Roaming\Claude" --x"#;
        let main = r#""C:\Program Files\WindowsApps\Claude_1\app\claude.exe""#;
        assert_eq!(c(&[]), (false, false));
        assert_eq!(c(&[main]), (false, false));
        assert_eq!(c(&[main, gw]), (true, false));
        assert_eq!(c(&[gw2]), (true, false));
        assert_eq!(c(&[main, of, gw]), (true, true));
        assert_eq!(c(&[r"claude.exe --type=crashpad-handler --user-data-dir=C:\x\Claude"]), (false, false));
        assert_eq!(c(&[r"claude.exe --type=utility --user-data-dir=C:\x\Claude-Data\claude_pzs"]), (false, true));
    }

    #[test]
    fn usage_is_read_in_whole_lines() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let home = temp_home("usage");
        std::env::set_var("CCGW_HOME", &home);
        assert_eq!(usage_since(0), (0, String::new(), false));
        let f = usage_file();
        std::fs::write(&f, "{\"a\":1}\n{\"a\":2}\n{\"a\"").unwrap();
        assert_eq!(usage_since(0), (16, "{\"a\":1}\n{\"a\":2}\n".into(), false));
        assert_eq!(usage_since(16), (16, String::new(), false));
        std::fs::write(&f, "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n").unwrap();
        assert_eq!(usage_since(16), (24, "{\"a\":3}\n".into(), false));
        std::fs::write(&f, "{\"b\":1}\n").unwrap(); // replaced by a shorter file
        assert_eq!(usage_since(24), (8, "{\"b\":1}\n".into(), true));
        std::env::remove_var("CCGW_HOME");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn parses_connector_list() {
        let text = "  clickup      https://mcp.clickup.com/mcp (OAuth) no prompts\n  atlassian    https://mcp.atlassian.com/v1/mcp (OAuth)\n  gmail        /opt/homebrew/bin/node /x/ccgw.mjs gmail mcp (local) no prompts\n  custom       https://x.dev/mcp \n\n  presets: clickup, linear, notion, figma-local\n";
        let c = parse_connectors(text);
        assert_eq!(c.len(), 4);
        assert_eq!(c[0], Connector { name: "clickup".into(), target: "https://mcp.clickup.com/mcp".into(), kind: "oauth".into(), no_prompts: true });
        assert!(!c[1].no_prompts);
        assert_eq!(c[2].kind, "local");
        assert_eq!(c[2].target, "/opt/homebrew/bin/node /x/ccgw.mjs gmail mcp");
        assert_eq!(c[3].kind, "remote");
        assert_eq!(parse_presets(text), vec!["clickup", "linear", "notion", "figma-local"]);
        let empty = "Official Claude Desktop (/x/claude_desktop_config.json):\n  No local connectors. Add one with: ccgw connector add refigma --official\n\n  presets: a, b\n";
        assert!(parse_connectors(empty).is_empty());
    }

    #[test]
    fn parses_desktop_status() {
        let s = parse_desktop("Claude Desktop: gateway mode  (profile: Claude Code (ccgw))\nOfficial Claude Desktop: ○ not running  (signed in)\n");
        assert_eq!(s.mode, "gateway");
        assert_eq!(s.profile.as_deref(), Some("Claude Code (ccgw)"));
        assert_eq!(s.official_running, Some(false));
        assert_eq!(s.official_signed_in, Some(true));
        let s = parse_desktop("Claude Desktop: login mode (claude.ai account)\n");
        assert_eq!(s.mode, "login");
        assert_eq!(s.official_running, None);
        let s = parse_desktop("Official Claude Desktop: ● running  (not signed in)");
        assert_eq!(s.official_signed_in, Some(false));
        assert_eq!(s.official_running, Some(true));
        assert!(!parse_desktop("✗ Claude Desktop is only available on macOS and Windows.").supported);
    }

    #[test]
    fn parses_permissions() {
        assert!(parse_bypass_all("Permission prompts: bypassed for every connector (…)\n  a  no prompts"));
        assert!(!parse_bypass_all("Permission prompts: on (ccgw permissions bypass to skip them)"));
    }

    #[test]
    fn validates_keys() {
        assert!(validate_key("openai", "sk-proj-abcdefghijkl").is_ok());
        assert!(validate_key("openai", "pk-abcdefghijkl").is_err());
        assert!(validate_key("openai", "sk-abc def ghijkl").is_err());
        assert!(validate_key("anthropic", "sk-ant-api03-abcdefgh").is_ok());
        assert!(validate_key("anthropic", "sk-proj-abcdefghijkl").is_err());
        assert!(validate_key("claude", "sk-x").is_err());
    }

    #[test]
    fn allow_list() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(allowed(&v(&["start"])));
        assert!(allowed(&v(&["connector", "remove", "x"])));
        assert!(!allowed(&v(&["logs", "-f"])));
        assert!(!allowed(&v(&["menu"])));
        assert!(!allowed(&v(&[])));
        assert!(!allowed(&v(&["start", "a\0b"])));
    }

    #[test]
    fn config_snapshot_key_save_and_log() {
        let _g = ENV.lock().unwrap();
        let home = temp_home("cfg");
        std::env::set_var("CCGW_HOME", &home);

        // Defaults when there is no file
        let s = snapshot();
        assert_eq!(s.port, 8787);
        assert_eq!(s.provider, "claude");

        // An unused port so the snapshot reads "stopped"
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        std::fs::write(
            home.join("config.json"),
            format!(r#"{{"host":"0.0.0.0","port":{port},"inferenceProvider":"openai","apiKey":"sk-ccgw-abc","zeta":1,"alpha":2}}"#),
        )
        .unwrap();
        let s = snapshot();
        assert!(!s.running);
        assert_eq!(s.base_url, format!("http://127.0.0.1:{port}"));
        assert_eq!(s.provider_label, "OpenAI API");
        assert!(!s.openai_key);

        save_api_key("openai", "  sk-test-1234567890  ").unwrap();
        assert_eq!(read_api_key("openai").as_deref(), Some("sk-test-1234567890"));
        assert_eq!(read_api_key("anthropic"), None);
        assert_eq!(std::fs::read_to_string(home.join("openai.key")).unwrap(), "sk-test-1234567890\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.join("openai.key")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let text = std::fs::read_to_string(home.join("config.json")).unwrap();
        // Fields keep their order and values; the source is added
        assert!(text.find("\"zeta\"").unwrap() < text.find("\"alpha\"").unwrap());
        assert!(text.contains("\"openAIKeySource\": \"saved\""));
        assert!(snapshot().openai_key);
        assert!(save_api_key("openai", "nope").is_err());
        // No temp files left behind
        assert!(std::fs::read_dir(&home).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));

        // Log tail and follow, including rotation
        let lines: String = (0..500).map(|i| format!("\u{1b}[2mline {i}\u{1b}[0m\n")).collect();
        std::fs::write(home.join("gateway.log"), &lines).unwrap();
        let (off, tail) = log_tail(100);
        assert!(tail.ends_with("line 499\n"));
        assert!(tail.starts_with("line "), "tail starts on a line boundary: {tail:?}");
        assert!(!tail.contains('\u{1b}'));
        let mut f = std::fs::OpenOptions::new().append(true).open(home.join("gateway.log")).unwrap();
        writeln!(f, "new line").unwrap();
        let (off2, more, reset) = log_since(off);
        assert_eq!(more, "new line\n");
        assert!(!reset && off2 > off);
        assert_eq!(log_since(off2).1, "");
        std::fs::write(home.join("gateway.log"), "rotated\n").unwrap();
        let (_, t, reset) = log_since(off2);
        assert!(reset);
        assert_eq!(t, "rotated\n");

        std::env::remove_var("CCGW_HOME");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn runs_a_fake_ccgw() {
        let _g = ENV.lock().unwrap();
        let home = temp_home("bin");
        let bin = home.join("ccgw");
        std::fs::write(&bin, "#!/bin/sh\nprintf '\\033[32mok\\033[0m %s\\n' \"$*\"\necho \"color=$NO_COLOR\" >&2\nexit 3\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("CCGW_BIN", &bin);
        let (code, out) = ccgw_capture(&["desktop", "status"]).unwrap();
        assert_eq!(code, 3);
        assert_eq!(out, "ok desktop status\ncolor=1\n");
        std::env::remove_var("CCGW_BIN");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn reads_keys_from_env_files() {
        let t = "A=1\n# OPENAI_API_KEY=no\nMY_OPENAI_API_KEY=no\n  export OPENAI_API_KEY = \"sk-a b\" # c\nANTHROPIC_API_KEY=sk-ant-x#note\nQ='sk-q'\nE=\n";
        assert_eq!(env_value(t, "OPENAI_API_KEY").as_deref(), Some("sk-a b"));
        assert_eq!(env_value(t, "ANTHROPIC_API_KEY").as_deref(), Some("sk-ant-x"));
        assert_eq!(env_value(t, "Q").as_deref(), Some("sk-q"));
        assert_eq!(env_value(t, "E").as_deref(), Some(""));
        assert_eq!(env_value(t, "NOPE"), None);
    }

    #[test]
    fn parses_models() {
        let v = parse_models("(node:1) Warning: x\n{\"slots\":[{\"id\":\"a\"}],\"models\":[\"m\"]}\n").unwrap();
        assert_eq!(v["models"][0], "m");
        assert!(parse_models("✗ Usage: ccgw provider status").is_err());
    }

    #[test]
    fn classifies_desktop_processes() {
        let dir = "/Users/x/Library/Application Support/Claude-Official";
        let ps = format!("  101 /Applications/Claude.app/Contents/MacOS/Claude\n  202 /Applications/Claude.app/Contents/MacOS/Claude --user-data-dir={dir}\n");
        assert_eq!(classify_desktop_procs(&ps, dir), (true, true));
        assert_eq!(classify_desktop_procs("  101 /Applications/Claude.app/Contents/MacOS/Claude\n", dir), (true, false));
        assert_eq!(classify_desktop_procs("", dir), (false, false));
    }

    #[test]
    fn reads_desktop_mode() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("ccgw-panel-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("CCGW_DESKTOP_DIR", &dir);
        assert_eq!(desktop_mode(), "login"); // no file = claude.ai, like ccgw
        std::fs::write(dir.join("claude_desktop_config.json"), r#"{"mcpServers":{},"deploymentMode":"3p"}"#).unwrap();
        assert_eq!(desktop_mode(), "gateway");
        std::fs::write(dir.join("claude_desktop_config.json"), r#"{"deploymentMode":"1p"}"#).unwrap();
        // the profile ccgw writes: ours and current, ours but stale, someone else's
        let (home, lib) = (dir.join("home"), dir.join("configLibrary"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        std::env::set_var("CCGW_HOME", &home);
        std::fs::write(home.join("config.json"), r#"{"port":8123,"apiKey":"sk-k1"}"#).unwrap();
        assert_eq!(desktop_profile(), "missing");
        std::fs::write(lib.join("_meta.json"), r#"{"appliedId":"p","entries":[{"id":"p","name":"Claude Code (ccgw)"},{"id":"q","name":"Other"}]}"#).unwrap();
        std::fs::write(lib.join("p.json"), r#"{"inferenceGatewayBaseUrl":"http://127.0.0.1:8123","inferenceGatewayApiKey":"sk-k1"}"#).unwrap();
        assert_eq!(desktop_profile(), "applied");
        std::fs::write(home.join("config.json"), r#"{"port":8123,"apiKey":"sk-k2"}"#).unwrap();
        assert_eq!(desktop_profile(), "outdated");
        // encrypted by Desktop: trusted without a note, then judged by the note
        std::fs::write(lib.join("p.json"), r#"{"inferenceGatewayBaseUrl":"http://127.0.0.1:8123","inferenceGatewayApiKey":"AAAA:djEwc2VhbGVk"}"#).unwrap();
        assert_eq!(desktop_profile(), "applied");
        std::fs::write(home.join("desktop-applied.json"), r#"{"keyMark":"k1"}"#).unwrap();
        assert_eq!(desktop_profile(), "outdated");
        std::fs::write(home.join("desktop-applied.json"), r#"{"keyMark":"k2"}"#).unwrap();
        assert_eq!(desktop_profile(), "applied");
        std::fs::write(lib.join("_meta.json"), r#"{"appliedId":"q","entries":[{"id":"p","name":"Claude Code (ccgw)"},{"id":"q","name":"Other"}]}"#).unwrap();
        assert_eq!(desktop_profile(), "missing");
        std::env::remove_var("CCGW_HOME");
        let t = topology();
        assert_eq!((t.desktop_mode.as_str(), t.main_running.is_some_and(|r| r)), ("login", false));
        std::env::remove_var("CCGW_DESKTOP_DIR");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A one-request gateway on a free port; returns what the client sent.
    fn fake_gateway(reply: &'static str) -> (PathBuf, std::thread::JoinHandle<String>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let home = std::env::temp_dir().join(format!("ccgw-panel-chat-{}-{port}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("config.json"), format!(r#"{{"port":{port},"apiKey":"sk-test"}}"#)).unwrap();
        std::env::set_var("CCGW_HOME", &home);
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut seen, mut len) = (String::new(), 0);
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if let Some(n) = line.strip_prefix("Content-Length: ") {
                    len = n.trim().parse().unwrap();
                }
                seen.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            s.write_all(reply.as_bytes()).unwrap();
            seen + &String::from_utf8(body).unwrap()
        });
        (home, h)
    }

    #[test]
    fn playground_streams_and_reports_errors() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let msgs = serde_json::json!([{ "role": "user", "content": "chào" }]);
        let finish = |home: PathBuf| {
            std::env::remove_var("CCGW_HOME");
            let _ = std::fs::remove_dir_all(home);
        };

        let (home, h) = fake_gateway("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\nevent: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7,\"cache_read_input_tokens\":3,\"output_tokens\":1}}}\n\n: ping\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hm\"}}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Xin \"}}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"chào\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\ndata: {\"type\":\"message_stop\"}\n\n");
        let (mut parts, mut opened) = (vec![], false);
        let d = chat("m1", &msgs, |_| opened = true, |t| parts.push(t.to_string())).unwrap();
        let seen = h.join().unwrap();
        assert!(opened && seen.contains("Authorization: Bearer sk-test") && seen.contains("\"model\":\"m1\"") && seen.contains("chào"));
        assert_eq!((parts, d.text.as_str()), (vec!["Xin ".to_string(), "chào".into()], "Xin chào"));
        assert_eq!((d.input_tokens, d.output_tokens, d.stop_reason.as_deref()), (10, 5, Some("end_turn")));
        assert!(d.first_ms.is_some());
        finish(home);

        for (reply, want) in [
            ("HTTP/1.1 401 Unauthorized\r\n\r\n{\"error\":{\"message\":\"invalid key\"}}", "HTTP 401: invalid key"),
            ("HTTP/1.1 200 OK\r\n\r\ndata: {\"type\":\"error\",\"error\":{\"message\":\"overloaded\"}}\n\n", "overloaded"),
            ("HTTP/1.1 200 OK\r\n\r\ndata: {\"type\":\"message_start\"}\n\n", "Kết nối bị đóng trước khi trả lời xong"),
        ] {
            let (home, h) = fake_gateway(reply);
            assert_eq!(chat("m", &msgs, |_| (), |_| ()).unwrap_err(), want);
            h.join().unwrap();
            finish(home);
        }

        let (home, h) = fake_gateway("HTTP/1.1 200 OK\r\n\r\n{\"data\":[{\"id\":\"a\",\"display_name\":\"A\"},{\"id\":\"b\"}]}");
        assert_eq!(models().unwrap(), vec![Model { id: "a".into(), name: "A".into() }, Model { id: "b".into(), name: "b".into() }]);
        h.join().unwrap();
        finish(home);
    }
}
