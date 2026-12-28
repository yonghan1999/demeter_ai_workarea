const test = require('node:test');
const assert = require('node:assert/strict');
const { page, setup, trip } = require('./ocr-fixture');
const { summarize, describeScope } = require('../utils/ledger');

function ledger(env, filters = {}, batch = true) {
  const view = page('ledger');
  view.getOpenerEventChannel = () => ({
    on(name, receive) {
      assert.equal(name, 'scope');
      receive({ owner: env.service.currentActorId(), filters, batch });
    }
  });
  view.onLoad();
  return view;
}

test('summaries add cents across partial and settled trips and reflect the active range', () => {
  assert.deepEqual(summarize([]), { total: '0.00', paid: '0.00', due: '0.00' });
  assert.deepEqual(summarize([{ amount: '1000.10', paidAmount: '0.10' }, { amount: 0.2, paidAmount: 0.2 }]),
    { total: '1,000.30', paid: '0.30', due: '1,000.00' });
  assert.equal(describeScope({ shipper: '新运', status: 'partially_paid', startDate: '2026-01-01' }),
    '新运 · 部分收款 · 2026-01-01 至 不限');
});

test('ledger carries filters through list, details, direct payment and export', async () => {
  const env = setup();
  const filters = { status: 'partially_paid', shipper: '平安物流', endDate: '2026-06-30' };
  const view = ledger(env, filters, false);
  await view.loadData();
  assert.deepEqual(env.requests[0].data, { ...filters, page: 0, size: 100, sort: 'date,desc' });
  assert.equal(view.data.summary.due, '2,400.00');
  assert.equal(view.data.systemLayout.bottomSafe, 34);
  view.tapBill({ detail: { id: 83 } });
  view.record({ detail: { id: 83 } });
  assert.deepEqual(env.nav, ['/pages/bill-detail/index?id=83', '/pages/bill-detail/index?id=83&pay=1']);
  let payload;
  view.openBillExport = value => { payload = value; };
  view.exportBills();
  assert.deepEqual(payload, { mode: 'current', filters });
  env.history.length = 0;
  await view.filter({ detail: { status: 'paid' } });
  assert.equal(view.data.bills.length, 0);
  assert.equal(view.data.summary.due, '0.00');
  assert.equal(view.data.scope, '已结清');
});

test('selection follows the refreshed bills, and deletion requires an explicit second action', async () => {
  const env = setup(undefined, { request(option) {
    if (option.url === '/bills/batch-delete') return { data: { ok: true, count: option.data.ids.length } };
  } });
  env.history.push(trip({ id: 84, amount: 0.01, status: 'unpaid' }));
  const view = ledger(env);
  await view.loadData();
  view.toggleAll();
  assert.equal(view.data.selectedAmount, '¥3,600.01');
  view.tapBill({ detail: { id: 83 } });
  assert.equal(view.data.allSelected, false);
  let payload;
  view.openBillExport = value => { payload = value; };
  view.exportBills();
  assert.deepEqual(payload, { mode: 'selected', ids: [84] });
  env.history.pop();
  await view.loadData();
  assert.deepEqual(view.data.selectedIds, []);
  view.toggleAll();
  view.deleteSelected();
  assert.equal(view.data.confirmation.target, '平安物流');
  view.cancelDelete();
  await view.confirmDelete();
  assert.equal(env.requests.filter(req => req.method === 'POST').length, 0);
  let returned = 0;
  wx.navigateBack = ({ success }) => { returned++; success(); };
  view.deleteSelected();
  await Promise.all([view.confirmDelete(), view.confirmDelete()]);
  const writes = env.requests.filter(req => req.method === 'POST');
  assert.equal(writes.length, 1);
  assert.deepEqual(writes[0].data.ids, [83]);
  assert.ok(writes[0].header['Idempotency-Key']);
  assert.equal(returned, 1);
});

