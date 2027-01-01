const test = require('node:test');
const assert = require('node:assert/strict');
const { setup, trip, four, event } = require('./ocr-fixture');
const batch = require('../utils/ocr-batch');

const control = (dataset, value) => ({ currentTarget: { dataset }, detail: { value } });
const swap = { action: { op: 'swap', field: 'from', other: 'to' } };
const instruction = '出发地和目的地反了，把第2到4笔的目的地杭州改成苏州';
const replace = { range: [2, 4], action: { op: 'replace', field: 'to', old: '杭州', value: '苏州' } };
function describe(view, text = instruction) {
  view.openBatch();
  view.batchMode(control({ mode: 'ai' }));
  view.batchText(control({}, text));
}

test('local swap lets users exclude trips, save a draft and undo the whole change', async () => {
  const env = setup(four(), { history: [] });
  const view = await env.open();
  const before = structuredClone(view.data.reviewBills);
  view.openBatch();
  assert.equal(view.data.batch.preview.count, 4);
  view.toggleBatch(event('paper-0'));
  assert.equal(view.data.batch.preview.count, 3);
  await view.merge();
  assert.deepEqual(view.data.reviewBills, before);
  assert.equal(view.data.editor, null);
  view.applyBatch();
  view.applyBatch();
  assert.equal(view.undoStack.length, 1);
  const rows = view.data.reviewBills;
  assert.deepEqual(rows[0], before[0]);
  assert.deepEqual(rows.map(row => row.id), before.map(row => row.id));
  for (const [i, row] of rows.entries()) {
    if (!i) continue;
    assert.equal(row.from, before[i].to);
    assert.equal(row.to, before[i].from);
    assert.equal(row.date, before[i].date);
    assert.equal(row.amount, before[i].amount);
    assert.equal(row.status, 'unpaid');
    assert.ok(row.needsReview && !row.selected && !row.checked && !row.eligible);
  }
  assert.equal(env.requests.some(req => req.method === 'POST'), false);
  const reopened = await env.open();
  assert.equal(reopened.data.reviewBills[1].from, '宁波');
  view.undoChange();
  assert.deepEqual(view.data.reviewBills, before);
  assert.equal(view.data.undoAvailable, false);
  assert.equal((await env.open()).data.reviewBills[1].from, '杭州');
});

test('a partially booked task keeps original positions and idempotency keys across corrections', async () => {
  const env = setup(four(), {
    history: [],
    raw: { review: { candidateCount: 4, booked: [{ index: 0, billId: 100 }] } }
  });
  const view = await env.open();
  view.openBatch();
  assert.deepEqual(view.data.batch.preview.items.map(item => item.position), [2, 3, 4]);
  view.applyBatch();
  await view.merge();
  assert.equal(env.requests.filter(r => r.method === 'POST').length, 0);
  await view.openNext();
  await view.confirmRow(event('paper-1'));
  await view.merge();
  const posted = env.requests.filter(r => r.method === 'POST');
  assert.equal(posted.length, 1);
  assert.equal(posted[0].header['Idempotency-Key'], 'ocr-merge-paper-2');
  assert.equal(posted[0].data.from, '宁波');
  assert.equal(posted[0].data.to, '杭州');
  assert.equal(posted[0].data.status, 'unpaid');
  assert.equal(view.data.undoAvailable, false);
});

test('choose other columns, retain exceptions and avoid overwriting a previous correction by default', async () => {
  const env = setup([trip({ from: '平板车', vehicleCargo: '南京' }), trip({ amount: 210 })]);
  const view = await env.open();
  view.openBatch();
  view.pickColumn(control({ side: 'right' }, '3'));
  view.toggleBatch(control({}));
  assert.equal(view.data.batch.preview.count, 0);
  view.toggleBatch(event('paper-0'));
  view.applyBatch();
  assert.equal(view.data.reviewBills[0].from, '南京');
  assert.equal(view.data.reviewBills[0].vehicleCargo, '平板车');
  assert.equal(view.data.reviewBills[0].swapKey, '');
  view.openBatch();
  assert.equal(view.data.batch.preview.items[0].edited, true);
  assert.equal(view.data.batch.preview.items[0].selected, false);
  view.pickColumn(control({ side: 'left' }, '1'));
  assert.equal(view.data.batch.right, 0);
  view.pickColumn(control({ side: 'left' }, '2'));
  view.toggleBatch(control({}));
  view.applyBatch();
  assert.equal(view.data.reviewBills[0].shipper, '南京');
  view.undoChange();
  assert.equal(view.data.reviewBills[0].from, '南京');
  view.undoChange();
  assert.equal(view.data.reviewBills[0].from, '平板车');
});

