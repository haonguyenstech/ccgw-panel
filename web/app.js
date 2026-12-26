'use strict';

scanText(document.body); // before anything below writes text of its own

const T = window.__TAURI__;
const invoke = (cmd, args) => T.core.invoke(cmd, args);
const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];

// Each page: title and subtitle for every Desktop it applies to.
const PAGES = {
  overview: {
    gateway: ['Tổng quan', 'Trạng thái ccgw và đường đi của bản Gateway'],
    official: ['Tổng quan', 'Trạng thái và đường đi của bản Official'],
  },
  provider: { gateway: ['Key và model', 'API key của từng nguồn và model thay cho model Claude'] },
  account: { official: ['Tài khoản', 'Đăng nhập claude.ai của bản Official'] },
  // Off for now. To bring Connectors back, restore this entry.
  // connectors: { gateway: ['Connectors', 'Công cụ MCP của bản Gateway'], official: ['Connectors', 'Công cụ MCP của bản Official'] },
  playground: { gateway: ['Playground', 'Chat thử qua ccgw để biết nguồn AI có trả lời không'] },
  usage: { gateway: ['Thống kê', 'Token và số yêu cầu đã đi qua ccgw'] },
  logs: { gateway: ['Nhật ký', 'Từng yêu cầu đi qua ccgw, cập nhật trực tiếp'] },
};
// Where the settings page of one Desktop leads on the other.
const TWIN = { provider: 'account', account: 'provider' };
const PROVIDER_LABEL = { claude: 'Claude Code', codex: 'Codex CLI', anthropic: 'Anthropic API', openai: 'OpenAI API', deepseek: 'DeepSeek' };
// Sources that use a sign-in on this Mac instead of an API key.
const SIGNED_IN = ['claude', 'codex'];
const LOCAL_PRESETS = ['gmail'];

const MAC = /Mac/.test(navigator.platform);
document.body.dataset.os = MAC ? 'mac' : 'other';

const state = { snap: null, page: 'overview', scope: 'gateway', job: null };

// ---------------------------------------------------------------- helpers

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
// Enough of a key to recognise it, never enough to use it.
const mask = (k) => (!k ? '–' : k.length < 24 ? `${k.slice(0, 3)}••••••${k.slice(-2)}` : `${k.slice(0, 10)}••••••${k.slice(-4)}`);

let toastTimer;
function toast(msg, bad = false) {
  const t = $('#toast');
  t.textContent = msg;
  t.classList.toggle('bad', bad);
  t.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.remove('show'), bad ? 4200 : 2200);
}

function confirmBox(text, { yes = L`Tiếp tục`, danger = false } = {}) {
  return new Promise((resolve) => {
    const m = $('#modal');
    $('#modalText').textContent = text;
    const y = $('#modalYes');
    y.textContent = yes;
    y.classList.toggle('danger', danger);
    m.hidden = false;
    y.focus();
    const done = (v) => {
      m.hidden = true;
      y.onclick = $('#modalNo').onclick = m.onclick = document.onkeydown = null;
      bindKeys();
      resolve(v);
    };
    y.onclick = () => done(true);
    $('#modalNo').onclick = () => done(false);
    m.onclick = (e) => { if (e.target === m) done(false); };
    document.onkeydown = (e) => { if (e.key === 'Escape') done(false); if (e.key === 'Enter') done(true); };
  });
}

// ---------------------------------------------------------------- jobs

const pending = new Map(); // id → lines that arrived before invoke returned
let jobWaiter = null;

T.event.listen('job', ({ payload }) => {
  if (state.job?.id === payload.id) appendJob(payload.line);
  else (pending.get(payload.id) || pending.set(payload.id, []).get(payload.id)).push(payload.line);
});
T.event.listen('job-done', ({ payload }) => {
  if (state.job?.id === payload.id) finishJob(payload);
  else pending.set('done:' + payload.id, payload);
});

function appendJob(line) {
  state.job.lines.push(line);
}

// The control the user clicked shows the loading state; there is no log panel.
let trigger = null;
const busyHost = (el) => el.closest('.switch-label') || el;
document.addEventListener('pointerdown', (e) => {
  const el = e.target.closest('button, input, label.switch-label');
  if (el && !el.closest('#modal, .nav')) trigger = busyHost(el);
}, true);
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter' && e.key !== ' ') return;
  const el = document.activeElement;
  if (!el || el.closest('#modal')) return;
  trigger = el.form?.querySelector('[type=submit]') || busyHost(el);
}, true);

function setBusy(el, on) {
  document.body.classList.toggle('busy', on);
  if (!el) return;
  el.classList.toggle('loading', on);
  el.setAttribute('aria-busy', String(on));
}

/** Runs a control command (src-tauri/src/control) and resolves with { code, lines } when it exits. */
async function run(args) {
  if (typeof args === 'string') args = args.split(' ');
  if (state.job && !state.job.done) {
    toast(L`Đang chạy một lệnh khác, đợi xong đã`, true);
    return { code: -1, lines: [] };
  }
  const el = trigger?.isConnected ? trigger : null;
  setBusy(el, true);
  let id;
  try {
    id = await invoke('run', { args });
  } catch (e) {
    state.job = null;
    setBusy(el, false);
    toast(errText(e), true);
    return { code: -1, lines: [] };
  }
  state.job = { id, args, lines: [], done: false, el };
  for (const l of pending.get(id) || []) appendJob(l);
  pending.delete(id);
  const result = new Promise((resolve) => (jobWaiter = resolve));
  const early = pending.get('done:' + id);
  if (early) { pending.delete('done:' + id); finishJob(early); }
  return result;
}

/** What a finished command did, in the app's language. Others show the command's own last line. */
function doneText(args) {
  const [a, b, c] = args;
  if (a === 'start') return L`Đã bật ccgw`;
  if (a === 'stop') return L`Đã tắt ccgw`;
  if (a === 'restart') return L`Đã khởi động lại ccgw`;
  if (a === 'provider' && b === 'auto') return c === 'on' ? L`Đã bật tự chuyển nguồn` : c === 'off' ? L`Đã tắt tự chuyển nguồn` : L`Đã lưu thứ tự nguồn`;
  if (a === 'provider') return b === 'map' ? L`Đã lưu map model` : L`Đã đổi nguồn`;
  if (a !== 'desktop') return '';
  if (b === 'open') return L`Đã mở bản Gateway`;
  if (b === 'quit') return L`Đã đóng bản Gateway`;
  if (b === 'gateway') return L`Đã áp dụng cài đặt vào Claude Desktop`;
  return b === 'official' && c !== '--sign-in' ? (c === 'quit' ? L`Đã đóng bản Official` : L`Đã mở bản Official`) : '';
}

function finishJob({ code, cancelled }) {
  const job = state.job;
  job.done = true;
  setBusy(job.el, false);
  const last = [...job.lines].reverse().find((l) => l.trim()) || '';
  if (cancelled) toast(L`Đã huỷ lệnh`);
  else if (code === 0) toast(doneText(job.args) || last.replace(/^[✓●○\s]+/, '') || L`Xong`);
  else toast(last.replace(/^[✗\s]+/, '') || L`Lỗi (mã ${code})`, true);
  refreshAll();
  const w = jobWaiter;
  jobWaiter = null;
  w?.({ code, lines: job.lines });
}

/** Buttons with data-run="desktop open" (and optional data-confirm). */
document.addEventListener('click', async (e) => {
  const b = e.target.closest('[data-run]');
  if (!b) return;
  if (b.dataset.confirm && !(await confirmBox(b.dataset.confirm))) return;
  // Without a session, opening the official Desktop waits for a sign-in: do that where it can be followed.
  if (b.dataset.run === 'desktop official' && topo.signedIn === false) return signIn();
  run(b.dataset.run);
});

// ---------------------------------------------------------------- snapshot / overview

/** `quiet`: a look every now and then, which leaves the page alone when nothing changed. */
async function refreshSnap(quiet = false) {
  try {
    const snap = await invoke('snapshot'), sig = JSON.stringify(snap);
    if (quiet && sig === state.sig) return;
    [state.snap, state.sig] = [snap, sig];
  } catch (e) {
    console.error(e);
    return;
  }
  renderSnap();
  renderMap();
  if (state.page === 'playground') loadPlayground();
}

/** Sidebar footer, scope dots and the hero: what the chosen Desktop is doing now. */
function renderStatus() {
  const s = state.snap, t = topo.t;
  if (!s) return;
  const official = state.scope === 'official', open = t?.officialRunning, signed = topo.signedIn;
  const on = official ? !!open : s.running;
  $('#scope [data-scope=gateway] .sd').classList.toggle('on', s.running);
  $('#scope [data-scope=official] .sd').classList.toggle('on', !!open);
  $('#scope [data-scope=gateway]').title = s.running ? L`ccgw đang chạy` : L`ccgw đã tắt`;
  $('#scope [data-scope=official]').title = open ? L`Bản Official đang mở` : L`Bản Official đang đóng`;

  // A closed window is a normal state, not a fault: grey, where a stopped ccgw is red.
  const pill = $('#pill');
  pill.className = 'pill ' + (on ? 'is-on' : official ? '' : 'is-off');
  $('#heroRing').className = 'ring ' + (on ? 'on' : official ? '' : 'off');
  let title, meta, actions;
  if (official) {
    const acc = signed == null ? '' : signed ? L`Đã đăng nhập claude.ai` : L`Chưa đăng nhập claude.ai`;
    $('.pill-text', pill).textContent = open ? L`Đang mở` : L`Đã đóng`;
    $('#sideMeta').textContent = signed === false ? L`chưa đăng nhập` : 'claude.ai';
    title = open ? L`Bản Official đang mở` : L`Bản Official đang đóng`;
    meta = acc || L`Claude Desktop thường, dùng tài khoản claude.ai`;
    actions = signed === false ? `<button class="primary" data-page-link="account">${L`Đăng nhập`}</button>`
      : open ? `<button class="ghost" data-run="desktop official quit">${L`Đóng`}</button><button class="primary" data-run="desktop official">${L`Hiện cửa sổ`}</button>`
        : `<button class="primary" data-run="desktop official">${L`Mở bản Official`}</button>`;
  } else {
    $('.pill-text', pill).textContent = s.running ? L`Đang chạy` : L`Đã tắt`;
    $('#sideMeta').textContent = s.running ? `v${s.version} · :${s.port}` : L`cổng ${s.port}`;
    title = s.running ? L`ccgw đang chạy` : L`ccgw đã tắt`;
    meta = s.running
      ? `v${s.version}${s.pid ? ' · pid ' + s.pid : ''} · ${PROVIDER_LABEL[s.runningProvider] || s.runningProvider}`
      : L`Claude Desktop ở chế độ gateway sẽ không trả lời được cho tới khi bật lại`;
    actions = s.running
      ? `<button class="ghost" data-act="stop">${L`Tắt`}</button><button class="ghost" data-act="restart">${L`Khởi động lại`}</button>`
      : `<button class="primary" data-act="start">${L`Bật ccgw`}</button>`;
  }
  $('#heroTitle').textContent = title;
  $('#heroMeta').textContent = meta;
  if ($('#heroActions').dataset.v !== actions) {
    $('#heroActions').innerHTML = actions;
    $('#heroActions').dataset.v = actions;
  }
}

