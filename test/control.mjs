// The control commands (`ccgw-panel --ctl …`) against stand-ins: a copy of Claude
// Desktop's folders, claude.ai, Google and Claude Code. Touches nothing real.
//   cargo build (in src-tauri), then: node test/control.mjs [path to ccgw-panel]
import { execFile, spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const bin = process.argv[2] || path.join(HERE, '../src-tauri/target/debug', process.platform === 'win32' ? 'ccgw-panel.exe' : 'ccgw-panel');
let failed = 0;
const check = (name, ok, extra = '') => { console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${ok ? '' : `  ${typeof extra === 'string' ? extra : JSON.stringify(extra)}`}`); if (!ok) failed++; };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const freePort = () => new Promise((r) => { const s = net.createServer().listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => r(port)); }); });
const read = (f) => JSON.parse(fs.readFileSync(f, 'utf8'));
const write = (f, v) => { fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, typeof v === 'string' ? v : JSON.stringify(v)); };
const cleanup = [];

async function place(config = {}, env = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'ccgw-ctl-')), home = path.join(root, 'home'), desk = path.join(root, 'Claude-3p');
  const port = await freePort();
  write(path.join(home, 'config.json'), { apiKey: 'sk-ccgw-first1', port, claudePath: path.join(HERE, 'gateway.mjs'), warmPool: 0, ...config });
  fs.mkdirSync(desk);
  const vars = { ...process.env, CCGW_HOME: home, FAKE_DIR: home, CCGW_DESKTOP_DIR: desk, CCGW_SKIP_AUTH_CHECK: '1', CCGW_LANG: 'en', ...env };
  const ctl = (...args) => new Promise((r) => execFile(bin, ['--ctl', ...args], { env: vars, timeout: 60_000 }, (e, out, err) => r({ code: e ? e.code ?? -1 : 0, out: out + err })));
  const health = () => fetch(`http://127.0.0.1:${port}/health`).then((r) => r.json(), () => null);
  const config_ = () => read(path.join(home, 'config.json'));
  const official = path.join(desk, 'official', 'Claude-Official');
  cleanup.push(async () => { await ctl('stop'); fs.rmSync(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 }); });
  return { root, home, desk, port, vars, ctl, health, config: config_, official, profile: () => { const m = read(path.join(desk, 'configLibrary/_meta.json')); return { meta: m, file: path.join(desk, 'configLibrary', `${m.appliedId}.json`), ...read(path.join(desk, 'configLibrary', `${m.appliedId}.json`)) }; } };
}
async function serve(handler) {
  const seen = [];
  const s = http.createServer(async (req, res) => {
    const chunks = [];
    for await (const c of req) chunks.push(c);
    const raw = Buffer.concat(chunks), at = { method: req.method, url: req.url, headers: req.headers, raw, text: raw.toString() };
    seen.push(at);
    const [status, body, type = 'application/json'] = handler(at) || [404, {}];
    res.writeHead(status, { 'content-type': type }).end(Buffer.isBuffer(body) ? body : JSON.stringify(body));
  });
  await new Promise((r) => s.listen(0, '127.0.0.1', r));
  s.unref();
  return { seen, url: `http://127.0.0.1:${s.address().port}` };
}

