# CCGW Panel

A native app that lets Claude Desktop chat through the Claude Code login on this computer, or through
Codex, Anthropic, OpenAI or DeepSeek. Rust + Tauri 2, macOS and Windows. One program, nothing else to
install but Claude Code itself (or the Codex CLI, for that source).

It took the place of the `ccgw` command (Node) and keeps its folder: settings, keys, log and usage are in
`~/.ccgw`, the gateway answers on the same address with the same key.

## How it is built

| Part | What it is |
| --- | --- |
| `ccgw-panel` | The window and the menu-bar icon |
| `ccgw-panel --gateway` | The gateway (`src-tauri/src/gateway`), a process of its own: quitting the panel does not cut Claude Desktop off |
| `ccgw-panel --ctl …` | What the buttons run (`src-tauri/src/control`): start, stop, sources, Claude Desktop, connectors, sync, handoff. A job of its own streams its output and can be cancelled |
| `ccgw-panel --ctl gmail mcp` | The Gmail connector, started by Claude Desktop |

The gateway talks to `claude` the way the Agent SDK does: stream-json both ways, `control_request`s for the
settings, and Desktop's tools as an in-band MCP server. One process per conversation, a few kept warm. After
an update the panel replaces a gateway of another version as soon as no conversation is open.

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
| Tổng quan | Connection map of the chosen Desktop: Gateway (Desktop → ccgw → the AI sources; click one to switch and restart, or to add its key) or Official (Desktop → claude.ai). Running/stopped, version, pid, conversations, warm processes; start, stop, restart; Base URL and API key with copy and reveal; rotate key (rotate → restart → apply to Claude); sync everything new from claude.ai. *Apply to Claude* writes ccgw's address and key into Claude Desktop and reopens it, so nothing has to be typed into its settings. Official: open, quit, handoff |
| Tổng quan: tự chuyển nguồn | Turns auto route on or off, sets which sources may stand in and in what order, and marks the ones billed per token. The map then shows who is answering, why the main source rests and when it is tried again. A row above opens, shows or quits the gateway's own Claude Desktop |
| Key và model | API keys for Anthropic, OpenAI and DeepSeek, each with a connection test, saved in `~/.ccgw/<provider>.key` (mode 600) and shortened to their start and end until their eye button is pressed, and the Codex, OpenAI or DeepSeek model behind each Claude model. Never changes the source in use; that is done on the map |
| Tài khoản | claude.ai sign-in of the official Desktop, with a way to stop waiting, and how to switch accounts |
| Connectors (hidden for now) | Gateway and Official lists, add a preset or a custom URL, remove, per-connector and global permission prompts. To bring it back, restore its entry in `PAGES` (web/app.js) |
| Playground | Streams a real chat through the running gateway (`/v1/messages`): model picker, code blocks, copy, send again, first-text and total time, tokens per reply and per chat, and what to do about the common failures (no credit, wrong key, usage limit) |
| Thống kê | Tokens from `~/.ccgw/usage.jsonl` (written by the gateway, one line per request, no chat text): today, 7 days, 30 days or all; totals, a bar per day stacked by source, and tables per source and model. The colours were checked for colour blindness in both themes |
| Nhật ký | One row per request (source, model, tokens, duration, why it failed or where it was passed on), and the live `gateway.log`; search and a failed-only filter on both |

The button above the theme switch looks for a new version of the app on GitHub (also quietly at start and
every six hours). When there is one, the same button downloads it, checks its signature, installs it and
reopens the app; the gateway keeps running (on Windows it stops for the installation and starts again).

Menu-bar icon: open, start, stop, restart, copy URL, copy key, quit. Closing the window keeps the
app in the menu bar. Shortcuts: ⌘1–⌘5 pages, ⌘R refresh (Ctrl on Windows).

## Build

```bash
cd src-tauri
cargo test
cargo tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}'   # → target/release/bundle/macos/CCGW Panel.app
```

### Release

1. Raise `version` in `src-tauri/tauri.conf.json` and `src-tauri/Cargo.toml`.
2. `./release.sh` builds and signs the Windows installer and the macOS app (Apple silicon) into `dist/`, with
   the `latest.json` the update button reads. It needs cargo-xwin, llvm, nsis and the signing key
   (`~/.tauri/ccgw-panel.key`). Without that key no update reaches the installed apps.
3. `gh release create v<version> dist/*`. Installed apps see it as soon as it is the latest release.

A GUI app starts with launchd's PATH, so the panel asks the login shell for its PATH once and finds `claude`
and `codex` there.

## Testing

- `node test/gateway.mjs`: the gateway and every source against stand-ins for Claude Code, Codex and the APIs.
- `node test/control.mjs`: the commands against a copy of Desktop's folders and stand-ins for claude.ai and
  Google. Neither uses a login or quota, and nothing real is touched.
- `node test/perf.mjs`: how smooth the window is with 20,000 requests on a processor slowed four times (Edge, no window).
  Endless animations may only use `transform` and `opacity`: anything else repaints on every frame.
- `ccgw-panel --selftest` prints the reads the window makes as JSON.
- `CCGW_HOME=<dir>` uses another settings folder, `CCGW_DESKTOP_DIR=<dir>` another Claude Desktop folder (the
  real one is then left alone), `CCGW_BIN=<path>` another program for the jobs. `CCGW_DEBUG=1` logs what
  Claude Code says.
- `CCGW_PANEL_TRACE=1` prints each window call to stderr; `CCGW_PANEL_QUIT_ON_CLOSE=1` quits
  instead of hiding on close.
- WKWebView pauses timers and painting while the window is occluded (another Space, display
  asleep). Run GUI tests with the display awake and the window on screen.
