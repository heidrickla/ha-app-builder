// The live-pass suite command against stand-in builds: node --test tools/live-pass/drive.test.mjs
// It loads drive.js as the console would, replaces the builder calls, and runs cases.json.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const here = new URL('.', import.meta.url);
const source = readFileSync(new URL('drive.js', here), 'utf8');
const manifest = JSON.parse(readFileSync(new URL('cases.json', here), 'utf8'));

// A fresh driver whose builds end as `outcomes[case prompt]` says (default: the case's expectation).
function driver(outcomes = {}, chosen = 'claude') {
  const window = {};
  vm.runInNewContext(source, { window, document: {}, fetch: () => { throw new Error('no network'); } });
  const lp = window.lp;
  const calls = [];
  let n = 0;
  const expected = Object.fromEntries(manifest.cases.map(c => [c.prompt, c.expect]));
  lp.build = async req => {
    calls.push(req);
    n += 1;
    if (outcomes[req.prompt] === 'refused') return { status: 409, data: { error: { code: 'build_running' } } };
    return { status: 200, data: { build_id: `b${n}`, app_id: req.appId ? undefined : `app${n}` } };
  };
  lp.api = async (method, path) => (path === '/api/settings' ? { status: 200, data: { provider: chosen } } : { status: 404, data: null });
  const ends = {};
  lp.confirm = async (buildId, choose) => { ends[buildId] = choose; return {}; };
  lp.finished = async buildId => {
    const req = calls[Number(buildId.slice(1)) - 1];
    return { done: { result: outcomes[req.prompt] || expected[req.prompt] } };
  };
  return { lp, calls, ends };
}

const yes = { pick: () => null, check: () => true };
// The driver's objects come from its own context; compare them as data.
const plain = x => JSON.parse(JSON.stringify(x));

test('every case runs once, in order, with a dated result', async () => {
  const { lp } = driver();
  const run = await lp.suite(manifest, { provider: 'script', ask: yes });
  assert.deepEqual(plain(run.results.map(r => r.id)), manifest.cases.map(c => c.id));
  assert.ok(!Number.isNaN(Date.parse(run.date)));
  for (const r of run.results) {
    assert.equal(r.provider, 'script');
    assert.ok(!Number.isNaN(Date.parse(r.started)), r.id);
    assert.equal(r.passed, true, `${r.id}: ${r.detail}`);
    assert.equal(r.checks.length, manifest.cases.find(c => c.id === r.id).confirm.length);
  }
  assert.equal(run.passed, true);
  assert.equal(lp.last, run);
});

test('the scripted provider sends each script; the chosen provider gets only the request', async () => {
  const scripted = driver();
  await scripted.lp.suite(manifest, { provider: 'script', ask: yes });
  assert.ok(scripted.calls.every(c => c.script && typeof c.script === 'object'));
  const signed = driver();
  const run = await signed.lp.suite(manifest, { provider: 'claude', ask: yes });
  assert.ok(signed.calls.every(c => c.script === undefined && c.provider === undefined));
  assert.deepEqual(signed.calls.map(c => c.prompt), manifest.cases.map(c => c.prompt));
  assert.ok(run.results.every(r => r.provider === 'claude'));
});

test('a provider that is not the chosen one runs nothing', async () => {
  const { lp, calls } = driver({}, 'codex');
  await assert.rejects(lp.suite(manifest, { provider: 'claude', ask: yes }), /choose claude/);
  assert.equal(calls.length, 0);
});

test('a change builds on the app its earlier case made, in the mode it names', async () => {
  const { lp, calls } = driver();
  await lp.suite(manifest, { provider: 'script', ask: yes });
  manifest.cases.forEach((c, i) => {
    if (!c.changes) { assert.equal(calls[i].appId, undefined, c.id); return; }
    const base = manifest.cases.findIndex(x => x.id === c.changes);
    assert.equal(calls[i].appId, `app${base + 1}`, c.id);
    assert.equal(calls[i].mode, c.mode || undefined, c.id);
  });
});

test('a case passes only with its expected outcome and every check seen', async () => {
  const refuse = manifest.cases.find(c => c.expect === 'declined');
  const built = manifest.cases.find(c => c.expect === 'passed' && !c.changes);
  const { lp } = driver({ [refuse.prompt]: 'passed' });
  const ask = { pick: () => null, check: text => !text.includes(built.confirm[0]) };
  const run = await lp.suite(manifest, { provider: 'script', ask });
  const r = run.results.find(x => x.id === refuse.id);
  assert.equal(r.passed, false);
  assert.match(r.detail, /expected declined/);
  assert.equal(r.checks.length, 0, 'checks are asked only of the expected outcome');
  const b = run.results.find(x => x.id === built.id);
  assert.equal(b.passed, false);
  assert.match(b.detail, /not seen/);
  assert.equal(run.passed, false);
});

test('a refused build is a result, and a change of it is one with its reason', async () => {
  const base = manifest.cases.find(c => manifest.cases.some(x => x.changes === c.id));
  const change = manifest.cases.find(c => c.changes === base.id);
  const { lp } = driver({ [base.prompt]: 'refused' });
  const run = await lp.suite(manifest, { provider: 'script', ask: yes });
  assert.equal(run.results.length, manifest.cases.length);
  assert.match(run.results.find(x => x.id === base.id).detail, /refused: 409/);
  assert.match(run.results.find(x => x.id === change.id).detail, /left no app to change/);
});

test('the plan picks come from the case', async () => {
  const { lp, ends } = driver();
  await lp.suite(manifest, { provider: 'script', ask: yes, only: ['lp-attic-v1'] });
  assert.deepEqual(plain(Object.values(ends)), [manifest.cases.find(c => c.id === 'lp-attic-v1').choose]);
});