/** The gateway's own Claude Desktop: the same row of buttons the Official one has. */
function renderDesk() {
  const s = state.snap, t = topo.t;
  if (!s || !t) return;
  const open = t.mainRunning, ready = t.desktopMode === 'gateway' && t.desktopProfile === 'applied';
  $('#deskRing').className = 'ring ' + (open ? 'on' : '');
  if (!$('#deskRing').childElementCount) $('#deskRing').innerHTML = IC.desktop;
  $('#deskTitle').textContent = open ? L`Claude bản Gateway đang mở` : open === false ? L`Claude bản Gateway đang đóng` : L`Claude bản Gateway`;
  $('#deskMeta').textContent = !s.running ? L`Mở sẽ bật luôn ccgw` : ready ? L`Chat qua ccgw, đã nhận đúng cài đặt` : L`Mở sẽ áp dụng luôn cài đặt của ccgw`;
  const switching = open && !ready ? ` data-confirm="${esc(L`Claude Desktop sẽ đóng rồi mở lại ở chế độ Gateway. Tiếp tục?`)}"` : '';
  const actions = open
    ? `<button class="ghost" data-run="desktop quit" data-confirm="${esc(L`Đóng Claude bản Gateway? Việc đang chạy dở trong đó sẽ dừng. ccgw vẫn chạy.`)}">${L`Đóng`}</button><button class="primary" data-run="desktop open"${switching}>${L`Hiện cửa sổ`}</button>`
    : `<button class="primary" data-run="desktop open">${L`Mở bản Gateway`}</button>`;
  if ($('#deskActions').dataset.v !== actions) $('#deskActions').innerHTML = $('#deskActions').dataset.v = actions;
}

// ---------------------------------------------------------------- auto route

const clock = (ms) => timeOf(ms).slice(0, 5);
const WHY = { limit: 'hết hạn mức', credit: 'hết tiền', auth: 'mất đăng nhập hoặc sai key', down: 'không phản hồi', model: 'không có model này' };
const whyText = (r) => tr(WHY[r.why] || WHY.down);
/** The source answering now: a stand-in while the chosen one rests. */
const servingNow = (s) => (s.running && s.auto?.on && s.auto.serving) || s.runningProvider || s.provider;

/** Every source in the order tried, the chosen one first; those left out come last. */
function autoList(s) {
  const chosen = s.runningProvider || s.provider, order = (s.autoOrder || SRC).filter((id) => SRC.includes(id) && id !== chosen);
  return [{ id: chosen, chosen: true, in: true }, ...order.map((id) => ({ id, in: true })), ...SRC.filter((id) => id !== chosen && !order.includes(id)).map((id) => ({ id }))];
}
function renderAuto() {
  const s = state.snap;
  if (!s) return;
  if (!$('#auto').classList.contains('saving')) $('#autoOn').checked = s.autoRoute;
  const list = autoList(s), n = list.filter((x) => x.in).length;
  const html = !s.autoRoute ? '' : `${s.running && !s.auto ? `<div class="banner warn"><span>${L`ccgw đang chạy bản cũ, chưa tự chuyển được. Khởi động lại để dùng.`}</span><button class="ghost sm" data-act="restart">${L`Khởi động lại`}</button></div>` : ''}
    <ol class="auto-list">${list.map((x, i) => {
    const p = PROV(s, x.id), rest = s.auto?.resting?.[x.id], serving = s.running && s.auto?.on && s.auto.serving === x.id;
    const paid = !SIGNED_IN.includes(x.id);
    const st = !p.key ? (paid ? L`Chưa có key, bỏ qua` : L`Chưa đăng nhập, bỏ qua`) : rest ? L`${whyText(rest)}, thử lại lúc ${clock(rest.until)}` : serving ? L`Đang trả lời` : x.in ? L`Sẵn sàng` : L`Không dùng`;
    return `<li class="${x.in ? '' : 'out'}${p.key ? '' : ' nokey'}" data-id="${x.id}"><span class="auto-n">${x.in ? i + 1 : '–'}</span>
      <span class="auto-name"><strong>${esc(p.title)}</strong><small>${x.chosen ? L`Nguồn chính, đổi trên sơ đồ` : paid ? L`tính tiền theo token` : esc(p.via)}</small></span>
      <span class="auto-st ${!p.key ? '' : rest ? 'bad' : serving ? 'ok' : ''}">${st}</span>
      ${x.chosen ? '<span></span><span></span>' : `<span class="auto-move">${x.in ? `<button class="icon-btn sm" data-up title="${esc(L`Ưu tiên hơn`)}" aria-label="${esc(L`Ưu tiên hơn`)}: ${esc(p.title)}" ${i < 2 ? 'disabled' : ''}>${IC.up}</button><button class="icon-btn sm" data-down title="${esc(L`Để sau`)}" aria-label="${esc(L`Để sau`)}: ${esc(p.title)}" ${i === n - 1 ? 'disabled' : ''}>${IC.down}</button>` : ''}</span>
      <input type="checkbox" class="switch" data-in ${x.in ? 'checked' : ''} aria-label="${esc(L`Cho ${p.title} trả lời thay`)}">`}</li>`;
  }).join('')}</ol>`;
  if ($('#autoBody').dataset.v !== html) $('#autoBody').innerHTML = $('#autoBody').dataset.v = html;
}
async function saveAuto(args, el) {
  $('#auto').classList.add('saving');
  trigger = el;
  await run(['provider', 'auto', ...args]);
  $('#auto').classList.remove('saving');
  await refreshSnap(); // shows what was really saved, also after a failure
}
$('#autoOn').addEventListener('change', (e) => saveAuto([e.target.checked ? 'on' : 'off'], null));
function changeOrder(id, change) {
  const ids = autoList(state.snap).filter((x) => x.in).map((x) => x.id);
  change(ids, ids.indexOf(id));
  return saveAuto(['order', ids.join(',')], null);
}
$('#autoBody').addEventListener('click', (e) => {
  const b = e.target.closest('[data-up], [data-down]'), id = b?.closest('li').dataset.id;
  if (!b) return;
  const d = 'up' in b.dataset ? -1 : 1;
  changeOrder(id, (ids, at) => { ids.splice(at, 1); ids.splice(at + d, 0, id); }).then(() => {
    const row = $(`#autoBody li[data-id="${id}"]`);
    (row && ($(`${d < 0 ? '[data-up]' : '[data-down]'}:not(:disabled)`, row) || $('button:not(:disabled)', row)))?.focus({ preventScroll: true });
  });
});
$('#autoBody').addEventListener('change', (e) => {
  if (!e.target.matches('[data-in]')) return;
  const { id } = e.target.closest('li').dataset;
  changeOrder(id, (ids, at) => (at < 0 ? ids.push(id) : ids.splice(at, 1)));
});

function renderSnap() {
  const s = state.snap;
  if (!s) return;
  renderStatus();
  renderDesk();
  renderAuto();

  $('#stSessions').textContent = s.running ? s.sessions : '–';
  $('#stProvider').textContent = PROVIDER_LABEL[s.provider] || s.provider;
  $('#stPort').textContent = s.port;
  $('#cUrl').textContent = s.baseUrl;
  $('#cKey').textContent = shownKeys.has('gateway') ? s.apiKey : mask(s.apiKey);

  if (state.page === 'provider') renderProvider();
  if (state.page === 'usage') $('#usageOld').hidden = !s.running || s.counts;
}

// ---------------------------------------------------------------- connection map
//
// Two lanes, read left to right: where a chat typed in each Claude Desktop goes.
// Gateway lane: Desktop → ccgw (this Mac) → provider → AI server.
// Official lane: the claude.ai-signed-in Desktop → claude.ai, never through ccgw.

const IC = {
  up: '<svg viewBox="0 0 24 24"><path d="M6 14.500l6-6 6 6"/></svg>',
  down: '<svg viewBox="0 0 24 24"><path d="M6 9.500l6 6 6-6"/></svg>',
  eye: '<svg viewBox="0 0 24 24"><path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg>',
  eyeOff: '<svg viewBox="0 0 24 24"><path d="M4 4l16 16M10 5.2A9.6 9.6 0 0 1 12 5c6.4 0 10 7 10 7a17 17 0 0 1-3.2 4M6.3 6.8A16.600 16.600 0 0 0 2 12s3.600 7 10 7c1.700 0 3.200-.5 4.500-1.200M9.900 9.900a3 3 0 0 0 4.200 4.200"/></svg>',
  check: '<svg viewBox="0 0 24 24"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg>',
  plug: '<svg viewBox="0 0 24 24"><path d="M9 7V3M15 7V3M7 7h10v4a5 5 0 0 1-10 0V7zM12 16v5"/></svg>',
  copy: '<svg viewBox="0 0 24 24"><rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M15.5 5.500v-.5a1.500 1.500 0 0 0-1.500-1.500H6A1.500 1.500 0 0 0 4.500 5v8A1.500 1.500 0 0 0 6 14.500h.5"/></svg>',
  desktop: '<svg viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>',
  ccgw: '<svg class="logo" viewBox="0 0 24 24"><path class="c1" pathLength="1" d="M16.4 5.4A8.4 8.4 0 1 0 16.4 18.6"/><path class="c2" pathLength="1" d="M13.9 8.9A4.2 4.2 0 1 0 13.9 15.1"/><path class="route" pathLength="1" d="M11.4 12H19"/><circle class="end" cx="20.4" cy="12" r="1.500"/></svg>',
  terminal: '<svg viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M7.5 9.5l3 2.5-3 2.5M13 15h3.5"/></svg>',
  send: '<svg viewBox="0 0 24 24"><path d="M12 19V5M6 11l6-6 6 6"/></svg>',
  stop: '<svg viewBox="0 0 24 24"><rect x="7" y="7" width="10" height="10" rx="1.500" fill="currentColor"/></svg>',
  again: '<svg viewBox="0 0 24 24"><path d="M4 12a8 8 0 1 0 2.600-5.900M4 4v4.500h4.500"/></svg>',
  key: '<svg viewBox="0 0 24 24"><circle cx="8" cy="15" r="4"/><path d="M10.8 12.2L20 3M16 7l2.5 2.5"/></svg>',
  cloud: '<svg viewBox="0 0 24 24"><path d="M7 18.5h10.5a4 4 0 0 0 .4-7.98A6 6 0 0 0 6.3 9.2 4.7 4.7 0 0 0 7 18.5z"/></svg>',
};
const topo = { t: null, signedIn: null, asked: 0, live: new Set(), sig: '' };

async function refreshTopo(quiet = false) {
  const was = topo.t?.officialRunning, before = topo.t && JSON.stringify(topo.t);
  try { topo.t = await invoke('topology'); } catch { return; }
  // Signing in or out happens in Claude's own window: look again when it opens or closes,
  // and now and then while it waits at the sign-in page.
  const waiting = topo.t.officialRunning && topo.signedIn === false && !signing && Date.now() - topo.asked > 8000;
  if ((was !== undefined && was !== topo.t.officialRunning) || waiting) refreshSignIn();
  if (quiet && before === JSON.stringify(topo.t)) return;
  renderStatus();
  renderDesk();
  renderMap();
  renderApply();
}

/** Whether Claude Desktop already has ccgw's address and key, and the button that puts them there. */
function renderApply() {
  const t = topo.t;
  if (!t) return;
  const ok = t.desktopMode === 'gateway' && t.desktopProfile === 'applied', old = t.desktopProfile === 'outdated';
  const b = $('#applyBtn');
  $('#applyRing').className = 'ring ' + (ok ? 'ok' : 'todo');
  if ($('#applyRing').dataset.v !== String(ok)) { $('#applyRing').innerHTML = ok ? IC.check : IC.plug; $('#applyRing').dataset.v = ok; }
  $('#applyTitle').textContent = ok ? L`Claude đã dùng đúng cài đặt của ccgw` : old ? L`Cài đặt trong Claude đã cũ` : L`Claude chưa có cài đặt của ccgw`;
  $('#applyMeta').textContent = ok ? L`Không cần làm gì thêm.` : old ? L`Địa chỉ hoặc key của ccgw đã đổi từ lần áp dụng trước.` : L`Bấm nút là xong, không cần mở Settings của Claude.`;
  b.textContent = ok ? L`Áp dụng lại` : L`Áp dụng vào Claude`;
  b.classList.toggle('primary', !ok);
  b.classList.toggle('ghost', ok);
}
async function applySettings() {
  if (topo.t?.mainRunning && !(await confirmBox(L`Áp dụng cài đặt vào Claude Desktop? Cửa sổ bản Gateway sẽ đóng rồi mở lại.`, { yes: L`Áp dụng` }))) return;
  trigger = $('#applyBtn');
  await run(['desktop', 'gateway']);
  refreshTopo();
}
document.addEventListener('click', (e) => { if (e.target.closest('#applyBtn, [data-apply]')) applySettings(); });
// The CLI says nothing about the official Desktop until it has been signed in once.
const signedInOf = (d) => (d.supported ? !!d.officialSignedIn : null);

