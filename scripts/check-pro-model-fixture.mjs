// Run from workspace: node 9router/scripts/check-pro-model-fixture.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// ponytail: run the real Pro handler with synthetic imports; not a Next/DB runtime test.
const src = readFileSync(new URL('../../9router-pro/src/app/api/models/route.js', import.meta.url), 'utf8')
  .replace(/^import .*;\r?$/gm, '')
  .replace(/^export /gm, '');
const fixture = { providerAlias: 'node1', id: 'example', capsOverride: { contextWindow: 8192 } };
const get = vm.runInNewContext(src + '\nGET', {
  AI_MODELS: [], ALIAS_TO_ID: {}, NextResponse: { json: body => body },
  getModelAliases: async () => ({ 'node1/example': 'office-fast' }),
  getCustomModels: async () => [fixture], getDisabledModels: async () => ({}),
  getCapabilitiesForModel: () => ({}), sanitizeModelCapsOverride: x => x,
  console,
});
const { models: [model] } = await get();
assert.equal(model.routedModel, 'node1/example');
assert.equal(model.alias, 'office-fast');
assert.equal(model.caps.contextWindow, 8192);
console.log(JSON.stringify({ proRoutedModel: model.routedModel, alias: model.alias, contextWindow: model.caps.contextWindow }));
