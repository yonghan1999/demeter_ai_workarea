const assert = require('node:assert/strict');
const test = require('node:test');
const { setup, trip, four, event, page } = require('./ocr-fixture');
const { cents, inspectRows, indexBills } = require('../utils/ocr-review');

function fill(view, id, field, value) {
  view.editRow(event(id));
  view.setField(event(id, field, value));
}

const distinct = event('', '', '', 'distinct');

test('confirmed prototype: split the 2,400 batch, add 860 then skip the existing 3,600 trip', async () => {
  const env = setup();
  const view = await env.open();
  assert.equal(view.data.total, '¥2,400.00');
  assert.deepEqual(view.data.selectedIds, ['paper-2', 'paper-3']);
  assert.equal(view.data.reviewBills[0].reason, '待补金额');
  assert.equal(view.data.reviewBills[1].reason, '疑似重复');
  view.toggleAll();
  assert.equal(view.data.selectedIds.length, 0);
  view.toggleAll();
  assert.deepEqual(view.data.selectedIds, ['paper-2', 'paper-3']);
  await view.merge();
  assert.equal(view.data.receipt.total, '¥2,400.00');
  assert.equal(view.data.remaining, 2);
  assert.deepEqual(view.data.receipt.items.map(i => i.balance), ['未收款', '未收款']);
  view.continueReview();
  fill(view, 'paper-0', 'amount', '860.00');
  view.confirmRow(event());
  assert.equal(view.data.total, '¥860.00');
  view.editRow(event('paper-1'));
  const { match } = view.data.editor;
  assert.deepEqual([match.code, match.paidText, match.dueText], ['083', '¥1,200.00', '¥2,400.00']);
  view.skipRow();
  assert.equal(view.data.skippedCount, 1);
  view.undoChange();
  assert.equal(view.data.skippedCount, 0);
  view.editRow(event('paper-1'));
  view.skipRow();
  await view.merge();
  assert.equal(view.data.remaining, 0);
  assert.equal(view.data.bookedCount, 3);
  assert.equal(view.data.undoAvailable, false);
  view.showEntries();
  assert.equal(view.data.receipt.total, '¥3,260.00');
  assert.equal(env.history[0].outstandingAmount, 2400);
  assert.equal(env.history[0].paidAmount, 1200);
  assert.deepEqual(env.requests.filter(r => r.method === 'POST').map(r => r.header['Idempotency-Key']),
    ['ocr-merge-paper-3', 'ocr-merge-paper-4', 'ocr-merge-paper-1']);
  const reopened = await env.open();
  assert.equal(reopened.data.receipt.total, '¥3,260.00');
  reopened.continueReview();
  reopened.restoreRow(event('paper-1'));
  assert.equal(reopened.data.remaining, 1);
  assert.equal(reopened.data.selectedIds.length, 0);
  reopened.editRow(event('paper-1'));
  reopened.confirmRow(distinct);
  await reopened.merge();
  reopened.showEntries();
  assert.equal(reopened.data.receipt.total, '¥6,860.00');
  assert.equal(env.requests.filter(r => r.url.includes('/payments')).length, 0);
});

test('same-page repeated trips, inconsistent evidence and invalid amounts never enter select-all', async () => {
  const env = setup([trip(), trip(), trip({ amount: 105, fieldConfidences: {} }),
    trip({ amount: 155, fieldConfidences: { ...trip().fieldConfidences, amount: 0.12 } }),
    trip({ amount: '30..00' })]);
  const view = await env.open();
  assert.equal(view.data.duplicateCount, 2);
  view.toggleAll();
  assert.deepEqual(view.data.selectedIds, []);
  view.editRow(event('paper-0'));
  assert.equal(view.data.editor.peers[0].id, 'paper-1');
  view.confirmRow(event());
  assert.deepEqual(view.data.selectedIds, []);
  view.confirmRow(distinct);
  view.editRow(event('paper-1'));
  view.confirmRow(distinct);
  assert.equal(view.data.total, '¥200.00');
  await view.merge();
  assert.equal(view.data.receipt.items.length, 2);
  assert.equal(view.data.remaining, 3);
  assert.equal(view.data.reviewBills[1].reason, '核对金额');
  assert.equal(view.data.reviewBills[2].amount, '');
  for (const amount of ['0', '1.005', '1,2', '1e1', '30..00', '100000000', '-1']) {
    assert.equal(cents(amount), 0);
  }
  assert.equal(cents('99999999.99'), 9999999999);
});