async function refreshSignIn() {
  topo.asked = Date.now();
  try { topo.signedIn = signedInOf(await invoke('desktop_state')); } catch { return; }
  renderStatus();
  renderMap();
  renderAccount();
}

const PROV = (s, id) => ({
  claude: { title: 'Claude Code', sub: L`gói Pro/Max của bạn → Anthropic`, via: L`gói Claude`, what: L`Claude Code bằng gói Claude của bạn`, icon: 'terminal', key: true },
  codex: { title: 'Codex CLI', sub: L`gói ChatGPT của bạn → OpenAI`, via: L`gói ChatGPT`, what: L`Codex CLI bằng gói ChatGPT của bạn`, icon: 'terminal', key: s.codexKey },
  anthropic: { title: 'Anthropic API', sub: L`API key → máy chủ Anthropic`, via: 'API key', what: L`máy chủ Anthropic bằng API key của bạn`, icon: 'key', key: s.anthropicKey },
  openai: { title: 'OpenAI API', sub: L`API key → máy chủ OpenAI`, via: 'API key', what: L`máy chủ OpenAI bằng API key của bạn`, icon: 'key', key: s.openaiKey },
  deepseek: { title: 'DeepSeek', sub: L`API key → máy chủ DeepSeek`, via: 'API key', what: L`máy chủ DeepSeek bằng API key của bạn`, icon: 'key', key: s.deepseekKey },
}[id] || { title: id, sub: '', via: '', what: id, icon: 'key', key: true });

function node({ k, col, icon, title, sub, on, go, lane }) {
  const tag = go ? 'button' : 'div';
  const st = on == null ? '' : `<i class="sd ${on ? 'on' : ''}"></i>`;
  return `<${tag} class="node ${lane} ${on === false ? 'off' : 'on'}" data-k="${k}" style="grid-column:${col}"${go ? ` data-go="${go}" title="${esc(L`Mở trang ${tr(PAGES[go][state.scope][0])}`)}"` : ''}>
    <span class="node-ic">${IC[icon]}</span>
    <span class="node-t">${esc(title)}</span>
    <span class="node-s">${st}${esc(sub)}</span></${tag}>`;
}
function link({ k, col, st, lane, label = '', i = 0 }) {
  return `<div class="link ${st} ${lane}" data-k="${k}" style="grid-column:${col};--i:${i}" aria-hidden="true">
    <span class="wire"></span>${label ? `<span class="lbl">${esc(label)}</span>` : st === 'broken' ? '<span class="x">✕</span>' : ''}</div>`;
}
/** act: { label, run, confirm } runs ccgw, { label, go } opens a page, { label, key } adds a key. */
function caption(tone, text, act) {
  const attr = !act ? '' : act.run ? `data-run="${act.run}"${act.confirm ? ` data-confirm="${esc(act.confirm)}"` : ''}` : act.go ? `data-go="${act.go}"` : act.apply ? 'data-apply' : `data-src="${act.key}"`;
  return `<div class="cap ${tone}"><span>${text}</span>${act ? `<button class="${tone === 'bad' ? 'primary' : 'ghost'} sm" ${attr}>${esc(act.label)}</button>` : ''}</div>`;
}

// ---- the three sources, stacked, with a branch from ccgw to each
const SRC = Object.keys(PROVIDER_LABEL);
const ROW = 50, GAP = 8, LANE_H = SRC.length * ROW + (SRC.length - 1) * GAP;

function sourceNodes(s, chosen, st, active = chosen) {
  const pending = s.running && s.provider !== chosen ? s.provider : null;
  return `<div class="srcs" role="radiogroup" aria-label="${L`Nguồn AI`}">${SRC.map((id) => {
    const p = PROV(s, id), on = id === active;
    const rest = s.running && s.auto?.on && s.auto.resting?.[id];
    const cls = !p.key ? 'nokey' : on ? `on ${st}` : rest ? 'dim rest' : 'dim';
    const sub = !p.key ? (SIGNED_IN.includes(id) ? L`Chưa đăng nhập` : L`+ Thêm API key`) : on ? (st !== 'live' ? L`Đã chọn` : `<i class="sd on"></i>${active === chosen ? L`Đang dùng · ${esc(p.via)}` : L`Đang trả lời thay`}`)
      : rest ? L`${whyText(rest)}, thử lại lúc ${clock(rest.until)}`
      : id === pending ? L`Đã chọn, chờ khởi động lại` : L`Bấm để chuyển`;
    return `<button class="node cloud src ${cls}" role="radio" aria-checked="${id === chosen}" data-k="s-${id}" data-src="${id}" title="${esc(p.sub)}">
      <span class="node-ic">${IC[p.icon]}</span><span class="node-t">${esc(p.title)}</span><span class="node-s">${sub}</span></button>`;
  }).join('')}</div>`;
}
function branch(active, st) {
  const mid = LANE_H / 2, y = (i) => ROW / 2 + i * (ROW + GAP), n = SRC.indexOf(active);
  const path = (i) => (y(i) === mid ? `M3 ${mid}H41` : `M3 ${mid}C24 ${mid} 18 ${y(i)} 41 ${y(i)}`);
  const head = (i) => `M37 ${y(i) - 4}l4 4-4 4`;
  const svg = (cls, body) => `<svg class="${cls}" viewBox="0 0 46 ${LANE_H}" width="46" height="${LANE_H}">${body}</svg>`;
  return `<div class="link branch ${st} gw" data-k="g2" data-to="${active}" style="grid-column:4;--i:1;height:${LANE_H}px" aria-hidden="true">
    ${svg('rest', SRC.map((id, i) => (i === n ? '' : `<path d="${path(i)}"/>`)).join(''))}
    ${svg('act', `<path class="base" d="${path(n)}"/><path class="flow" d="${path(n)}"/><path class="head" d="${head(n)}"/>`)}
    ${st === 'live' ? '<i class="packet"></i>' : ''}
    ${st === 'broken' ? `<span class="x" style="top:${(mid + y(n)) / 2}px">✕</span>` : ''}</div>`;
}

function renderMap() {
  const s = state.snap, t = topo.t;
  if (!s || !t) return;
  const up = s.running;
  const main = t.mainRunning, off = t.officialRunning;
  const openTxt = (r) => (r == null ? '' : r ? L`đang mở` : L`đã đóng`);
  let html = '';

  if (state.scope === 'gateway' && t.desktopMode !== 'login') {
    const pid = s.runningProvider || s.provider;
    const serving = servingNow(s), standing = serving !== pid, p = PROV(s, pid);
    const l1 = main === false || (up && t.desktopProfile !== 'applied') ? 'idle' : up ? 'live' : main ? 'broken' : 'idle';
    const l2 = !p.key && !standing ? 'broken' : up ? 'live' : 'idle';
    html += `<div class="lane-head"><span class="lane-tag gw">Gateway</span>${L`Claude Desktop chạy qua ccgw, bạn chọn nguồn AI`}<span class="grow"></span><button class="text-btn" data-go="provider">${L`Key và model…`}</button></div>
    <div class="lane">
      ${node({ k: 'g-desk', col: 1, icon: 'desktop', title: 'Claude Desktop', sub: openTxt(main) || L`bản Gateway`, on: main ?? undefined, lane: 'gw' })}
      ${link({ k: 'g1', col: 2, st: l1, lane: 'gw', i: 0 })}
      ${node({ k: 'g-ccgw', col: 3, icon: 'ccgw', title: 'ccgw', sub: up ? L`cổng ${s.port}` : L`đang tắt`, on: up, go: 'logs', lane: 'gw' })}
      ${branch(serving, l2)}
      ${sourceNodes(s, pid, l2, serving)}
    </div>`;
    const mismatch = up && s.runningProvider && s.runningProvider !== s.provider;
    if (!up && main) html += caption('bad', L`<b>Bị ngắt:</b> ccgw đang tắt nên Claude Desktop bản Gateway không trả lời được.`, { label: L`Bật ccgw`, run: 'start' });
    else if (!up) html += caption('idle', L`ccgw đang tắt. Bật lên rồi mở Claude Desktop bản Gateway để chat.`, { label: L`Bật ccgw`, run: 'start' });
    else if (standing) {
      const rest = s.auto.resting?.[pid], by = esc(PROV(s, serving).title);
      html += caption('warn', rest ? L`<b>${esc(p.title)} ${whyText(rest)}</b>, nên ${by} đang trả lời thay. ccgw thử lại ${esc(p.title)} lúc ${clock(rest.until)}.` : L`${by} đang trả lời thay ${esc(p.title)}.`, { label: L`Nhật ký`, go: 'logs' });
    }
    else if (!p.key && SIGNED_IN.includes(pid)) html += caption('bad', L`<b>Codex chưa đăng nhập</b>, nên ccgw không gọi được nguồn này. Mở Terminal, chạy codex login.`);
    else if (!p.key) html += caption('bad', L`<b>Thiếu API key</b> cho ${esc(p.title)}, nên ccgw không gọi được nguồn này.`, { label: L`Thêm key`, key: pid });
    else if (mismatch) html += caption('warn', L`Bạn đã chọn <b>${esc(PROVIDER_LABEL[s.provider] || s.provider)}</b> nhưng ccgw vẫn đang dùng ${esc(p.title)}. Khởi động lại để áp dụng.`, { label: L`Khởi động lại`, run: 'restart' });
    else if (t.desktopProfile !== 'applied') html += caption('warn', L`<b>Claude chưa nhận cài đặt của ccgw</b>, nên chưa chat qua ccgw được.`, { label: L`Áp dụng`, apply: true });
    else if (main === false) html += caption('idle', L`ccgw đã sẵn sàng, dùng ${esc(p.title)}. Mở Claude Desktop bản Gateway để bắt đầu chat.`, { label: L`Mở bản Gateway`, run: 'desktop open' });
    else html += caption('ok', L`<b>Đang kết nối.</b> Tin nhắn trong bản Gateway đi qua ccgw trên máy này, rồi tới ${esc(p.what)}.`, { label: L`Chat thử`, go: 'playground' });
  } else if (state.scope === 'gateway') {
    const l = main ? 'live' : 'idle';
    html += `<div class="lane-head"><span class="lane-tag gw">Gateway</span>${L`đang ở chế độ claude.ai, không đi qua ccgw`}</div>
    <div class="lane">
      ${node({ k: 'g-desk', col: 1, icon: 'desktop', title: 'Claude Desktop', sub: openTxt(main) || L`bản Gateway`, on: main ?? undefined, lane: 'of' })}
      ${link({ k: 'gL', col: '2 / 5', st: l, lane: 'of', label: L`thẳng tới claude.ai, bỏ qua ccgw`, i: 0 })}
      ${node({ k: 'g-ai', col: 5, icon: 'cloud', title: 'claude.ai', sub: L`tài khoản của bạn`, on: !!main, lane: 'cloud' })}
    </div>`;
    html += caption('warn', L`Desktop chính đang đăng nhập claude.ai nên <b>không dùng ccgw</b>. Muốn chat qua ccgw, chuyển về chế độ Gateway.`,
      { label: L`Chuyển sang Gateway`, run: 'desktop gateway', confirm: L`Chuyển Claude Desktop sang chế độ gateway (ccgw)? Desktop sẽ đóng rồi mở lại.` });
  } else {
    const signed = topo.signedIn;
    const lo = !off ? 'idle' : signed === false ? 'broken' : 'live';
    html += `<div class="lane-head"><span class="lane-tag of">Official</span>${L`Claude Desktop thường, đăng nhập claude.ai`}</div>
    <div class="lane">
      ${node({ k: 'o-desk', col: 1, icon: 'desktop', title: 'Claude Desktop', sub: openTxt(off) || L`bản Official`, on: off ?? undefined, lane: 'of' })}
      ${link({ k: 'o1', col: '2 / 5', st: lo, lane: 'of', label: lo === 'broken' ? L`chưa đăng nhập` : L`thẳng tới claude.ai, không qua ccgw`, i: 0 })}
      ${node({ k: 'o-ai', col: 5, icon: 'cloud', title: 'claude.ai', sub: signed === false ? L`chưa đăng nhập` : L`tài khoản của bạn`, on: lo === 'live', lane: 'cloud' })}
    </div>`;
    if (lo === 'live') html += caption('ok', L`<b>Đang kết nối</b> thẳng tới claude.ai bằng tài khoản của bạn, dùng hạn mức gói claude.ai.`);
    else if (lo === 'broken') html += caption('bad', L`<b>Chưa đăng nhập.</b> Hãy bắt đầu bằng nút này. Nếu đăng nhập thẳng trong cửa sổ Claude lúc bản Gateway đang mở, trình duyệt sẽ trả kết quả về nhầm bản Gateway.`, { label: L`Đăng nhập`, go: 'account' });
    else html += caption('idle', L`Bản Official đang đóng. Mở được song song với bản Gateway.`);
  }

  if (html === topo.sig) return; // unchanged: keep running animations untouched
  topo.sig = html;
  const map = $('#map');
  const focused = map.contains(document.activeElement) ? document.activeElement.dataset.k : null;
  map.innerHTML = html;
  if (focused) $(`[data-k="${focused}"]`, map)?.focus({ preventScroll: true });
  // Switching provider redraws its node mid-job: keep the spinner on the new one.
  const job = state.job;
  if (job && !job.done && job.el?.classList.contains('src')) {
    job.el = $(`.src[data-src="${job.el.dataset.src}"]`, map);
    setBusy(job.el, true);
  }
  // Links that just came up play the connect animation, hop by hop.
  const now = new Set();
  $$('.link.live', map).forEach((el) => {
    const key = el.dataset.k + (el.dataset.to || ''); // a new source counts as a new link
    now.add(key);
    if (!topo.live.has(key)) {
      el.classList.add('connecting');
      (el.dataset.to ? $(`.src[data-src="${el.dataset.to}"]`, map) : el.nextElementSibling)?.classList.add('lit');
    }
  });
  topo.live = now;
  sendPackets(map);
}

