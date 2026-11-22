// node scripts/check-console-filters.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
const html = readFileSync(new URL('../src/dashboard/console_log.html', import.meta.url), 'utf8');
const elements = new Map();
const document = { getElementById(id) {
  if (!elements.has(id)) elements.set(id, {value:'', events:{}, options:[],
    addEventListener(name, fn) { this.events[name] = fn; },
    replaceChildren(...items) { this.options = items; }, add(item) { this.options.push(item); }});
  return elements.get(id);
} };
let finishRefresh;
let loads = 0;
const nr = { pages:{}, apiFetch: async (_, options) => {
  if (options?.method === 'DELETE') return {};
  if (loads++) return new Promise(resolve => { finishRefresh = resolve; });
  return {logs:['INFO [TOKEN_REFRESH] ready', {text:'request failed',level:'ERROR',tag:'REQUEST'}]};
} };
vm.runInNewContext(html.match(/<script>([\s\S]*)<\/script>/)[1], {document, window:{__NR:nr}, Option:class { constructor(text,value) { this.value = value; } }});
await nr.pages['console-log']();
const el = id => document.getElementById('cl-' + id);
assert.equal(el('count').textContent, '2 / 2');
el('tag').value = 'TOKEN_REFRESH'; el('tag').events.change();
assert.equal(el('box').textContent, 'INFO [TOKEN_REFRESH] ready');
el('tag').value = ''; el('level').value = 'ERROR'; el('query').value = 'FAILED'; el('query').events.input();
assert.equal(el('box').textContent, 'request failed');
const pending = el('refresh').events.click();
await el('clear').events.click();
finishRefresh({logs:['stale result']}); await pending;
assert.equal(el('count').textContent, '0 / 0');
assert.equal(el('box').textContent, 'No console logs yet.');
