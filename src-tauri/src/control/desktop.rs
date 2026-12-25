//! Claude Desktop: its gateway profile, and its two instances. The gateway one runs from
//! Claude-3p; a second one, signed in to claude.ai, can run next to it from a data dir of
//! its own. Only its deployment mode is ever set; its session is never touched.
//!
//! macOS: the official instance is told apart by --user-data-dir. Windows: the mode always
//! comes from Claude-3p and is read only at startup, so the official one is started while
//! the mode says "1p", and told apart by the data dir its child processes were given.

use super::{kill, peek, read_object, say, start, t, text_of, until, write_object, Res, STOP, TIDIES_UP};
use crate::core;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

const PROFILE: &str = "Claude Code (ccgw)";
const IS_WIN: bool = cfg!(windows);

/// Tests point CCGW_DESKTOP_DIR at a copy; the real Desktop is then left alone.
fn is_fake() -> bool {
    std::env::var_os("CCGW_DESKTOP_DIR").is_some_and(|v| !v.is_empty())
}

pub fn gateway_dir() -> Res<PathBuf> {
    core::desktop_3p_dir().ok_or_else(|| t("Claude Desktop chỉ có trên macOS và Windows.", "Claude Desktop is only available on macOS and Windows."))
}

pub fn powershell(script: &str) -> Option<String> {
    text_of(core::quiet("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]), 30).map(|s| s.trim().to_string())
}

// ------------------------------------------------------------------ mode and profile

fn mode_file() -> Res<PathBuf> {
    Ok(gateway_dir()?.join("claude_desktop_config.json"))
}

fn is_3p() -> bool {
    core::desktop_mode() == "gateway"
}

fn set_mode(mode: &str) -> Res {
    let file = mode_file()?;
    let mut c = read_object(&file)?;
    c.insert("deploymentMode".into(), mode.into());
    write_object(&file, &c)
}

fn base_url() -> String {
    let cfg = core::read_config();
    let host = cfg.get("host").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("127.0.0.1");
    format!("http://{host}:{}", cfg.get("port").and_then(Value::as_u64).unwrap_or(8787))
}

/// Our profile's file, if there is one. Third-party profiles live in a "config library":
/// _meta.json lists them and names the applied one.
fn profile_file() -> Option<PathBuf> {
    let lib = gateway_dir().ok()?.join("configLibrary");
    let meta = peek(&lib.join("_meta.json"));
    let id = meta.get("entries")?.as_array()?.iter().find(|e| e["name"] == PROFILE)?["id"].as_str()?.to_string();
    (!id.contains(['/', '\\'])).then(|| lib.join(format!("{id}.json")))
}

pub fn profile() -> Map<String, Value> {
    profile_file().map(|f| peek(&f)).unwrap_or_default()
}

/// Puts the gateway's address and key, and `extra`, into our profile and selects it. What
/// else is in there stays, and so do the user's own profiles.
pub fn write_profile(extra: Map<String, Value>) -> Res {
    core::ensure_api_key()?;
    let lib = gateway_dir()?.join("configLibrary");
    let meta_file = lib.join("_meta.json");
    let mut meta = read_object(&meta_file)?;
    let entries = meta.entry("entries").or_insert_with(|| json!([]));
    if !entries.is_array() {
        *entries = json!([]);
    }
    let entries = entries.as_array_mut().expect("just made sure");
    let id = match entries.iter().find(|e| e["name"] == PROFILE).and_then(|e| e["id"].as_str()) {
        Some(id) => id.to_string(),
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            entries.push(json!({ "id": id, "name": PROFILE }));
            id
        }
    };
    let file = lib.join(format!("{id}.json"));
    let mut p = read_object(&file)?;
    let key = core::read_config().get("apiKey").and_then(Value::as_str).unwrap_or("").to_string();
    for (k, v) in [
        ("inferenceProvider", "gateway".to_string()),
        ("inferenceCredentialKind", "static".into()),
        ("inferenceGatewayBaseUrl", base_url()),
        ("inferenceGatewayApiKey", key.clone()),
        ("inferenceGatewayAuthScheme", "bearer".into()),
    ] {
        p.insert(k.into(), v.into());
    }
    p.extend(extra);
    if let Some(list) = p.get_mut("managedMcpServers").and_then(Value::as_array_mut) {
        super::connectors::adopt(list)?;
    }
    write_object(&file, &p)?;
    meta.insert("appliedId".into(), id.into());
    write_object(&meta_file, &meta)?;
    // Desktop encrypts the key once it has read it, so the file no longer tells which one
    // it holds. Note the end of the one just written.
    let mark: String = key.chars().skip(key.chars().count().saturating_sub(6)).collect();
    let mut note = Map::new();
    note.insert("keyMark".into(), mark.into());
    write_object(&core::home_dir().join("desktop-applied.json"), &note)
}

// ------------------------------------------------------------------ processes

struct Proc {
    pid: u32,
    official: bool,
    dir: String,
}

/// Each main Desktop process with the data dir its children were started with: its own
/// command line does not carry it. The Claude Code CLI is claude.exe too.
const WIN_PROCS: &str = r#"$all = @(Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.ExecutablePath -match '\\AnthropicClaude\\|\\WindowsApps\\' }); foreach ($m in $all | Where-Object { $_.CommandLine -notmatch '--type=' }) { $d = ''; foreach ($k in $all | Where-Object { $_.ParentProcessId -eq $m.ProcessId -and $_.CommandLine -notmatch 'crashpad' }) { $x = [regex]::Match($k.CommandLine, '--user-data-dir=("[^"]+"|\S+)'); if ($x.Success) { $d = $x.Groups[1].Value.Trim('"'); break } }; "$($m.ProcessId)`t$d" }"#;

fn procs() -> Vec<Proc> {
    if is_fake() {
        return vec![];
    }
    if IS_WIN {
        let last = |d: &str| d.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
        return powershell(WIN_PROCS)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let (pid, dir) = l.trim().split_once('\t').unwrap_or((l.trim(), ""));
                Some(Proc { pid: pid.trim().parse().ok()?, official: !dir.trim().is_empty() && last(dir.trim()) != "claude-3p", dir: dir.trim().into() })
            })
            .collect();
    }
    let pids: Vec<String> = text_of(Command::new("/usr/bin/pgrep").args(["-x", "Claude"]), 10).unwrap_or_default().split_whitespace().map(Into::into).collect();
    if pids.is_empty() {
        return vec![];
    }
    let dir = official_dir().display().to_string();
    let own = format!("--user-data-dir={dir}");
    text_of(Command::new("/bin/ps").args(["-o", "pid=,command=", "-p", &pids.join(",")]), 10)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (pid, command) = l.trim().split_once(' ')?;
            Some(Proc { pid: pid.parse().ok()?, official: command.contains(&own), dir: String::new() })
        })
        .collect()
}