/** The dot that travels a curved branch. As a list of places to be moved to, it is left to
    the compositor; moving it along the path itself would repaint on every frame. */
function sendPackets(map) {
  const dot = $('.packet', map), path = $('.branch .flow', map);
  topo.packet = null;
  if (!dot || !path || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
  const length = path.getTotalLength(), steps = 16;
  const frames = Array.from({ length: steps + 1 }, (_, i) => {
    const t = i / steps, eased = t < 0.5 ? 2 * t * t : 1 - (2 - 2 * t) ** 2 / 2, p = path.getPointAtLength(length * eased);
    return { offset: t / 2, transform: `translate(${p.x}px, ${p.y}px)`, opacity: i === 0 || i === steps ? 0 : 1 };
  });
  topo.packet = dot.animate([...frames, { ...frames[steps], offset: 1 }], { duration: 2400, delay: 1200, iterations: Infinity });
  if (away) topo.packet.pause();
}

// Nobody watches a window behind another: its endless animations stand still.
let away = false;
function setAway(on) {
  away = on;
  document.body.classList.toggle('away', on);
  if (on) topo.packet?.pause(); else topo.packet?.play();
}
addEventListener('blur', () => setAway(true));
addEventListener('focus', () => { setAway(false); if (state.snap) { refreshSnap(true); refreshTopo(true); refreshActivity(); } });

$('#map').addEventListener('click', (e) => {
  const n = e.target.closest('[data-go], [data-src]');
  if (!n) return;
  if (n.dataset.src) switchSource(n.dataset.src);
  else go(n.dataset.go);
});
$('#map').addEventListener('keydown', (e) => {
  const d = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (!d || !e.target.classList.contains('src')) return;
  e.preventDefault();
  const all = $$('#map .src');
  all[(all.indexOf(e.target) + d + all.length) % all.length].focus();
});

const srcNode = (id) => $(`#map .src[data-src="${id}"]`);

/** Asks for an API key in place. Resolves true once it is saved. */
function askKey(p) {
  return new Promise((resolve) => {
    const m = $('#keyModal'), input = $('#keyInput'), err = $('#keyErr');
    const [site, ph] = KEY_FROM[p];
    $('#keyTitle').textContent = L`Thêm key cho ${PROVIDER_LABEL[p]}`;
    $('#keyHint').textContent = L`Tạo key ở ${site}, mục API keys, rồi dán vào đây. Key chỉ lưu trên máy này.`;
    input.value = err.textContent = '';
    input.placeholder = ph;
    m.hidden = false;
    input.focus();
    const done = (v) => { m.hidden = true; input.value = ''; resolve(v); };
    $('#keyNo').onclick = () => done(false);
    m.onpointerdown = (e) => { if (e.target === m) done(false); };
    m.onkeydown = (e) => { if (e.key === 'Escape') { e.stopPropagation(); done(false); } };
    $('#keyForm').onsubmit = async (e) => {
      e.preventDefault();
      try { await invoke('save_key', { provider: p, key: input.value.trim() }); } catch (x) { err.textContent = errText(x); return input.focus(); }
      done(true);
    };
  });
}

/** Switch and restart as one step: ccgw only reads the provider at startup. */
async function switchSource(p) {
  let s = state.snap, addedKey = false;
  if (state.job && !state.job.done) return toast(L`Đang chạy một lệnh khác, đợi xong đã`, true);
  if (!PROV(s, p).key && SIGNED_IN.includes(p)) return toast(L`Codex chưa đăng nhập. Mở Terminal, chạy codex login rồi thử lại.`, true);
  if (!PROV(s, p).key) {
    if (!(await askKey(p))) return;
    await refreshSnap();
    s = state.snap;
    addedKey = true;
  }
  // ccgw reads the key at startup too, so a new one for the running source needs a restart.
  const restart = s.running && (s.runningProvider !== p || addedKey);
  if (p === s.provider && !restart) return;
  if (restart && s.sessions > 0
      && !(await confirmBox(L`Dùng ${PROVIDER_LABEL[p]}? ccgw sẽ khởi động lại, ${s.sessions} hội thoại đang mở có thể bị ngắt giữa chừng.`, { yes: L`Chuyển` }))) return;
  if (p !== s.provider) {
    trigger = srcNode(p);
    if ((await run(['provider', p])).code !== 0) return;
  }
  if (!restart) return;
  trigger = srcNode(p);
  if ((await run(['restart'])).code === 0) toast(L`Đang dùng ${PROVIDER_LABEL[p]}`);
}

// ---------------------------------------------------------------- select
//
// One popup shared by every select: keyboard first, with a filter for long lists.
// A filter with no exact match can be used as is when `custom` is set.

const pop = { sel: null, items: [], at: -1 };

function makeSelect(host, { label, search = false, custom = false, onchange } = {}) {
  const sel = { host, search, custom, label, options: [], value: '', onchange };
  host.classList.add('sel');
  host.innerHTML = `<button type="button" class="sel-btn" role="combobox" aria-haspopup="listbox" aria-expanded="false">
    <span class="sel-text"></span><svg viewBox="0 0 24 24"><path d="M8 10l4-4 4 4M8 14l4 4 4-4"/></svg></button>`;
  sel.btn = $('.sel-btn', host);
  sel.current = () => sel.options.find((o) => o.value === sel.value);
  sel.set = (value, options = sel.options) => {
    sel.options = options;
    sel.value = value;
    const o = sel.current(), text = o?.label ?? value ?? '';
    $('.sel-text', host).innerHTML = esc(text) + (o?.hint ? `<small>${esc(o.hint)}</small>` : '');
    sel.btn.setAttribute('aria-label', `${sel.label()}: ${text}`);
    sel.btn.disabled = !options.length;
  };
  sel.btn.onclick = () => (pop.sel === sel ? closePop(true) : openPop(sel));
  sel.btn.onkeydown = (e) => { if (['ArrowDown', 'ArrowUp'].includes(e.key)) { e.preventDefault(); openPop(sel); } };
  sel.set('', []);
  return sel;
}

function openPop(sel) {
  closePop();
  const el = $('#pop'), r = sel.btn.getBoundingClientRect();
  pop.sel = sel;
  el.innerHTML = `${sel.search ? `<input class="pop-search" placeholder="${L`Tìm model…`}" spellcheck="false" autocomplete="off" role="combobox" aria-expanded="true" aria-controls="popList">` : ''}
    <div class="pop-list" id="popList" role="listbox" tabindex="-1" aria-label="${esc(sel.label())}"></div>`;
  el.hidden = false;
  el.style.width = Math.max(r.width, 220) + 'px';
  sel.btn.setAttribute('aria-expanded', 'true');
  drawPop('');
  // Open towards the roomier side and never past the window edge.
  const below = innerHeight - r.bottom - 14, above = r.top - 14, up = below < Math.min(el.offsetHeight, 240) && above > below;
  el.style.maxHeight = Math.min(340, up ? above : below) + 'px';
  el.style.left = Math.max(8, Math.min(r.left, innerWidth - el.offsetWidth - 8)) + 'px';
  el.style.top = up ? '' : r.bottom + 5 + 'px';
  el.style.bottom = up ? innerHeight - r.top + 5 + 'px' : '';
  (sel.search ? $('.pop-search', el) : $('#popList')).focus({ preventScroll: true });
  movePop(Math.max(0, pop.items.findIndex((o) => o.value === sel.value)));
}

function drawPop(q) {
  const { sel } = pop, words = q.toLowerCase().split(/\s+/).filter(Boolean), id = q.trim();
  pop.items = sel.options.filter((o) => words.every((w) => `${o.label} ${o.hint || ''}`.toLowerCase().includes(w)));
  if (sel.custom && /^[\w.:-]+$/.test(id) && !sel.options.some((o) => o.value === id)) pop.items.push({ value: id, label: L`Dùng “${id}”` });
  $('#popList').innerHTML = pop.items.map((o, i) => `<div class="opt" role="option" id="opt${i}" data-i="${i}" aria-selected="${o.value === sel.value}">
    <span class="opt-t">${esc(o.label)}</span>${o.hint ? `<small>${esc(o.hint)}</small>` : ''}
    <svg viewBox="0 0 24 24"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg></div>`).join('') || `<div class="pop-none">${L`Không có model nào khớp`}</div>`;
}

function movePop(i, scroll = true) {
  pop.at = pop.items.length ? (i + pop.items.length) % pop.items.length : -1;
  $$('#popList .opt').forEach((o, n) => o.classList.toggle('at', n === pop.at));
  const el = $('#opt' + pop.at);
  if (scroll) el?.scrollIntoView({ block: 'nearest' });
  ($('.pop-search') || $('#popList')).setAttribute('aria-activedescendant', el?.id || '');
}

function pickPop(i) {
  const { sel } = pop, o = pop.items[i];
  if (!o) return;
  closePop(true);
  if (o.value === sel.value) return;
  if (!sel.options.some((x) => x.value === o.value)) sel.options = [...sel.options, { value: o.value, label: o.value }];
  sel.set(o.value);
  sel.onchange?.(o.value);
}

function closePop(refocus) {
  if (!pop.sel) return;
  const { btn } = pop.sel;
  pop.sel = null;
  $('#pop').hidden = true;
  btn.setAttribute('aria-expanded', 'false');
  if (refocus) btn.focus({ preventScroll: true });
}

$('#pop').addEventListener('keydown', (e) => {
  const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (e.isComposing) return;
  if (step) { e.preventDefault(); movePop(pop.at + step); }
  else if (e.key === 'Enter' || (e.key === ' ' && !pop.sel.search)) { e.preventDefault(); e.stopPropagation(); pickPop(pop.at); }
  else if (e.key === 'Escape') { e.stopPropagation(); closePop(true); }
  else if (e.key === 'Tab') closePop(true);
  else if (!pop.sel.search && e.key.length === 1 && !e.metaKey && !e.ctrlKey) {
    const k = e.key.toLowerCase(), n = pop.items.length;
    for (let d = 1; d <= n; d++) if (pop.items[(pop.at + d) % n].label.toLowerCase().startsWith(k)) { movePop(pop.at + d); break; }
  }
});
$('#pop').addEventListener('input', (e) => { drawPop(e.target.value); movePop(0); });
$('#pop').addEventListener('pointermove', (e) => { const o = e.target.closest('.opt'); if (o && +o.dataset.i !== pop.at) movePop(+o.dataset.i, false); });
$('#pop').addEventListener('click', (e) => { const o = e.target.closest('.opt'); if (o) pickPop(+o.dataset.i); });
document.addEventListener('pointerdown', (e) => { if (pop.sel && !e.target.closest('#pop') && !pop.sel.host.contains(e.target)) closePop(); });
$('.scroll').addEventListener('scroll', () => closePop());
addEventListener('resize', () => closePop());

// ---------------------------------------------------------------- playground

const pgModel = makeSelect($('#pgModel'), { label: () => 'Model' });

const pg = { msgs: [], busy: null, next: 0, from: '', stopped: false, loading: null, used: 0, last: null };
const PG_TRY = ['Xin chào, bạn là model nào?', 'Viết một câu thơ về Hà Nội', '17 × 23 bằng bao nhiêu?'];
const secs = (ms) => L`${format(Intl.NumberFormat, { maximumFractionDigits: 1 }).format(ms / 1000)} giây`;

async function loadPlayground() {
  const s = state.snap;
  if (!s) return;
  const id = s.runningProvider, up = s.running;
  $('#pgSrc').innerHTML = up ? `<i class="sd on"></i>${esc(PROVIDER_LABEL[id] || id)}` : `<i class="sd"></i>${L`ccgw đang tắt`}`;
  $('#pgSend').disabled = !up && !pg.busy;
  drawSend();
  $('#pgModel').hidden = !up;
  // Models depend on the running source and on this very process: refetch when either changes.
  const from = up ? `${id}:${s.pid}` : '';
  if (from !== pg.from) {
    pg.from = from;
    if (!pg.msgs.length) renderEmpty();
    if (up) {
      try {
        const old = pgModel.value;
        if (pop.sel === pgModel) closePop();
        pgModel.set('', []); // the old source's models must not be sendable meanwhile
        const list = await (pg.loading = invoke('models'));
        if (pg.from !== from) return;
        pgModel.set((list.find((m) => m.id === old) || list[0])?.id || '', list.map((m) => {
          const [label, hint] = m.name.split(' · '); // "Opus 5.5 · OpenAI gpt-…"
          return { value: m.id, label, hint };
        }));
      } catch (e) { pg.from = state.sig = ''; toast(errText(e), true); } // asked for again at the next look
    }
  } else if (!$('#pgLog').childElementCount) renderEmpty();
}

function renderEmpty() {
  const up = state.snap?.running;
  $('#pgLog').innerHTML = `<div class="pg-empty"><span class="pg-logo">${IC.ccgw}</span><strong>${up ? L`Gửi một câu để thử` : L`ccgw đang tắt`}</strong>
    <span>${up ? L`Tin nhắn đi đúng đường Claude Desktop bản Gateway đang đi.` : L`Bật lên để chat thử.`}</span>
    ${up ? `<div class="pg-try">${PG_TRY.map(tr).map((t) => `<button type="button" data-try="${esc(t)}">${esc(t)}</button>`).join('')}</div>` : `<button class="primary" data-run="start">${L`Bật ccgw`}</button>`}</div>`;
}

/** The little Markdown models write: fenced code, `code`, **bold**, headings, bullets. Cut
    into blocks, so that a reply coming in only redraws its last one. */
function blocksOf(text) {
  return text.split(/^```(.*)$/m).flatMap((part, i, all) => {
    if (i % 4 === 1 || i % 4 === 3) return []; // the fences themselves
    if (i % 4 === 2) return [{ lang: all[i - 1].trim(), text: part.replace(/^\n|\n$/g, '') }];
    return part.split(/\n{2,}/).map((t) => t.replace(/^\n+|\n+$/g, '')).filter(Boolean).map((t) => ({ text: t }));
  });
}
const inlineHtml = (s) => esc(s).split(/(`[^`\n]+`)/).map((part, i) => (i % 2 ? `<code>${part.slice(1, -1)}</code>` : part.replace(/\*\*([^*\n]+)\*\*/g, '<b>$1</b>'))).join('');
function blockHtml({ lang, text }) {
  if (lang !== undefined) return `<div class="code"><div class="code-h"><span>${esc(lang)}</span><button type="button" data-copy-code>${L`Sao chép`}</button></div><pre>${esc(text)}</pre></div>`;
  return `<div class="para">${text.split('\n').map((line) => {
    const head = line.match(/^#{1,6}\s+(.*)/), item = line.match(/^(\s*)[-*]\s+(.*)/);
    return head ? `<b class="h">${inlineHtml(head[1])}</b>` : item ? `${item[1]}• ${inlineHtml(item[2])}` : inlineHtml(line);
  }).join('\n')}</div>`;
}
const markdown = (text) => blocksOf(text).map(blockHtml).join('');
/** Brings an element's blocks up to date, from the first that differs. */
function drawBlocks(out, text) {
  const blocks = blocksOf(text), keys = blocks.map((b) => (b.lang ?? '¶') + '\n' + b.text), old = out.keys || [];
  let i = 0;
  while (i < old.length && old[i] === keys[i]) i++;
  while (out.childElementCount > i) out.lastElementChild.remove();
  if (i < blocks.length) out.insertAdjacentHTML('beforeend', blocks.slice(i).map(blockHtml).join(''));
  out.keys = keys;
}

function bubble(who, text) {
  const el = document.createElement('div');
  el.className = `msg ${who}`;
  el.innerHTML = `${who.startsWith('ai') ? `<span class="av">${IC.ccgw}</span>` : ''}<div class="msg-main"><div class="msg-text"></div></div>`;
  say(el, text);
  $('#pgLog').append(el);
  return el;
}
function say(el, text) {
  el.text = text;
  const out = $('.msg-text', el);
  if (el.classList.contains('me')) out.textContent = text; else drawBlocks(out, text);
}
const toEnd = () => { const l = $('#pgLog'); l.scrollTop = l.scrollHeight; };

/** What to do about the failures people meet most; '' for the rest. */
function friendly(message) {
  if (/credit balance|spend_limit|spend limit|insufficient|quota|billing/i.test(message)) return L`Nguồn này đã hết tiền hoặc vượt hạn mức chi tiêu. Nạp thêm rồi gửi lại, hoặc đổi nguồn.`;
  if (/HTTP 401|x-api-key|invalid api key|authentication/i.test(message)) return L`API key của nguồn này không đúng hoặc đã bị thu hồi.`;
  if (/codex login|not signed in/i.test(message)) return L`Codex chưa đăng nhập. Mở Terminal, chạy codex login rồi thử lại.`;
  if (/login expired|credential login/i.test(message)) return L`Claude Code hết phiên đăng nhập. Đăng nhập lại rồi gửi lại tin nhắn.`;
  if (/usage limit|rate.?limit|HTTP 429/i.test(message)) return L`Nguồn này đang chạm giới hạn sử dụng. Đợi một lúc rồi gửi lại, hoặc đổi nguồn.`;
  if (/overloaded|HTTP 529/i.test(message)) return L`Máy chủ của nguồn này đang quá tải. Thử lại sau ít phút.`;
  return '';
}

function drawSend() {
  const b = $('#pgSend');
  b.innerHTML = pg.busy ? IC.stop : IC.send;
  b.title = pg.busy ? L`Dừng` : L`Gửi`;
  b.setAttribute('aria-label', b.title);
  b.classList.toggle('stop', !!pg.busy);
  $('#pgTotal').textContent = pg.used ? L`${short(pg.used)} token trong chat này` : '';
  $('#pgTotal').title = pg.used ? num(pg.used) : '';
}

async function sendChat(text) {
  text = text.trim();
  // Sent right after a source change: wait for the new model list instead of refusing.
  if (text && !pgModel.value) { try { await pg.loading; } catch {} await null; }
  const model = pgModel.value;
  if (!text || pg.busy || !state.snap?.running) return;
  if (!model) return toast(L`Chưa đọc được danh sách model`, true);
  if (!pg.msgs.length) $('#pgLog').innerHTML = '';
  $$('#pgLog [data-again]').forEach((b) => b.remove()); // only the last turn can be sent again
  const src = PROVIDER_LABEL[state.snap.runningProvider] || state.snap.runningProvider;
  const { label, hint } = pgModel.current(), name = hint ? `${label} (${hint})` : label;
  const rows0 = act.rows.length;
  const mine = bubble('me', text), el = bubble('ai wait', '');
  toEnd();
  const id = ++pg.next, history = pg.msgs;
  const turn = [...history, { role: 'user', content: text }];
  pg.busy = { id, el };
  pg.stopped = false;
  $('#pgInput').value = '';
  growInput();
  drawSend();
  const meta = document.createElement('div');
  meta.className = 'msg-meta';
  const facts = (list) => list.filter(Boolean).map((x) => `<span>${esc(x)}</span>`).join('');
  const again = `<button type="button" data-again title="${esc(L`Gửi lại`)}" aria-label="${esc(L`Gửi lại`)}">${IC.again}</button>`;
  try {
    const r = await invoke('chat_send', { id, model, messages: turn });
    if (pg.busy?.id !== id) return; // cleared meanwhile
    say(el, r.text || L`(không có chữ nào trong câu trả lời)`);
    if (r.text) pg.msgs = [...turn, { role: 'assistant', content: r.text }];
    pg.used += r.inputTokens + r.outputTokens;
    const by = await answeredBy(rows0);
    if (pg.busy?.id !== id) return;
    meta.innerHTML = facts([by && by !== state.snap.runningProvider ? L`${PROVIDER_LABEL[by] || by} trả lời thay ${src}` : `${src} · ${name}`, r.firstMs != null && L`chữ đầu sau ${secs(r.firstMs)}`, L`xong sau ${secs(r.totalMs)}`,
      L`${num(r.inputTokens)} token vào, ${num(r.outputTokens)} ra`, r.stopReason === 'max_tokens' && L`bị cắt vì quá dài`])
      + `<button type="button" data-copy-msg title="${esc(L`Sao chép câu trả lời`)}" aria-label="${esc(L`Sao chép câu trả lời`)}">${IC.copy}</button>${again}`;
  } catch (e) {
    if (pg.busy?.id !== id) return;
    if (pg.stopped) meta.innerHTML = facts([L`Đã dừng`]) + again;
    else {
      const raw = errText(e), tip = friendly(String(e)), part = el.text;
      el.classList.add('err');
      $('.msg-text', el).innerHTML = `${part ? markdown(part) : ''}<div class="fault"><b>${esc(tip || raw)}</b>${tip ? `<code>${esc(raw)}</code>` : ''}</div>`;
      meta.innerHTML = facts([`${src} · ${name}`]) + again;
    }
    // The failed turn is not part of the history; give the text back to retry.
    mine.classList.add('unsent');
    if (!$('#pgInput').value) { $('#pgInput').value = text; growInput(); }
  }
  pg.last = { text, history, els: [mine, el] };
  el.classList.remove('wait');
  $('.msg-main', el).append(meta);
  pg.busy = null;
  drawSend();
  toEnd();
  loadPlayground();
}
/** With auto route on, the source that really replied: its row lands right after the reply. */
async function answeredBy(rows0) {
  if (!state.snap?.auto?.on) return null;
  for (let i = 0; i < 10; i++) {
    await pullUsage();
    const row = act.rows.slice(rows0).findLast((r) => !r.next && !r.extra && r.status === 200);
    if (row) return row.provider;
    await new Promise((r) => setTimeout(r, 60));
  }
  return null;
}

/** Takes the last turn back and sends it once more, maybe to another model. */
function sendAgain() {
  const { last } = pg;
  if (!last || pg.busy || !state.snap?.running) return;
  last.els.forEach((x) => x.remove());
  pg.msgs = last.history;
  if ($('#pgInput').value === last.text) $('#pgInput').value = '';
  sendChat(last.text);
}

T.event.listen('chat', ({ payload }) => {
  if (pg.busy?.id !== payload.id) return;
  const l = $('#pgLog'), { el } = pg.busy;
  el.classList.remove('wait');
  el.text += payload.text;
  if (el.drawing) return;
  el.drawing = true;
  // At most once a frame; the timer covers a hidden window, which gets no frames.
  const draw = () => {
    if (!el.drawing) return;
    el.drawing = false;
    if (pg.busy?.el !== el) return;
    const follow = l.scrollHeight - l.scrollTop - l.clientHeight < 60;
    say(el, el.text);
    if (follow) toEnd();
  };
  requestAnimationFrame(draw);
  setTimeout(draw, 50);
});

function growInput() {
  const i = $('#pgInput');
  i.style.height = 'auto';
  i.style.height = Math.min(i.scrollHeight, 120) + 'px';
}
$('#pgInput').oninput = growInput;
$('#pgInput').onkeydown = (e) => {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) { e.preventDefault(); sendChat(e.target.value); }
};
$('#pgForm').onsubmit = (e) => {
  e.preventDefault();
  if (pg.busy) { pg.stopped = true; invoke('chat_stop'); } else sendChat($('#pgInput').value);
};
$('#pgForm').addEventListener('click', (e) => { if (e.target === e.currentTarget || e.target.matches('.pg-bar, .hint')) $('#pgInput').focus(); });
$('#pgLog').addEventListener('click', async (e) => {
  const b = e.target.closest('button');
  if (!b) return;
  if (b.dataset.try) return sendChat(b.dataset.try);
  if ('again' in b.dataset) return sendAgain();
  const code = 'copyCode' in b.dataset;
  if (!code && !('copyMsg' in b.dataset)) return;
  try { await invoke('copy_text', { text: code ? $('pre', b.closest('.code')).textContent : b.closest('.msg').text }); toast(L`Đã sao chép`); } catch (x) { toast(errText(x), true); }
});
$('#pgClear').onclick = () => {
  if (pg.busy) invoke('chat_stop');
  pg.msgs = [];
  pg.busy = pg.last = null;
  pg.used = 0;
  drawSend();
  renderEmpty();
  $('#pgInput').focus();
};

document.addEventListener('click', async (e) => {
  const act = e.target.closest('[data-act]')?.dataset.act;
  if (!act) return;
  if (act === 'stop' && state.snap?.sessions > 0
      && !(await confirmBox(L`Đang có ${state.snap.sessions} hội thoại. Tắt ccgw sẽ ngắt chúng.`, { yes: L`Tắt`, danger: true }))) return;
  run([act]);
});

$$('[data-copy]').forEach((b) => (b.onclick = async () => {
  const s = state.snap;
  if (!s) return;
  const url = b.dataset.copy === 'url';
  try {
    await invoke('copy_text', { text: url ? s.baseUrl : s.apiKey });
    toast(url ? L`Đã sao chép Base URL` : L`Đã sao chép API key`);
  } catch (e) { toast(errText(e), true); }
}));
// Keys show only their start and end until their eye is pressed.
function drawEyes() {
  $$('[data-eye]').forEach((b) => {
    const off = !shownKeys.has(b.dataset.eye);
    b.innerHTML = off ? IC.eyeOff : IC.eye;
    b.title = off ? L`Hiện đầy đủ` : L`Thu gọn`;
    b.setAttribute('aria-label', b.title);
    b.setAttribute('aria-pressed', !off);
  });
  Object.keys(keys).forEach(fitKey);
  renderSnap();
}
document.addEventListener('click', (e) => {
  const id = e.target.closest('[data-eye]')?.dataset.eye;
  if (!id) return;
  shownKeys.has(id) ? shownKeys.delete(id) : shownKeys.add(id);
  drawEyes();
});

$('#rotateKey').onclick = async () => {
  if (!(await confirmBox(L`Tạo API key mới? Key cũ ngừng hoạt động. Panel sẽ khởi động lại gateway và cập nhật profile Claude Desktop (Desktop sẽ mở lại).`, { yes: L`Đổi key`, danger: true }))) return;
  for (const step of [['rotate-key'], ['restart'], ['desktop', 'gateway']]) {
    const r = await run(step);
    if (r.code !== 0) return;
  }
  toast(L`Đã đổi API key và cập nhật Claude Desktop`);
};
$('#openConfig').onclick = () => state.snap && invoke('open_path', { path: state.snap.configPath.replace(/[\\/]config\.json$/, '') });

// ---------------------------------------------------------------- provider

// Which model of a source stands behind each Claude model. '' = ccgw's default.
const maps = Object.fromEntries(['codex', 'openai', 'deepseek'].map((p) => [p, { data: null, sel: {}, busy: null }]));
const MAPPED = Object.keys(maps);
const NAME = { codex: 'Codex', openai: 'OpenAI', deepseek: 'DeepSeek' };
const TIER = { opus: 'Mạnh nhất', sonnet: 'Cân bằng', haiku: 'Nhanh, rẻ' };
const savedMap = (slot) => (slot.model === slot.default ? '' : slot.model);
const mapDirty = (p) => (maps[p].data?.slots || []).some((x) => maps[p].sel[x.id].value !== savedMap(x));
const mapBox = (p) => $(`.key-sub[data-map="${p}"]`);

// One block per source: what it is, its key, and whether it really answers.
const KEY_FROM = { anthropic: ['console.anthropic.com', 'sk-ant-…'], openai: ['platform.openai.com', 'sk-…'], deepseek: ['platform.deepseek.com', 'sk-…'] };
const keys = { anthropic: '', openai: '', deepseek: '' }; // as saved; a field being edited is left alone
const tests = {}; // source → { busy, n, ok, text }
const shownKeys = new Set(); // keys shown in full; starts empty on every launch

// The model map of a source sits inside its block.
const mapHtml = (p) => `<div class="key-sub" data-map="${p}" hidden>
  <div class="card-head"><h3>Model ${NAME[p]} thay cho model Claude</h3><span class="hint map-hint"></span></div>
  <div class="maps"></div>
  <div class="tool-row"><button class="primary sm map-save" type="button" disabled>Lưu</button><button class="ghost sm map-reset" type="button">Về mặc định</button></div></div>`;

$('#keyRows').innerHTML = Object.keys(PROVIDER_LABEL).map((id) => `<form class="key-block" data-key="${id}">
  <div class="key-top"><span class="node-ic">${IC[SIGNED_IN.includes(id) ? 'terminal' : 'key']}</span><strong>${PROVIDER_LABEL[id]}</strong><span class="key-state" data-state></span>
    <span class="grow"></span><button class="ghost sm" type="button" data-test="${id}">Kiểm tra</button></div>
  ${id === 'claude' ? '<p class="key-none">Không cần key, dùng phiên đăng nhập Claude Code trên máy.</p>' : id === 'codex' ? '<p class="key-none">Không cần key, dùng phiên đăng nhập Codex CLI trên máy (gói ChatGPT).</p>' : `<div class="key-line"><div class="key-field">
    <button class="key-short" type="button" data-edit="${id}" title="Bấm để thay key" hidden></button>
    <textarea rows="1" placeholder="Dán key vào đây (${KEY_FROM[id][1]})" aria-label="API key ${PROVIDER_LABEL[id]}" autocomplete="off" autocapitalize="off" spellcheck="false"></textarea>
    <button class="icon-btn sm" type="button" data-eye="${id}"></button>
    <button class="icon-btn sm" type="button" data-copy-key="${id}" title="Sao chép key" aria-label="Sao chép key">${IC.copy}</button></div>
    <button class="primary" type="submit" hidden>Lưu</button></div>`}
  <p class="key-result" data-result role="status" hidden></p>${maps[id] ? mapHtml(id) : ''}</form>`).join('');

scanText($('#keyRows'));

const keyForm = (p) => $(`form[data-key="${p}"]`);
const keyInput = (p) => $('textarea', keyForm(p));
const keyDirty = (p) => keyInput(p).value.trim() !== keys[p];

/** Shortened unless its eye is on or it is being edited; a full key wraps to be seen whole. */
function fitKey(p) {
  const t = keyInput(p), short = $('.key-short', keyForm(p)), value = t.value.trim();
  const brief = !!value && !shownKeys.has(p) && document.activeElement !== t;
  short.hidden = !brief;
  short.textContent = brief ? mask(value) : '';
  t.hidden = brief;
  t.style.height = 'auto';
  if (t.scrollHeight) t.style.height = t.scrollHeight + 'px';
}
function keyButton(p) {
  const value = keyInput(p).value.trim();
  $('[type=submit]', keyForm(p)).hidden = !value || !keyDirty(p);
  $('[data-eye]', keyForm(p)).hidden = $('[data-copy-key]', keyForm(p)).hidden = !value;
  $('[data-test]', keyForm(p)).disabled = !value || !!tests[p]?.busy;
  fitKey(p);
}
addEventListener('resize', () => Object.keys(keys).forEach(fitKey));

function testError({ status, code = '', message = '' }, p) {
  if (code === 'network') return L`Không kết nối được tới máy chủ. Kiểm tra mạng.`;
  if (code === 'not_installed' && p === 'codex') return L`Chưa cài Codex CLI trên máy này.`;
  if (code === 'not_logged_in' && p === 'codex') return L`Codex chưa đăng nhập. Mở Terminal, chạy codex login rồi thử lại.`;
  if (code === 'not_installed') return L`Chưa cài Claude Code CLI trên máy này.`;
  if (code === 'not_logged_in') return L`Claude Code chưa đăng nhập. Mở Terminal, chạy claude rồi gõ /login.`;
  if (code === 'no_key') return L`Chưa có key.`;
  if (status === 402 || /spend_limit|insufficient|quota|billing/.test(code) || /credit balance|billing/i.test(message)) return L`Key đúng nhưng đã hết tiền hoặc vượt hạn mức chi tiêu.`;
  if (status === 401) return L`Key không đúng hoặc đã bị thu hồi.`;
  if (status === 429) return L`Key đúng nhưng đang bị giới hạn tốc độ. Thử lại sau ít phút.`;
  return L`Lỗi${status ? ' ' + status : ''}: ${message || code}`;
}

async function testSource(p) {
  const n = (tests[p]?.n || 0) + 1, key = SIGNED_IN.includes(p) ? null : keyInput(p).value.trim();
  const draft = key !== null && keyDirty(p), t0 = performance.now();
  tests[p] = { n, busy: true };
  drawTest(p);
  let done;
  try {
    const r = await invoke('test_key', { provider: p, key });
    const took = performance.now() - t0;
    done = { ok: r.ok, text: () => (r.ok ? [SIGNED_IN.includes(p) ? L`Đã đăng nhập` : L`Kết nối được`, r.detail, !SIGNED_IN.includes(p) && secs(took), draft && L`key này chưa lưu`].filter(Boolean).join(' · ') : testError(r, p)) };
  } catch (e) { done = { ok: false, text: () => errText(e) }; }
  if (tests[p].n !== n) return; // the key was edited meanwhile
  tests[p] = { n, ...done };
  drawTest(p);
}
function drawTest(p) {
  const t = tests[p] || {}, el = $('[data-result]', keyForm(p)), b = $('[data-test]', keyForm(p));
  b.classList.toggle('loading', !!t.busy);
  b.disabled = !!t.busy || (!SIGNED_IN.includes(p) && !keyInput(p).value.trim());
  el.hidden = !t.text;
  el.textContent = t.text ? (t.ok ? '✓ ' : '✕ ') + t.text() : '';
  el.className = 'key-result ' + (t.ok ? 'ok' : 'bad');
}
function showCopied(b) {
  b.classList.add('done');
  b.innerHTML = IC.check;
  clearTimeout(b.timer);
  b.timer = setTimeout(() => { b.classList.remove('done'); b.innerHTML = IC.copy; }, 1400);
}
$('#keyRows').addEventListener('click', async (e) => {
  const test = e.target.closest('[data-test]'), copy = e.target.closest('[data-copy-key]'), edit = e.target.closest('[data-edit]');
  if (edit) { const t = keyInput(edit.dataset.edit); t.hidden = false; t.focus(); t.select(); fitKey(edit.dataset.edit); }
  if (test) testSource(test.dataset.test);
  if (copy) {
    try { await invoke('copy_text', { text: keyInput(copy.dataset.copyKey).value.trim() }); toast(L`Đã sao chép key`); showCopied(copy); } catch (x) { toast(errText(x), true); }
  }
});
// Collapse a moment after leaving, so a click on something below still lands on it.
$('#keyRows').addEventListener('focusout', (e) => { if (e.target.matches('textarea')) setTimeout(fitKey, 200, e.target.form.dataset.key); });
$('#keyRows').addEventListener('input', (e) => {
  const p = e.target.closest('form').dataset.key;
  if (/\s/.test(e.target.value)) e.target.value = e.target.value.replace(/\s+/g, ''); // pasted line breaks
  tests[p] = { n: (tests[p]?.n || 0) + 1 };
  drawTest(p);
  keyButton(p);
});
$('#keyRows').addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && e.target.matches('textarea')) { e.preventDefault(); e.target.form.requestSubmit(); }
});