const suites = {
  async gateway() {
    const p = await place();
    const a = await p.ctl('start');
    const h = await p.health();
    check('start brings the gateway up', a.code === 0 && h?.name === 'ccgw' && /^\d+$/.test(fs.readFileSync(path.join(p.home, 'gateway.pid'), 'utf8')), a);
    check('and it outlives the command', (await sleep(500), await p.health()) !== null);
    check('a second start leaves it be', (await p.ctl('start')).out.includes('already running'));
    const list = (key) => fetch(`http://127.0.0.1:${p.port}/v1/models`, { headers: { 'x-api-key': key } }).then((r) => r.status);
    await p.ctl('rotate-key');
    const key = p.config().apiKey;
    const r = await p.ctl('restart');
    check('a new key takes over at the restart', r.code === 0 && key !== 'sk-ccgw-first1' && (await list(key)) === 200 && (await list('sk-ccgw-first1')) === 401, r);
    check('the config stays private and whole', p.config().warmPool === 0 && (process.platform === 'win32' || (fs.statSync(path.join(p.home, 'config.json')).mode & 0o777) === 0o600));
    const s = await p.ctl('stop');
    check('stop ends it', s.code === 0 && (await p.health()) === null && !fs.existsSync(path.join(p.home, 'gateway.pid')), s);
    check('stop again is no error', (await p.ctl('stop')).code === 0);
    const block = net.createServer().listen(p.port, '127.0.0.1');
    await new Promise((x) => block.on('listening', x));
    const b = await p.ctl('start');
    check('a taken port is said, with the log', b.code === 1 && b.out.includes('already in use'), b);
    block.close();
    write(path.join(p.home, 'config.json'), '{broken');
    const c = await p.ctl('provider', 'codex');
    check('a broken config is not written over', c.code === 1 && fs.readFileSync(path.join(p.home, 'config.json'), 'utf8') === '{broken', c);
    const wrong = await p.ctl('nonsense');
    check('an unknown command fails', wrong.code === 1 && wrong.out.includes('nonsense'));
  },

  async sources() {
    const p = await place({}, { DEEPSEEK_API_KEY: '', OPENAI_API_KEY: '' });
    check('a source without its key is refused', (await p.ctl('provider', 'deepseek')).code === 1 && p.config().inferenceProvider === undefined);
    write(path.join(p.home, 'deepseek.key'), 'sk-deep\n');
    write(path.join(p.home, 'config.json'), { ...p.config(), deepseekKeySource: 'saved' });
    check('with one it is chosen', (await p.ctl('provider', 'deepseek')).code === 0 && p.config().inferenceProvider === 'deepseek');
    await p.ctl('provider', 'map', 'deepseek', 'claude-opus-5-5=deepseek-flash', 'claude-sonnet-5=');
    check('map saves what differs from the default', JSON.stringify(p.config().deepseekModelMap) === '{"claude-opus-5-5":"deepseek-flash"}', p.config());
    check('map refuses what it does not know', (await p.ctl('provider', 'map', 'deepseek', 'claude-x=y')).code === 1 && (await p.ctl('provider', 'map', 'deepseek', 'claude-opus-5-5=a b')).code === 1);
    await p.ctl('provider', 'auto', 'on');
    await p.ctl('provider', 'auto', 'order', 'codex,openai,codex');
    check('auto route is set', p.config().autoRoute === true && p.config().autoRouteOrder.join() === 'codex,openai');
    check('auto route refuses an unknown source', (await p.ctl('provider', 'auto', 'order', 'nope')).code === 1);
    await p.ctl('provider', 'auto', 'off');
    check('and is off again', !('autoRoute' in p.config()));
  },

  async desktop() {
    const p = await place();
    const lib = path.join(p.desk, 'configLibrary');
    write(path.join(p.desk, 'claude_desktop_config.json'), { keep: 1, deploymentMode: '1p' });
    write(path.join(lib, '_meta.json'), { appliedId: 'mine', entries: [{ id: 'mine', name: 'Mine' }] });
    write(path.join(lib, 'mine.json'), { a: 1 });
    const a = await p.ctl('desktop', 'open');
    const f = p.profile();
    check('desktop open starts the gateway and applies the profile', a.code === 0 && (await p.health()) && f.inferenceGatewayBaseUrl === `http://127.0.0.1:${p.port}` && f.inferenceGatewayApiKey === 'sk-ccgw-first1', a);
    check('the user\'s own profile and settings stay', read(path.join(lib, 'mine.json')).a === 1 && f.meta.entries.length === 2 && read(path.join(p.desk, 'claude_desktop_config.json')).keep === 1 && read(path.join(p.desk, 'claude_desktop_config.json')).deploymentMode === '3p');
    write(f.file, { ...read(f.file), inferenceGatewayApiKey: 'encrypted-by-desktop', extra: 2 });
    await p.ctl('desktop', 'open');
    check('a key Desktop has encrypted is trusted', read(f.file).inferenceGatewayApiKey === 'encrypted-by-desktop');
    await p.ctl('rotate-key');
    await p.ctl('desktop', 'open');
    check('until the key changes; other settings are kept', read(f.file).inferenceGatewayApiKey === p.config().apiKey && read(f.file).extra === 2);
    write(path.join(p.desk, 'claude_desktop_config.json'), '{broken');
    const b = await p.ctl('desktop', 'gateway');
    check('a Desktop config it cannot read is left alone', b.code === 1 && fs.readFileSync(path.join(p.desk, 'claude_desktop_config.json'), 'utf8') === '{broken', b);
    write(path.join(p.desk, 'claude_desktop_config.json'), { deploymentMode: '3p' });

    write(path.join(p.official, 'config.json'), { lastKnownAccountUuid: 'u', windowSizeWasSignedIn: true });
    const o = await p.ctl('desktop', 'official');
    check('the official Desktop opens in claude.ai mode', o.out.includes('official Claude Desktop open') && (process.platform === 'win32' || read(path.join(p.official + '-3p', 'claude_desktop_config.json')).deploymentMode === '1p'), o);
    write(path.join(p.official, 'config.json'), { lastKnownAccountUuid: 'u', windowSizeWasSignedIn: false });
    let done = false;
    const waiting = p.ctl('desktop', 'official', '--sign-in').then((r) => { done = true; return r; });
    await sleep(1300);
    const early = done;
    write(path.join(p.official, 'config.json'), { lastKnownAccountUuid: 'v', windowSizeWasSignedIn: true });
    const w = await waiting;
    check('signed out, it waits for a real sign-in', !early && w.out.includes('signed in'), w);
    if (process.platform !== 'win32') {
      write(path.join(p.official, 'config.json'), {});
      const c = spawn(bin, ['--ctl', 'desktop', 'official', '--sign-in'], { env: p.vars, stdio: ['ignore', 'pipe', 'pipe'] });
      let said = '';
      c.stdout.on('data', (d) => (said += d));
      const end = new Promise((r) => c.on('exit', r));
      for (let i = 0; i < 100 && !said.includes('Sign in in'); i++) await sleep(50);
      c.kill('SIGINT');
      check('cancelling the wait ends it in good order', (await Promise.race([end, sleep(5000)])) === 0 && said.includes('Stopped waiting'), said);
    }
    write(path.join(p.home, 'mode-hold.json'), { pid: 999_999 });
    write(path.join(p.desk, 'claude_desktop_config.json'), { deploymentMode: '1p' });
    await p.ctl('desktop', 'quit');
    check('a sign-in that was cut off gets gateway mode back', read(path.join(p.desk, 'claude_desktop_config.json')).deploymentMode === '3p' && !fs.existsSync(path.join(p.home, 'mode-hold.json')));
  },

  async connectors() {
    const google = await serve(({ method, url, text, headers }) => {
      if (url.endsWith('/token')) return [200, { access_token: 'at', expires_in: 3600 }];
      if (headers.authorization !== 'Bearer at') return [401, {}];
      const u = new URL(url, 'http://x'), at = u.pathname.replace('/gmail.googleapis.com/gmail/v1/users/me', '');
      if (at === '/messages') return [200, { resultSizeEstimate: 1, messages: [{ id: 'm1' }] }];
      if (at === '/messages/m1') return [200, { id: 'm1', threadId: 't1', snippet: 's', payload: { headers: [{ name: 'Subject', value: 'Chào' }, { name: 'From', value: 'a@b.c' }, { name: 'Message-ID', value: '<1@x>' }], mimeType: 'text/html', body: { data: Buffer.from('<p>Xin <b>chào</b></p>').toString('base64url') } } }];
      if (at === '/drafts' && method === 'POST') return [200, { id: 'd1', message: { id: 'm2', got: JSON.parse(text) } }];
      return [404, { error: { message: 'no' } }];
    });
    const p = await place({}, { CCGW_TEST_GOOGLE: google.url });
    write(path.join(p.home, 'gmail.json'), { clientId: 'c', clientSecret: 's', refreshToken: 'r', email: 'me@example.com' });
    const list = () => p.profile().managedMcpServers;
    await p.ctl('connector', 'add', 'clickup', '--no-restart');
    await p.ctl('connector', 'add', 'Acme', '--url', 'https://mcp.example.com/mcp', '--no-restart');
    check('remote connectors are added', JSON.stringify(list().map((c) => [c.name, c.url, c.oauth])) === '[["clickup","https://mcp.clickup.com/mcp",true],["acme","https://mcp.example.com/mcp",true]]', list());
    check('only over https', (await p.ctl('connector', 'add', 'x', '--url', 'http://a.b')).code === 1 && (await p.ctl('connector', 'add', 'unknown')).code === 1);
    await p.ctl('permissions', 'bypass', 'acme', '--no-restart');
    check('one can run without asking', list()[1].toolPolicy['*'] === 'allow' && !list()[0].toolPolicy);
    await p.ctl('permissions', 'bypass', '--no-restart');
    await p.ctl('connector', 'add', 'linear', '--no-restart');
    check('or all, later ones included', list().every((c) => c.toolPolicy?.['*'] === 'allow') && list().length === 3);
    await p.ctl('permissions', 'ask', '--no-restart');
    check('and ask again', list().every((c) => !c.toolPolicy));
    await p.ctl('connector', 'remove', 'acme', '--no-restart');
    check('remove', list().map((c) => c.name).join() === 'clickup,linear' && (await p.ctl('connector', 'remove', 'acme')).code === 1);

    // The Node ccgw's Gmail connector moves over by itself when the settings are applied.
    const f = p.profile().file;
    write(f, { ...read(f), managedMcpServers: [...list(), { name: 'gmail', transport: 'stdio', command: '/opt/node', args: ['/old/bin/ccgw.mjs', 'gmail', 'mcp'], toolPolicy: { '*': 'allow' } }] });
    await p.ctl('desktop', 'gateway');
    const g = list().find((c) => c.name === 'gmail');
    check('an old Gmail connector is pointed here', g.command === fs.realpathSync(bin) && g.args.join(' ') === '--ctl gmail mcp' && g.toolPolicy['*'] === 'allow', g);
    await p.ctl('connector', 'add', 'gmail', '--official', '--no-restart');
    check('the official Desktop gets a local one, in its own form', Object.keys(read(path.join(p.official, 'claude_desktop_config.json')).mcpServers.gmail).sort().join() === 'args,command,env' && (await p.ctl('connector', 'add', 'clickup', '--official')).code === 1);

    const c = spawn(g.command, g.args, { env: p.vars, stdio: ['pipe', 'pipe', 'inherit'] });
    const answers = new Map();
    readline.createInterface({ input: c.stdout }).on('line', (l) => { const m = JSON.parse(l); answers.get(m.id)?.(m.result ?? m.error); });
    let n = 0;
    const rpc = (method, params) => new Promise((r) => { answers.set(++n, r); c.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: n, method, params }) + '\n'); });
    const hello = await rpc('initialize', { protocolVersion: '2025-06-18' });
    c.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n');
    check('Gmail: says who it is', hello.protocolVersion === '2025-06-18' && hello.instructions.includes('me@example.com'), hello);
    const node = await import(process.env.CCGW_NODE_GMAIL || path.join(HERE, '../../src/gmail.mjs')).catch(() => null);
    const tools = (await rpc('tools/list')).tools;
    if (node) {
      const was = (await node.handle({ id: 1, method: 'tools/list' })).result.tools;
      check('Gmail: the same tools as before', JSON.stringify(sorted(tools)) === JSON.stringify(sorted(was)), tools);
    }
    const call = async (name, args) => { const r = await rpc('tools/call', { name, arguments: args }); return r.isError ? r.content[0].text : JSON.parse(r.content[0].text); };
    check('Gmail: search', (await call('search_messages', { query: 'is:unread' })).messages[0].subject === 'Chào' && google.seen.some((s) => s.url.includes('q=is%3Aunread&maxResults=10')));
    check('Gmail: reads HTML as text', (await call('read_message', { id: 'm1' })).body === 'Xin chào');
    await call('create_draft', { replyToMessageId: 'm1', body: 'thân' });
    const sent = JSON.parse(google.seen.at(-1).text).message, mail = Buffer.from(sent.raw, 'base64url').toString();
    check('Gmail: a reply goes to the sender, in the thread', sent.threadId === 't1' && mail.includes('To: a@b.c') && mail.includes('In-Reply-To: <1@x>') && mail.includes(Buffer.from('Re: Chào').toString('base64')) && mail.endsWith(Buffer.from('thân').toString('base64')), mail);
    check('Gmail: errors come back as such', (await call('read_message', { id: '../x' })).includes('not a Gmail id') && (await call('read_message', { id: 'zz' })).includes('Gmail API 404'));
    const end = new Promise((r) => c.on('exit', r));
    c.stdin.end();
    check('Gmail: ends with its client', (await Promise.race([end, sleep(3000)])) === 0);
  },

  async sync() {
    const chat = { uuid: 'c1', name: 'Hỏi', created_at: '2026-01-01T00:00:00Z', updated_at: '2026-01-02T00:00:00Z', project_uuid: 'p1', current_leaf_message_uuid: 'm2', model: 'claude-x',
      chat_messages: [{ uuid: 'm1', sender: 'human', parent_message_uuid: '0', created_at: '2026-01-01T00:00:00Z', content: [{ type: 'text', text: 'câu hỏi' }] }, { uuid: 'm2', sender: 'assistant', parent_message_uuid: 'm1', created_at: '2026-01-01T00:01:00Z', content: [{ type: 'text', text: 'trả lời' }] }] };
    const docs = [{ uuid: 'd0', file_name: 'note.md', content: 'N' }];
    const ai = await serve(({ method, url, headers, text }) => {
      if (!headers.cookie?.includes('sessionKey=sk-cookie')) return [401, {}];
      const at = url.replace('/api/organizations/org1/', '').split('?')[0];
      if (at === 'chat_conversations') return [200, [chat].map(({ chat_messages, ...c }) => c)];
      if (at === 'chat_conversations/c1') return [200, chat];
      if (at === 'projects') return [200, [{ uuid: 'p1', name: 'Dự án' }]];
      if (at === 'projects/p1') return [200, { uuid: 'p1', name: 'Dự án', prompt_template: 'Be brief.' }];
      if (at === 'projects/p1/docs' && method === 'POST') { const d = { uuid: `d${docs.length}`, ...JSON.parse(text) }; docs.push(d); return [200, d]; }
      if (at === 'projects/p1/docs') return [200, docs];
      if (method === 'DELETE') { docs.splice(docs.findIndex((d) => url.includes(`/docs/${d.uuid}`)), 1); return [200, {}]; }
      if (url.startsWith('/v1/code/sessions')) return [200, { data: [] }];
      return [404, { error: { message: 'nothing here' } }];
    });
    const claude = path.join(os.tmpdir(), `ccgw-brief-${process.pid}.mjs`);
    write(claude, "let t='';for await(const c of process.stdin)t+=c;console.log('### Goal\\nNOTE '+t.includes('làm tiếp'));");
    cleanup.push(() => fs.rmSync(claude, { force: true }));
    const p = await place({}, { CCGW_CLAUDE_AI_URL: ai.url, CCGW_SAFE_STORAGE_PASSWORD: 'x', CCGW_HANDOFF_CLAUDE: claude });
    const base = path.join(p.desk, 'local-agent-mode-sessions', '4160577b', '00000000'), plugin = path.join(p.desk, 'local-agent-mode-sessions', 'skills-plugin', '00000000-0000-4000-8000-000000000001', '4160577b-1111-4111-8111-111111111111');
    fs.mkdirSync(base, { recursive: true });
    write(path.join(plugin, 'skills/x/SKILL.md'), 'x');
    write(path.join(p.desk, 'claude_desktop_config.json'), { deploymentMode: '3p', coworkUserFilesPath: path.join(p.root, 'files') });
    const none = await p.ctl('sync');
    check('sync without a sign-in says so', none.code === 1 && none.out.includes('Cookies'), none);
    const { DatabaseSync } = await import('node:sqlite');
    fs.mkdirSync(p.official, { recursive: true });
    const db = new DatabaseSync(path.join(p.official, 'Cookies'));
    db.exec("create table cookies (host_key text, name text, encrypted_value blob, expires_utc integer); insert into cookies values ('.claude.ai','sessionKey',cast('sk-cookie' as blob),0),('.claude.ai','lastActiveOrg',cast('org1' as blob),0)");
    db.close();
    const a = await p.ctl('sync');
    const state = () => read(path.join(p.home, 'sync.json'));
    const s = state().conversations?.c1?.session, dir = s && path.join(base, s.slice(6, 14));
    check('sync copies the chat, its project and files', a.code === 0 && read(path.join(base, `${s}.json`)).title === 'Hỏi' && read(path.join(base, 'spaces.json')).spaces[0].instructions === 'Be brief.', a);
    const b = await p.ctl('sync');
    check('a second sync copies nothing again', b.code === 0 && fs.readdirSync(base).filter((f) => /^local_.*json$/.test(f)).length === 1, b);
    check('nothing to hand off yet', (await p.ctl('handoff')).out.includes('Nothing to hand off') && ai.seen.every((x) => x.method === 'GET'));

    // Carried on in the gateway: a turn more in the transcript and in the log.
    const find = (d, end) => fs.readdirSync(d, { recursive: true }).map((f) => path.join(d, f)).filter((f) => f.endsWith(end));
    const tr = find(dir, '.jsonl').find((f) => !f.endsWith('audit.jsonl')), last = fs.readFileSync(tr, 'utf8').trim().split('\n').map((l) => JSON.parse(l)).at(-1);
    const more = { ...last, type: 'user', uuid: crypto.randomUUID(), parentUuid: last.uuid ?? null, timestamp: new Date().toISOString(), message: { role: 'user', content: 'làm tiếp phần login' } };
    fs.appendFileSync(tr, JSON.stringify(more) + '\n');
    fs.appendFileSync(path.join(dir, 'audit.jsonl'), JSON.stringify({ type: 'user', uuid: more.uuid, message: more.message }) + '\n');
    const h = await p.ctl('handoff');
    const doc = docs.at(-1);
    check('handoff writes a note into the project it came from', h.code === 0 && doc.file_name.startsWith('Handoff - Hỏi') && doc.content.includes('NOTE true') && doc.content.includes('làm tiếp phần login'), { h, doc });
    check('and not a second time', (await p.ctl('handoff')).out.includes('Nothing to hand off') && docs.length === 2);
    fs.appendFileSync(tr, JSON.stringify({ ...more, uuid: crypto.randomUUID(), parentUuid: more.uuid }) + '\n');
    fs.appendFileSync(path.join(dir, 'audit.jsonl'), JSON.stringify({ type: 'user', uuid: crypto.randomUUID(), message: more.message }) + '\n');
    await p.ctl('handoff');
    check('a newer note takes the place of the old one', docs.length === 2 && docs[0].uuid === 'd0' && docs[1].uuid !== doc.uuid, docs.map((d) => d.file_name));
  },
};
function sorted(v) { return Array.isArray(v) ? v.map(sorted) : v && typeof v === 'object' ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, sorted(v[k])])) : v; }

await Promise.all(Object.entries(suites).map(([name, run]) => run().catch((e) => check(`${name} ran through`, false, e.stack))));
await Promise.all(cleanup.map((f) => f()));
console.log(failed ? `\n${failed} FAILED` : '\nALL PASSED');
process.exit(failed ? 1 : 0);