fn pids(official: bool) -> Vec<u32> {
    procs().into_iter().filter(|p| p.official == official).map(|p| p.pid).collect()
}

pub fn is_running(official: bool) -> bool {
    !pids(official).is_empty()
}

/// Brings a running instance forward. Starting Desktop again is no way to do that: a
/// second process would run on the same data dir.
fn activate(pid: u32) {
    if IS_WIN {
        powershell(&format!("[void](New-Object -ComObject WScript.Shell).AppActivate({pid})"));
        return;
    }
    let script = format!("ObjC.import('AppKit'); var a = $.NSRunningApplication.runningApplicationWithProcessIdentifier({pid}); a.isNil() ? false : a.activateWithOptions($.NSApplicationActivateAllWindows)");
    text_of(Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", &script]), 10);
}

/// Quits one instance, never the other. Desktop tidies up as it goes (Cowork's VM, MCP
/// servers): it has to be gone fully, or a relaunch lands on the dying one.
pub fn quit(official: bool) -> bool {
    let running = pids(official);
    if running.is_empty() {
        return false;
    }
    running.iter().for_each(|p| kill(*p, false)); // an ordinary quit for Electron
    if !until(30_000, 200, || !is_running(official)) {
        pids(official).into_iter().for_each(|p| kill(p, true));
        until(5000, 200, || !is_running(official));
    }
    true
}

/// Since 4.16 a Desktop that has a gateway set up and starts in claude.ai mode without a
/// session goes back to the gateway. This is its own switch for "I am here to sign in".
const SIGN_IN: &str = "--claude-first-party-sign-in";

fn launch(official: bool) {
    if IS_WIN {
        let squirrel = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("AnthropicClaude").join("claude.exe");
        if squirrel.is_file() {
            let mut c = Command::new(squirrel);
            if official {
                c.arg(SIGN_IN);
            }
            let _ = c.spawn();
            return;
        }
        let args = if official { format!(" -ArgumentList '{SIGN_IN}'") } else { String::new() };
        powershell(&format!("$a = Get-StartApps | Where-Object {{ $_.Name -eq 'Claude' }} | Select-Object -First 1; if ($a) {{ Start-Process (\"shell:AppsFolder\\\" + $a.AppID){args} }}"));
        return;
    }
    let mut c = Command::new("/usr/bin/open");
    if official {
        c.args(["-n", "-a", "Claude", "--args"]).arg(format!("--user-data-dir={}", official_dir().display()));
    } else if is_running(true) {
        c.args(["-n", "-a", "Claude"]); // plain -a would only bring the official one forward
    } else {
        c.args(["-a", "Claude"]);
    }
    text_of(&mut c, 20);
}

/// Opens the gateway Desktop, or brings it forward.
pub fn open_gateway() -> bool {
    if is_fake() {
        return true;
    }
    if let Some(pid) = pids(false).first() {
        activate(*pid);
        return true;
    }
    // On Windows a launch in login mode comes up as the claude.ai one: count that too.
    let all = || procs().into_iter().filter(|p| IS_WIN || !p.official).map(|p| p.pid).collect::<Vec<_>>();
    let before = all();
    let (tries, wait) = if IS_WIN { (3, 10_000) } else { (10, 3000) };
    (0..tries).any(|_| {
        launch(false);
        until(wait, 300, || all().iter().any(|p| !before.contains(p)))
    })
}

fn open_official() -> bool {
    if is_fake() {
        return true;
    }
    if let Some(pid) = pids(true).first() {
        activate(*pid);
        return true;
    }
    launch(true);
    until(30_000, 300, || is_running(true))
}

/// The official instance; on Windows the mode says "1p" just while it starts.
pub fn start_official() -> bool {
    if !IS_WIN || is_running(true) || !is_3p() {
        return open_official();
    }
    if set_mode("1p").is_err() {
        return false;
    }
    let ok = open_official();
    let _ = set_mode("3p");
    ok
}

/// Desktop rewrites its settings as it quits, so they are changed while it is closed. It
/// opens again whether or not the change went well.
pub fn while_closed(change: impl FnOnce() -> Res) -> Res {
    quit(false);
    let done = change();
    if !open_gateway() {
        say!("  (không mở lại được Claude Desktop, hãy mở bằng tay)", "  (could not reopen Claude Desktop — start it by hand)");
    }
    done
}

// ------------------------------------------------------------------ the official instance

pub fn official_dir() -> PathBuf {
    if IS_WIN && !is_fake() {
        return official_dirs(&[]).into_iter().next().unwrap_or_else(|| roaming().join("Claude"));
    }
    core::official_dir()
}

fn roaming() -> PathBuf {
    std::env::var_os("APPDATA").map_or_else(|| core::user_home().join("AppData/Roaming"), Into::into)
}

/// Where the official data can be, likeliest first. Windows builds keep it in different
/// places, and an old copy can outlive a switch between them: newest sign-in first.
pub fn official_dirs(extra: &[String]) -> Vec<PathBuf> {
    if !IS_WIN || is_fake() {
        return vec![core::official_dir()];
    }
    let local: PathBuf = std::env::var_os("LOCALAPPDATA").map_or_else(|| core::user_home().join("AppData/Local"), Into::into);
    let family = |root: PathBuf| -> Vec<PathBuf> {
        let named = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().to_lowercase().strip_prefix("claude_").is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric()));
        std::fs::read_dir(root).into_iter().flatten().flatten().filter(named).map(|e| e.path()).collect()
    };
    let mut dirs = family(local.join("Claude-Data"));
    dirs.extend(family(local.join("Packages")).into_iter().map(|d| d.join("LocalCache/Roaming/Claude")));
    dirs.push(roaming().join("Claude"));
    dirs.extend(extra.iter().map(PathBuf::from));
    dirs.retain(|d| d.is_dir());
    let time = |f: PathBuf| std::fs::metadata(f).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
    dirs.sort_by_key(|d| {
        let newest = |a: &str, b: &str| time(d.join(a)).max(time(d.join(b)));
        std::cmp::Reverse((newest("Network/Cookies", "Cookies"), newest("config.json", "Local State")))
    });
    dirs.dedup();
    dirs
}

