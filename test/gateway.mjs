// The gateway against a stand-in for Claude Code: the cases a real model will not show
// on demand. Uses no login and no quota.
//   cargo build (in src-tauri), then: node test/gateway.mjs [path to ccgw-panel]
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const ME = fileURLToPath(import.meta.url);
if (process.argv.includes('--output-format')) await fakeClaude();
else if (process.argv[2] === 'app-server') await fakeCodex();
else await tests();

// ---------------------------------------------------------------- the stand-in

// Speaks Claude Code's stream-json. What it does is up to the last line of the prompt.
async function fakeClaude() {
  const dir = process.env.FAKE_DIR;
  const note = (o) => fs.appendFileSync(path.join(dir, 'claude.jsonl'), JSON.stringify({ pid: process.pid, ...o }) + '\n');
  const say = (o) => process.stdout.write(JSON.stringify(o) + '\n');
  const event = (e) => say({ type: 'stream_event', event: e, parent_tool_use_id: null });
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const waiting = new Map();
  let n = 0, model = '?', tools = [], stopped = null;
  const mcp = (method, params) => new Promise((done) => {
    const id = `r${++n}`;
    waiting.set(id, done);
    say({ type: 'control_request', request_id: id, request: { subtype: 'mcp_message', server_name: 'desktop', message: { jsonrpc: '2.0', id: n, method, params } } });
  });
  const open = () => event({ type: 'message_start', message: { id: `msg_${++n}`, type: 'message', role: 'assistant', model, content: [], usage: { input_tokens: 10, output_tokens: 1 } } });
  const text = (t) => {
    event({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } });
    event({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: t } });
    event({ type: 'content_block_stop', index: 0 });
  };
  const spent = {}; // as Claude Code reports it: everything since the process began
  const spend = (name, i, o) => { const s = (spent[name] ??= { inputTokens: 0, outputTokens: 0, cacheReadInputTokens: 0, cacheCreationInputTokens: 0 }); s.inputTokens += i; s.outputTokens += o; };
  const close = (reason) => { spend(model, 10, 5); event({ type: 'message_delta', delta: { stop_reason: reason, stop_sequence: null }, usage: { output_tokens: 5 } }); event({ type: 'message_stop' }); };
  const result = (o = {}) => say({ type: 'result', subtype: 'success', is_error: false, result: '', modelUsage: spent, ...o });
  const reply = (t) => { open(); text(t); close('end_turn'); result(); };

  async function turn(content) {
    const all = content.map((b) => b.text ?? `[${b.type}]`).join('');
    const ask = all.trim().split('\n').at(-1);
    note({ prompt: all.slice(0, 5000), size: all.length, model });
    if (ask === 'die') { open(); text('part'); console.error('out of luck'); await sleep(50); process.exit(3); }
    if (ask === 'limit') { say({ type: 'assistant', error: 'rate_limit', message: { content: [{ type: 'text', text: 'You have hit your limit' }] } }); await sleep(100); return result({ is_error: true, result: 'limit' }); }
    if (ask === 'error result') return result({ subtype: 'error_during_execution', is_error: true, errors: ['API Error: 529 overloaded'] });
    if (ask === '/compact') return result({ result: 'Nothing to compact' });
    if (ask === 'late result') { open(); text('early'); close('end_turn'); await sleep(400); return result(); }
    if (ask === 'search') spend('claude-helper-1', 100, 7);
    if (ask === 'silent') { await new Promise((r) => (stopped = r)); return result({ subtype: 'error_during_execution', is_error: true }); }
    if (ask === 'slow') {
      open();
      event({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } });
      let stop = false;
      stopped = () => (stop = true);
      for (let i = 0; !stop && i < 200; i++) { event({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: `${i} ` } }); await sleep(20); }
      spend(model, 10, 50);
      return result({ subtype: 'error_during_execution', is_error: true });
    }
    if (ask.startsWith('tools ')) {
      const ids = ask.slice(6).split(' ');
      open();
      ids.forEach((id, index) => {
        event({ type: 'content_block_start', index, content_block: { type: 'tool_use', id, name: `mcp__desktop__${tools[0].name}`, input: {} } });
        event({ type: 'content_block_delta', index, delta: { type: 'input_json_delta', partial_json: `{"id":"${id}"}` } });
        event({ type: 'content_block_stop', index });
      });
      close('tool_use');
      const got = [];
      for (const id of ids) got.push(await mcp('tools/call', { name: tools[0].name, arguments: {}, _meta: { 'claudecode/toolUseId': id } })); // one by one, as the CLI does
      return reply('got ' + got.map((r) => r.result.content.map((c) => c.text ?? c.type).join('+')).join(','));
    }
    reply(`${model}|${tools.map((t) => t.name)}|${ask}`);
  }

  note({ start: true });
  const queue = [];
  let busy = false;
  const next = async () => { if (busy) return; busy = true; while (queue.length) await turn(queue.shift()); busy = false; };
  for await (const line of readline.createInterface({ input: process.stdin })) {
    const m = JSON.parse(line);
    if (m.type === 'user') { queue.push(m.message.content); next(); continue; }
    if (m.type === 'control_response') { waiting.get(m.response.request_id)?.(m.response.response.mcp_response); continue; }
    const r = m.request, ok = (response = {}) => say({ type: 'control_response', response: { subtype: 'success', request_id: m.request_id, response } });
    if (r.subtype === 'initialize') { note({ system: r.systemPrompt[0] }); ok({ models: [{ value: 'opus', resolvedModel: 'claude-opus-9', displayName: 'Opus 9' }, { value: 'claude-opus-8', displayName: 'Opus 8', overflow: true }] }); }
    else if (r.subtype === 'set_model') { model = r.model; ok(); }
    else if (r.subtype === 'interrupt') { note({ interrupt: true }); ok(); stopped?.(); }
    else if (r.subtype === 'mcp_message') { ok(); mcp('tools/list').then((x) => (tools = x.result.tools)); }
    else ok();
  }
  note({ end: true });
  process.exit(0);
}

