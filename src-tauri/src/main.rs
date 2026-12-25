#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod core;
mod gateway;

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri_plugin_updater::{Update, UpdaterExt};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

#[derive(Default)]
struct Jobs {
    next: AtomicU64,
    running: Mutex<HashMap<u64, Arc<Mutex<Child>>>>,
}

#[derive(Clone, Serialize)]
struct JobLine {
    id: u64,
    line: String,
}

#[derive(Clone, Serialize)]
struct JobDone {
    id: u64,
    code: i32,
    cancelled: bool,
}

/// The playground's open request, if any: its id and a handle to cut it short.
#[derive(Default)]
struct Chat(Mutex<Option<(u64, std::net::TcpStream)>>);

#[derive(Clone, Serialize)]
struct ChatText {
    id: u64,
    text: String,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())
}

/// `CCGW_PANEL_TRACE=1`: print each call from the window to stderr (for tests).
fn trace(what: &str) {
    if std::env::var_os("CCGW_PANEL_TRACE").is_some() {
        eprintln!("[ccgw-panel] {what}");
    }
}

#[tauri::command]
async fn snapshot() -> Result<core::Snapshot, String> {
    trace("snapshot");
    blocking(core::snapshot).await
}

#[tauri::command]
async fn models() -> Result<Vec<core::Model>, String> {
    blocking(core::models).await?
}

/// Streams `chat` events while it runs; resolves with the whole reply.
#[tauri::command]
async fn chat_send(app: AppHandle, id: u64, model: String, messages: Value) -> Result<core::ChatDone, String> {
    trace("chat_send");
    blocking(move || {
        let r = core::chat(
            &model,
            &messages,
            |s| *app.state::<Chat>().0.lock().unwrap() = Some((id, s)),
            |t| drop(app.emit("chat", ChatText { id, text: t.into() })),
        );
        let state = app.state::<Chat>();
        let mut open = state.0.lock().unwrap();
        if open.as_ref().is_some_and(|(i, _)| *i == id) {
            *open = None;
        }
        r
    })
    .await?
}