/// The data dirs running official processes were started with (Windows).
pub fn official_proc_dirs() -> Vec<String> {
    procs().into_iter().filter(|p| p.official && !p.dir.is_empty()).map(|p| p.dir).collect()
}

/// Copies the cookie file with its journals to a place of our own.
pub fn copy_cookies(dir: &Path) -> std::io::Result<Option<PathBuf>> {
    let Some(from) = [dir.join("Network"), dir.to_path_buf()].into_iter().find(|d| d.join("Cookies").exists()) else { return Ok(None) };
    let tmp = std::env::temp_dir().join(format!("ccgw-cookies-{}", crate::gateway::random_hex()));
    std::fs::create_dir_all(&tmp)?;
    for f in ["Cookies", "Cookies-journal", "Cookies-wal"].into_iter().filter(|f| from.join(f).exists()) {
        if let Err(e) = std::fs::copy(from.join(f), tmp.join(f)) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
    }
    Ok(Some(tmp))
}

/// Whether a closed official Desktop still holds a session: an unexpired cookie. None when
/// that cannot be told.
fn cookie_alive(dir: &Path) -> Option<bool> {
    let tmp = copy_cookies(dir).ok()??;
    // Expiry is in microseconds since 1601; 0 is a cookie without one.
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_micros() as i64 + 11_644_473_600_000_000;
    let count = rusqlite::Connection::open(tmp.join("Cookies")).and_then(|db| {
        db.query_row(
            "select count(*) from cookies where host_key in ('.claude.ai','claude.ai') and name in ('sessionKey','sessionKeyV3') and (expires_utc = 0 or expires_utc > ?1)",
            [now],
            |r| r.get::<_, i64>(0),
        )
    });
    let _ = std::fs::remove_dir_all(tmp);
    count.ok().map(|n| n > 0)
}

