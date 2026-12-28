const test = require('node:test');
const assert = require('node:assert/strict');
const { setup, page } = require('./ocr-fixture');

const input = value => ({ detail: { value } });
const action = dataset => ({ currentTarget: { dataset } });

function fixture(onPayment) {
  const bill = { id: 83, code: 'TR-083', shipper: '合成托运人', from: '杭州', to: '宁波',
    date: '2026-06-18', vehicleCargo: '厢车', status: 'partially_paid', amount: 3600,
    paidAmount: 1200, outstandingAmount: 2400 };
  const env = setup([], {
    request: async request => {
      if (request.url === '/bills/83') return { data: { ...bill } };
      if (request.url === '/bills/batch-delete') return { data: { ok: true, count: 1 } };
      if (request.url === '/bills/83/payments') {
        const response = onPayment && await onPayment(request, bill);
        return response || { data: { ...request.data, billId: bill.id, currency: 'CNY',
          status: 'active', paidAt: '2026-06-18T01:41:00.123456Z' } };
      }
      throw Object.assign(new Error('missing'), { statusCode: 404 });
    }
  });
  global.getCurrentPages = () => [{ route: 'pages/home/index' }, { route: 'pages/bill-detail/index' }];
  global.wx.navigateBack = opts => env.nav.push(opts || { delta: 1 });
  global.wx.reLaunch = opts => env.nav.push(opts.url);
  async function open(options = {}) {
    const detail = page('bill-detail');
    await detail.onLoad({ id: '83', ...options });
    return detail;
  }
  const posts = () => env.requests.filter(request => request.method === 'POST');
  return { ...env, open, bill, posts };
}

test('detail shows a fresh electronic waybill after editing and keeps copy separate', async () => {
  const env = fixture();
  const view = await env.open();
  assert.equal(view.data.bill.date, '2026 年 6 月 18 日');
  assert.equal(view.data.bill.outstanding, '¥2,400.00');
  assert.equal(view.data.bill.paidPercent, 33.33);
  view.edit(action({}));
  assert.equal(env.nav[0], '/pages/bill-form/index?mode=edit&id=83');
  env.bill.to = '金华';
  await view.onShow();
  assert.equal(view.data.bill.to, '金华');
  view.edit(action({ mode: 'copy' }));
  assert.equal(env.nav[1], '/pages/bill-form/index?mode=create&copyId=83');
  assert.equal(env.posts().length, 0);
});

test('partial collection uses exact cents, validates inputs, restores partial amount and displays the actual receipt', async () => {
  const env = fixture((request, bill) => {
    assert.deepEqual(request.data, { amount: 999.99, method: 'bank_transfer', note: '收到转账' });
    Object.assign(bill, { paidAmount: 2199.99, outstandingAmount: 1400.01 });
  });
  const view = await env.open();
  await view.openPayment();
  for (const value of ['', '0', '1.111', '2400.01', '-1', 'NaN']) {
    view.setAmount(input(value));
    await view.confirmPayment();
    assert.ok(view.data.error);
  }
  assert.equal(env.posts().length, 0);
  view.setAmount(input('999.99'));
  view.toggleFull();
  assert.equal(view.data.preview.full, true);
  view.toggleFull();
  assert.equal(view.data.preview.after, '¥1,400.01');
  view.setMethod(action({ method: 'bank_transfer' }));
  view.setNote(input('  收到转账  '));
  const pending = view.confirmPayment();
  assert.ok(view.data.submitting);
  view.setAmount(input('1'));
  await view.confirmPayment();
  await pending;
  assert.equal(env.posts().length, 1);
  assert.equal(view.data.screen, 'receipt');
  assert.equal(view.data.receipt.method, '银行转账');
  const receivedAt = new Date('2026-06-18T01:41:00Z');
  assert.match(view.data.receipt.time, /^2026\.06\.\d\d +\d\d:\d\d$/);
  assert.equal(Number(view.data.receipt.time.slice(-2)), receivedAt.getMinutes());
  assert.equal(view.data.receipt.amount, '¥999.99');
  assert.equal(view.data.bill.outstanding, '¥1,400.01');
  assert.equal(view.data.bill.paid, '¥2,199.99');
  view.finish();
  assert.deepEqual(env.nav, ['/pages/home/index']);
});

test('a lost acknowledgement locks the original payload even on an already settled bill', async () => {
  let lost = true;
  const env = fixture((request, bill) => {
    if (!lost) return;
    lost = false;
    Object.assign(bill, { paidAmount: 3600, outstandingAmount: 0, status: 'paid' });
    throw new Error('connection lost');
  });
  const view = await env.open({ pay: '1' });
  view.toggleFull();
  await view.confirmPayment();
  assert.ok(view.data.pending);
  view.setAmount(input('3'));
  assert.equal(view.data.preview.amount, '2400.00');
  const reopened = await env.open({ remove: '1' });
  assert.ok(reopened.data.bill.settled);
  assert.ok(reopened.data.pending);
  assert.equal(reopened.data.confirmDelete, false);
  await reopened.openPayment();
  assert.ok(reopened.data.pending);
  reopened.setMethod(action({ method: 'cash' }));
  reopened.setNote(input('更改备注'));
  assert.equal(env.posts().length, 1);
  await reopened.confirmPayment();
  assert.deepEqual(env.posts()[0], env.posts()[1]);
  assert.equal(env.service.hasPendingPayment(83), false);
  assert.equal(reopened.data.screen, 'receipt');
  assert.equal(reopened.data.bill.outstanding, '¥0.00');
  const settled = await env.open({ pay: '1' });
  assert.equal(settled.data.screen, 'detail');
  assert.equal(settled.data.bill.status, '已结清');
  assert.equal(env.posts().length, 2);
});