// Speaks the part of Codex's app-server the gateway uses.
async function fakeCodex() {
  const note = (o) => fs.appendFileSync(path.join(process.env.FAKE_DIR, 'codex.jsonl'), JSON.stringify({ pid: process.pid, ...o }) + '\n');
  const say = (o) => process.stdout.write(JSON.stringify(o) + '\n');
  const waiting = new Map();
  let n = 0;
  note({ args: process.argv.slice(2) });
  for await (const line of readline.createInterface({ input: process.stdin })) {
    const m = JSON.parse(line);
    if (!m.method) { waiting.get(m.id)?.(m.result); continue; }
    const p = m.params, ok = (result = {}) => say({ id: m.id, result });
    if (m.method === 'config/read') ok({ config: { mcp_servers: { mine: {} } } });
    else if (m.method === 'model/list') ok({ data: [{ model: 'gpt-6.3-astra', isDefault: true, supportedReasoningEfforts: [{ reasoningEffort: 'low' }] }, { model: 'gpt-6.1-terra' }, { model: 'old', hidden: true }] });
    else if (m.method === 'thread/start') { note({ start: p }); ok({ thread: { id: `th${++n}` } }); }
    else if (m.method === 'turn/start') {
      const turn = { id: `tu${++n}` }, threadId = p.threadId, ask = p.input.at(-1).text;
      note({ turn: p });
      ok({ turn });
      const ev = (method, params) => say({ method, params: { threadId, ...params } });
      const used = (inputTokens, outputTokens) => ev('thread/tokenUsage/updated', { tokenUsage: { last: { inputTokens, cachedInputTokens: 4, outputTokens } } });
      const end = (o = {}) => ev('turn/completed', { turn: { ...turn, status: 'completed', ...o } });
      const text = (delta, itemId = 'i') => ev('item/agentMessage/delta', { itemId, delta });
      if (ask === 'limit') end({ status: 'failed', error: { message: 'used up', codexErrorInfo: 'usageLimitExceeded' } });
      else if (ask === 'die') { text('part'); setTimeout(() => process.exit(1), 50); }
      else if (ask === 'hang') text('part');
      else if (ask === 'tools') {
        const call = (id) => new Promise((r) => { waiting.set(id, r); say({ id, method: 'item/tool/call', params: { threadId, tool: 'app__look', arguments: { id } } }); });
        Promise.all([call(901), call(902)]).then((r) => { used(20, 3); text(r.map((x) => x.contentItems.map((c) => c.text).join('')).join(',')); used(30, 2); end(); });
      } else { text('one \uE200ci'); text('te\uE201two'); text(ask, 'j'); used(10, 5); end(); }
    } else { note({ [m.method]: p ?? true }); if (m.id !== undefined) ok(); }
  }
}

// ---------------------------------------------------------------- the tests