test('local changes survive partial merge and reopening, cleared cargo stays empty, edits trigger duplicate checks', async () => {
  const env = setup();
  const first = await env.open();
  fill(first, 'paper-3', 'amount', '99.99');
  first.setField(event('paper-3', 'vehicleCargo', ''));
  first.closeEditor();
  await first.merge();
  assert.equal(first.data.receipt.total, '¥1,420.00');
  const second = await env.open();
  second.editRow(event('paper-3'));
  assert.equal(second.data.editor.amount, '99.99');
  assert.equal(second.data.editor.vehicleCargo, '');
  second.confirmRow(event());
  await second.merge();
  assert.equal(env.history.at(-1).vehicleCargo, null);
  assert.equal(env.history.at(-1).amount, 99.99);
  assert.equal(env.requests.filter(r => r.method === 'POST').at(-1).header['Idempotency-Key'], 'ocr-merge-paper-4');
  second.continueReview();
  fill(second, 'paper-1', 'amount', '3500');
  assert.equal(second.data.editor.needsDecision, false);
  second.setField(event('paper-1', 'amount', '3600.00'));
  assert.equal(second.data.editor.needsDecision, true);
  const row = trip({ shipper: ' Ａ b Ｃ ' });
  assert(inspectRows([row], indexBills([trip({ shipper: 'abc', id: 5 })]))[0].needsDecision);
});

test('twenty rows with 1,001 historical bills use one index and 32 requests', async () => {
  const rows = Array.from({ length: 20 }, (_, i) => trip({ amount: i + 1 }));
  const history = Array.from({ length: 1001 }, (_, i) => trip({ id: i + 1, shipper: '旧' + i }));
  const env = setup(rows, { history });
  const view = await env.open();
  assert.equal(view.data.selectedIds.length, 20);
  await view.merge();
  assert.equal(view.data.receipt.total, '¥210.00');
  assert.equal(env.requests.length, 32);
  assert.equal(env.requests.filter(r => r.url === '/bills' && r.method === 'POST').length, 20);
  assert.equal(env.requests.filter(r => r.url.startsWith('/ocr/tasks')).length, 1);
});

test('missing lines append without renumbering recognized rows; blank page and failed photo allow manual entry', async () => {
  for (const status of ['succeeded', 'failed']) {
    const env = setup([], { raw: { status, errorCode: 'OCR_INVALID_RESPONSE' } });
    const view = await env.open();
    if (status === 'failed') {
      assert(view.data.failedImage);
      await view.reviewByHand();
    }
    await view.original();
    assert.equal(view.data.imagePath, 'tmp:original');
    view.closeImage();
    assert.deepEqual(env.unlinked, ['tmp:original']);
    view.addRow();
    const id = view.data.editor.id;
    assert.match(id, /^paper-extra-/);
    for (const [field, value] of Object.entries(trip())) {
      view.setField(event(id, field, value));
    }
    view.confirmRow(event());
    const next = await env.open();
    if (status === 'failed') await next.reviewByHand();
    assert.equal(next.data.reviewBills[0].id, id);
    await next.merge();
    assert.equal(next.data.receipt.total, '¥100.00');
    assert.equal(env.requests.find(r => r.method === 'POST').header['Idempotency-Key'], 'ocr-merge-' + id);
    assert.equal((await env.service.listOcrTasks())[0].merged, true);
  }
});

test('incomplete pages, cross-day dates, explicit overrides and undo never apply to other rows', async () => {
  const env = setup(four(), { raw: { review: { incomplete: true, candidateCount: 4 } } });
  const view = await env.open();
  view.toggleAll();
  assert.equal(view.data.selectedIds.length, 0);
  view.openDates();
  view.changeRange(event('', 'start', ''));
  assert.deepEqual(view.data.dateRange.positions, []);
  view.changeRange(event('', 'start', '2'));
  view.changeRange(event('', 'end', '3'));
  view.changeRange(event('', 'date', '2026-06-19'));
  assert.equal(view.data.dateRange.preview, '2、3');
  assert.equal(view.data.dateRange.changed, 2);
  view.applyDates();
  assert.deepEqual(view.data.reviewBills.map(r => r.dateText), ['06.18', '06.19', '06.19', '06.17']);
  view.undoChange();
  assert.deepEqual(view.data.reviewBills.map(r => r.dateText), ['06.18', '06.18', '06.17', '06.17']);
  view.editRow(event('paper-2'));
  view.confirmRow(event());
  await view.merge();
  assert.match(env.modals[0].title, /没有读完/);
  env.modals[0].success({ confirm: false });
  assert.equal(env.requests.filter(r => r.method === 'POST').length, 0);
  env.modals[0].success({ confirm: true });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(env.requests.filter(r => r.method === 'POST').length, 1);
});

test('changing accounts clears rows, drafts, history and the temporary image including a late download', async () => {
  const env = setup();
  const view = await env.open();
  fill(view, 'paper-0', 'amount', '860');
  await view.original();
  view.onHide();
  assert.equal(view.data.imagePath, '');
  assert.deepEqual(env.unlinked, ['tmp:original']);
  view.onShow();
  let finish;
  env.api.downloadOriginal = () => new Promise(resolve => { finish = resolve; });
  const pending = view.original();
  env.storage.set('demeter:auth:user', { tenantId: 'south', id: 7 });
  finish('tmp:late');
  await pending;
  assert.deepEqual(env.unlinked, ['tmp:original', 'tmp:late']);
  assert.equal(view.data.imagePath, '');
  assert.deepEqual(view.data.reviewBills, []);
  assert.equal(view.context, null);
  assert.equal(view.data.editor, null);
  const other = await env.open();
  assert.equal(other.data.reviewBills[0].amount, '');
});

