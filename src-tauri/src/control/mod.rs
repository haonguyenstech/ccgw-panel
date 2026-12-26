//! Everything the panel does to the gateway and to Claude Desktop. The window runs these
//! as jobs, `ccgw-panel --ctl <command>`: output streams to it line by line, and a job
//! can be cancelled without touching the window. Reads are called directly.

pub mod connectors;
pub mod desktop;
mod gmail;
pub mod provider;
mod sync;
mod syncflow;

use crate::core;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub type Res<T = ()> = Result<T, String>;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The page's language; a job of its own gets it in CCGW_LANG.
pub static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn t(vi: impl Into<String>, en: impl Into<String>) -> String {
    if ENGLISH.load(Ordering::Relaxed) { en.into() } else { vi.into() }
}

macro_rules! say {
    ($vi:expr, $en:expr) => {{
        use std::io::Write as _;
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{}", $crate::control::t($vi, $en));
        let _ = out.flush();
    }};
}
pub(crate) use say;

// ------------------------------------------------------------------ helpers

/// Set by Ctrl+C (the window's cancel) while something waits that must tidy up after itself.
pub static STOP: AtomicBool = AtomicBool::new(false);
pub static TIDIES_UP: AtomicBool = AtomicBool::new(false);

pub fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Polls by the clock, not by count: a check can itself take seconds.
pub fn until(ms: u64, step: u64, mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        sleep(step);
    }
    cond()
}

/// Runs a command to its end, or kills it when that takes too long.
pub fn output(cmd: &mut Command, seconds: u64) -> Res<Output> {
    let child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait_with_output()));
    match rx.recv_timeout(Duration::from_secs(seconds)) {
        Ok(o) => o.map_err(|e| e.to_string()),
        Err(_) => {
            kill(pid, true);
            Err(t("lệnh chạy quá lâu", "the command took too long"))
        }
    }
}

