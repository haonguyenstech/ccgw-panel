// The gateway against a stand-in for Claude Code: the cases a real model will not show
// on demand. Uses no login and no quota.
//   cargo build (in src-tauri), then: node test/gateway.mjs [path to ccgw-panel]
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const ME = fileURLToPath(import.meta.url);
if (process.argv.includes('--output-format')) await fakeClaude();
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
  const close = (reason) => { event({ type: 'message_delta', delta: { stop_reason: reason, stop_sequence: null }, usage: { output_tokens: 5 } }); event({ type: 'message_stop' }); };
  const result = (o = {}) => say({ type: 'result', subtype: 'success', is_error: false, result: '', ...o });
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
    if (ask === 'silent') { await new Promise((r) => (stopped = r)); return result({ subtype: 'error_during_execution', is_error: true }); }
    if (ask === 'slow') {
      open();
      event({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } });
      let stop = false;
      stopped = () => (stop = true);
      for (let i = 0; !stop && i < 200; i++) { event({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: `${i} ` } }); await sleep(20); }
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

// ---------------------------------------------------------------- the tests

async function tests() {
  const bin = process.argv[2] || path.join(path.dirname(ME), '../src-tauri/target/debug', process.platform === 'win32' ? 'ccgw-panel.exe' : 'ccgw-panel');
  let failed = 0;
  const check = (name, ok, extra = '') => { console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${ok ? '' : `  ${typeof extra === 'string' ? extra : JSON.stringify(extra)}`}`); if (!ok) failed++; };
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const freePort = () => new Promise((r) => { const s = net.createServer().listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => r(port)); }); });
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
    const stop = async () => { if (child.exitCode === null) { child.kill(); await Promise.race([exited, sleep(5000)]); child.kill('SIGKILL'); } };
    return { home, port, base, child, exited, health, post, ask, notes, asked, alive, stop, log: () => log, usage: () => fs.readFileSync(path.join(home, 'usage.jsonl'), 'utf8').trim().split('\n').map((l) => JSON.parse(l)) };
  }
  const user = (content) => ({ role: 'user', content }), assistant = (content) => ({ role: 'assistant', content });
  const tool = (name) => ({ name, input_schema: { type: 'object' } });
  const results = (...ids) => user(ids.map((id) => ({ type: 'tool_result', tool_use_id: id, content: `R-${id}` })));
  // Reads until some text has come, then hangs up.
  const cutOff = async (g, messages, { early = false } = {}) => {
    const ac = new AbortController();
    if (early) (async () => { // once Claude Code has the prompt, before it says anything
      const last = messages.at(-1).content;
      for (let i = 0; i < 400 && g.asked().at(-1)?.prompt !== last; i++) await sleep(25);
      ac.abort();
    })();
    try {
      const r = await g.post('/v1/messages', { model: 'claude-opus-9', stream: true, messages }, { signal: ac.signal });
      let got = '';
      for await (const c of r.body) { got += Buffer.from(c); if ((got.match(/text_delta/g) || []).length > 3) ac.abort(); }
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
      check('SIGTERM ends it and every Claude Code', g.child.signalCode === null && g.alive().length === 0, { signal: g.child.signalCode, alive: g.alive() });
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
      const other = await gateway({ inferenceProvider: 'openai' });
      check('a source it cannot serve yet is refused', other.child.exitCode === 1 && other.log().includes('openai'), other.log());
    },
  };
  await Promise.all(Object.entries(suites).map(([name, run]) => run().catch((e) => check(`${name} ran through`, false, `${e.stack}\n${running.map((c) => `--- pid ${c.pid}, exit ${c.exitCode}\n${c.log?.() ?? ''}`).join('')}`))));
  for (const c of running) if (c.exitCode === null && !c.signalCode) c.kill('SIGKILL'); // a suite that broke off
  for (const h of homes) fs.rmSync(h, { recursive: true, force: true });
  console.log(failed ? `\n${failed} FAILED` : '\nALL PASSED');
  process.exit(failed ? 1 : 0);
}