test('pending collections block deletion even after opening confirmation', async () => {
  const env = setup(undefined, { request: item => item.url === '/bills/83' && { data: env.history[0] } });
  const view = ledger(env);
  await view.loadData();
  view.toggleAll();
  view.deleteSelected();
  await env.service.prepareMarkPaid(83);
  await view.confirmDelete();
  assert.match(view.data.deleteError, /待确认收款/);
  view.cancelDelete();
  view.deleteSelected();
  assert.equal(view.data.confirmation, null);
  assert.match(env.toasts.at(-1).title, /待确认收款/);
  await assert.rejects(env.service.deleteBill(83), { code: 'PENDING_PAYMENT' });
  assert.equal(env.requests.some(req => req.method), false);
});

test('lost navigation context or a different account cannot display or delete old bills', async () => {
  const env = setup();
  const orphan = page('ledger');
  orphan.getOpenerEventChannel = () => null;
  orphan.onLoad();
  assert.ok(orphan.data.expired && !orphan.data.loading);
  const view = ledger(env);
  await view.loadData();
  view.toggleAll();
  view.deleteSelected();
  env.storage.set('demeter:auth:user', { tenantId: 'other', id: 7 });
  await view.confirmDelete();
  assert.deepEqual(view.data.bills, []);
  assert.equal(view.data.confirmation, null);
  assert.equal(view.data.expired, true);
  assert.equal(env.requests.length, 1);
});

test('delete and export enforce their separate size limits', async () => {
  const history = Array.from({ length: 121 }, (_, i) => trip({ id: i + 1 }));
  const env = setup(undefined, { history });
  const view = ledger(env);
  await view.loadData();
  view.toggleAll();
  let payload;
  view.openBillExport = value => { payload = value; };
  view.exportBills();
  assert.equal(payload, undefined);
  view.tapBill({ detail: { id: 1 } });
  view.deleteSelected();
  assert.equal(view.data.confirmation, null);
  view.exportBills();
  assert.equal(payload.ids.length, 120);
  assert.equal(payload.ids.includes(1), false);
});

test('search ignores stale replies and never extrapolates counts from a partial page', async () => {
  const env = setup();
  const view = page('search');
  view.owner = env.service.currentActorId();
  const matches = [{ shipper: '新运' }, { shipper: '新运' }, { shipper: '新运二部' }];
  env.service.suggestBillKeywords = async text => [{ text, type: '托运人' }];
  env.service.listBillsPage = async () => ({ content: matches, totalElements: 3 });
  view.sequence = 2;
  await view.loadSuggestions('新运', 2);
  await view.loadSuggestions('已过时', 1);
  assert.deepEqual(view.data.suggestions, [{ text: '新运', type: '托运人', count: 2 }]);
  env.service.listBillsPage = async () => ({ content: matches, totalElements: 40 });
  await view.loadSuggestions('新运', 2);
  assert.equal(view.data.suggestions[0].count, 0);
  assert.equal(view.data.matchCount, 40);
  let scope;
  wx.navigateTo = options => options.success({ eventChannel: {
    emit(name, data) { assert.equal(name, 'scope'); scope = data; }
  } });
  await view.confirmSearch({ currentTarget: { dataset: { value: '新运', type: '托运人' } } });
  assert.deepEqual(scope.filters, { shipper: '新运', exactShipper: true });
  assert.equal(scope.owner, env.service.currentActorId());
});

test('choosing a shipper excludes similar names from the ledger and the export', async () => {
  const env = setup(undefined, { history: [
    trip({ id: 1, shipper: '新运' }), trip({ id: 2, shipper: '新运二部' })
  ] });
  const view = ledger(env, { shipper: '新运', exactShipper: true }, false);
  await view.loadData();
  assert.equal(view.data.summary.total, '100.00');
  assert.equal(view.data.bills.length, 1);
  let payload;
  view.openBillExport = value => { payload = value; };
  view.exportBills();
  assert.deepEqual(payload, { mode: 'selected', ids: [1], expectedShipper: '新运' });
});