async function loadKeys() {
  for (const p of Object.keys(keys)) {
    const key = await invoke('read_key', { provider: p }).catch(() => null) || '';
    const dirty = keyDirty(p);
    keys[p] = key;
    if (!dirty) keyInput(p).value = key;
    keyButton(p);
  }
}

function loadProvider() {
  renderProvider();
  loadKeys();
  // Asking takes a moment (Codex is started for it), so a recent answer will do.
  for (const p of MAPPED) if (state.snap?.[p + 'Key'] && !(Date.now() - maps[p].at < 300_000)) loadMaps(p);
}

async function loadMaps(p) {
  const m = maps[p], box = mapBox(p), hint = $('.map-hint', box);
  if (m.busy) return m.busy;
  if (!m.data) hint.textContent = L`Đang lấy danh sách model…`;
  m.busy = invoke('source_models', { provider: p });
  let data;
  try { data = await m.busy; m.at = data.error ? 0 : Date.now(); } catch (e) { hint.textContent = errText(e); return; } finally { m.busy = null; }
  drawMaps(p, data);
}
function drawMaps(p, data = maps[p].data) {
  const m = maps[p], box = mapBox(p), hint = $('.map-hint', box);
  const keep = mapDirty(p) ? Object.fromEntries(Object.entries(m.sel).map(([id, x]) => [id, x.value])) : {};
  m.data = data;
  if ($$('.map-row', box).length !== data.slots.length) {
    closePop();
    $('.maps', box).innerHTML = data.slots.map((x) => `<div class="map-row"><div class="map-from"><strong>${esc(x.name)}</strong><small></small></div>
      <svg class="map-arrow" viewBox="0 0 24 24"><path d="M5 12h14M14 7l5 5-5 5"/></svg><div data-slot="${esc(x.id)}"></div></div>`).join('');
    for (const x of data.slots) m.sel[x.id] = makeSelect($(`[data-slot="${x.id}"]`, box), { label: () => L`Model ${NAME[p]} cho ${x.name}`, search: p === 'openai', custom: p === 'openai', onchange: () => renderMapState(p) });
  }
  $$('.map-from small', box).forEach((el, i) => { el.textContent = tr(TIER[data.slots[i].tier] || ''); });
  for (const x of data.slots) {
    const value = keep[x.id] ?? savedMap(x);
    const rest = data.models.filter((id) => id !== x.default);
    if (value && !rest.includes(value)) rest.unshift(value); // typed by hand, or no longer listed
    m.sel[x.id].set(value, [{ value: '', label: x.default, hint: L`mặc định` }, ...rest.map((id) => ({ value: id, label: id }))]);
  }
  hint.textContent = data.error ? L`Không lấy được danh sách: ${data.error}.${p === 'openai' ? L` Bạn vẫn gõ tên model được.` : ''}` : L`${data.models.length} model trong tài khoản ${NAME[p]} của bạn`;
  renderMapState(p);
}

