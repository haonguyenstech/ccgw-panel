// How smooth the window is with a lot of data on a slow computer: Edge without a window,
// stand-in backend, processor slowed four times.  node test/perf.mjs [web folder]
// Fails when something takes longer than its budget (ms).
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const web = path.resolve(process.argv[2] || path.join(path.dirname(fileURLToPath(import.meta.url)), '../web'));
const EDGE = process.env.EDGE || { darwin: '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge', win32: 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe' }[process.platform] || 'microsoft-edge';
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.woff2': 'font/woff2', '.svg': 'image/svg+xml' };
const site = http.createServer((q, r) => { const f = path.join(web, q.url === '/' ? 'index.html' : decodeURI(q.url.split('?')[0])); fs.readFile(f, (e, b) => (e ? r.writeHead(404).end() : r.writeHead(200, { 'content-type': TYPES[path.extname(f)] || 'application/octet-stream' }).end(b))); });
await new Promise((r) => site.listen(0, '127.0.0.1', r));
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ccgw-perf-'));
const edge = spawn(EDGE, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${dir}`, '--no-first-run', '--window-size=1240,900', 'about:blank'], { stdio: 'ignore' });
const end = (code) => { edge.kill(); site.close(); setTimeout(() => { try { fs.rmSync(dir, { recursive: true, force: true }); } catch {} process.exit(code); }, 400); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let port;
for (let i = 0; i < 100 && !port; i++) { await sleep(100); try { port = fs.readFileSync(path.join(dir, 'DevToolsActivePort'), 'utf8').split('\n')[0]; } catch {} }
const target = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((t) => t.type === 'page');
const ws = new WebSocket(target.webSocketDebuggerUrl), waiting = new Map();
await new Promise((r) => (ws.onopen = r));
const errors = [];
let n = 0;
ws.onmessage = ({ data }) => { const m = JSON.parse(data); if (m.id) { waiting.get(m.id)(m); waiting.delete(m.id); } else if (m.method === 'Runtime.exceptionThrown') errors.push(m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text); };
const cdp = (method, params = {}) => new Promise((r) => { waiting.set(++n, (m) => r(m.result ?? m)); ws.send(JSON.stringify({ id: n, method, params })); });
const run = async (js) => { const r = await cdp('Runtime.evaluate', { expression: `(async()=>{${js}})()`, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description); return r.result?.value; };
// SHOTS=folder keeps a picture of each page.
const shot = async (name) => { if (process.env.SHOTS) fs.writeFileSync(path.join(process.env.SHOTS, name + '.png'), Buffer.from((await cdp('Page.captureScreenshot')).data, 'base64')); };
const metrics = async () => Object.fromEntries((await cdp('Performance.getMetrics')).metrics.map((m) => [m.name, m.value]));

// The backend: 20,000 requests, 4,000 log lines, a gateway that is up.
const backend = () => {
  const T0 = Date.now() - 20 * 86_400_000, src = ['claude', 'codex', 'openai', 'deepseek', 'anthropic'];
  const rows = Array.from({ length: 20_000 }, (_, i) => JSON.stringify({ at: T0 + i * 86_000, provider: src[i % 7 % 5], model: `model-${i % 9}`, input: i % 900, output: i % 300, cacheRead: i * 7 % 90_000, cacheWrite: 0, ms: 900 + i % 4000, status: i % 41 ? 200 : 429, ...(i % 41 ? {} : { error: 'rate limited' }) })).join('\n') + '\n';
  const line = (i) => `${new Date(T0 + i * 1000).toISOString()} s${i} follow-up model=claude-opus-5-5 msgs=${i} tools=24 stream=true ${i % 50 ? '' : 'error: x'}`;
  const lines = Array.from({ length: 4000 }, (_, i) => line(i)).join('\n') + '\n';
  const calls = (window.calls = {}), on = {};
  let logs = 4000;
  window.newLine = false;
  window.emit = (name, payload) => on[name]?.({ payload });
  const replies = {
    snapshot: () => ({ running: true, version: '0.4.0', pid: 9, sessions: 3, warm: 2, counts: true, auto: { on: false }, autoRoute: true, autoOrder: null, port: 8787, baseUrl: 'http://127.0.0.1:8787', apiKey: 'sk-ccgw-0123456789abcdef0123456789abcdef', provider: 'claude', providerLabel: 'Claude Code', runningProvider: 'claude', openaiKey: true, anthropicKey: true, deepseekKey: true, codexKey: true, credential: null, configPath: '/x/config.json' }),
    topology: () => ({ desktopMode: 'gateway', desktopProfile: 'applied', mainRunning: true, officialRunning: false, supported: true }),
    desktop_state: () => ({ mode: 'gateway', officialRunning: false, officialSignedIn: true, supported: true }),
    usage_since: ({ offset }) => [rows.length, offset < rows.length ? rows : '', false],
    log_tail: () => [lines.length, lines], log_since: ({ offset }) => (window.newLine ? [offset + 1, line(logs++) + '\n', false] : [offset, '', false]),
    models: () => Array.from({ length: 6 }, (_, i) => ({ id: `m${i}`, name: `Model ${i}` })), app_version: () => '0.4.0', check_update: () => null, set_prefs: () => null, read_key: () => 'sk-ant-0123456789abcdef0123456789abcdef',
    source_models: ({ provider }) => ({ slots: ['opus', 'sonnet', 'haiku'].map((t) => ({ id: `claude-${t}`, name: t, tier: t, default: 'd', model: 'd' })), models: Array.from({ length: provider === 'openai' ? 80 : 5 }, (_, i) => `gpt-${i}`) }),
    chat_send: ({ id }) => new Promise((r) => { window.finish = (text) => r({ text, inputTokens: 1, outputTokens: 2, firstMs: 1, totalMs: 2, stopReason: 'end_turn' }); window.chatId = id; }),
  };
  window.__TAURI__ = { core: { invoke: async (c, a = {}) => { calls[c] = (calls[c] || 0) + 1; await null; if (!replies[c]) throw `no ${c}`; return replies[c](a); } }, event: { listen: async (n, f) => { on[n] = f; } } };
  window.long = [];
  new PerformanceObserver((l) => l.getEntries().forEach((e) => window.long.push(e.duration))).observe({ entryTypes: ['longtask'] });
};
await cdp('Performance.enable'); await cdp('Runtime.enable'); await cdp('Page.enable');
await cdp('Emulation.setCPUThrottlingRate', { rate: 4 });
await cdp('Page.addScriptToEvaluateOnNewDocument', { source: `(${backend})()` });

const results = [];
const note = (name, value, budget, unit = 'ms') => results.push({ name, value: Math.round(value * 10) / 10, budget, unit });
const HELP = `const frame = () => new Promise((r) => requestAnimationFrame(() => { const c = new MessageChannel(); c.port1.onmessage = r; c.port2.postMessage(0); }));
  const timed = async (f) => { await frame(); const t = performance.now(); await f(); await frame(); return performance.now() - t; };
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));`;
// Longest time the page was stuck while f ran.
const stuck = `const stuck = async (f) => { await wait(60); window.long.length = 0; await f(); await wait(60); return Math.max(0, ...window.long); };`;
try {
  const t0 = Date.now();
  await cdp('Page.navigate', { url: `http://127.0.0.1:${site.address().port}/` });
  for (;;) { await sleep(25); if (await run(`return document.querySelector('#splash')?.hidden === true && !!window.calls?.topology`)) break; if (Date.now() - t0 > 20_000) throw new Error('never loaded'); }
  note('start: until the window can be used', Date.now() - t0, 1600);
  await sleep(1500);

  let a = await metrics();
  await sleep(6000);
  let b = await metrics();
  note('idle: main thread', ((b.TaskDuration - a.TaskDuration) / 6) * 100, 6, '%');
  note('idle: style recalculations per second', (b.RecalcStyleCount - a.RecalcStyleCount) / 6, 4, '/s');
  note('idle: layouts per second', (b.LayoutCount - a.LayoutCount) / 6, 2, '/s');
  // What only the compositor has to do is cheap; anything else paints every frame.
  const moving = await run(`return document.getAnimations().filter((x) => x.playState === 'running' && x.effect.getComputedTiming().iterations === Infinity).length`);
  if (moving < 3) throw new Error(`the map stands still: ${moving} animations`);
  const heavy = await run(`const cheap = new Set(['transform', 'opacity', 'offset', 'computedOffset', 'easing', 'composite']);
    return document.getAnimations().filter((x) => x.playState === 'running' && x.effect.getComputedTiming().iterations === Infinity)
      .flatMap((x) => [...new Set(x.effect.getKeyframes().flatMap(Object.keys))].filter((k) => !cheap.has(k)).map((k) => (x.animationName || 'anim') + ':' + k))`);
  note(`idle: endless animations that repaint ${heavy.join(' ')}`, heavy.length, 0, '');

  for (const p of ['provider', 'playground', 'usage', 'logs', 'overview', 'logs', 'overview']) {
    note(`open ${p}`, await run(`${HELP}${stuck} return stuck(async () => { document.querySelector('.nav [data-page=${p}]').click(); await wait(350); })`), p === 'usage' || p === 'logs' ? 160 : 100);
    await sleep(process.env.SHOTS ? 500 : 0);
    await shot(p);
  }
  // The same menu entry again and again: nothing may move or load.
  const again = await run(`${HELP} const b = document.querySelector('.nav [data-page=usage]'), page = document.querySelector('#page-usage'); b.click(); await wait(700);
    let entrances = 0, changes = 0; const n = JSON.stringify(window.calls), on = () => entrances++;
    page.addEventListener('animationstart', on); const seen = new MutationObserver((l) => (changes += l.length)); seen.observe(page, { subtree: true, childList: true, attributes: true });
    for (let i = 0; i < 12; i++) { b.click(); await wait(60); }
    page.removeEventListener('animationstart', on); seen.disconnect(); return [entrances, changes, n === JSON.stringify(window.calls) ? 0 : 1];`);
  note('same menu entry 12 times: entrances played again', again[0], 0, '');
  note('same menu entry 12 times: changes to the page', again[1], 0, '');
  const hop = await run(`${HELP} await wait(600); let n = 0; const on = () => n++; document.addEventListener('animationstart', on);
    for (let i = 0; i < 12; i++) { document.querySelector('.nav [data-page=' + (i % 2 ? 'usage' : 'provider') + ']').click(); await wait(60); }
    document.removeEventListener('animationstart', on); await wait(600); const cards = document.querySelector('#page-provider').childElementCount; return [n, cards];`);
  note('from menu to menu 12 times fast: entrances after the first', Math.max(0, hop[0] - hop[1]), 0, '');
  await run(`document.querySelector('.nav [data-page=logs]').click()`);
  await sleep(400);
  const rows = await run(`${HELP} const box = document.querySelector('#reqRows').closest('.reqs'), n = () => document.querySelectorAll('#reqRows .rq').length, a = n();
    for (let i = 0; i < 4; i++) { box.scrollTop = box.scrollHeight; await wait(150); } const b = n(); box.scrollTop = 0; return [a, b];`);
  if (!(rows[0] >= 60 && rows[1] > rows[0] + 200)) throw new Error(`scrolling adds no older requests: ${rows}`);
  note('logs: type in the filter', await run(`${HELP}${stuck} const i = document.querySelector('#logFilter'); return stuck(async () => { for (const c of ['m', 'mo', 'model-3', '']) { i.value = c; i.dispatchEvent(new Event('input')); await wait(250); } })`), 130);
  note('logs: open the system log', await run(`${HELP}${stuck} return stuck(async () => { document.querySelector('#logView [data-view=system]').click(); await wait(300); })`), 160);
  const log = await run(`${HELP} const el = document.querySelector('#log'), n = () => el.childElementCount, a = n();
    const was = el.children[20].textContent; const at = el.children[20].getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop - 390; el.scrollTop = 390; await wait(200); const now = [...el.children].findIndex((x) => x.textContent === was), top = el.children[now].getBoundingClientRect().top - el.getBoundingClientRect().top;
    const b = n(); el.scrollTop = el.scrollHeight; return [a, b, Math.abs(top - at)];`);
  if (!(log[1] >= log[0] + 300 && log[2] < 3)) throw new Error(`older log lines come in wrong: ${log}`);
  a = await metrics();
  await run(`window.newLine = true`); await sleep(4000);
  b = await metrics();
  await run(`window.newLine = false`);
  await shot('system');
  note('logs: follow a line a second', ((b.TaskDuration - a.TaskDuration) / 4) * 1000, 60, 'ms/s');
  await run(`document.querySelector('#logView [data-view=requests]').click(); document.querySelector('.nav [data-page=usage]').click()`);
  await sleep(300);
  note('usage: all time', await run(`${HELP}${stuck} return stuck(async () => { document.querySelector('#usageRange [data-range=all]').click(); await wait(300); })`), 200);

  await run(`document.querySelector('.nav [data-page=playground]').click()`);
  await sleep(400);
  const chat = await run(`${HELP}${stuck}
    document.querySelector('#pgInput').value = 'hi'; document.querySelector('#pgForm').requestSubmit();
    await wait(100);
    let text = '';
    const part = (i) => i % 40 === 0 ? '\\n\\n## Heading ' + i + '\\n\\n' : i % 97 === 0 ? '\\n\\n\`\`\`js\\nlet a = ' + i + ';\\n\`\`\`\\n\\n' : 'some **bold** words and \`code\` that go on for a while ';
    const worst = await stuck(async () => { for (let i = 1; i <= 900; i++) { const p = part(i); text += p; window.emit('chat', { id: window.chatId, text: p }); if (i % 3 === 0) await wait(8); } });
    window.finish(text); await wait(500);
    return [worst, document.querySelector('#pgLog .msg.ai .msg-text').textContent.length, text.length];`);
  note(`playground: a ${Math.round(chat[2] / 1000)} KB reply coming in`, chat[0], 90);
  if (chat[1] < chat[2] * 0.8) throw new Error(`the reply was cut: ${chat}`);
  await shot('chat');
  note('change the language', await run(`${HELP}${stuck} return stuck(async () => { document.querySelector('#langSeg button:not(.on)').click(); await wait(300); })`), 160);
  const calls = await run(`return window.calls`);
  await run(`for (let i = 0; i < 3; i++) { document.querySelector('.nav [data-page=provider]').click(); document.querySelector('.nav [data-page=usage]').click(); }`);
  await sleep(300);
  note('keys: model lists asked for again on coming back', (await run(`return window.calls.source_models`)) - calls.source_models, 0, '');
} catch (e) { console.error(e); errors.push(e.message); }
let bad = errors.length;
for (const r of results) { const ok = r.value <= r.budget; if (!ok) bad++; console.log(`${ok ? 'PASS' : 'FAIL'}  ${String(r.value).padStart(7)} ${r.unit.padEnd(5)} (≤ ${r.budget})  ${r.name}`); }
for (const e of errors) console.log(`FAIL  ${e}`);
console.log(bad ? `\n${bad} FAILED` : '\nALL PASSED');
end(bad ? 1 : 0);
