'use strict';
// What went through ccgw: the Usage page (tokens over time, per source and model) and
// the Logs page (one row per request, and the gateway's own log). Loaded before
// app.js, which supplies $, state, invoke… and calls initActivity().
//
// The numbers come from ~/.ccgw/usage.jsonl, where ccgw adds a line per request:
// { at, provider, model, input, output, cacheRead, cacheWrite, ms, status, error? }

const act = { rows: [], offset: 0, loaded: false, range: '7d', view: 'requests', only: 'all', sysOnly: 'all', open: new Set(), logOffset: 0, logLines: [] };

const locale = () => (prefs.lang === 'en' ? 'en-US' : 'vi-VN');
// Formatters are kept: making one for every value (what toLocaleString does) is what
// made long lists slow to draw.
const formats = new Map();
function format(Kind, options) {
  const key = Kind.name + locale() + JSON.stringify(options);
  if (!formats.has(key)) formats.set(key, new Kind(locale(), options));
  return formats.get(key);
}
const num = (n) => format(Intl.NumberFormat).format(n);
const date = (d, options) => format(Intl.DateTimeFormat, options).format(d);
const two = (n) => String(n).padStart(2, '0');
/** 13:05:09, the same in both languages. */
const timeOf = (ms) => { const d = new Date(ms); return `${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`; };
/** 9,840 in full; 12.9K and 4.2M from ten thousand up. */
function short(n) {
  if (n < 10_000) return num(n);
  const [by, unit] = n < 999_950 ? [1e3, 'K'] : n < 999_950_000 ? [1e6, 'M'] : [1e9, 'B'];
  return format(Intl.NumberFormat, { maximumFractionDigits: 1 }).format(n / by) + unit;
}
const tokensIn = (r) => r.input + r.cacheRead + r.cacheWrite;
/** What a request added. Each step sends the whole conversation again, nearly all of it read
    back from the cache at a tenth of the price: counted in, it would drown everything else. */
const tokensNew = (r) => r.input + r.cacheWrite + r.output;
// A row marked extra belongs to a request that has its own: tokens its reply did not tell of.
const isFailed = (r) => r.status >= 400 && r.status !== 499;
const midnight = (ms = Date.now()) => new Date(ms).setHours(0, 0, 0, 0);

/** Reads what was added since last time. True when there is something new. */
async function pullUsage() {
  if (act.pulling) return act.pulling;
  act.pulling = (async () => {
    const before = act.offset;
    for (;;) {
      const [offset, text, reset] = await invoke('usage_since', { offset: act.offset });
      if (reset) act.rows = [];
      for (const line of text.split('\n')) if (line) { try { act.rows.push(JSON.parse(line)); } catch {} }
      const done = !text || offset === act.offset;
      act.offset = offset;
      if (done) break;
    }
    const first = !act.loaded;
    act.loaded = true;
    return first || act.offset !== before;
  })();
  try { return await act.pulling; } catch (e) { console.error(e); return false; } finally { act.pulling = null; }
}

async function refreshActivity() {
  if (!(await pullUsage())) return;
  renderToday();
  if (state.page === 'usage') renderUsage();
  if (state.page === 'logs') renderRequests();
}
function renderToday() {
  const from = midnight();
  let sum = 0;
  for (let i = act.rows.length - 1; i >= 0 && act.rows[i].at >= from - 3_600_000; i--) if (act.rows[i].at >= from) sum += tokensNew(act.rows[i]);
  $('#stToday').textContent = short(sum);
  $('#stToday').title = num(sum);
}

// ---------------------------------------------------------------- usage

/** The bars of a range: start times, and how to name one on the axis and in full. */
function bucketsFor(range, rows) {
  const now = new Date(), day = date;
  if (range === 'today') {
    const from = midnight();
    return { starts: Array.from({ length: 24 }, (_, h) => new Date(from).setHours(h)), axis: (t) => String(new Date(t).getHours()).padStart(2, '0') + 'h',
      full: (t) => { const h = new Date(t).getHours(); return `${h}:00 – ${h}:59`; } };
  }
  const daily = { axis: (t) => day(t, { day: 'numeric', month: 'numeric' }), full: (t) => day(t, { weekday: 'long', day: 'numeric', month: 'long' }) };
  const back = (n) => Array.from({ length: n }, (_, i) => new Date(now.getFullYear(), now.getMonth(), now.getDate() - n + 1 + i).getTime());
  if (range === '7d') return { starts: back(7), ...daily };
  if (range === '30d') return { starts: back(30), ...daily };
  const first = new Date(rows[0]?.at ?? now), days = Math.round((midnight() - midnight(first)) / 86_400_000) + 1;
  if (days <= 60) return { starts: back(Math.max(7, days)), ...daily };
  const months = (now.getFullYear() - first.getFullYear()) * 12 + now.getMonth() - first.getMonth() + 1;
  return { starts: Array.from({ length: months }, (_, i) => new Date(first.getFullYear(), first.getMonth() + i, 1).getTime()), axis: (t) => day(t, { month: 'numeric', year: '2-digit' }), full: (t) => day(t, { month: 'long', year: 'numeric' }) };
}