test('changing accounts hides the original trip and prevents payment and deletion', async () => {
  const env = fixture();
  const view = await env.open({ pay: '1' });
  const confirm = await env.open({ remove: '1' });
  view.toggleFull();
  env.storage.set('demeter:auth:user', { id: 99, tenantId: 'other' });
  await view.confirmPayment();
  await confirm.remove();
  for (const p of [view, confirm]) {
    assert.match(p.data.failure, /账号已变化/);
    assert.equal(p.data.bill, null);
    assert.equal(p.data.preview, null);
    assert.equal(p.data.confirmDelete, false);
  }
  assert.equal(env.posts().length, 0);
});

test('deletion shortcut requires confirmation and only deletes the selected bill once', async () => {
  const env = fixture();
  const view = await env.open({ remove: '1' });
  assert.ok(view.data.confirmDelete);
  view.cancelDelete();
  await view.remove();
  assert.equal(env.posts().length, 0);
  view.askDelete();
  await Promise.all([view.remove(), view.remove()]);
  assert.equal(env.posts().length, 1);
  assert.deepEqual(env.posts()[0].data.ids, [83]);
  assert.deepEqual(env.nav, [{ delta: 1 }]);
});

test('invalid and missing identifiers never show a fake balance or a payment action', async () => {
  const env = fixture();
  const malformed = await env.open({ id: '8/3' });
  assert.equal(env.requests.length, 0);
  assert.match(malformed.data.failure, /无效/);
  const missing = await env.open({ id: '999', pay: '1' });
  assert.equal(missing.data.bill, null);
  assert.match(missing.data.failure, /不存在/);
  await missing.confirmPayment();
  assert.equal(env.posts().length, 0);
});

test('the Rust upper bound and last cent stay exact throughout payment previews and submission', async () => {
  const env = fixture((request, bill) => {
    assert.equal(request.data.amount, 99999999.98);
    Object.assign(bill, { paidAmount: 99999999.98, outstandingAmount: 0.01, status: 'partially_paid' });
  });
  Object.assign(env.bill, { amount: 99999999.99, paidAmount: 0, outstandingAmount: 99999999.99, status: 'unpaid' });
  const view = await env.open({ pay: '1' });
  view.setAmount(input('100000000'));
  await view.confirmPayment();
  assert.equal(env.posts().length, 0);
  view.toggleFull();
  assert.equal(view.data.preview.amount, '99999999.99');
  view.setAmount(input('99999999.98'));
  assert.equal(view.data.preview.after, '¥0.01');
  await view.confirmPayment();
  assert.equal(view.data.receipt.amount, '¥99,999,999.98');
  assert.equal(view.data.bill.outstanding, '¥0.01');
  assert.equal(view.data.bill.settled, false);
});

test('a contention response replays the exact command, a rejected overpayment requires a fresh balance', async () => {
  let attempts = 0;
  const env = fixture((request, bill) => {
    attempts += 1;
    if (attempts === 1) {
      throw Object.assign(new Error('contention'), { statusCode: 409, code: 'CONCURRENT_OPERATION' });
    }
    Object.assign(bill, { paidAmount: 3000, outstandingAmount: 600 });
    throw Object.assign(new Error('overpayment'), { statusCode: 400, code: 'BUSINESS_RULE_VIOLATION' });
  });
  const view = await env.open({ pay: '1' });
  view.toggleFull();
  await view.confirmPayment();
  assert.equal(view.data.pending, true);
  await view.confirmPayment();
  assert.equal(view.data.pending, false);
  assert.match(view.data.failure, /核对余额/);
  assert.deepEqual(env.posts()[0], env.posts()[1]);
  await view.retry();
  assert.equal(view.data.bill.outstanding, '¥600.00');
  assert.equal(view.data.preview.amount, '');
  assert.equal(env.posts().length, 2);
});

test('an incomplete or mismatched receipt never unlocks a new payment or shows success', async () => {
  for (const response of [{}, { billId: 99 }, { amount: 12 }, { method: 'cash' }, { currency: 'USD' }]) {
    const env = fixture(request => ({ data: Object.keys(response).length ? {
      ...request.data, billId: 83, currency: 'CNY', paidAt: '2026-06-18T01:41:00Z',
      status: 'active', ...response
    } : {} }));
    const view = await env.open({ pay: '1' });
    view.toggleFull();
    await view.confirmPayment();
    assert.equal(view.data.screen, 'payment');
    assert.equal(view.data.pending, true);
    assert.equal(view.data.receipt, null);
    assert.match(view.data.error, /核对/);
    await view.confirmPayment();
    assert.deepEqual(env.posts()[0], env.posts()[1]);
  }
});

test('an older in-flight replay does not erase a later collection on the same bill', async () => {
  let resolveFirst;
  let attempts = 0;
  const env = fixture(async () => {
    attempts += 1;
    if (attempts === 1) await new Promise(resolve => { resolveFirst = resolve; });
  });
  const first = await env.service.prepareMarkPaid(83);
  const delayed = env.service.markPaid(83, first);
  await env.service.markPaid(83, first);
  const next = await env.service.prepareMarkPaid(83);
  assert.notEqual(first.idempotencyKey, next.idempotencyKey);
  resolveFirst();
  await delayed;
  assert.deepEqual(await env.service.prepareMarkPaid(83), next);
});
