const test = require('node:test');
const assert = require('node:assert/strict');
const { setup, trip, page, event } = require('./ocr-fixture');

test('a lost create and failed read freeze the command immediately and replay only the original row', async () => {
  let offline = false;
  let drop = true;
  const env = setup([trip(), trip({ shipper: '另一趟', amount: 12.34 })], {
    request: async req => {
      if (drop && req.method === 'POST' && req.data.amount === 12.34) offline = true;
      if (offline) throw new Error('offline');
    }
  });
  const view = await env.open();
  await view.merge();
  assert.equal(view.data.bookedCount, 1);
  assert.equal(view.data.receipt.total, '¥100.00');
  assert.equal(view.data.pendingCount, 1);
  view.continueReview();
  assert.equal(view.data.reviewBills.length, 1);
  const row = view.data.reviewBills[0];
  assert.equal(row.pending, true);
  assert.match(view.data.mergeNotice, /第 2 笔结果待确认/);
  view.editRow(event(row.id));
  view.setField(event(row.id, 'amount', '99'));
  view.skipRow();
  assert.equal(view.data.editor.amount, 12.34);
  assert.equal(view.data.skippedCount, 0);
  view.closeEditor();
  offline = false;
  drop = false;
  await view.merge();
  const posted = env.requests.filter(req => req.method === 'POST');
  assert.equal(posted.length, 3);
  assert.deepEqual(posted[2], posted[1]);
  assert.equal(view.data.receipt.total, '¥12.34');
  assert.equal(view.data.remaining, 0);
});

test('authoritative booked links recover a lost response, excluding the pending row from retries', async () => {
  let accepted;
  const env = setup([trip()], {
    history: [],
    request: async req => {
      if (req.method === 'POST') {
        accepted = { ...req.data, id: 71, paidAmount: 0, outstandingAmount: 100 };
        env.history.push(accepted);
        throw new Error('ack lost');
      }
      if (accepted && req.url === '/ocr/tasks/paper') return { data: {
        id: 'paper', status: 'succeeded', result: { bills: [trip()] },
        review: { candidateCount: 1, booked: [{ index: 0, billId: 71 }] }
      } };
    }
  });
  const view = await env.open();
  await view.merge();
  assert.equal(view.data.remaining, 0);
  assert.equal(view.data.receipt.items[0].id, 71);
  assert.match(view.data.mergeNotice, /已通过账本核实/);
  await view.merge();
  const other = await env.open();
  assert.equal(other.data.remaining, 0);
  assert.equal(env.requests.filter(req => req.method === 'POST').length, 1);
});

test('a definitive validation failure unfreezes the row; edits cannot silently turn it into a duplicate', async () => {
  const env = setup([trip()], { request: req => {
    if (req.method === 'POST') throw Object.assign(new Error('not accepted'), { statusCode: 400 });
  } });
  const view = await env.open();
  await view.merge();
  assert.equal(view.data.reviewBills[0].pending, false);
  assert.match(view.data.mergeNotice, /未入账/);
  view.editRow(event('paper-0'));
  view.setField(event('paper-0', 'amount', '88'));
  assert.equal(view.data.editor.amount, '88');
  const next = setup([trip(), trip({ amount: 200 })]);
  await assert.rejects(next.service.mergeOcrTask('paper', ['paper-1'], {
    'paper-1': { amount: 100, needsDecision: false }
  }), { code: 'OCR_DUPLICATE' });
  assert.ok(next.requests.every(req => req.method !== 'POST'));
});

function legacy(payment, billId = 83) {
  const bill = { ...trip(), id: 83, status: 'unpaid', outstandingAmount: 100 };
  const env = setup([trip()], {
    raw: { review: { candidateCount: 1, booked: [{ index: 0, billId, payment }] } },
    history: [bill],
    request: req => {
      if (req.url === '/bills/83') return { data: bill };
      if (req.url === '/bills/83/payments') return { data: { ...req.data, billId: 83,
        currency: 'CNY', paidAt: '2026-06-18T09:41:00Z', status: 'reversed' } };
    }
  });
  const owner = env.service.currentActorId();
  const frozen = { billId: 83, owner, idempotencyKey: 'ocr-payment-paper-1', amount: 100,
    payload: { amount: 100, method: 'other', note: '小程序标记收款' } };
  const key = 'demeter:bill:pending-payment:v1:' + owner + ':83';
  env.storage.set(key, frozen);
  return { ...env, key, frozen, detail: page('bill-detail') };
}

test('old receipts opened from the ledger recognize an active or reversed payment even without a merge journal', async () => {
  for (const payment of ['active', 'reversed']) {
    const env = legacy(payment);
    await env.detail.onLoad({ id: '83', pay: '1' });
    assert.equal(env.detail.data.bill, null);
    assert.match(env.detail.data.failure, payment === 'active' ? /已登记/ : /已冲正/);
    assert.ok(!env.storage.has(env.key));
    await env.detail.confirmPayment();
    assert.ok(env.requests.every(req => req.method !== 'POST'));
  }
  const other = legacy('reversed', 84);
  await assert.rejects(other.service.preparePayment(83), { code: 'OCR_PAYMENT_REVIEW' });
  assert.deepEqual(other.storage.get(other.key), other.frozen);
});

test('a missing receipt after confirming a legacy collection replaces the old no-payment guidance', async () => {
  const env = legacy();
  await env.detail.onLoad({ id: '83', pay: '1' });
  const request = env.api.request;
  env.api.request = async option => option.method === 'POST' ? { data: {} } : request(option);
  await env.detail.confirmPayment();
  assert.equal(env.detail.data.legacyOcr, false);
  assert.equal(env.detail.data.pending, true);
  assert.match(env.detail.data.error, /收款回执无法核对/);
  assert.deepEqual(env.storage.get(env.key), env.frozen);
});

test('an unresolved old collection requires explicit confirmation, and a reversal during replay is reported', async () => {
  const env = legacy();
  await assert.rejects(env.service.markPaid(83), { code: 'OCR_PAYMENT_REVIEW' });
  await env.detail.onLoad({ id: '83', pay: '1' });
  assert.ok(env.requests.every(req => req.method !== 'POST'));
  assert.equal(env.detail.data.legacyOcr, true);
  assert.equal(env.detail.data.pending, true);
  await env.detail.confirmPayment();
  const posted = env.requests.filter(req => req.method === 'POST');
  assert.equal(posted.length, 1);
  assert.equal(posted[0].header['Idempotency-Key'], env.frozen.idempotencyKey);
  assert.deepEqual(posted[0].data, env.frozen.payload);
  assert.match(env.detail.data.failure, /已冲正/);
  assert.ok(!env.toasts.some(item => item.title === '收款已登记'));
  assert.ok(!env.storage.has(env.key));
});