pub fn text_of(cmd: &mut Command, seconds: u64) -> Option<String> {
    output(cmd, seconds).ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Ends a process: with a request to quit, or by force. On Windows always by force, and
/// with the processes it started.
pub fn kill(pid: u32, force: bool) {
    if cfg!(windows) {
        let _ = core::quiet("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
    } else {
        let _ = Command::new("/bin/kill").args([if force { "-KILL" } else { "-TERM" }, &pid.to_string()]).output();
    }
}

fn is_alive(pid: u32) -> bool {
    if cfg!(windows) {
        let list = text_of(core::quiet("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]), 20);
        return list.is_some_and(|l| l.contains(&format!("\"{pid}\"")));
    }
    Command::new("/bin/kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// A JSON object from a file; none for a missing one. One that cannot be read is an error,
/// so that it is never written over.
pub fn read_object(file: &Path) -> Res<Map<String, Value>> {
    match std::fs::read_to_string(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(format!("{}: {e}", file.display())),
        Ok(text) => match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
            Ok(Value::Object(m)) => Ok(m),
            _ if text.trim().is_empty() => Ok(Map::new()),
            _ => Err(format!("{}: {}", file.display(), t("không phải JSON hợp lệ", "not valid JSON"))),
        },
    }
}

/// The same for just looking: anything wrong reads as nothing there.
pub fn peek(file: &Path) -> Map<String, Value> {
    read_object(file).unwrap_or_default()
}

/// Writes through a temporary file, so that a crash never leaves half of one.
pub fn write_object(file: &Path, data: &Map<String, Value>) -> Res {
    let fail = |e: std::io::Error| format!("{}: {e}", file.display());
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let tmp = PathBuf::from(format!("{}.ccgw-{}.tmp", file.display(), std::process::id()));
    let text = serde_json::to_string_pretty(data).map_err(|e| e.to_string())? + "\n";
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    use std::io::Write;
    let written = open.open(&tmp).and_then(|mut f| f.write_all(text.as_bytes())).and_then(|()| std::fs::rename(&tmp, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map_err(fail)
}

pub fn update_config(change: impl FnOnce(&mut Map<String, Value>)) -> Res {
    core::ensure_api_key()?;
    let mut cfg = read_object(&core::config_file())?;
    change(&mut cfg);
    write_object(&core::config_file(), &cfg)
}

pub fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

pub fn has(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

/// This program, for others to start.
pub fn own_exe() -> Res<PathBuf> {
    std::env::current_exe().map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ the gateway

fn address() -> (String, u16) {
    let cfg = core::read_config();
    let host = cfg.get("host").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("127.0.0.1").to_string();
    let port = cfg.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).unwrap_or(8787);
    (host, port)
}

pub fn health(ms: u64) -> Option<core::Health> {
    let (host, port) = address();
    core::health(&host, port, Duration::from_millis(ms))
}

fn pid_file() -> PathBuf {
    core::home_dir().join("gateway.pid")
}

fn pid() -> Option<u32> {
    std::fs::read_to_string(pid_file()).ok()?.trim().parse().ok().filter(|p| is_alive(*p))
}

/// Whether that process is a gateway: a pid file can outlive its process, and the number
/// can go to another.
fn is_gateway(pid: u32) -> bool {
    let command = if cfg!(windows) {
        text_of(core::quiet("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]), 20)
    } else {
        text_of(Command::new("/bin/ps").args(["-o", "command=", "-p", &pid.to_string()]), 10)
    };
    command.is_some_and(|c| c.contains("ccgw") || c.contains("node.exe"))
}

fn last_lines(n: usize) -> String {
    let (_, log) = core::log_tail(16 * 1024);
    let lines: Vec<&str> = log.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// On Windows a new process also gets the handles we were given ourselves. The gateway
/// holding on to our output would keep whoever reads it waiting for as long as it runs.
fn keep_output_to_ourselves() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: a handle of our own, or none, which the call refuses.
            unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// `soft`: a source that is not ready is a warning. Desktop can open before anyone signs
/// in; its replies need it.
pub fn start(soft: bool) -> Res {
    core::ensure_api_key()?;
    if health(1500).is_some() {
        say!("● ccgw đang chạy sẵn", "● ccgw is already running");
        return Ok(());
    }
    let cfg = core::read_config();
    let source = cfg.get("inferenceProvider").and_then(Value::as_str).unwrap_or("claude").to_string();
    if std::env::var_os("CCGW_SKIP_AUTH_CHECK").is_none() {
        if let Err(e) = provider::ready(&source) {
            if !soft {
                return Err(e);
            }
            say!(format!("! {e}"), format!("! {e}"));
        }
    }
    let log = core::log_file();
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let _ = std::fs::rename(&log, log.with_extension("log.1"));
    }
    let open = || std::fs::OpenOptions::new().append(true).create(true).open(&log).map_err(|e| format!("{}: {e}", log.display()));
    let mut cmd = Command::new(own_exe()?);
    cmd.arg("--gateway").stdin(Stdio::null()).stdout(open()?).stderr(open()?).current_dir(core::home_dir()).env("PATH", core::login_path()).env("CCGW_LOGIN_PATH", core::login_path()).env_remove("CCGW_LANG");
    // Its own group: whatever ends the panel leaves it running.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000 | 0x0000_0200); // no window, own group
    keep_output_to_ourselves();
    let mut child = cmd.spawn().map_err(|e| t(format!("Không chạy được gateway: {e}"), format!("Could not run the gateway: {e}")))?;
    let _ = std::fs::write(pid_file(), child.id().to_string());
    let mut up = false;
    until(15_000, 40, || {
        up = health(500).is_some();
        up || child.try_wait().ok().flatten().is_some()
    });
    if !up {
        return Err(t(format!("ccgw không khởi động được. Nhật ký:\n{}", last_lines(12)), format!("ccgw failed to start. Its log:\n{}", last_lines(12))));
    }
    say!("● Đã bật ccgw", "● ccgw started");
    Ok(())
}

pub fn stop() -> Res {
    let running = health(1500).is_some();
    let old = pid().filter(|p| is_gateway(*p));
    if !running && old.is_none() {
        let _ = std::fs::remove_file(pid_file());
        say!("ccgw không chạy", "ccgw is not running");
        return Ok(());
    }
    // It ends its Claude Code processes when asked; after a key change it does not know
    // us any more, and takes the signal instead.
    let asked = core::shut_down_gateway();
    let gone = || health(300).is_none() && old.is_none_or(|p| !is_alive(p));
    if !asked && !cfg!(windows) {
        old.into_iter().for_each(|p| kill(p, false));
    }
    if !until(if asked || !cfg!(windows) { 8000 } else { 0 }, 40, gone) {
        old.into_iter().for_each(|p| kill(p, true));
        until(3000, 100, gone);
    }
    if health(300).is_some() {
        return Err(t("Không tắt được ccgw đang chạy.", "The running ccgw could not be stopped."));
    }
    let _ = std::fs::remove_file(pid_file());
    say!("■ Đã tắt ccgw", "■ ccgw stopped");
    Ok(())
}

/// After an update: a gateway of another version makes way for ours once nobody is using it.
pub fn renew_gateway() -> bool {
    match health(1000) {
        Some(h) if h.version != VERSION => h.sessions == 0 && stop().and_then(|()| start(true)).is_ok(),
        _ => true,
    }
}

fn rotate_key() -> Res {
    update_config(|c| {
        c.insert("apiKey".into(), core::new_api_key().into());
    })?;
    say!("✓ Đã tạo API key mới", "✓ new API key made");
    Ok(())
}

// ------------------------------------------------------------------ commands

fn run(args: &[String]) -> Res {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["start", ..] => start(false),
        ["stop"] => stop(),
        ["restart", ..] => stop().and_then(|()| start(false)),
        ["rotate-key"] => rotate_key(),
        ["provider", ..] => provider::run(&args[1..]),
        ["desktop", ..] => desktop::run(&args[1..]),
        ["connector", ..] => connectors::run(&args[1..]),
        ["permissions", ..] => connectors::permissions(&args[1..]),
        ["sync", ..] => syncflow::sync(&args[1..]),
        ["handoff", ..] => syncflow::handoff(&args[1..]),
        ["gmail", "mcp"] => gmail::serve(),
        ["gmail", "login", ..] => gmail::login(&args[2..]),
        _ => Err(t(format!("Không có lệnh: {}", args.join(" ")), format!("No such command: {}", args.join(" ")))),
    }
}

pub fn block_on<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("a runtime").block_on(f)
}

/// `ccgw-panel --ctl …`
pub fn main(args: &[String]) -> i32 {
    ENGLISH.store(std::env::var("CCGW_LANG").is_ok_and(|l| l == "en"), Ordering::Relaxed);
    std::thread::spawn(|| {
        block_on(async {
            while tokio::signal::ctrl_c().await.is_ok() {
                if !TIDIES_UP.load(Ordering::SeqCst) {
                    std::process::exit(130);
                }
                STOP.store(true, Ordering::SeqCst);
            }
        })
    });
    if args.first().is_some_and(|a| a != "gmail") {
        desktop::release_stale_mode_hold();
    }
    match run(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("✗ {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_writes_over_what_it_cannot_read() {
        let dir = std::env::temp_dir().join(format!("ccgw-ctl-{}", crate::gateway::random_hex()));
        let f = dir.join("a/c.json");
        assert_eq!(read_object(&f).unwrap(), Map::new());
        let mut m = Map::new();
        m.insert("b".into(), 1.into());
        m.insert("a".into(), 2.into());
        write_object(&f, &m).unwrap();
        assert_eq!(read_object(&f).unwrap().keys().collect::<Vec<_>>(), ["b", "a"]);
        std::fs::write(&f, "{oops").unwrap();
        assert!(read_object(&f).is_err());
        assert!(peek(&f).is_empty());
        assert_eq!(std::fs::read_dir(dir.join("a")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reads_flags() {
        let a: Vec<String> = ["add", "x", "--url", "https://y"].map(String::from).into();
        assert_eq!((flag(&a, "--url"), flag(&a, "--no"), has(&a, "add")), (Some("https://y"), None, true));
    }

    #[test]
    fn a_command_that_hangs_is_ended() {
        if cfg!(unix) {
            assert!(output(Command::new("/bin/sleep").arg("30"), 1).is_err());
            assert_eq!(text_of(Command::new("/bin/echo").arg("hi"), 5).as_deref(), Some("hi\n"));
        }
    }
}