function addUp(rows, key) {
  const sums = new Map();
  for (const r of rows) {
    const id = key(r);
    let s = sums.get(id);
    if (!s) sums.set(id, s = { id, provider: r.provider, requests: 0, failed: 0, moved: 0, input: 0, cached: 0, output: 0, total: 0 });
    if (r.next) { s.moved++; continue; } // the source that took over has its own row
    if (!r.extra) s.requests++;
    if (isFailed(r)) s.failed++;
    s.input += r.input + r.cacheWrite;
    s.cached += r.cacheRead;
    s.output += r.output;
    s.total += tokensNew(r);
  }
  return [...sums.values()].sort((a, b) => b.total - a.total || b.requests - a.requests);
}

const sourceName = (id) => PROVIDER_LABEL[id] || id;
const swatch = (id) => `<i class="sw" data-src="${esc(id)}"></i>`;

function renderUsage() {
  const s = state.snap;
  const old = !!s?.running && !s.counts; // a gateway started before ccgw could count
  $('#usageOld').hidden = !old;
  const buckets = bucketsFor(act.range, act.rows), from = buckets.starts[0];
  const rows = act.rows.filter((r) => r.at >= from);
  const empty = act.loaded && !rows.length;
  $('#usageBody').hidden = !act.loaded || empty;
  $('#usageEmpty').hidden = !empty;
  if (empty) {
    $('#usageEmpty').innerHTML = `<strong>${act.rows.length ? L`Không có yêu cầu nào trong khoảng này` : L`Chưa có số liệu`}</strong>
      <span>${act.rows.length ? L`Chọn khoảng dài hơn để xem.` : L`ccgw đếm token từ phiên bản này trở đi. Gửi một tin nhắn là có số ngay.`}</span>
      ${act.rows.length ? '' : `<button class="primary" data-page-link="playground">${L`Mở Playground`}</button>`}`;
    return;
  }
  $('#usageEmpty').innerHTML = '';
  if (!rows.length) return;

  const all = addUp(rows, () => '')[0];
  $('#uTotal').textContent = short(all.total);
  $('#uTotal').title = num(all.total);
  $('#uIn').textContent = short(all.input);
  $('#uInNote').textContent = all.cached ? L`thêm ${short(all.cached)} đọc lại từ cache` : L`không dùng cache`;
  $('#uInNote').title = num(all.cached);
  $('#uOut').textContent = short(all.output);
  $('#uOutNote').textContent = L`${num(Math.round(all.output / (all.requests || 1)))} mỗi yêu cầu`;
  $('#uReq').textContent = num(all.requests);
  $('#uReqNote').textContent = [all.failed ? L`${num(all.failed)} lỗi` : L`không có lỗi`, all.moved && L`${num(all.moved)} lần đổi nguồn`].filter(Boolean).join(' · ');
  $('#uReqNote').classList.toggle('bad', !!all.failed);
  $('#uTotalNote').textContent = L`từ ${date(rows[0].at)}`;

  // Stacked in the fixed order of the sources, so a colour always means the same one.
  const bars = buckets.starts.map(() => ({}));
  let at = 0;
  for (const r of [...rows].sort((a, b) => a.at - b.at)) {
    while (at + 1 < bars.length && r.at >= buckets.starts[at + 1]) at++;
    bars[at][r.provider] = (bars[at][r.provider] || 0) + tokensNew(r);
  }
  const sources = addUp(rows, (r) => r.provider);
  const order = [...SRC, ...sources.map((x) => x.id).filter((id) => !SRC.includes(id))].filter((id) => sources.some((x) => x.id === id));
  act.chart = { ...buckets, bars, order };
  $('#uChart').setAttribute('aria-label', L`Token theo thời gian, dùng phím mũi tên để xem từng cột`);
  $('#uLegend').innerHTML = order.map((id) => `<span>${swatch(id)}${esc(sourceName(id))}</span>`).join('');
  $('#uLegend').hidden = order.length < 2;
  drawChart();
  $('#uTable').innerHTML = `<table class="grid"><thead><tr><th>${act.range === 'today' ? L`Giờ` : L`Ngày`}</th>${order.map((id) => `<th>${esc(sourceName(id))}</th>`).join('')}<th>${L`Tổng`}</th></tr></thead><tbody>${
    bars.map((b, i) => [b, i]).filter(([b]) => Object.keys(b).length).reverse().map(([b, i]) => `<tr><td>${esc(buckets.full(buckets.starts[i]))}</td>${order.map((id) => `<td>${num(b[id] || 0)}</td>`).join('')}<td>${num(Object.values(b).reduce((x, y) => x + y, 0))}</td></tr>`).join('')}</tbody></table>`;

  const table = (list, name) => `<table class="grid sums"><thead><tr><th>${name}</th><th>${L`Yêu cầu`}</th><th>${L`Vào`}</th><th title="${esc(L`Phần hội thoại cũ gửi lại ở mỗi bước, giá khoảng 1/10. Không tính vào tổng.`)}">${L`Đọc từ cache`}</th><th>${L`Ra`}</th><th class="share">${L`Tỉ lệ`}</th></tr></thead><tbody>${list.map((x) => {
    const pct = all.total ? (x.total / all.total) * 100 : 0;
    return `<tr><td>${swatch(x.provider)}<span title="${esc(x.label)}">${esc(x.label)}</span></td><td>${num(x.requests)}${x.failed ? `<small class="bad"> ${L`${num(x.failed)} lỗi`}</small>` : ''}${x.moved ? `<small title="${esc(L`${num(x.moved)} lần lỗi, nguồn khác đã trả lời thay`)}"> +${num(x.moved)}↷</small>` : ''}</td><td title="${num(x.input)}">${short(x.input)}</td><td title="${num(x.cached)}">${short(x.cached)}</td><td title="${num(x.output)}">${short(x.output)}</td>
      <td class="share"><span class="meter" data-src="${esc(x.provider)}"><i style="width:${pct}%"></i></span><b>${pct > 0 && pct < 1 ? '<1' : Math.round(pct)}%</b></td></tr>`;
  }).join('')}</tbody></table>`;
  $('#uSources').innerHTML = table(sources.map((x) => ({ ...x, label: sourceName(x.id) })), L`Nguồn`);
  $('#uModels').innerHTML = table(addUp(rows, (r) => `${r.provider}\n${r.model}`).map((x) => ({ ...x, label: x.id.split('\n')[1] })), 'Model');
}