#[tauri::command]
fn chat_stop(chat: tauri::State<'_, Chat>) {
    if let Some((_, s)) = chat.0.lock().unwrap().take() {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

#[tauri::command]
async fn topology() -> Result<core::Topology, String> {
    blocking(core::topology).await
}

#[tauri::command]
async fn desktop_state() -> Result<core::DesktopState, String> {
    blocking(|| core::ccgw_capture(&["desktop", "status"]).map(|(_, out)| core::parse_desktop(&out))).await?
}

#[tauri::command]
async fn connectors(official: bool) -> Result<Value, String> {
    blocking(move || {
        let mut args = vec!["connector", "list"];
        if official {
            args.push("--official");
        }
        let (code, out) = core::ccgw_capture(&args)?;
        if code != 0 {
            return Err(out.trim().trim_start_matches("✗").trim().to_string());
        }
        let bypass_all = if official {
            false
        } else {
            core::ccgw_capture(&["permissions"]).map(|(_, p)| core::parse_bypass_all(&p)).unwrap_or(false)
        };
        Ok(json!({
            "items": core::parse_connectors(&out),
            "presets": core::parse_presets(&out),
            "bypassAll": bypass_all,
        }))
    })
    .await?
}

#[tauri::command]
async fn source_models(provider: String) -> Result<Value, String> {
    blocking(move || core::ccgw_capture(&["provider", "models", &provider, "--json"]).and_then(|(_, o)| core::parse_models(&o))).await?
}

/// The newer version found by the last check, waiting for a click.
#[derive(Default)]
struct Pending(Mutex<Option<Update>>);

/// Looks at the latest GitHub release. Resolves with its version, or null when this is it.
#[tauri::command]
async fn check_update(app: AppHandle) -> Result<Option<String>, String> {
    let failed = |e: tauri_plugin_updater::Error| format!("Không kiểm tra được cập nhật: {e}");
    let found = app.updater().map_err(failed)?.check().await.map_err(failed)?;
    let version = found.as_ref().map(|u| u.version.clone());
    *app.state::<Pending>().0.lock().unwrap() = found;
    Ok(version)
}

/// Downloads that version, checks its signature, installs it and starts the app again.
/// `update` events carry the percentage. The gateway is another process and keeps running.
#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    let update = app.state::<Pending>().0.lock().unwrap().clone().ok_or("Chưa có bản cập nhật nào để cài")?;
    let (mut got, mut shown) = (0u64, 0u64);
    let progress = app.clone();
    update
        .download_and_install(
            move |chunk, total| {
                got += chunk as u64;
                let percent = total.map_or(0, |t| got * 100 / t.max(1)).min(100);
                if percent != shown {
                    shown = percent;
                    let _ = progress.emit("update", percent);
                }
            },
            || {},
        )
        .await
        .map_err(|e| format!("Không cài được bản cập nhật: {e}"))?;
    // On Windows the installer has already taken over and starts the app itself.
    app.restart()
}

#[tauri::command]
async fn cli_info(app: AppHandle) -> Result<Value, String> {
    let panel = app.package_info().version.to_string();
    blocking(move || {
        let bin = core::ccgw_bin();
        let version = core::ccgw_capture(&["--version"]).ok().map(|(_, o)| o.trim().to_string());
        json!({ "bin": bin.map(|b| b.display().to_string()), "version": version, "panel": panel })
    })
    .await
}

#[tauri::command]
async fn test_key(provider: String, key: Option<String>) -> Result<Value, String> {
    blocking(move || core::test_provider(&provider, key.as_deref())).await?
}

/// Only when the key page asks; keys are never part of the polled snapshot.
#[tauri::command]
async fn read_key(provider: String) -> Result<Option<String>, String> {
    blocking(move || core::read_api_key(&provider)).await
}

#[tauri::command]
async fn save_key(provider: String, key: String) -> Result<(), String> {
    blocking(move || core::save_api_key(&provider, &key)).await?
}

#[tauri::command]
fn copy_text(text: String) -> Result<(), String> {
    core::copy_to_clipboard(&text)
}

#[tauri::command]
async fn log_tail() -> Result<(u64, String), String> {
    blocking(|| core::log_tail(256 * 1024)).await
}

#[tauri::command]
async fn log_since(offset: u64) -> Result<(u64, String, bool), String> {
    blocking(move || core::log_since(offset)).await
}

#[tauri::command]
async fn usage_since(offset: u64) -> Result<(u64, String, bool), String> {
    blocking(move || core::usage_since(offset)).await
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let prog = "open";
    #[cfg(windows)]
    let prog = if path.ends_with(".log") { "notepad" } else { "explorer" };
    #[cfg(all(unix, not(target_os = "macos")))]
    let prog = "xdg-open";
    std::process::Command::new(prog).arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Runs `ccgw <args>` and streams its output as `job` events, then `job-done`.
#[tauri::command]
fn run(app: AppHandle, jobs: tauri::State<'_, Jobs>, args: Vec<String>) -> Result<u64, String> {
    start_job(&app, &jobs, args)
}

fn start_job(app: &AppHandle, jobs: &Jobs, args: Vec<String>) -> Result<u64, String> {
    trace(&format!("run {}", args.join(" ")));
    if !core::allowed(&args) {
        return Err(format!("Lệnh không được phép: ccgw {}", args.join(" ")));
    }
    let mut cmd = core::ccgw_command(&args)?;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("Không chạy được ccgw: {e}"))?;
    let id = jobs.next.fetch_add(1, Ordering::Relaxed) + 1;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let child = Arc::new(Mutex::new(child));
    jobs.running.lock().unwrap().insert(id, child.clone());

    let pump = |r: Box<dyn std::io::Read + Send>, app: AppHandle| {
        std::thread::spawn(move || {
            for line in BufReader::new(r).lines().map_while(Result::ok) {
                let _ = app.emit("job", JobLine { id, line: core::strip_ansi(&line) });
            }
        })
    };
    let t1 = pump(Box::new(out), app.clone());
    let t2 = pump(Box::new(err), app.clone());
    let app = app.clone();
    std::thread::spawn(move || {
        let _ = t1.join();
        let _ = t2.join();
        let status = loop {
            if let Some(s) = child.lock().unwrap().try_wait().ok().flatten() {
                break s;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        };
        let jobs = app.state::<Jobs>();
        let cancelled = jobs.running.lock().unwrap().remove(&id).is_none();
        let code = status.code().unwrap_or(-1);
        let _ = app.emit("job-done", JobDone { id, code, cancelled });
    });
    Ok(id)
}

/// Ctrl+C rather than a kill where there is one: a cancelled sign-in must still
/// get to reopen the gateway Desktop it closed.
fn interrupt(child: &mut Child) -> bool {
    let pid = child.id().to_string();
    if cfg!(unix) {
        return std::process::Command::new("/bin/kill").args(["-INT", &pid]).status().is_ok_and(|s| s.success());
    }
    // ccgw.cmd runs node as a child, which killing the .cmd alone would leave behind.
    // The next ccgw command puts Desktop's mode back (releaseStaleModeHold).
    core::quiet("taskkill").args(["/PID", &pid, "/T", "/F"]).status().is_ok_and(|s| s.success())
}

#[tauri::command]
fn cancel(jobs: tauri::State<'_, Jobs>, id: u64) -> bool {
    match jobs.running.lock().unwrap().remove(&id) {
        Some(c) => interrupt(&mut c.lock().unwrap()),
        None => false,
    }
}

/// The size in tauri.conf.json shows the whole overview; a smaller screen gets what fits.
fn open_window(app: &tauri::App) -> tauri::Result<()> {
    let mut config = app.config().app.windows[0].clone();
    if let Ok(Some(m)) = app.primary_monitor() {
        let area = m.work_area().size.to_logical::<f64>(m.scale_factor());
        config.width = config.width.min((area.width * 0.94).floor());
        config.height = config.height.min((area.height * 0.94).floor());
    }
    tauri::WebviewWindowBuilder::from_config(app, &config)?.build()?;
    Ok(())
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Menu-bar items with their Vietnamese and English labels.
const TRAY: &[(&str, &str, &str)] = &[
    ("show", "Mở CCGW Panel", "Open CCGW Panel"),
    ("", "", ""),
    ("start", "Bật ccgw", "Start ccgw"),
    ("stop", "Tắt ccgw", "Stop ccgw"),
    ("restart", "Khởi động lại", "Restart"),
    ("", "", ""),
    ("copy-url", "Sao chép Base URL", "Copy Base URL"),
    ("copy-key", "Sao chép API key", "Copy API key"),
    ("", "", ""),
    ("quit", "Thoát", "Quit"),
];
struct TrayItems(Vec<MenuItem<tauri::Wry>>);

/// The page owns language and theme; the window frame and the tray menu follow it.
#[tauri::command]
fn set_prefs(app: AppHandle, items: tauri::State<'_, TrayItems>, lang: String, theme: String) {
    for (item, (_, vi, en)) in items.0.iter().zip(TRAY.iter().filter(|t| !t.0.is_empty())) {
        let _ = item.set_text(if lang == "en" { en } else { vi });
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_theme(match theme.as_str() {
            "light" => Some(tauri::Theme::Light),
            "dark" => Some(tauri::Theme::Dark),
            _ => None,
        });
    }
}

fn tray(app: &tauri::App) -> tauri::Result<()> {
    let h = app.handle();
    let menu = Menu::new(h)?;
    let mut items = Vec::new();
    for (id, vi, _) in TRAY {
        if id.is_empty() {
            menu.append(&PredefinedMenuItem::separator(h)?)?;
            continue;
        }
        let item = MenuItem::with_id(h, *id, *vi, true, None::<&str>)?;
        menu.append(&item)?;
        items.push(item);
    }
    app.manage(TrayItems(items));
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("CCGW Panel")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| {
            let id = e.id.as_ref();
            match id {
                "show" => show_main(app),
                "quit" => app.exit(0),
                "start" | "stop" | "restart" => {
                    let _ = start_job(app, &app.state::<Jobs>(), vec![id.to_string()]);
                }
                "copy-url" | "copy-key" => {
                    let s = core::snapshot();
                    let _ = core::copy_to_clipboard(if id == "copy-url" { &s.base_url } else { &s.api_key });
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show_main(tray.app_handle());
            }
        });
    if cfg!(target_os = "macos") {
        // A template image: macOS draws it in the menu bar's own colour.
        builder = builder.icon_templated(tauri::include_image!("icons/tray.png"));
    } else if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(h)?;
    Ok(())
}

/// `ccgw-panel --selftest`: the backend calls the window makes, without a window,
/// printed as JSON. Exit code 0 only if every call worked.
fn selftest() -> i32 {
    let t = std::time::Instant::now();
    let snap = core::snapshot();
    let snap_ms = t.elapsed().as_secs_f64() * 1000.0;
    let bin = core::ccgw_bin();
    let version = core::ccgw_capture(&["--version"]);
    let desktop = core::ccgw_capture(&["desktop", "status"]).map(|(_, o)| core::parse_desktop(&o));
    let conn = core::ccgw_capture(&["connector", "list"]).map(|(_, o)| (core::parse_connectors(&o), core::parse_presets(&o)));
    let (log_off, log) = core::log_tail(4096);
    let ok = bin.is_some() && version.as_ref().is_ok_and(|(c, _)| *c == 0) && desktop.is_ok() && conn.is_ok();
    let out = json!({
        "ok": ok,
        "snapshotMs": (snap_ms * 10.0).round() / 10.0,
        "snapshot": { "running": snap.running, "version": snap.version, "port": snap.port, "provider": snap.provider,
                      "runningProvider": snap.running_provider, "sessions": snap.sessions, "warm": snap.warm,
                      "baseUrl": snap.base_url, "apiKeySet": !snap.api_key.is_empty() },
        "ccgw": { "bin": bin.map(|b| b.display().to_string()), "version": version.map(|(_, v)| v.trim().to_string()).ok() },
        "desktop": desktop.ok(),
        "topology": core::topology(),
        "connectors": conn.as_ref().ok().map(|(c, _)| c),
        "presets": conn.as_ref().ok().map(|(_, p)| p),
        "log": { "bytes": log_off, "lastLine": log.lines().last() },
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    if ok { 0 } else { 1 }
}

fn main() {
    if std::env::args().any(|a| a == "--gateway") {
        std::process::exit(gateway::run());
    }
    if std::env::args().any(|a| a == "--selftest") {
        std::process::exit(selftest());
    }
    let app = tauri::Builder::default()
        .manage(Jobs::default())
        .manage(Chat::default())
        .manage(Pending::default())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            set_prefs,
            snapshot,
            topology,
            models,
            chat_send,
            chat_stop,
            desktop_state,
            connectors,
            source_models,
            cli_info,
            check_update,
            install_update,
            read_key,
            test_key,
            save_key,
            copy_text,
            log_tail,
            log_since,
            usage_since,
            open_path,
            run,
            cancel
        ])
        .setup(|app| {
            tray(app)?; // first: the page sends its language to the tray as it loads
            open_window(app)?;
            // Warm the login-shell PATH off the main thread so the first click is instant.
            std::thread::spawn(|| {
                let _ = core::login_path();
            });
            Ok(())
        })
        .on_window_event(|w, e| {
            // Closing the window keeps the app in the menu bar.
            if let WindowEvent::CloseRequested { api, .. } = e {
                if w.label() == "main" && std::env::var_os("CCGW_PANEL_QUIT_ON_CLOSE").is_none() {
                    api.prevent_close();
                    let _ = w.hide();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to build the app");
    app.run(|app, e| {
        #[cfg(target_os = "macos")]
        if let RunEvent::Reopen { .. } = e {
            show_main(app);
        }
        if let RunEvent::Exit = e {
            for (_, c) in app.state::<Jobs>().running.lock().unwrap().drain() {
                interrupt(&mut c.lock().unwrap());
            }
        }
    });
}