// ccgw reads the map at startup, so only a gateway running on that source needs a restart.
const mapLive = (p) => state.snap?.running && state.snap.runningProvider === p;

function renderMapState(p) {
  const { data, sel } = maps[p], box = mapBox(p), slots = data?.slots || [];
  $('.map-save', box).disabled = !mapDirty(p);
  $('.map-save', box).textContent = mapLive(p) ? L`Lưu và khởi động lại` : L`Lưu`;
  $('.map-reset', box).disabled = slots.every((x) => sel[x.id].value === '');
  for (const x of slots) sel[x.id].host.classList.toggle('changed', sel[x.id].value !== savedMap(x));
}

function renderProvider() {
  const s = state.snap;
  if (!s) return;
  const hasKey = (id) => SIGNED_IN.includes(id) || !!s[id + 'Key'];
  for (const id of SRC) {
    const st = $('[data-state]', keyForm(id)), used = s.running && s.runningProvider === id;
    st.textContent = used ? L`Đang dùng` : hasKey(id) ? '' : L`Chưa có key`;
    st.className = 'key-state' + (used ? ' ok' : '');
  }
  for (const p of MAPPED) {
    const has = !!s[p + 'Key'];
    mapBox(p).hidden = !has;
    if (has && !maps[p].data && !maps[p].busy && state.page === 'provider') loadMaps(p);
    if (maps[p].data) renderMapState(p);
  }
}