test('only visible unconfirmed OCR rows are targeted, with duplicates re-evaluated and no silent booking', async () => {
  const env = setup(four(), {history: [{ ...trip({ from: '宁波', to: '杭州', amount: 3600, shipper: '平安物流' }), id: 500 }]});
  const view = await env.open();
  view.setFilter(control({ filter: 'issues' }));
  view.openBatch();
  assert.deepEqual(view.data.batch.preview.items.map(item => item.position), [1]);
  view.back();
  view.setFilter(control({ filter: 'all' }));
  view.openBatch();
  view.applyBatch();
  assert.equal(view.data.reviewBills[1].needsDecision, true);
  assert.equal(view.data.reviewBills[1].selected, false);
  for (const flag of ['skipped', 'pending', 'manual', 'checked']) {
    assert.equal(batch.editable({ [flag]: true }, false), false);
  }
  view.setData({ merging: true });
  view.openBatch();
  assert.equal(view.data.batch, null);
});

test('AI receives the description only, previews ordered edits by original position, and can be revised', async () => {
  const env = setup(four(), { request: req => req.url.endsWith('/assist') ? { data: { steps: [swap, replace] } } : null });
  const view = await env.open();
  describe(view);
  const before = structuredClone(view.data.reviewBills);
  await view.describeBatch();
  assert.deepEqual(env.requests.at(-1), {
    method: 'POST', url: '/ocr/tasks/paper/assist', data: { kind: 'text', text: instruction }
  });
  assert.equal(view.data.batch.preview.items[1].changes[1].after, '苏州');
  assert.deepEqual(view.data.reviewBills, before);
  view.editInstruction();
  view.applyBatch();
  assert.deepEqual(view.data.reviewBills, before);
  await view.describeBatch();
  view.applyBatch();
  assert.deepEqual(view.data.reviewBills.map(row => row.to), ['嘉兴', '苏州', '宁波', '义乌']);
  assert.equal(env.requests.filter(req => req.method === 'POST').length, 2);
});

test('invalid suggestions, invented values, mismatched ranges, equal places and protected fields cannot be applied', () => {
  const rows = [trip({ position: 1, from: '南京', to: '上海' })];
  const set = (field, value) => ({ action: { op: 'set', field, value } });
  for (const steps of [[], Array(7).fill(swap), [replace], [swap, replace], [{ ...swap, range: [2, 1] }],
    [set('amount', '100')], [set('status', 'paid')], [set('date', '2026')], [set('from', '北京')],
    [set('constructor', '上海')], [set('__proto__', '上海')]]) {
    assert.ok(batch.preview(rows, steps, '上海 100 paid 2026 杭州 苏州').error);
  }
  const invalid = batch.preview(rows, [set('from', '上海')], '改成上海');
  assert.equal(invalid.count, 0);
  assert.equal(batch.selection(invalid).count, 0);
  assert.match(invalid.items[0].error, /不能相同/);
  const exact = batch.preview(rows, [set('to', '南京南')], '目的地都改成南京南');
  assert.equal(batch.apply(rows, exact)[0].to, '南京南');
});

test('busy, failure, close and account changes leave drafts untouched and ignore late suggestions', async () => {
  let complete;
  const env = setup(four(), { request: req => req.url.endsWith('/assist')
    ? new Promise(resolve => { complete = resolve; }) : null });
  const view = await env.open();
  describe(view);
  const first = view.describeBatch();
  await view.describeBatch();
  assert.equal(env.requests.filter(req => req.method === 'POST').length, 1);
  assert.equal(view.data.batch.busy, 'thinking');
  view.closeBatch();
  view.openBatch();
  complete({ data: { steps: [replace] } });
  await first;
  assert.equal(view.data.batch.ai, false);
  describe(view);
  const next = view.describeBatch();
  env.storage.set('demeter:auth:user', { id: 17, tenantId: 'other' });
  complete({ data: { steps: [swap] } });
  await next;
  assert.equal(view.data.batch, null);
  assert.equal(view.data.reviewBills.length, 0);
  const failed = await setup(four(), { request: req => {
    if (req.url.endsWith('/assist')) throw Object.assign(new Error('private'), { statusCode: 429 });
  }}).open();
  describe(failed);
  await failed.describeBatch();
  assert.match(failed.data.batch.error, /频繁/);
  assert.equal(failed.data.batch.text, instruction);
  assert.equal(failed.data.batch.preview, null);
});
