//! Credential provider: an outside command that keeps Claude Code's login fresh (a team
//! tool that hands out a shared login on a countdown, say). The gateway only reads when
//! the login runs out, opens the provider's sign-in in a terminal window, and tells
//! Desktop why instead of failing obscurely.
//!
//! config.json: "credential": { "name", "login", "renewMinutes": 10, "autoLogin": true }

use super::{log, now_ms};
use crate::core;
use serde_json::Value;
use std::process::{Command, Stdio};
use std::sync::Mutex;

pub struct Provider {
    name: String,
    login: String,
    renew_ms: u64,
    auto: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    read_at: u64,
    expires: Option<u64>,
    opened_for: Option<u64>,
    opened_at: u64,
}

/// When Claude Code's login runs out. It is kept in the macOS Keychain, elsewhere in
/// ~/.claude. CCGW_CLAUDE_CREDENTIALS points tests at a JSON file instead.
fn login_expires() -> Option<u64> {
    let raw = match std::env::var_os("CCGW_CLAUDE_CREDENTIALS") {
        Some(file) => std::fs::read_to_string(file).ok()?,
        None if cfg!(target_os = "macos") => {
            let o = Command::new("/usr/bin/security").args(["find-generic-password", "-s", "Claude Code-credentials", "-w"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
            String::from_utf8(o.stdout).ok()?
        }
        None => {
            let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(|| core::user_home().join(".claude"), Into::into);
            std::fs::read_to_string(dir.join(".credentials.json")).ok()?
        }
    };
    let v: Value = serde_json::from_str(raw.trim()).ok()?;
    let at = &v["claudeAiOauth"]["expiresAt"];
    at.as_u64().or_else(|| at.as_f64().map(|f| f as u64)).or_else(|| at.as_str()?.parse().ok()).filter(|t| *t > 0)
}

/// "3h 12m", "8m" or "expired".
fn time_left(expires: u64, now: u64) -> String {
    match expires.checked_sub(now).map(|ms| ms / 60_000) {
        None => "expired".into(),
        Some(m) if m >= 60 => format!("{}h {}m", m / 60, m % 60),
        Some(m) => format!("{m}m"),
    }
}

impl Provider {
    pub fn from_config(v: &Value) -> Option<Self> {
        let login = v["login"].as_str().filter(|s| !s.trim().is_empty())?;
        Some(Provider {
            name: v["name"].as_str().filter(|s| !s.is_empty()).or(login.split_whitespace().next())?.into(),
            login: login.into(),
            renew_ms: (v["renewMinutes"].as_f64().unwrap_or(10.0) * 60_000.0) as u64,
            auto: v["autoLogin"] == true,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A valid login is only checked against the clock for a while; an expired one is
    /// read again on every request, so that a fresh sign-in is seen at once.
    fn expires(&self) -> Option<u64> {
        let now = now_ms();
        {
            let s = self.state();
            if s.expires.is_some_and(|t| t > now) && now.saturating_sub(s.read_at) < 30_000 {
                return s.expires;
            }
        }
        let expires = login_expires();
        let mut s = self.state();
        (s.read_at, s.expires) = (now, expires);
        expires
    }

    /// Is the sign-in already running (its countdown in a terminal, say)?
    fn running(&self) -> bool {
        // One at a time: the command that looks has the text it looks for in its own line.
        static LOOKING: Mutex<()> = Mutex::new(());
        let _one = LOOKING.lock().unwrap_or_else(|e| e.into_inner());
        let needle = self.login.trim();
        #[cfg(windows)]
        let out = core::quiet("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!("Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -like '*{}*' -and $_.ProcessId -ne $PID }} | Select-Object -First 1 -ExpandProperty ProcessId", needle.replace('\'', "''")))
            .stdin(Stdio::null())
            .output();
        #[cfg(not(windows))]
        let out = {
            let mut pattern: String = needle.chars().flat_map(|c| if ".*+?^${}()|[]\\".contains(c) { vec!['\\', c] } else { vec![c] }).collect();
            if pattern.starts_with(|c: char| c.is_ascii_alphanumeric()) {
                pattern = format!("[{}]{}", &pattern[..1], &pattern[1..]); // nor may another gateway's
            }
            Command::new("pgrep").args(["-f", "--", &pattern]).stdin(Stdio::null()).output()
        };
        let own = std::process::id().to_string();
        out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().any(|pid| pid != own))
    }

    /// Opens a terminal window with the sign-in: it needs a real one to keep the login
    /// current. CCGW_LOGIN_LOG records the call instead (tests).
    fn open(&self) -> std::io::Result<()> {
        if let Some(file) = std::env::var_os("CCGW_LOGIN_LOG") {
            use std::io::Write;
            return writeln!(std::fs::OpenOptions::new().append(true).create(true).open(file)?, "{}", self.login);
        }
        let title = format!("{} (ccgw)", self.name);
        #[cfg(target_os = "macos")]
        {
            // A .command file opens in Terminal without needing Automation permission.
            use std::os::unix::fs::PermissionsExt;
            let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
            let file = core::home_dir().join("credential-login.command");
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
            std::fs::write(&file, format!("#!/bin/sh\nprintf '\\033]0;%s\\007' {}\nexec {shell} -lc {}\n", quote(&title), quote(&self.login)))?;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
            let ok = Command::new("/usr/bin/open").args(["-a", "Terminal"]).arg(file).status()?.success();
            return if ok { Ok(()) } else { Err(std::io::Error::other("open failed")) };
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // `start` reads its first quoted word as the title; Rust's own quoting would break that.
            return core::quiet("cmd.exe").raw_arg(format!("/d /c start \"{}\" cmd.exe /k {}", title.replace('"', ""), self.login)).spawn().map(|_| ());
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = title;
            Command::new("x-terminal-emulator").args(["-e", "sh", "-c", &self.login]).spawn().map(|_| ())
        }
    }

    /// Opens the sign-in once per login that runs out, and not more often than every ten minutes.
    fn maybe_open(&self, expires: u64, why: &str) -> bool {
        let due = |s: &State| s.opened_for != Some(expires) && now_ms().saturating_sub(s.opened_at) >= 600_000;
        if !self.auto || !due(&self.state()) || self.running() {
            return false;
        }
        {
            let mut s = self.state();
            if !due(&s) {
                return false;
            }
            (s.opened_for, s.opened_at) = (Some(expires), now_ms());
        }
        let opened = self.open();
        match &opened {
            Ok(()) => log!("credential: {why} — opened \"{}\" in a terminal", self.login),
            Err(e) => log!("credential: {why} — could not open a terminal: {e}"),
        }
        opened.is_ok()
    }

    /// What to tell the user when the login has run out. Blocks: it runs commands.
    pub fn problem(&self) -> Option<String> {
        let expires = self.expires()?;
        if expires > now_ms() {
            return None;
        }
        let signing_in = self.maybe_open(expires, "login expired") || self.running();
        Some(if signing_in {
            format!("The Claude Code login expired. Finish signing in with {} in the Terminal window, then send the message again.", self.name)
        } else {
            format!("The Claude Code login expired. Sign in again with {}: run `{}` in a terminal, then send the message again.", self.name, self.login)
        })
    }

    /// Every minute: opens the sign-in shortly before the login runs out.
    pub fn check(&self) {
        let now = now_ms();
        if let Some(t) = self.expires().filter(|t| t.saturating_sub(now) < self.renew_ms) {
            self.maybe_open(t, &format!("login {} left", time_left(t, now)));
        }
    }

    pub fn describe(&self) -> String {
        let login = self.expires().map_or("no Claude Code login found".into(), |t| format!("login {} left", time_left(t, now_ms())));
        format!("credential provider: {} · {login}{}", self.name, if self.auto { " · auto sign-in on" } else { "" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_left_reads_well() {
        assert_eq!(time_left(100, 200), "expired");
        assert_eq!(time_left(8 * 60_000, 0), "8m");
        assert_eq!(time_left(192 * 60_000, 0), "3h 12m");
    }

    #[test]
    fn needs_a_login_command() {
        assert!(Provider::from_config(&Value::Null).is_none());
        let p = Provider::from_config(&serde_json::json!({ "login": "tool login" })).unwrap();
        assert_eq!((p.name.as_str(), p.renew_ms, p.auto), ("tool", 600_000, false));
    }
}