/** Round axis steps: at most four lines, topping the tallest bar. */
function axisStep(max) {
  const raw = Math.max(1, max / 4), unit = 10 ** Math.floor(Math.log10(raw));
  return [1, 2, 2.5, 5, 10].map((k) => k * unit).find((s) => s >= raw && s >= 1);
}

const PLOT = { h: 190, left: 46, top: 10, bottom: 22 };
function drawChart() {
  const el = $('#uChart'), c = act.chart, width = el.clientWidth;
  if (!c || !width) return;
  const totals = c.bars.map((b) => Object.values(b).reduce((x, y) => x + y, 0));
  const step = axisStep(Math.max(...totals)), lines = Math.max(1, Math.ceil(Math.max(...totals) / step)), top = step * lines;
  const plotH = PLOT.h - PLOT.top - PLOT.bottom, base = PLOT.h - PLOT.bottom, band = (width - PLOT.left) / c.bars.length;
  const bar = Math.max(2, Math.min(24, band - 3)), y = (v) => base - (v / top) * plotH;
  let out = '';
  for (let i = 0; i <= lines; i++) {
    const at = Math.round(y(i * step)) + 0.5;
    out += `<line class="gl${i ? '' : ' zero'}" x1="${PLOT.left}" x2="${width}" y1="${at}" y2="${at}"/><text class="ax" x="${PLOT.left - 8}" y="${at + 4}" text-anchor="end">${short(i * step)}</text>`;
  }
  const every = Math.ceil(44 / band);
  c.bars.forEach((b, i) => {
    const x = PLOT.left + band * i + (band - bar) / 2;
    const parts = c.order.filter((id) => b[id]);
    let sum = 0;
    parts.forEach((id, n) => {
      const last = n === parts.length - 1, from = y(sum), to = y(sum += b[id]);
      const h = Math.max(1.5, from - to - (last ? 0 : 2)), r = last ? Math.min(4, bar / 2, h) : 0; // 2px of surface between the parts
      const t = from - h;
      out += `<path class="seg-bar" data-src="${esc(id)}" data-b="${i}" d="M${x} ${from}V${t + r}q0 ${-r} ${r} ${-r}h${bar - 2 * r}q${r} 0 ${r} ${r}V${from}z"/>`;
    });
    if (i % every === 0) out += `<text class="ax" x="${PLOT.left + band * (i + 0.5)}" y="${PLOT.h - 5}" text-anchor="middle">${esc(c.axis(c.starts[i]))}</text>`;
  });
  el.innerHTML = `<svg width="${width}" height="${PLOT.h}" viewBox="0 0 ${width} ${PLOT.h}" aria-hidden="true"><rect class="hover" y="${PLOT.top}" width="${band}" height="${plotH}"/>${out}</svg><div class="tip" hidden></div>`;
  act.band = band;
}
function pointChart(i) {
  const el = $('#uChart'), tip = $('.tip', el), c = act.chart, hover = $('.hover', el);
  act.at = i;
  if (i == null || !c?.bars[i]) { if (tip) tip.hidden = true; hover?.classList.remove('on'); return; }
  const parts = c.order.filter((id) => c.bars[i][id]), total = parts.reduce((x, id) => x + c.bars[i][id], 0);
  tip.innerHTML = `<div class="tip-h">${esc(c.full(c.starts[i]))}</div>${parts.length ? '' : `<div class="tip-n">${L`Không có yêu cầu`}</div>`}${parts.map((id) => `<div class="tip-r">${swatch(id)}<span>${esc(sourceName(id))}</span><b>${num(c.bars[i][id])}</b></div>`).join('')}${parts.length > 1 ? `<div class="tip-r sum"><span>${L`Tổng`}</span><b>${num(total)}</b></div>` : ''}`;
  tip.hidden = false;
  const mid = PLOT.left + act.band * (i + 0.5), w = tip.offsetWidth;
  tip.style.left = (mid + 14 + w > el.clientWidth ? Math.max(0, mid - w - 14) : mid + 14) + 'px';
  hover.setAttribute('x', PLOT.left + act.band * i);
  hover.classList.add('on');
}