document.addEventListener('click', (e) => { const b = e.target.closest('[data-page-link]'); if (b) go(b.dataset.pageLink); });


$$('form.key-block').forEach((f) => (f.onsubmit = async (e) => {
  e.preventDefault();
  const p = f.dataset.key;
  if (SIGNED_IN.includes(p)) return;
  const input = keyInput(p);
  const key = input.value.trim();
  if (!key || !keyDirty(p)) return input.focus();
  try {
    await invoke('save_key', { provider: p, key });
    input.value = keys[p] = key;
    keyButton(p);
    toast(L`Đã lưu key ${PROVIDER_LABEL[p]}`);
    await refreshSnap();
    if (maps[p]) loadMaps(p); // another account may list other models
    // Only the source in use reads its key right now.
    if (state.snap.running && state.snap.runningProvider === p
        && (await confirmBox(L`ccgw đang dùng ${PROVIDER_LABEL[p]}. Khởi động lại để dùng key mới?`, { yes: L`Khởi động lại` }))) run(['restart']);
  } catch (err) { toast(errText(err), true); }
}));

$('#keyRows').addEventListener('click', (e) => {
  const p = e.target.closest('.key-sub')?.dataset.map;
  if (!p) return;
  if (e.target.closest('.map-save')) saveMap(p);
  else if (e.target.closest('.map-reset')) { Object.values(maps[p].sel).forEach((x) => x.set('')); renderMapState(p); }
});
async function saveMap(p) {
  const live = mapLive(p), { sessions } = state.snap, { data, sel } = maps[p];
  if (live && sessions > 0
      && !(await confirmBox(L`Lưu và khởi động lại ccgw? ${sessions} hội thoại đang mở có thể bị ngắt giữa chừng.`, { yes: L`Lưu` }))) return;
  trigger = $('.map-save', mapBox(p));
  if ((await run(['provider', 'map', p, ...data.slots.map((x) => `${x.id}=${sel[x.id].value}`)])).code !== 0) return;
  // Saved: the choices on screen are the stored ones now.
  for (const x of data.slots) x.model = sel[x.id].value || x.default;
  renderMapState(p);
  if (!live) return;
  trigger = $('.map-save', mapBox(p));
  if ((await run(['restart'])).code === 0) toast(L`Đã áp dụng map model mới`);
}

// ---------------------------------------------------------------- account (official)

let signing = false;

async function signIn() {
  if (state.job && !state.job.done) return toast(L`Đang chạy một lệnh khác, đợi xong đã`, true);
  if (topo.t?.mainRunning && !(await confirmBox(L`Bản Gateway sẽ tạm đóng trong lúc bạn đăng nhập, rồi tự mở lại khi xong.`, { yes: L`Đăng nhập` }))) return;
  signing = true;
  if (state.scope !== 'official') setScope('official');
  go('account');
  await run(['desktop', 'official', '--sign-in']);
  signing = false;
  await refreshSignIn();
}

function renderAccount() {
  const [tone, title, text, btn] = signing
    ? ['wait', L`Đang chờ bạn đăng nhập`, L`Đăng nhập trong cửa sổ Claude vừa mở. Trang này tự cập nhật khi xong.`, `<button class="ghost" id="signStop">${L`Dừng chờ`}</button>`]
    : topo.signedIn == null ? ['', L`Đang kiểm tra…`, '', '']
      : topo.signedIn ? ['on', L`Đã đăng nhập claude.ai`, L`Bản Official dùng tài khoản này và giữ đăng nhập kể cả khi đóng.`, `<button class="ghost" data-run="desktop official">${L`Mở bản Official`}</button>`]
        : ['', L`Chưa đăng nhập`, L`Bản Official cần một tài khoản claude.ai để chat.`, `<button class="primary" id="signIn">${L`Đăng nhập`}</button>`];
  const html = `<div class="hero-state"><span class="ring ${tone}"><span></span></span><div><div class="hero-title">${title}</div><div class="hero-meta">${text}</div></div></div><div class="hero-actions">${btn}</div>`;
  const el = $('#account');
  if (el.dataset.v !== html) { el.innerHTML = html; el.dataset.v = html; }
}
$('#account').addEventListener('click', (e) => {
  if (e.target.closest('#signIn')) signIn();
  else if (e.target.closest('#signStop') && state.job && !state.job.done) {
    setBusy(e.target, true);
    invoke('cancel', { id: state.job.id });
  }
});

// ---------------------------------------------------------------- connectors

async function loadConnectors() {
  const official = state.scope === 'official';
  const list = $('#cnList');
  let data;
  try { data = await invoke('connectors', { official }); } catch (e) {
    list.innerHTML = `<div class="empty">${esc(e)}</div>`;
    return;
  }
  if (state.scope !== (official ? 'official' : 'gateway')) return; // switched while loading
  $('#bypassWrap').hidden = official;
  $('#bypassAll').checked = data.bypassAll;
  $('#cnCustom').hidden = official;
  $('#cnAddHint').textContent = official
    ? L`Bản official chỉ nhận connector cục bộ; connector từ xa thêm trong Settings của nó`
    : L`Đăng nhập qua trình duyệt, Desktop sẽ khởi động lại`;

  list.innerHTML = data.items.length ? data.items.map((c) => `
    <div class="cn" data-name="${esc(c.name)}">
      <span class="cn-icon">${esc(c.name[0])}</span>
      <div class="cn-main">
        <div class="cn-name">${esc(c.name)}<span class="badge${c.kind === 'local' ? ' accent' : ''}">${c.kind === 'oauth' ? 'OAuth' : c.kind === 'local' ? L`Cục bộ` : L`Từ xa`}</span></div>
        <div class="cn-target" title="${esc(c.target)}">${esc(c.target)}</div>
      </div>
      ${official ? '<span></span>' : `<label class="switch-label" title="${data.bypassAll ? L`Đang bỏ hỏi quyền cho mọi connector` : ''}">${L`Hỏi trước`}
        <input type="checkbox" class="switch" data-ask ${c.noPrompts ? '' : 'checked'} ${data.bypassAll ? 'disabled' : ''}></label>`}
      <button class="ghost sm danger" data-remove>${L`Gỡ`}</button>
    </div>`).join('') : `<div class="empty">${L`Chưa có connector nào.`}</div>`;

  const have = new Set(data.items.map((c) => c.name));
  const presets = data.presets.filter((p) => !have.has(p) && (!official || LOCAL_PRESETS.includes(p)));
  $('#cnPresets').innerHTML = presets.length
    ? presets.map((p) => `<button class="chip" data-preset="${esc(p)}">${esc(p)}</button>`).join('')
    : `<span class="hint">${L`Đã thêm đủ các preset.`}</span>`;
}

const scopeArgs = () => (state.scope === 'official' ? ['--official'] : []);