test('copy trip takes only shipper, route and cargo; read retries cannot carry over collections', async () => {
  const env = setup([], { request: async ({ url }) => {
    if (url === '/bills/83') return { data: env.history[0] };
  } });
  const form = page('bill-form');
  await form.onLoad({ mode: 'create', copyId: '83' });
  assert.equal(form.data.ready, true);
  assert.deepEqual(form.data.form, {
    shipper: '平安物流', vehicleCargo: '9.6 米厢车', from: '杭州', to: '宁波', date: '', amount: '', status: 'unpaid'
  });
  assert.equal(form.originalBill, null);
  assert.equal(form.data.mode, 'create');
});

test('upload and retry keep per-actor command keys after ambiguous results, including a reselected image', async () => {
  const retries = [];
  const env = setup([], { request: async options => {
    retries.push(options.header['Idempotency-Key']);
    if (retries.length === 1) throw Object.assign(new Error('timeout'), { statusCode: 408 });
    return { data: { id: 'paper', status: 'pending' } };
  } });
  const uploads = [];
  wx.getFileInfo = opts => opts.success({ size: 500, digest: opts.filePath.includes('other') ? 'other' : 'same' });
  env.api.uploadFile = async options => {
    uploads.push(options.header['Idempotency-Key']);
    if (uploads.length <= 3) throw new Error('response lost');
    return { data: { id: 'paper', status: 'pending' } };
  };
  const send = (path, hint) => env.service.createOcrTask(path, { recognitionHint: hint });
  await assert.rejects(send('a', ' 格式 '));
  await assert.rejects(send('b', '换个格式'));
  await assert.rejects(send('other', '格式'));
  await send('new-path', '格式 ');
  await send('c', '格式');
  assert.equal(new Set(uploads).size, 4);
  assert.equal(uploads[0], uploads[3]);
  await assert.rejects(env.service.retryOcrTask('paper'));
  await env.service.retryOcrTask('paper');
  assert.equal(retries[0], retries[1]);
});

test('paper count and exact total are independent checks, never new trips or auto-fill values', async () => {
  const rows = [trip({ amount: 0.01 }), trip({ amount: 1.02 })];
  const env = setup(rows, { raw: { result: { bills: rows, paperTotal: 1.03, paperCount: 2 } } });
  const view = await env.open();
  assert.equal(view.data.paper.mismatch, false);
  assert.equal(view.data.total, '¥1.03');
  fill(view, 'paper-0', 'amount', '0.02');
  view.confirmRow(event());
  assert.equal(view.data.paper.mismatch, true);
  await view.merge();
  assert.equal(env.modals[0].title, '明细和纸面记录不一致');
  assert.equal(env.history.length, 1);
  const other = setup([trip({ shipper: '本页合计' }), trip({ shipper: '运费总计（元）' }),
    trip({ shipper: '小计：3趟' })]);
  const sum = await other.open();
  assert.equal(sum.data.reviewBills[0].reason, '疑似合计行');
  assert.equal(sum.data.mergeDisabled, true);
  sum.editRow(event('paper-0'));
  sum.confirmRow(event());
  assert.match(sum.data.editor.validationMessage, /合计行/);
});

test('checking an existing bill resumes the same row with fresh balances or returns to a partial receipt', async () => {
  const env = setup();
  const view = await env.open();
  fill(view, 'paper-1', 'vehicleCargo', '厢车');
  view.openBill(event(83));
  assert.equal(env.nav.at(-1), '/pages/bill-form/index?mode=edit&id=83');
  view.onHide();
  Object.assign(env.history[0], { paidAmount: 1400, outstandingAmount: 2200 });
  await view.onShow();
  assert.equal(view.data.editor.id, 'paper-1');
  assert.equal(view.data.editor.vehicleCargo, '厢车');
  assert.equal(view.data.editor.match.dueText, '¥2,200.00');
  view.closeEditor();
  await view.merge();
  view.openBill(event(view.data.receipt.items[0].id));
  view.onHide();
  await view.onShow();
  assert.equal(view.data.receipt.total, '¥2,400.00');
  assert.equal(view.data.remaining, 2);
});

test('a failed local draft write warns before leaving from the editor or receipt, cancel keeps the edits', async () => {
  const env = setup();
  const view = await env.open();
  wx.reLaunch = options => env.nav.push(options.url);
  const save = wx.setStorageSync;
  wx.setStorageSync = (key, value) => {
    if (key.includes('ocr:review:')) throw new Error('storage full');
    save(key, value);
  };
  fill(view, 'paper-1', 'vehicleCargo', '厢车');
  view.openBill(event(83));
  assert.equal(env.modals.at(-1).title, '草稿未保存');
  env.modals.at(-1).success({ confirm: false });
  assert.equal(env.nav.length, 0);
  assert.equal(view.data.editor.vehicleCargo, '厢车');
  view.closeEditor();
  await view.merge();
  assert.equal(view.data.receipt.items.length, 2);
  view.home();
  assert.equal(env.modals.length, 2);
  assert.equal(env.nav.length, 0);
  env.modals.at(-1).success({ confirm: true });
  assert.deepEqual(env.nav, ['/pages/home/index']);
});
