// Every Vietnamese string the panel can show has an English one, with the same
// values and tags in it. Run: node test/i18n.mjs
import fs from 'node:fs';

const read = (f) => fs.readFileSync(new URL(`../${f}`, import.meta.url), 'utf8');
const VI = /[À-ÖØ-öø-ỹđĐ]/; // accented letters, without × and ÷
const dicts = read('web/i18n.js').match(/^const EN = [^]*?^};[^]*?^const EN_BACKEND = [^]*?^};/m)[0];
const { EN, EN_BACKEND } = new Function(`${dicts}; return { EN, EN_BACKEND };`)();
const problems = [], used = new Set();
const need = (key, where, dict = EN) => { used.add(key); if (!dict[key]) problems.push(`${where}: no English for "${key}"`); };

// L`…` in the scripts, nested ones included: skips over ${…} to number the values.
const app = read('web/app.js') + read('web/activity.js');
let plain = '', from = 0; // app.js without the L`…` found here
for (let at = app.indexOf('L`'); at >= 0; at = app.indexOf('L`', at + 1)) {
  if (/[\w$]/.test(app[at - 1])) continue;
  let key = '', n = 0, i = at + 2;
  for (; app[i] !== '`'; i++) {
    if (app[i] === '\\') { key += app[++i]; continue; }
    if (app[i] !== '$' || app[i + 1] !== '{') { key += app[i]; continue; }
    key += `{${n++}}`;
    for (let depth = 1, ticks = 0, j = i + 2; ; j++) {
      if (app[j] === '`') ticks ^= 1;
      if (app[j] === '{' ) depth++;
      if (app[j] === '}' && --depth === 0) { i = j; break; }
    }
  }
  need(key, 'app.js');
  if (at >= from) { plain += app.slice(from, at); from = i + 1; }
}
plain = (plain + app.slice(from)).replace(/^\s*\/\/.*$/gm, '');
// Text looked up later with tr() or the page scan: plain strings and markup.
// Built from a template at load, then found by the page scan.
for (const s of ['Theo model', 'Bấm để thay key', 'Sao chép key', 'Dán key vào đây (sk-ant-…)', 'Dán key vào đây (sk-…)', 'Model Codex thay cho model Claude', 'Model OpenAI thay cho model Claude', 'Model DeepSeek thay cho model Claude']) need(s, 'key blocks');
for (const [, s] of plain.matchAll(/'((?:[^'\\\n]|\\.)*)'/g)) if (VI.test(s) && !/[<`$]/.test(s)) need(s, 'app.js text');
for (const [, s] of plain.matchAll(/>([^<>`${}]*)</g)) if (VI.test(s)) need(s.trim(), 'app.js markup');
const html = read('web/index.html').replace(/<!--[^]*?-->/g, '');
for (const [, s] of html.matchAll(/>([^<>]+)</g)) if (VI.test(s)) need(s.trim().replace(/\s+/g, ' '), 'index.html');
for (const [, , s] of html.matchAll(/ (title|aria-label|placeholder|data-confirm)="([^"]*)"/g)) if (VI.test(s) && s !== 'Tiếng Việt') need(s, 'index.html');
for (const f of ['core.rs', 'main.rs']) {
  const rs = read(`src-tauri/src/${f}`).split('#[cfg(test)]\nmod tests')[0].replace(/^const TRAY[^]*?^\];/m, '');
  for (const [, s] of rs.matchAll(/"((?:[^"\\\n]|\\.)*)"/g)) if (VI.test(s) && s !== 'Không rõ') need(s.replace(/\{[^}]*\}/, '{0}'), f, EN_BACKEND);
}
const marks = (s) => (s.match(/\{\d\}|<\/?b>/g) || []).sort().join();
for (const [vi, en] of [...Object.entries(EN), ...Object.entries(EN_BACKEND)]) {
  if (marks(vi) !== marks(en)) problems.push(`values or tags differ: "${vi}" / "${en}"`);
  if (VI.test(en)) problems.push(`Vietnamese left in "${en}"`);
  if (!used.has(vi)) problems.push(`never used: "${vi}"`);
}
if (problems.length) { console.error(problems.join('\n')); process.exit(1); }
console.log(`ok, ${used.size} strings`);
