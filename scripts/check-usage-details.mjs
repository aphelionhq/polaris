// node scripts/check-usage-details.mjs
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
const html = readFileSync(new URL('../src/dashboard/usage.html', import.meta.url), 'utf8');
const nodes = new Map();
const element = id => {
  if (!nodes.has(id)) nodes.set(id, {value:'7d', classList:{toggle(){}}, addEventListener(){}, appendChild(row){this.innerHTML += row.innerHTML;}});
  return nodes.get(id);
};
let click;
const tab = {getAttribute:()=> 'details', setAttribute(){}, addEventListener(_,fn){click=fn;}};
let finishOverview;
const nr = {pages:{}, fmtNum:String, fmtDate:String, escapeHtml:x=>String(x).replaceAll('<','&lt;'), showBanner:assert.fail, apiFetch(url) {
  if (url.startsWith('/api/usage/stats')) return new Promise(resolve => {finishOverview = resolve;});
  assert.equal(url, '/api/usage/request-details?pageSize=50');
  return Promise.resolve({details:[{model:'example',timestamp:'2026-01-01',totalTokens:17,status:'429'},{model:'old'}]});
}};
vm.runInNewContext(html.match(/<script>([\s\S]*?)<\/script>/)[1], {window:{__NR:nr}, document:{getElementById:element, querySelectorAll:()=>[tab], createElement:()=>({})}});
const initial = nr.pages.usage();
click();
await new Promise(setImmediate);
const rows = element('u-details-tbody').innerHTML;
assert.match(rows, /example.*17.*badge-danger.*429/);
assert.match(rows, /old.*—/);
finishOverview({totalRequests:99});
await initial;
assert.equal(nodes.has('u-reqs'), false);