// ---------------------------------------------------------------- requests

const REASONS = { 499: 'Đã dừng giữa chừng' };
const duration = (ms) => (ms < 1000 ? `${ms} ms` : secs(ms));
function requestRow(r) {
  const id = `${r.at}:${r.ms}:${r.model}`, open = act.open.has(id), bad = isFailed(r), stopped = r.status === 499;
  const detail = !open ? '' : `<div class="rq-more">${bad ? `<p class="rq-err">${esc(friendly(r.error || '') || L`Nguồn AI báo lỗi`)}</p>${r.next ? `<p>${L`ccgw đã chuyển yêu cầu này sang ${esc(sourceName(r.next))}.`}</p>` : ''}<code>${esc(r.error || `HTTP ${r.status}`)}</code>` : stopped ? `<p>${tr(REASONS[499])}</p>` : ''}
    <dl><div><dt>${L`Token vào mới`}</dt><dd>${num(r.input)}</dd></div><div><dt>${L`Đọc từ cache`}</dt><dd>${num(r.cacheRead)}</dd></div><div><dt>${L`Ghi vào cache`}</dt><dd>${num(r.cacheWrite)}</dd></div><div><dt>${L`Token ra`}</dt><dd>${num(r.output)}</dd></div><div><dt>${L`Thời gian`}</dt><dd>${duration(r.ms)}</dd></div><div><dt>${L`Tốc độ`}</dt><dd>${r.output && r.ms ? L`${num(Math.round(r.output / (r.ms / 1000)))} token/giây` : '–'}</dd></div></dl></div>`;
  return `<div class="rq ${bad ? 'bad' : ''} ${open ? 'open' : ''}"><button class="rq-line" data-rq="${esc(id)}" aria-expanded="${open}">
    <span class="rq-t">${timeOf(r.at)}</span>
    <span class="rq-st ${r.next ? 'moved' : bad ? 'bad' : stopped ? '' : 'ok'}">${r.next ? L`Đã đổi` : bad ? L`Lỗi ${r.status}` : stopped ? L`Đã dừng` : 'OK'}</span>
    <span class="rq-src">${swatch(r.provider)}${esc(sourceName(r.provider))}</span><span class="rq-m" title="${esc(r.model)}">${esc(r.model)}</span>
    <span class="rq-n">${short(tokensIn(r))}</span><span class="rq-n">${short(r.output)}</span><span class="rq-n">${duration(r.ms)}</span>
    <svg class="chev" viewBox="0 0 24 24"><path d="M9 6l6 6-6 6"/></svg></button>${detail}</div>`;
}
const PAGE = 60; // rows drawn at a time; the next ones come as the end of the list gets near
const haystack = (r) => (r.text ??= `${sourceName(r.provider)} ${r.model} ${r.status} ${r.next || ''} ${r.error || ''}`.toLowerCase());
function renderRequests(more = false) {
  const q = $('#logFilter').value.trim().toLowerCase(), key = `${act.only} ${q}`;
  act.shown = more ? act.shown + PAGE * 2 : key === act.key ? act.shown || PAGE : PAGE;
  act.key = key;
  // In the order they finished: that is when their row appears.
  const shown = [];
  let i = act.rows.length;
  while (i > 0 && shown.length < act.shown) { const r = act.rows[--i]; if (!r.extra && (act.only !== 'bad' || isFailed(r)) && (!q || haystack(r).includes(q))) shown.push(r); }
  const today = midnight(), yesterday = midnight(today - 1);
  let day = '', html = '';
  for (const r of shown) {
    const d = midnight(r.at);
    if (d !== day) {
      day = d;
      html += `<div class="rq-day">${d === today ? L`Hôm nay` : d === yesterday ? L`Hôm qua` : esc(date(d, { weekday: 'long', day: 'numeric', month: 'long' }))}</div>`;
    }
    html += requestRow(r);
  }
  const none = act.rows.length ? L`Không có yêu cầu nào khớp.` : L`Chưa có yêu cầu nào được ghi lại.`;
  $('#reqRows').innerHTML = html || `<div class="empty">${act.loaded ? none : L`Đang tải…`}</div>`;
  $('#reqMore').hidden = i === 0;
}

