# CCGW Panel

A small native window and menu-bar icon for the [`ccgw`](https://github.com/haonguyenstech/ccgw) CLI. Rust + Tauri 2, 3.6 MB app, macOS and Windows.

> Needs a `ccgw` newer than v0.3.29. On v0.3.29 itself the Codex and DeepSeek sources, token usage and
> auto route are missing, because the CLI changes behind them are not released yet.

The panel does not reimplement the gateway. It reads state directly (`~/.ccgw/config.json`,
`GET /health` over a raw socket, the log file) and makes every change by running the `ccgw`
command, so it stays in step with the CLI.

## Pages

The switch at the top of the sidebar picks which Claude Desktop the whole app is about, Gateway or
Official. It only changes what is shown, never what is running, and is remembered. Official has Tổng quan
and Tài khoản; Gateway has the other pages and shares Tổng quan.

The foot of the sidebar switches theme (system, light, dark) and language (Vietnamese, English); the window
frame and the menu-bar menu follow. Vietnamese is the source text, English lives in `web/i18n.js`, and
`node test/i18n.mjs` fails when a string has no translation. The typeface is Google Sans Flex, bundled in
`web/fonts` under the SIL Open Font License.

| Page | What it does |
| --- | --- |
| Tổng quan | Connection map of the chosen Desktop: Gateway (Desktop → ccgw → the AI sources; click one to switch and restart, or to add its key) or Official (Desktop → claude.ai). Running/stopped, version, pid, conversations, warm processes; start, stop, restart; Base URL and API key with copy and reveal; rotate key (rotate → restart → `desktop gateway`); update check; sync from claude.ai. *Apply to Claude* writes ccgw's address and key into Claude Desktop and reopens it (`ccgw desktop gateway`), so nothing has to be typed into its settings. Official: open, quit, handoff |
| Tổng quan: tự chuyển nguồn | Turns auto route on or off (`ccgw provider auto`), sets which sources may stand in and in what order, and marks the ones billed per token. The map then shows who is answering, why the main source rests and when it is tried again. A row above opens, shows or quits the gateway's own Claude Desktop |
| Key và model | API keys for Anthropic, OpenAI and DeepSeek, each with a connection test (`ccgw provider test`), saved the way `ccgw provider key` does (`~/.ccgw/<provider>.key`, mode 600) and shortened to their start and end until their eye button is pressed, and the Codex, OpenAI or DeepSeek model behind each Claude model (`ccgw provider models`, `ccgw provider map`). Never changes the source in use; that is done on the map |
| Tài khoản | claude.ai sign-in of the official Desktop, with a way to stop waiting, and how to switch accounts |
| Connectors (hidden for now) | Gateway and Official lists, add a preset or a custom URL, remove, per-connector and global permission prompts. To bring it back, restore its entry in `PAGES` (web/app.js) |
| Playground | Streams a real chat through the running gateway (`/v1/messages`): model picker, code blocks, copy, send again, first-text and total time, tokens per reply and per chat, and what to do about the common failures (no credit, wrong key, usage limit) |
| Thống kê | Tokens from `~/.ccgw/usage.jsonl` (written by the gateway, one line per request, no chat text): today, 7 days, 30 days or all; totals, a bar per day stacked by source, and tables per source and model. The colours were checked for colour blindness in both themes |
| Nhật ký | One row per request (source, model, tokens, duration, why it failed or where it was passed on), and the live `gateway.log`; search and a failed-only filter on both |

The button above the theme switch looks for a new version of the app on GitHub (also quietly at start and
every six hours). When there is one, the same button downloads it, checks its signature, installs it and
reopens the app; the gateway keeps running.

Menu-bar icon: open, start, stop, restart, copy URL, copy key, quit. Closing the window keeps the
app in the menu bar. Shortcuts: ⌘1–⌘5 pages, ⌘R refresh (Ctrl on Windows).

## Build

```bash
cd src-tauri
cargo test                 # core logic: parsing, health, key save, log follow, fake ccgw
cargo tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}'   # → target/release/bundle/macos/CCGW Panel.app
```

### Release

1. Raise `version` in `src-tauri/tauri.conf.json` and `src-tauri/Cargo.toml`.
2. `./release.sh` builds and signs the Windows installer and the macOS app (Apple silicon) into `dist/`, with
   the `latest.json` the update button reads. It needs cargo-xwin, llvm, nsis and the signing key
   (`~/.tauri/ccgw-panel.key`). Without that key no update reaches the installed apps.
3. `gh release create v<version> dist/*`. Installed apps see it as soon as it is the latest release.

`ccgw` must be installed. A GUI app starts with launchd's PATH, so the panel asks the login
shell for its PATH once and finds `ccgw` and `node` there.

## Testing

- `ccgw-panel --selftest` prints the backend calls the window makes (snapshot, `ccgw --version`,
  desktop status, connectors, log tail) as JSON and exits 0 if they all work.
- `CCGW_HOME=<dir>` points the panel and the `ccgw` it runs at another config, for example one
  with `"port": 18787` and `"warmPool": 0`, so tests never touch the real gateway.
- `CCGW_BIN=<path>` uses another `ccgw` executable.
- `CCGW_PANEL_TRACE=1` prints each window call to stderr; `CCGW_PANEL_QUIT_ON_CLOSE=1` quits
  instead of hiding on close.
- WKWebView pauses timers and painting while the window is occluded (another Space, display
  asleep). Run GUI tests with the display awake and the window on screen.

## Gateway viết bằng Rust (đang chuyển, chưa nối vào giao diện)

`ccgw-panel --gateway` chạy gateway không cần Node, cùng `~/.ccgw`, cổng, key, log và `usage.jsonl` với CLI ccgw. Hiện chỉ có nguồn Claude Code; nguồn khác và auto route bị từ chối khi khởi động. Code ở `src-tauri/src/gateway/`.

Kiểm tra: `cargo test`, rồi `node test/gateway.mjs` (dùng `claude` giả, không tốn quota).