fn official_conf() -> Map<String, Value> {
    peek(&official_dir().join("config.json"))
}

/// While it runs, this follows the real state. None on older versions.
fn signed_in_flag(c: &Map<String, Value>) -> Option<bool> {
    c.get("windowSizeWasSignedIn").and_then(Value::as_bool)
}

fn has_account(c: &Map<String, Value>) -> bool {
    c.get("lastKnownAccountUuid").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

/// Desktop keeps the account it last signed in to even after that session ran out; once it
/// is closed, only the cookie tells.
fn official_signed_in(running: bool) -> bool {
    let c = official_conf();
    if !has_account(&c) || signed_in_flag(&c) == Some(false) {
        return false;
    }
    running || cookie_alive(&official_dir()) != Some(false)
}

/// What the window shows of Desktop beyond its polled state.
pub fn state() -> core::DesktopState {
    let running = is_running(true);
    let known = running || has_account(&official_conf());
    core::DesktopState {
        mode: core::desktop_mode(),
        official_running: known.then_some(running),
        official_signed_in: known.then(|| official_signed_in(running)),
        supported: core::desktop_3p_dir().is_some(),
    }
}

/// While a Windows sign-in holds the mode at "1p", a note names the process holding it. If
/// that dies without putting "3p" back, the next command or panel start does: the gateway
/// Desktop would otherwise next open on claude.ai.
fn hold_file() -> PathBuf {
    core::home_dir().join("mode-hold.json")
}

pub fn release_stale_mode_hold() {
    let hold = peek(&hold_file());
    let Some(pid) = hold.get("pid").and_then(Value::as_u64) else { return };
    if super::is_alive(pid as u32) {
        return;
    }
    if is_3p() || set_mode("3p").is_ok() {
        let _ = std::fs::remove_file(hold_file());
    }
}

/// True once someone signs in. Desktop starts with the state of its last run, so "signed
/// in" only counts after it has said otherwise.
fn wait_for_sign_in(mut each: impl FnMut()) -> bool {
    let tokens = |c: &Map<String, Value>| {
        let token = c.get("oauth:tokenCacheV2").or(c.get("oauth:tokenCache"));
        json!([c.get("lastKnownAccountUuid"), token])
    };
    let first = official_conf();
    let before = tokens(&first);
    let mut was_out = signed_in_flag(&first) == Some(false) || !has_account(&first);
    let mut done = false;
    until(15 * 60_000, 500, || {
        each();
        let c = official_conf();
        done = match signed_in_flag(&c) {
            None => has_account(&c) && tokens(&c) != before,
            Some(yes) => {
                was_out |= !yes;
                yes && was_out
            }
        };
        done || STOP.load(Ordering::SeqCst)
    });
    done
}

fn official(args: &[String]) -> Res {
    gateway_dir()?;
    match args.first().map(String::as_str) {
        Some("quit") => {
            if quit(true) {
                say!("✓ Đã đóng bản Official (vẫn giữ đăng nhập)", "✓ official Claude Desktop quit (still signed in)");
            } else {
                say!("Bản Official không mở", "official Claude Desktop is not running");
            }
            return Ok(());
        }
        None | Some("--sign-in") => {}
        Some(other) => return Err(t(format!("Không có lệnh: desktop official {other}"), format!("No such command: desktop official {other}"))),
    }
    if !IS_WIN {
        let file = PathBuf::from(format!("{}-3p", official_dir().display())).join("claude_desktop_config.json");
        let mut c = read_object(&file)?;
        if c.get("deploymentMode") != Some(&json!("1p")) {
            c.insert("deploymentMode".into(), "1p".into());
            write_object(&file, &c)?;
        }
    }
    let failed = || t("Không mở được bản Official", "could not start the official Claude Desktop");
    if official_signed_in(is_running(true)) {
        // Waiting for a new session here would wait out the full time.
        if !start_official() {
            return Err(failed());
        }
        say!("✓ Đã mở bản Official", "✓ official Claude Desktop open");
        return Ok(());
    }

    // Sign-in ends with a claude:// link from the browser. macOS hands it to the gateway
    // Desktop, which drops it, so that one stays closed until the official one has a
    // session. Windows starts a new process for the link, which picks its data dir by the
    // mode: holding that at "1p" sends it to the official one.
    let hold = IS_WIN && is_3p();
    let gateway_was_up = !IS_WIN && is_running(false);
    TIDIES_UP.store(true, Ordering::SeqCst);
    if gateway_was_up {
        say!("Bản Gateway tạm đóng cho tới khi bạn đăng nhập xong.", "The gateway Desktop is closed until you are signed in.");
        quit(false);
    }
    if hold {
        let mut note = Map::new();
        note.insert("pid".into(), std::process::id().into());
        write_object(&hold_file(), &note)?;
        set_mode("1p")?;
    }
    let opened = if hold { open_official() } else { start_official() };
    let mut done = false;
    if opened {
        say!("Hãy đăng nhập trong cửa sổ Claude vừa mở…", "Sign in in the Claude window that just opened…");
        done = wait_for_sign_in(|| {
            // Desktop may rewrite the mode; the link goes by what it says when it comes.
            if hold && is_3p() {
                let _ = set_mode("1p");
            }
        });
    }
    if hold {
        set_mode("3p")?;
        let _ = std::fs::remove_file(hold_file());
    }
    if gateway_was_up && !open_gateway() {
        say!("  (không mở lại được bản Gateway)", "  (could not reopen the gateway Claude Desktop)");
    }
    if !opened {
        return Err(failed());
    }
    if done {
        say!("✓ Bản Official đã đăng nhập", "✓ official Claude Desktop signed in");
    } else {
        say!("Đã dừng chờ đăng nhập.", "Stopped waiting for the sign-in.");
    }
    Ok(())
}

pub fn run(args: &[String]) -> Res {
    gateway_dir()?;
    match args.first().map(String::as_str) {
        Some("official") => official(&args[1..]),
        Some("quit") => {
            if quit(false) {
                say!("✓ Đã đóng bản Gateway", "✓ gateway Claude Desktop quit");
            } else {
                say!("Bản Gateway không mở", "the gateway Claude Desktop is not running");
            }
            Ok(())
        }
        // One already on our profile with the current address and key is just opened.
        Some("open") if is_3p() && core::desktop_profile() == "applied" => {
            start(true)?;
            if !open_gateway() {
                return Err(t("Không mở được Claude Desktop", "could not start Claude Desktop"));
            }
            say!("✓ Đã mở bản Gateway", "✓ gateway Claude Desktop open");
            Ok(())
        }
        Some("open" | "gateway") => {
            start(true)?;
            while_closed(|| write_profile(Map::new()).and_then(|()| set_mode("3p")))?;
            say!("✓ Claude Desktop đã dùng cài đặt của ccgw", "✓ Claude Desktop switched to gateway mode");
            Ok(())
        }
        _ => Err(t(format!("Không có lệnh: desktop {}", args.join(" ")), format!("No such command: desktop {}", args.join(" ")))),
    }
}