// ---------------------------------------------------------------- the gateway's own log

const MAX_LOG = 4000;
function logLevel(l) {
  if (/\b(error|failed|failure|exception|✗|ERR)\b/i.test(l)) return 'e';
  if (/\b(warn|warning|retry|cancelled|interrupting|expired)\b/i.test(l)) return 'w';
  return '';
}
const LOG_PAGE = 300;
function logRow(l) {
  const at = /^\d{4}-\d\d-\d\dT[\d:.]+Z\s/.exec(l)?.[0], time = at && new Date(at.trim());
  return `<div class="ln ${logLevel(l)}"><time${time ? ` title="${date(time, { dateStyle: 'medium' })}"` : ''}>${time ? timeOf(time) : ''}</time><span>${esc(at ? l.slice(at.length) : l)}</span></div>`;
}
const logShows = () => {
  const q = $('#logFilter').value.trim().toLowerCase(), bad = act.sysOnly === 'bad';
  return (l) => (!q || l.toLowerCase().includes(q)) && (!bad || logLevel(l) === 'e');
};
const logEnd = () => { if ($('#logFollow').checked) { const el = $('#log'); el.scrollTop = el.scrollHeight; } };
/** The newest lines; older ones are added above as you scroll up to them. */
function renderLog() {
  const lines = act.logLines.filter(logShows());
  act.logOlder = lines.slice(0, -LOG_PAGE);
  $('#log').innerHTML = lines.slice(-LOG_PAGE).map(logRow).join('') || `<div class="empty">${L`Chưa có dòng nào.`}</div>`;
  logEnd();
}
function olderLog() {
  const el = $('#log');
  if (!act.logOlder?.length || el.scrollTop > 400) return;
  const from = el.scrollHeight - el.scrollTop;
  el.insertAdjacentHTML('afterbegin', act.logOlder.splice(-LOG_PAGE).map(logRow).join(''));
  el.scrollTop = el.scrollHeight - from; // what was being read stays where it was
}
/** New lines go at the end; the rest of the list is left alone. */
function appendLog(lines) {
  const add = lines.filter(logShows()), el = $('#log');
  if (!add.length) return;
  $('.empty', el)?.remove();
  el.insertAdjacentHTML('beforeend', add.map(logRow).join(''));
  if ($('#logFollow').checked && el.childElementCount > LOG_PAGE * 3) renderLog(); // grown long: start over
  else logEnd();
}
function pushLog(text, reset) {
  if (reset) act.logLines = [];
  const add = text.split('\n');
  if (add.at(-1) === '') add.pop();
  act.logLines.push(...add);
  if (act.logLines.length > MAX_LOG) act.logLines = act.logLines.slice(-MAX_LOG);
  return add;
}
async function pollLogs() {
  const [off, text, reset] = await invoke('log_since', { offset: act.logOffset });
  act.logOffset = off;
  if (!text && !reset) return;
  const add = pushLog(text, reset);
  if (act.view !== 'system') return;
  if (reset) renderLog(); else appendLog(add);
}
async function loadLogs() {
  showLogs(act.view);
  refreshActivity();
  const [off, text] = await invoke('log_tail');
  act.logOffset = off;
  pushLog(text, true);
  if (act.view === 'system') renderLog();
}
function showLogs(view) {
  act.view = view;
  pickSeg('#logView', (b) => b.dataset.view === view);
  pickSeg('#logOnly', (b) => b.dataset.only === (view === 'system' ? act.sysOnly : act.only));
  $('#reqs').hidden = view !== 'requests';
  $('#sys').hidden = $('#sysTools').hidden = view !== 'system';
  if (view === 'system') renderLog(); else renderRequests();
}