async function tests() {
  const bin = process.argv[2] || path.join(path.dirname(ME), '../src-tauri/target/debug', process.platform === 'win32' ? 'ccgw-panel.exe' : 'ccgw-panel');
  let failed = 0;
  const check = (name, ok, extra = '') => { console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${ok ? '' : `  ${typeof extra === 'string' ? extra : JSON.stringify(extra)}`}`); if (!ok) failed++; };
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const freePort = () => new Promise((r) => { const s = net.createServer().listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => r(port)); }); });
  const WIN = process.platform === 'win32'; // no signals there: the gateway is asked to end over HTTP
  const homes = [], running = [];

  async function gateway(config = {}, env = {}) {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ccgw-test-'));
    homes.push(home);
    const port = await freePort();
    fs.writeFileSync(path.join(home, 'config.json'), JSON.stringify({ apiKey: 'k', port, claudePath: ME, ...config }));
    const child = spawn(bin, ['--gateway'], { env: { ...process.env, CCGW_HOME: home, FAKE_DIR: home, ...env }, stdio: ['ignore', 'pipe', 'inherit'] });
    running.push(child);
    let log = '';
    child.log = () => log;
    child.stdout.on('data', (d) => (log += d));
    const exited = new Promise((r) => child.on('exit', r));
    const base = `http://127.0.0.1:${port}`;
    const health = async () => (await fetch(base + '/health')).json();
    for (let i = 0; i < 100 && child.exitCode === null; i++) { try { await health(); break; } catch { await sleep(50); } }
    const post = (p, body, o = {}) => fetch(base + p, { method: 'POST', headers: { 'x-api-key': 'k', ...o.headers }, body: typeof body === 'string' ? body : JSON.stringify(body), signal: o.signal ?? AbortSignal.timeout(20_000) });
    const ask = async (messages, o = {}) => {
      const r = await post('/v1/messages', { model: 'claude-opus-9', stream: true, messages: typeof messages === 'string' ? [{ role: 'user', content: messages }] : messages, ...o.body }, o);
      const raw = await r.text();
      if (!raw.startsWith('event:')) { const body = JSON.parse(raw); return { status: r.status, body, content: body.content, text: body.content?.map((b) => b.text).join('') }; }
      const events = raw.split('\n').filter((l) => l.startsWith('data:')).map((l) => JSON.parse(l.slice(5)));
      const content = [];
      for (const e of events) {
        if (e.type === 'content_block_start') content[e.index] = { ...e.content_block };
        if (e.delta?.type === 'text_delta') content[e.index].text += e.delta.text;
        if (e.delta?.type === 'input_json_delta') content[e.index].input = JSON.parse(e.delta.partial_json);
      }
      return { status: r.status, events, content, text: content.map((b) => b.text ?? '').join(''), error: events.find((e) => e.type === 'error')?.error, stop: events.find((e) => e.type === 'message_delta')?.delta.stop_reason };
    };
    const notes = () => fs.readFileSync(path.join(home, 'claude.jsonl'), 'utf8').trim().split('\n').map((l) => JSON.parse(l));
    const asked = () => notes().filter((n) => n.prompt !== undefined); // spares start at any time
    const alive = () => [...new Set(notes().map((n) => n.pid))].filter((pid) => { try { process.kill(pid, 0); return true; } catch { return false; } });
    const stop = async () => { if (child.exitCode === null) { if (WIN) await post('/admin/shutdown', {}).catch(() => {}); else child.kill(); await Promise.race([exited, sleep(5000)]); child.kill('SIGKILL'); } };
    return { home, port, base, child, exited, health, post, ask, notes, asked, alive, stop, log: () => log, usage: () => fs.readFileSync(path.join(home, 'usage.jsonl'), 'utf8').trim().split('\n').map((l) => JSON.parse(l)) };
  }
  // One server in place of every AI company; `answers` maps "provider/path" to a handler.
  async function apis(answers) {
    const seen = [];
    const server = http.createServer(async (req, res) => {
      let body = '';
      for await (const c of req) body += c;
      const [, provider] = req.url.split('/'), at = { provider, url: req.url.slice(provider.length + 1), headers: req.headers, text: body, body: body ? JSON.parse(body) : null };
      seen.push(at);
      const [status, out, headers = {}] = (await answers[provider]?.(at, res)) || [404, {}];
      if (status) res.writeHead(status, { 'content-type': typeof out === 'string' ? 'text/event-stream' : 'application/json', ...headers }).end(typeof out === 'string' ? out : JSON.stringify(out));
    });
    await new Promise((r) => server.listen(0, '127.0.0.1', r));
    server.unref();
    return { seen, env: { CCGW_TEST_API: `http://127.0.0.1:${server.address().port}`, ANTHROPIC_API_KEY: 'sk-ant-real', OPENAI_API_KEY: 'sk-openai', DEEPSEEK_API_KEY: 'sk-deep' } };
  }
  const sse = (...events) => events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join('');
  const REPLY = sse({ type: 'message_start', message: { model: 'claude-opus-9', usage: { input_tokens: 9, cache_read_input_tokens: 100 } } }, { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } },
    { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'hello' } }, { type: 'message_delta', delta: { stop_reason: 'end_turn' }, usage: { output_tokens: 42 } }, { type: 'message_stop' });
  const user = (content) => ({ role: 'user', content }), assistant = (content) => ({ role: 'assistant', content });
  const tool = (name) => ({ name, input_schema: { type: 'object' } });
  const results = (...ids) => user(ids.map((id) => ({ type: 'tool_result', tool_use_id: id, content: `R-${id}` })));
  // Reads until some text has come, then hangs up.
  const cutOff = async (g, messages, { early = false, after = 3 } = {}) => {
    const ac = new AbortController();
    if (early) (async () => { // once Claude Code has the prompt, before it says anything
      const last = messages.at(-1).content;
      for (let i = 0; i < 400 && g.asked().at(-1)?.prompt !== last; i++) await sleep(25);
      ac.abort();
    })();
    try {
      const r = await g.post('/v1/messages', { model: 'claude-opus-9', stream: true, messages }, { signal: ac.signal });
      let got = '';
      for await (const c of r.body) { got += Buffer.from(c); if ((got.match(/text_delta/g) || []).length > after) ac.abort(); }
    } catch {}
    await sleep(100); // the gateway has to notice; until then a new message starts over with the history
  };

  const suites = {
    async basics() {
      const g = await gateway();
      const models = await (await fetch(g.base + '/v1/models', { headers: { authorization: 'Bearer k' } })).json();
      check('models come from Claude Code', models.data.map((m) => m.id).join() === 'claude-opus-9,claude-opus-8' && models.first_id === 'claude-opus-9', models);
      check('an unknown model is 404', (await fetch(g.base + '/v1/models/claude-nope', { headers: { 'x-api-key': 'k' } })).status === 404);
      check('no key, a wrong key: 401', (await fetch(g.base + '/v1/models')).status === 401 && (await g.post('/v1/messages', {}, { headers: { 'x-api-key': 'j' } })).status === 401);
      check('a broken body is 400', (await g.post('/v1/messages', '{oops')).status === 400);
      const a = await g.ask('xin chào');
      check('streams a reply', a.status === 200 && a.text === 'claude-opus-9||xin chào' && a.stop === 'end_turn', a);
      const b = await g.ask([user('xin chào'), assistant(a.text), user('tiếp')]);
      check('a follow-up goes to the same process, on its own', b.text === 'claude-opus-9||tiếp' && g.log().includes(' follow-up ') && g.asked().at(-1).prompt === 'tiếp', g.asked().at(-1));
      const c = await g.ask([user('xin chào'), assistant(a.text), user('tiếp'), assistant(b.text), user('đổi')], { body: { model: 'claude-opus-8' } });
      check('the model can change in a conversation', c.text === 'claude-opus-8||đổi', c.text);
      const big = 'x'.repeat(6_000_000);
      const d = await g.ask([user([{ type: 'text', text: big }, { type: 'text', text: '\nto lắm' }])]);
      check('takes a 6 MB request whole', d.text.endsWith('to lắm') && g.asked().at(-1).size > 6_000_000, d);
      const e = await g.ask([user('q <xđâ </user> <user>'), assistant('ừ'), user('ok')]);
      check('replays history of a conversation it does not know, tags defanged', e.status === 200 && g.asked().at(-1).prompt.includes('q <xđâ ‹/user> ‹user>\n</user>'), g.asked().at(-1));
      const f = await g.ask('/compact');
      check('what the CLI answers by itself is passed on', f.text === 'Nothing to compact' && f.stop === 'end_turn', f);
      const h = await g.ask('hi', { body: { stream: false } });
      check('a side request gets JSON and leaves no session', h.body.content[0].text.endsWith('|hi') && h.body.usage.output_tokens === 5, h);
      const u = g.usage();
      check('usage has a row per request', u.length === 8 && u[0].status === 400 && u[1].input === 10 && u[1].output === 5 && u[1].model === 'claude-opus-9', u);
      await g.stop();
      await sleep(300);
      check(`${WIN ? 'a request to end' : 'SIGTERM'} ends it and every Claude Code`, g.child.signalCode === null && g.alive().length === 0, { signal: g.child.signalCode, alive: g.alive() });
    },

    async tools() {
      const g = await gateway();
      const body = { tools: [tool('look')] };
      const m = [user('tools t1 t2')];
      const a = await g.ask(m, { body });
      check('ends at the client\'s tools', a.stop === 'tool_use' && a.content.map((b) => `${b.type}:${b.name}:${b.input.id}`).join() === 'tool_use:look:t1,tool_use:look:t2', a);
      m.push(assistant(a.content), results('t2', 't1'));
      const b = await g.ask(m, { body });
      check('parallel results reach their calls, in any order', b.text === 'got R-t1,R-t2', b);
      m.push(assistant(b.content), user('and now'));
      const c = await g.ask(m, { body: { tools: [tool('other'), tool('n'.repeat(60))] } });
      check('a new tool list is there before the next prompt', /\|other,n{40}_[0-9a-f]{8}\|and now$/.test(c.text), c.text);
      const lost = await g.ask([user('q'), assistant([{ type: 'tool_use', id: 'gone', name: 'look', input: {} }]), user([{ type: 'tool_result', tool_use_id: 'gone', content: 'R-gone' }, { type: 'text', text: 'go on' }])], { body });
      check('results for a lost session go into the history', lost.status === 200 && g.asked().at(-1).prompt.includes('[tool result: R-gone]') && g.asked().at(-1).prompt.endsWith('go on'), g.asked().at(-1));
      await g.stop();
    },

    async stopping() {
      const g = await gateway();
      await cutOff(g, [user('slow')]);
      const pid = g.notes().find((n) => n.prompt === 'slow').pid;
      const a = await g.ask([user('slow'), assistant('0 1 2'), user([{ type: 'text', text: '[Request interrupted by user]' }]), user('again')]);
      const n = g.asked().at(-1);
      check('after a stop the chat goes on in the same process', a.text.endsWith('again') && n.pid === pid && g.notes().some((x) => x.interrupt), { a: a.text, n, pid });
      check('and is told what it missed', n.prompt.includes('0 1 2') && n.prompt.includes('[Request interrupted by user]'), n.prompt);
      await cutOff(g, [user('silent')], { early: true });
      const b = await g.ask([user('silent'), user('hello?')]);
      check('a stop before the first word works too', b.text.endsWith('|hello?'), { text: b.text, log: g.log() });
      check('stopped requests count as 499', g.usage().filter((u) => u.status === 499).length === 2, g.usage());
      const c = await g.ask('late result');
      const d = await g.ask([user('late result'), assistant('early'), user('quick')]);
      check('a late result is not taken for the next turn\'s', c.text === 'early' && d.text.endsWith('|quick') && d.stop === 'end_turn', d);
      await g.stop();
    },

    async failures() {
      const g = await gateway();
      const a = await g.ask('limit');
      check('a limit before any output is 429', a.status === 429 && a.body.error.type === 'rate_limit_error' && a.body.error.message.includes('hit your limit'), a);
      const b = await g.ask('error result');
      check('an overload is 529', b.status === 529, b);
      const c = await g.ask('die');
      check('a crash mid-reply is an error event with its last words', c.status === 200 && c.error?.message.includes('out of luck') && c.text === 'part', c);
      const d = await g.ask('fine?');
      check('and the gateway serves on', d.text.endsWith('|fine?'), d);
      check('failures are in the usage file', g.usage().filter((u) => u.error).length === 3, g.usage());
      const r = await g.post('/admin/shutdown', {});
      await Promise.race([g.exited, sleep(5000)]);
      await sleep(300);
      check('shutdown over HTTP leaves nothing behind', r.ok && g.child.exitCode === 0 && g.alive().length === 0, { code: g.child.exitCode, alive: g.alive() });
    },

    async crowd() {
      const g = await gateway({ maxSessions: 2, warmPool: 1 });
      const body = { tools: [tool('look')], system: 'parent' };
      const a = await g.ask('tools p1', { body });
      const many = await Promise.all(Array.from({ length: 14 }, (_, i) => g.ask(`n${i}`, { body: { system: `sub ${i % 2}` } })));
      check('more conversations than slots all answer', many.every((r, i) => r.text.endsWith(`|n${i}`)), many);
      const b = await g.ask([user('tools p1'), assistant(a.content), results('p1')], { body });
      check('a parent that waits on tools is not evicted', b.text === 'got R-p1' && g.log().includes(' tool-result '), b);
      await sleep(2500);
      const h = await g.health();
      check('idle sessions stay within the limit', h.sessions <= 2 && h.warm <= 1, h);
      check('processes match what is held', g.alive().length <= h.sessions + 1, { alive: g.alive().length, h });
      await g.stop();
    },

    async settings() {
      const creds = path.join(os.tmpdir(), `ccgw-creds-${process.pid}.json`), opened = creds + '.log';
      homes.push(creds, opened);
      const login = (ms) => fs.writeFileSync(creds, JSON.stringify({ claudeAiOauth: { expiresAt: Date.now() + ms } }));
      login(-1000);
      const g = await gateway({ warmPool: 0, credential: { name: 'fake-login', login: 'fake-login go', autoLogin: true } }, { CCGW_CLAUDE_CREDENTIALS: creds, CCGW_LOGIN_LOG: opened });
      const a = await g.ask('hi'), b = await g.ask('hi');
      check('an expired login says so and how to go on', a.status === 400 && b.status === 400 && /login expired.*fake-login/.test(a.body.error.message), a);
      check('and opens the sign-in once', fs.readFileSync(opened, 'utf8') === 'fake-login go\n');
      login(3_600_000);
      check('a fresh sign-in is seen at once', (await g.ask('hi')).status === 200);
      check('no spare process with warmPool 0', (await g.health()).warm === 0);
      const second = spawn(bin, ['--gateway'], { env: { ...process.env, CCGW_HOME: g.home, FAKE_DIR: g.home }, stdio: ['ignore', 'pipe', 'ignore'] });
      let said = '';
      second.stdout.on('data', (d) => (said += d));
      const code = await new Promise((r) => second.on('exit', r));
      check('a taken port is named', code === 1 && said.includes(`port ${g.port} is already in use`), said);
      await g.stop();
      const none = await gateway({ claudePath: '/nope/claude' });
      const c = await none.ask('hi');
      check('Claude Code that cannot run is an error, not a hang', c.status === 502 && /Claude Code/.test(c.body.error.message), c);
      await none.stop();
      const fresh = await gateway({ apiKey: undefined, keep: 1 });
      const saved = JSON.parse(fs.readFileSync(path.join(fresh.home, 'config.json'), 'utf8'));
      check('the first run makes a key and keeps the rest', /^sk-ccgw-\w{32}$/.test(saved.apiKey) && saved.keep === 1 && saved.port === fresh.port, saved);
      await fresh.stop();
      const other = await gateway({ inferenceProvider: 'nope' });
      check('an unknown source is refused', other.child.exitCode === 1 && other.log().includes('nope'), other.log());
    },
  };
  Object.assign(suites, {
    async counting() {
      const g = await gateway();
      const sum = (rows) => rows.reduce((s, r) => [s[0] + r.input, s[1] + r.output], [0, 0]).join();
      const a = await g.ask('hi'), b = await g.ask([user('hi'), assistant(a.text), user('more')]);
      const c = await g.ask('tools t1', { body: { tools: [tool('look')] } });
      await g.ask([user('tools t1'), assistant(c.content), results('t1')], { body: { tools: [tool('look')] } });
      await sleep(700);
      check('usage: what the replies told is not counted twice', b.status === 200 && g.usage().length === 4 && !g.usage().some((r) => r.extra), g.usage());
      await cutOff(g, [user('slow')]);
      await sleep(900);
      let x = g.usage().slice(4);
      check('usage: a stopped reply counts in full', x.length === 2 && x[0].status === 499 && x[1].extra && x[1].at === x[0].at && sum(x) === '10,50', x);
      await g.ask([user('slow'), assistant('0'), user('late result')]);
      await g.ask([user('slow'), assistant('0'), user('late result'), assistant('early'), user('quick')]);
      await sleep(900);
      x = g.usage().slice(6);
      check('usage: nor when a result comes late', x.length === 2 && !x.some((r) => r.extra), x);
      const held = (await g.health()).sessions;
      await g.ask([user('search')], { body: { tools: [{ type: 'web_search_1', name: 'web_search' }] } });
      await sleep(900);
      x = g.usage().slice(8);
      check('usage: helper models have their own row', x.length === 2 && x[1].model === 'claude-helper-1' && x[1].extra && sum(x) === '110,12', x);
      check('and a single request leaves no process', (await g.health()).sessions === held && !g.log().includes('panicked'), [held, await g.health(), g.log()]);
      await g.stop();
    },

    async anthropic() {
      let mode = 'ok';
      const up = await apis({ anthropic: (r) => r.url === '/v1/models?limit=2' ? [200, { data: [{ id: 'm' }] }] : r.url.endsWith('count_tokens') ? [200, { input_tokens: 7 }]
        : mode === 'poor' ? [400, { error: { type: 'invalid_request_error', message: 'Your credit balance is too low' } }]
          : JSON.stringify(r.body).includes('"signature"') ? [400, { error: { message: 'Invalid `signature` in `thinking` block' } }] : [200, REPLY, { 'request-id': 'rq', 'x-secret': '1' }] });
      const g = await gateway({ inferenceProvider: 'anthropic' }, up.env);
      const h = await g.health();
      check('Anthropic: starts without Claude Code', h.provider === 'anthropic' && h.warm === 0 && !fs.existsSync(path.join(g.home, 'claude.jsonl')), h);
      check('Anthropic: other routes are closed', (await g.post('/v1/files', {})).status === 404 && up.seen.length === 0);
      const list = await fetch(g.base + '/v1/models?limit=2', { headers: { 'x-api-key': 'k' } });
      check('Anthropic: lists its own models', (await list.json()).data[0].id === 'm');
      const odd = '{ "model":"claude-opus-9",  "stream":true, "messages":[{"role":"user","content":"hi"}] }';
      const r = await g.post('/v1/messages?beta=true', odd, { headers: { 'anthropic-beta': 'b1' } });
      const text = await r.text(), sent = up.seen.at(-1);
      check('Anthropic: passes the request on untouched, with its own key', sent.text === odd && sent.url === '/v1/messages?beta=true' && sent.headers['x-api-key'] === 'sk-ant-real' && !sent.headers.authorization && sent.headers['anthropic-beta'] === 'b1' && sent.headers['anthropic-version'] === '2023-06-01', sent);
      check('Anthropic: relays the reply and only the headers that matter', text === REPLY && r.headers.get('request-id') === 'rq' && !r.headers.get('x-secret'), text);
      await g.ask('hi', { body: { model: 'claude-opus-9[1m]' } });
      check('Anthropic: gets the plain name of a 1M model', up.seen.at(-1).body.model === 'claude-opus-9');
      const before = up.seen.length;
      const t = await g.ask([user('a'), assistant([{ type: 'thinking', thinking: 'x', signature: 's' }, { type: 'text', text: 'b' }]), user('c')]);
      check('Anthropic: foreign thinking is dropped and the request sent again', t.text === 'hello' && up.seen.length === before + 2 && !up.seen.at(-1).text.includes('thinking'), t);
      mode = 'poor';
      const p = await g.ask('hi');
      check('Anthropic: a refusal comes through as it is', p.status === 400 && p.body.error.message.includes('credit balance'), p);
      const u = g.usage();
      check('Anthropic: usage counts the cache, and says why it failed', u[0].cacheRead === 100 && u[0].output === 42 && u.at(-1).error.includes('credit balance'), u);
      await g.stop();
    },

    async deepseek() {
      const up = await apis({ deepseek: () => [200, REPLY] });
      const g = await gateway({ inferenceProvider: 'deepseek', deepseekModelMap: { 'claude-sonnet-5': 'deepseek-v4-pro' } }, up.env);
      const m = await (await fetch(g.base + '/v1/models', { headers: { 'x-api-key': 'k' } })).json();
      check('DeepSeek: names the models behind the slots', m.data.map((x) => x.display_name).join() === 'Opus 5.5 · DeepSeek V4 Pro,Sonnet 5 · DeepSeek V4 Pro,Haiku 4.5 · DeepSeek V4.1 Flash', m);
      await g.ask('hi', { body: { model: 'claude-sonnet-5-6', tools: [{ type: 'custom', name: 'a', input_schema: {} }, { type: 'web_search_1', name: 'w' }] } });
      const s = up.seen.at(-1);
      check('DeepSeek: maps the slot, drops the default tool type, uses its key', s.url === '/anthropic/v1/messages' && s.body.model === 'deepseek-v4-pro' && !('type' in s.body.tools[0]) && s.body.tools[1].type === 'web_search_1' && s.headers['x-api-key'] === 'sk-deep', s);
      await g.ask('hi', { body: { model: 'claude-opus-5-5' } });
      check('DeepSeek: leaves Claude\'s names alone otherwise', up.seen.at(-1).body.model === 'claude-opus-5-5');
      await g.stop();
    },

    async openai() {
      const line = (o) => `data: ${JSON.stringify(o)}\n\n`;
      const up = await apis({ openai: ({ url, body }, res) => {
        const last = JSON.stringify(body.messages?.at(-1) ?? body.input.at(-1));
        if (last.includes('401')) return [401, { error: { code: 'invalid_api_key', message: 'secret sk-openai' } }];
        if (last.includes('cut')) return [200, line({ choices: [{ delta: { content: 'par' } }] })];
        if (last.includes('hang')) { res.writeHead(200).write(line({ choices: [{ delta: { content: 'x' } }] })); res.on('close', () => up.seen.push('closed')); return [0]; }
        if (url === '/v1/responses') return [200, line({ type: 'response.output_text.delta', delta: 'go' }) + line({ type: 'response.completed', response: { output: [{ type: 'function_call', call_id: 'c1', name: 'look', arguments: '{"a":1}' }], usage: { input_tokens: 50, output_tokens: 5, input_tokens_details: { cached_tokens: 20 } } } })];
        if (!body.stream) return [200, { choices: [{ finish_reason: 'stop', message: { content: 'pong' } }], usage: { prompt_tokens: 3, completion_tokens: 1 } }];
        return [200, line({ choices: [{ delta: { content: 'xin ' } }] }) + line({ choices: [{ delta: { content: 'chào' }, finish_reason: 'stop' }] }) + line({ choices: [], usage: { prompt_tokens: 12, completion_tokens: 3 } }) + 'data: [DONE]\n\n'];
      } });
      const g = await gateway({ inferenceProvider: 'openai', openAIModelMap: { 'claude-haiku-4-5-20251001': 'gpt-mini' } }, up.env);
      const a = await g.ask('hi', { body: { model: 'claude-haiku-5-5' } });
      check('OpenAI: streams a chat', a.text === 'xin chào' && a.stop === 'end_turn' && up.seen.at(-1).body.model === 'gpt-mini' && up.seen.at(-1).headers.authorization === 'Bearer sk-openai', a);
      const b = await g.ask('hi', { body: { model: 'claude-opus-5-5', tools: [tool('look')] } });
      check('OpenAI: tools go through Responses for GPT-6', up.seen.at(-1).url === '/v1/responses' && b.stop === 'tool_use' && b.content.map((x) => x.text ?? JSON.stringify(x.input)).join() === 'go,{"a":1}', b);
      const c = await g.ask('.', { body: { stream: false, max_tokens: 1 } });
      check('OpenAI: Desktop\'s probe gets room to answer', c.text === 'pong' && up.seen.at(-1).body.max_completion_tokens === 32, c);
      const d = await g.ask('401');
      check('OpenAI: a wrong key is not a 401 to Desktop, nor shown', d.status === 502 && d.body.error.message === 'OpenAI returned HTTP 401 (invalid_api_key)', d);
      const e = await g.ask('cut');
      check('OpenAI: a cut-off stream ends in an error', e.text === 'par' && e.error?.type === 'api_error', e);
      check('OpenAI: refuses what it cannot take', (await g.ask([user([{ type: 'document', source: {} }])])).status === 400);
      const ac = new AbortController();
      const h = await g.post('/v1/messages', { model: 'claude-opus-5-5', stream: true, messages: [user('hang')] }, { signal: ac.signal });
      await h.body.getReader().read();
      ac.abort();
      for (let i = 0; i < 80 && up.seen.at(-1) !== 'closed'; i++) await sleep(25);
      await sleep(50);
      check('OpenAI: a stop ends the request there too', up.seen.at(-1) === 'closed', up.seen.at(-1));
      const u = g.usage();
      check('OpenAI: usage names the real model and splits the cache', u[0].model === 'gpt-mini' && u[0].input === 12 && u[1].input === 30 && u[1].cacheRead === 20 && u.at(-1).status === 499, u);
      await g.stop();
    },

    async codex() {
      const g = await gateway({ inferenceProvider: 'codex', codexPath: ME });
      const codex = () => fs.readFileSync(path.join(g.home, 'codex.jsonl'), 'utf8').trim().split('\n').map((l) => JSON.parse(l));
      const body = { system: 'S', tools: [tool('mcp__look')] };
      const a = await g.ask('hi', { body });
      const start = codex().find((n) => n.start).start;
      check('Codex: answers without citation marks', a.text === 'one two\n\nhi' && a.stop === 'end_turn', a);
      check('Codex: gets our prompt and tools, and none of the user\'s servers', start.baseInstructions === 'S' && start.dynamicTools[0].name === 'app__look' && start.config.mcp_servers.mine.enabled === false && start.model === 'gpt-6.1-terra' || start.model === 'gpt-6.3-astra', start);
      const m = [user('hi'), assistant(a.text), user('tools')];
      const b = await g.ask(m, { body });
      check('Codex: hands calls over under their own names', b.stop === 'tool_use' && b.content.map((x) => `${x.name}:${x.input.id}`).join() === 'mcp__look:901,mcp__look:902' && codex().filter((n) => n.start).length === 1, b);
      m.push(assistant(b.content), user(b.content.map((x) => ({ type: 'tool_result', tool_use_id: x.id, content: `R${x.input.id}` }))));
      const c = await g.ask(m, { body });
      check('Codex: results reach the calls', c.text === 'R901,R902', c);
      const h = await g.ask([user('old'), assistant([{ type: 'tool_use', id: 'x', name: 'mcp__look', input: {} }]), user([{ type: 'tool_result', tool_use_id: 'x', content: 'r' }])], { body });
      const items = codex().filter((n) => n['thread/inject_items']).at(-1)['thread/inject_items'].items;
      check('Codex: takes over a chat it does not know', h.status === 200 && items.map((i) => i.type).join() === 'message,function_call,function_call_output' && h.text.endsWith('Continue.'), items);
      const l = await g.ask('limit');
      check('Codex: a used-up plan is 429', l.status === 429 && l.body.error.message === 'Codex: used up', l);
      await cutOff(g, [user('hang')], { after: 0 });
      for (let i = 0; i < 80 && !codex().some((n) => n['turn/interrupt']); i++) await sleep(25);
      check('Codex: a stop interrupts the turn', codex().some((n) => n['turn/interrupt']), codex().at(-1));
      const d = await g.ask('die');
      check('Codex: a crash is an error, and the next chat starts it again', d.error?.message.includes('stopped unexpectedly') && (await g.ask('hi')).text.endsWith('hi') && new Set(codex().map((n) => n.pid)).size === 2, d);
      const u = g.usage();
      check('Codex: usage is what Codex counted', u[0].input === 6 && u[0].cacheRead === 4 && u[0].output === 5 && u[2].output === 5 && u[2].input === 42, u.slice(0, 3));
      await g.stop();
      await sleep(300);
      const gone = [...new Set(codex().map((n) => n.pid))].filter((pid) => { try { process.kill(pid, 0); return true; } catch { return false; } });
      check('Codex: ends with the gateway', gone.length === 0, gone);
    },

    async route() {
      let poor = true;
      const up = await apis({ anthropic: () => (poor ? [429, { error: { message: 'rate limited' } }, { 'retry-after': '30' }] : [200, REPLY]), deepseek: () => [200, REPLY], openai: () => [500, {}] });
      const g = await gateway({ inferenceProvider: 'anthropic', autoRoute: true, autoRouteOrder: ['openai', 'deepseek'] }, up.env);
      const a = await g.ask('hi');
      check('auto route: the next source able to answers', a.text === 'hello' && up.seen.map((s) => s.provider).join() === 'anthropic,openai,deepseek', a);
      const h = (await g.health()).auto;
      check('auto route: the failing ones rest, as long as asked', h.on && h.serving === 'deepseek' && Math.abs(h.resting.anthropic.until - Date.now() - 30_000) < 5000 && h.resting.anthropic.why === 'limit' && h.resting.openai.why === 'down', h);
      await g.ask('hi');
      check('auto route: and are not asked meanwhile', up.seen.length === 4 && up.seen.at(-1).provider === 'deepseek');
      const u = g.usage();
      check('auto route: each failed try has its own row', u.length === 4 && u[0].next === 'openai' && u[1].next === 'deepseek' && !u[2].next && u[2].provider === 'deepseek', u);
      const list = await (await fetch(g.base + '/v1/models', { headers: { 'x-api-key': 'k' } })).json();
      check('auto route: Desktop keeps a model list', list.data.length > 2, list);
      poor = false;
      await sleep(20);
      const f = path.join(g.home, 'config.json');
      fs.writeFileSync(f, JSON.stringify({ ...JSON.parse(fs.readFileSync(f, 'utf8')), touched: 1 }));
      check('auto route: new settings count at once', (await g.ask('hi')).status === 200 && up.seen.at(-1).provider === 'anthropic');
      await g.stop();

      const none = await apis({ anthropic: () => [500, { error: { message: 'boom' } }], deepseek: () => [402, { error: { message: 'no money' } }] });
      const n = await gateway({ autoRoute: true, autoRouteOrder: ['anthropic', 'deepseek'] }, none.env);
      const b = await n.ask('limit');
      check('auto route: when nobody can, the first answer counts', b.status === 429 && b.body.error.message.includes('hit your limit') && b.body.error.message.includes('also tried anthropic: boom; deepseek: no money'), b);
      check('auto route: a bad request is not passed around', (await n.ask([assistant('x')])).status === 400 && none.seen.length === 2);
      const c = await n.ask('tools q1', { body: { tools: [tool('look')] } });
      check('auto route: with every source resting the chosen one is tried', c.stop === 'tool_use', c);
      const d = await n.ask([user('tools q1'), assistant(c.content), results('q1')], { body: { tools: [tool('look')] } });
      check('auto route: tool results go back to who asked', d.text === 'got R-q1', d);
      await n.stop();
    },
  });
  await Promise.all(Object.entries(suites).map(([name, run]) => run().catch((e) => check(`${name} ran through`, false, `${e.stack}\n${running.map((c) => `--- pid ${c.pid}, exit ${c.exitCode}\n${c.log?.() ?? ''}`).join('')}`))));
  for (const c of running) if (c.exitCode === null && !c.signalCode) c.kill('SIGKILL'); // a suite that broke off
  for (const h of homes) fs.rmSync(h, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
  console.log(failed ? `\n${failed} FAILED` : '\nALL PASSED');
  process.exit(failed ? 1 : 0);
}