$('#cnList').addEventListener('click', async (e) => {
  const row = e.target.closest('.cn');
  if (!row || !e.target.closest('[data-remove]')) return;
  const name = row.dataset.name;
  if (!(await confirmBox(L`Gỡ connector "${name}"? Claude Desktop sẽ khởi động lại nếu đang mở.`, { yes: L`Gỡ`, danger: true }))) return;
  await run(['connector', 'remove', name, ...scopeArgs()]);
  loadConnectors();
});
$('#cnList').addEventListener('change', async (e) => {
  const sw = e.target.closest('[data-ask]');
  if (!sw) return;
  const name = sw.closest('.cn').dataset.name;
  const ask = sw.checked;
  if (!ask && !(await confirmBox(L`Cho "${name}" chạy tool mà không hỏi? Tool có thể gửi email, sửa dữ liệu… mà không cần bạn xác nhận.`, { yes: L`Bỏ hỏi`, danger: true }))) {
    sw.checked = true;
    return;
  }
  await run(['permissions', ask ? 'ask' : 'bypass', name]);
  loadConnectors();
});
$('#bypassAll').addEventListener('change', async (e) => {
  const on = e.target.checked;
  if (on && !(await confirmBox(L`Bỏ hỏi quyền cho mọi connector? Tool sẽ chạy mà không cần xác nhận.`, { yes: L`Bỏ hỏi`, danger: true }))) {
    e.target.checked = false;
    return;
  }
  await run(['permissions', on ? 'bypass' : 'ask']);
  loadConnectors();
});
$('#cnPresets').addEventListener('click', async (e) => {
  const p = e.target.closest('[data-preset]')?.dataset.preset;
  if (!p) return;
  if (!(await confirmBox(L`Thêm connector "${p}"? Có thể cần đăng nhập trong trình duyệt; Claude Desktop sẽ khởi động lại.`, { yes: L`Thêm` }))) return;
  await run(['connector', 'add', p, ...scopeArgs()]);
  loadConnectors();
});
$('#cnCustom').onsubmit = async (e) => {
  e.preventDefault();
  const name = $('#cnName').value.trim().toLowerCase();
  const url = $('#cnUrl').value.trim();
  if (!/^https:\/\//.test(url)) return toast(L`URL phải bắt đầu bằng https://`, true);
  const r = await run(['connector', 'add', name, '--url', url]);
  if (r.code === 0) { $('#cnName').value = ''; $('#cnUrl').value = ''; }
  loadConnectors();
};

// ---------------------------------------------------------------- navigation

const LOADERS = { overview: () => { refreshTopo(); refreshSignIn(); }, provider: loadProvider, account: () => { renderAccount(); refreshSignIn(); }, connectors: loadConnectors, playground: () => { loadPlayground(); $('#pgInput').focus(); }, usage: () => { renderUsage(); refreshActivity(); }, logs: () => loadLogs().catch((e) => toast(errText(e), true)) };

function drawTitle() {
  [$('#title').textContent, $('#subtitle').textContent] = PAGES[state.page][state.scope].map(tr);
}

/** `fresh`: draw and enter again even when the page is on screen already. */
function go(page, fresh = false) {
  const text = PAGES[page]?.[state.scope];
  if (!text) return;
  // Pressed again on its own page: nothing to load or to animate, only back to the top.
  if (!fresh && state.page === page && $('#page-' + page).classList.contains('on')) return $('.scroll').scrollTo({ top: 0, behavior: 'smooth' });
  // Going quickly from page to page, entrances cut off half way would only flicker.
  const now = performance.now();
  $('.scroll').classList.toggle('still', !fresh && now - state.wentAt < 450);
  state.wentAt = now;
  state.page = page;
  closePop();
  $$('.nav button').forEach((b) => {
    b.classList.toggle('on', b.dataset.page === page);
    b.toggleAttribute('aria-current', b.dataset.page === page);
  });
  $('.nav').style.setProperty('--i', pagesNow().indexOf(page));
  $$('.page').forEach((p) => p.classList.remove('on'));
  if (fresh) void document.body.offsetWidth; // lets the same page play its entrance again
  $('#page-' + page).classList.add('on');
  drawTitle();
  $('.scroll').scrollTop = 0;
  LOADERS[page]?.();
}
$$('.nav button').forEach((b) => (b.onclick = () => go(b.dataset.page)));

// ---- which Desktop the whole app is about. This only changes what is shown,
// never what is running.
const pagesNow = () => Object.keys(PAGES).filter((p) => PAGES[p][state.scope]);

/** Marks one button of a segmented control; its thumb slides there (--i). */
function pickSeg(sel, is) {
  $$(`${sel} button`).forEach((b, i) => {
    const on = is(b);
    b.classList.toggle('on', on);
    b.setAttribute('aria-checked', on);
    b.tabIndex = on ? 0 : -1;
    if (on) $(sel).style.setProperty('--i', i);
  });
}

function setScope(scope) {
  state.scope = scope;
  store.set('scope', scope);
  document.body.dataset.scope = scope;
  pickSeg('#scope', (b) => b.dataset.scope === scope);
  const pages = pagesNow();
  $$('.nav button').forEach((b) => {
    const n = pages.indexOf(b.dataset.page);
    b.hidden = n < 0;
    $('kbd', b).textContent = (MAC ? '⌘' : 'Ctrl ') + (n + 1);
  });
  renderStatus();
  renderMap();
  go(pages.includes(state.page) ? state.page : pages.includes(TWIN[state.page]) ? TWIN[state.page] : 'overview', true);
}
// ---- theme and language

function setTheme(theme) {
  prefs.theme = theme;
  store.set('theme', theme);
  applyTheme();
  pickSeg('#themeSeg', (b) => b.dataset.themePref === theme);
  sendPrefs();
}
function setLang(lang) {
  prefs.lang = lang;
  store.set('lang', lang);
  document.documentElement.lang = lang;
  pickSeg('#langSeg', (b) => b.dataset.lang === lang);
  scanned.forEach((write) => write());
  closePop();
  drawTitle();
  drawEyes(); // also redraws everything that follows the snapshot
  renderMap();
  renderApply();
  renderAccount();
  if (state.page === 'provider') renderProvider();
  SRC.forEach(drawTest);
  MAPPED.forEach((p) => { if (maps[p].data) drawMaps(p); });
  drawSend();
  drawUpdate();
  if (!pg.msgs.length && !pg.busy) renderEmpty();
  loadPlayground();
  redrawActivity();
  sendPrefs();
}
// The window frame and the menu-bar menu follow too.
const sendPrefs = () => invoke('set_prefs', { lang: prefs.lang, theme: prefs.theme }).catch(() => {});

/** Clicks and arrow keys of a segmented control. */
function bindSeg(sel, set) {
  $(sel).addEventListener('click', (e) => { const b = e.target.closest('button'); if (b && !b.classList.contains('on')) set(b); });
  $(sel).addEventListener('keydown', (e) => {
    const d = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (!d) return;
    e.preventDefault();
    const all = $$('button', $(sel)), b = all[(all.findIndex((x) => x.classList.contains('on')) + d + all.length) % all.length];
    set(b);
    b.focus();
  });
}
bindSeg('#scope', (b) => setScope(b.dataset.scope));
bindSeg('#themeSeg', (b) => setTheme(b.dataset.themePref));
bindSeg('#langSeg', (b) => setLang(b.dataset.lang));
initActivity();

// ---------------------------------------------------------------- updates of this app
//
// One button, in the sidebar: it looks for a new version, and once there is one the
// same button downloads, installs and restarts. A quiet look happens at start and
// every few hours, so the button can offer it by itself.

const upd = { version: '', next: '', phase: '', percent: 0 }; // phase: '' | 'checking' | 'installing'

function drawUpdate() {
  const b = $('#appUpdate'), busy = upd.phase === 'installing';
  $('#appVersion').textContent = upd.version ? `App ${upd.version}` : 'App';
  $('#appUpdateText').textContent = busy ? (upd.percent < 100 ? L`Đang tải ${upd.percent}%` : L`Đang cài, app sẽ tự mở lại`)
    : upd.phase ? L`Đang kiểm tra…` : upd.next ? L`Cập nhật lên ${upd.next}` : L`Kiểm tra cập nhật`;
  b.classList.toggle('new', !!upd.next);
  b.classList.toggle('busy', !!upd.phase);
  b.setAttribute('aria-busy', !!upd.phase);
  b.style.setProperty('--p', busy ? upd.percent + '%' : '0%');
}
async function checkApp(quiet) {
  if (upd.phase) return;
  upd.phase = 'checking';
  if (!quiet) drawUpdate();
  try {
    upd.next = await invoke('check_update') || '';
    if (!quiet) toast(upd.next ? L`Có bản ${upd.next}. Bấm lần nữa để cập nhật.` : L`Bạn đang dùng bản mới nhất`);
  } catch (e) {
    if (quiet) console.warn(e); else toast(errText(e), true);
  }
  upd.phase = '';
  drawUpdate();
}
async function installApp() {
  // Restarting the panel would cut off a command it is running.
  if (state.job && !state.job.done) return toast(L`Đang chạy một lệnh khác, đợi xong đã`, true);
  Object.assign(upd, { phase: 'installing', percent: 0 });
  drawUpdate();
  try { await invoke('install_update'); } catch (e) {
    upd.phase = '';
    toast(errText(e), true);
    drawUpdate();
  }
}
$('#appUpdate').onclick = () => { if (!upd.phase) upd.next ? installApp() : checkApp(); };
T.event.listen('update', ({ payload }) => { upd.percent = payload; drawUpdate(); });

function refreshAll() {
  refreshSnap();
  refreshTopo();
  if (state.page === 'overview') refreshSignIn();
  refreshActivity();
  if (!['overview', 'playground', 'usage', 'logs'].includes(state.page)) LOADERS[state.page]?.();
}
$('#refresh').onclick = () => {
  const b = $('#refresh');
  b.classList.remove('spin-once');
  void b.offsetWidth;
  b.classList.add('spin-once');
  MAPPED.forEach((p) => { maps[p].at = 0; });
  refreshAll();
  if (state.page === 'logs') loadLogs();
};

function bindKeys() {
  document.onkeydown = (e) => {
    const mod = e.metaKey || e.ctrlKey;
    if (mod && /^[1-9]$/.test(e.key)) { e.preventDefault(); go(pagesNow()[+e.key - 1]); }
    else if (mod && e.key.toLowerCase() === 'r') { e.preventDefault(); $('#refresh').click(); }
  };
}
bindKeys();

// ---------------------------------------------------------------- boot

(async function boot() {
  const started = performance.now();
  setScope(store.get('scope') === 'official' ? 'official' : 'gateway'); // also loads the first page
  setTheme(prefs.theme);
  setLang(prefs.lang);
  // The loading page leaves once there is something true to show, or after 5 s regardless.
  const ready = Promise.all([refreshSnap(), refreshTopo()]);
  refreshActivity();
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  Promise.race([ready, wait(5000)]).then(() => wait(Math.max(0, 250 - (performance.now() - started)))).then(() => {
    const el = $('#splash');
    el.classList.add('leave');
    go(state.page, true); // the page makes its entrance as the splash lifts
    setTimeout(() => { el.hidden = true; }, 260);
  });
  invoke('app_version').then((v) => {
    upd.version = v;
    drawUpdate();
    const last = store.get('version');
    if (last && upd.version && last !== upd.version) toast(L`Đã cập nhật CCGW Panel lên ${upd.version}`);
    if (upd.version) store.set('version', upd.version);
  });
  // Behind another window a look every six seconds is plenty.
  let ticks = 0;
  setInterval(() => { if (!document.hidden && (!away || ++ticks % 3 === 0)) { refreshSnap(true); refreshTopo(true); refreshActivity(); } }, 2000);
  setTimeout(() => checkApp(true), 4000);
  setInterval(() => checkApp(true), 6 * 3_600_000);
  // Polling pauses while the window is hidden; catch up the moment it shows again.
  document.addEventListener('visibilitychange', () => { if (!document.hidden) refreshAll(); });
  setInterval(() => { if (!document.hidden && state.page === 'logs') pollLogs(); }, 1000);
})();