function redrawActivity() { // after a change of language
  renderToday(); // the pages not on screen are drawn when they are opened
  if (state.page === 'usage') renderUsage();
  if (state.page === 'logs') showLogs(act.view);
}

function initActivity() {
  const chart = $('#uChart');
  bindSeg('#usageRange', (b) => { act.range = b.dataset.range; pickSeg('#usageRange', (x) => x === b); renderUsage(); });
  pickSeg('#usageRange', (b) => b.dataset.range === act.range);
  bindSeg('#logView', (b) => showLogs(b.dataset.view));
  bindSeg('#logOnly', (b) => { act[act.view === 'system' ? 'sysOnly' : 'only'] = b.dataset.only; showLogs(act.view); });
  chart.addEventListener('pointermove', (e) => {
    const x = e.clientX - chart.getBoundingClientRect().left - PLOT.left;
    pointChart(x < 0 ? null : Math.min(act.chart.bars.length - 1, Math.floor(x / act.band)));
  });
  chart.addEventListener('pointerleave', () => pointChart(null));
  chart.addEventListener('blur', () => pointChart(null));
  chart.addEventListener('keydown', (e) => {
    const d = { ArrowLeft: -1, ArrowRight: 1 }[e.key], n = act.chart?.bars.length;
    if (!d || !n) return;
    e.preventDefault();
    pointChart(act.at == null ? n - 1 : (act.at + d + n) % n);
  });
  new ResizeObserver(() => { if (state.page === 'usage') drawChart(); }).observe(chart);
  $('#reqRows').addEventListener('click', (e) => {
    const id = e.target.closest('[data-rq]')?.dataset.rq;
    if (!id) return;
    act.open.has(id) ? act.open.delete(id) : act.open.add(id);
    renderRequests();
    $$('[data-rq]', $('#reqRows')).find((b) => b.dataset.rq === id)?.focus({ preventScroll: true });
  });
  let typing;
  $('#logFilter').oninput = () => { clearTimeout(typing); typing = setTimeout(() => (act.view === 'system' ? renderLog() : renderRequests()), 60); };
  new IntersectionObserver((seen) => { if (seen.some((x) => x.isIntersecting) && state.page === 'logs') renderRequests(true); }, { rootMargin: '700px' }).observe($('#reqMore'));
  $('#log').addEventListener('scroll', olderLog, { passive: true });
  $('#logFollow').onchange = renderLog;
  $('#logClear').onclick = () => { act.logLines = []; renderLog(); };
  $('#logOpen').onclick = () => state.snap && invoke('open_path', { path: state.snap.configPath.replace(/config\.json$/, 'gateway.log') });
}
