// Use the actual Mini Program services. Only platform APIs and rasterization are in memory.
const assert = require('node:assert/strict');
const { randomUUID } = require('node:crypto');
const port = Number(process.argv[2]);
assert(Number.isInteger(port) && port > 0 && port < 65536);
const base = 'http://127.0.0.1:' + port + '/api/v1';
const memory = new Map();
global.wx = {
  env: { USER_DATA_PATH: '/memory' },
  getWindowInfo: () => ({ windowWidth: 390, statusBarHeight: 44, screenHeight: 844 }),
  pageScrollTo: () => {}, showToast: () => {},
  getStorageSync: key => memory.get(key),
  setStorageSync: (key, value) => memory.set(key, structuredClone(value)),
  removeStorageSync: key => memory.delete(key),
  base64ToArrayBuffer: text => Uint8Array.from(Buffer.from(text, 'base64')).buffer,
  getFileSystemManager: () => ({
    readFile: ({ success }) => success({ data: '/9j/2Q==' }),
    writeFile: ({ data, success }) => { assert(data.byteLength > 100); success(); },
    unlink: ({ success }) => success(),
    readdirSync: () => []
  })
};
let token;
let dropPayment = false;
let dropCreate = false;
let payments = 0;
async function request({ url, method = 'GET', header, data }) {
  const query = method === 'GET' && data ? '?' + new URLSearchParams(data) : '';
  const res = await fetch(base + url + query, {
    method, redirect: 'error',
    headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + token, ...header },
    body: method === 'GET' ? undefined : JSON.stringify(data)
  });
  const value = await res.json();
  if (!res.ok) throw Object.assign(new Error(value.detail), { statusCode: res.status, code: value.code });
  if (dropCreate && method === 'POST' && url === '/bills') {
    dropCreate = false;
    throw new Error('simulated lost create');
  }
  if (url.endsWith('/payments') && method === 'POST') payments++;
  if (dropPayment && url.endsWith('/payments') && method === 'POST') {
    dropPayment = false;
    throw new Error('simulated lost response');
  }
  return { data: value, header: Object.fromEntries(res.headers) };
}
require.cache[require.resolve('../../miniprogram/services/api-client')] = {
  exports: { request, newIdempotencyKey: () => randomUUID() }
};
require.cache[require.resolve('../../miniprogram/utils/bill-export-renderer')] = {
  exports: { PAGE_WIDTH: 1684, PAGE_HEIGHT: 1190, renderPages: async (_, data, progress, save) => {
    assert.equal(new Set(data.bills.map(b => b.id)).size, 101);
    save('/memory/synthetic.jpg');
  } }
};
const bills = require('../../miniprogram/services/bill-service');
const exporter = require('../../miniprogram/services/bill-export-service');
async function main() {
  const login = await request({ url: '/auth/wechat/login', method: 'POST', data: { code: 'node' } });
  token = login.data.accessToken;
  memory.set('demeter:auth:user', login.data.user);
  const payload = { shipper: 'ＡＢＣ合成', from: '上海', to: '成都', amount: 10, date: '2025-12-31', tags: ['甲','甲'] };
  const first = await bills.createBill(payload);
  await bills.saveBillDraft(first.id, payload, first);
  const edited = await bills.updateBill(first.id, { vehicleCargo: '合成' }, first);
  await bills.saveBillDraft(first.id, payload, edited);
  const draft = await bills.getBillDraft(first.id);
  assert.equal(draft.base.etag, first._etag);
  await assert.rejects(bills.updateBill(first.id, draft.form, first), { code: 'RESOURCE_CONFLICT' });
  for (let i = 0; i < 100; ++i) await bills.createBill(payload);
  await bills.createBill({ ...payload, tags: ['乙'] });
  await bills.createBill({ ...payload, shipper: '其他车队' });
  const id = exporter.createSession({ mode: 'filtered', filters: { keyword: 'ａｂｃ', tag: '甲', status: 'unpaid' } });
  const report = await exporter.generate(id, {});
  assert.equal(report.totalCount, 101);
  assert.equal(report.summary.totalAmount, 1010);
  await exporter.cleanup(report, id);
  const uploader = await request({ url: '/auth/wechat/login', method: 'POST', data: { code: 'uploader' } });
  token = uploader.data.accessToken;
  memory.set('demeter:auth:user', uploader.data.user);
  const [summary] = await bills.listOcrTasks();
  assert.equal(summary.remainingCount, 2);
  assert.equal(summary.bills.length, 0);
  const { page } = require('../../miniprogram/tests/ocr-fixture');
  const review = page('ocr-review');
  await review.onLoad({ id: summary.id });
  const task = review.context;
  assert.deepEqual(review.data.reviewBills.map(b => b.shipper), ['合成 OCR 甲', '合成 OCR 乙']);
  assert.equal(review.data.total, '¥80.01');
  const selected = task.bills.map(b => b.id);
  const edits = { [selected[0]]: { status: 'paid' } };
  dropCreate = true;
  await review.merge();
  assert.equal(dropCreate, false);
  assert.match(review.data.mergeNotice, /已通过账本核实/);
  assert.equal(review.data.receipt.total, '¥30.01');
  assert.equal(review.data.remaining, 1);
  review.continueReview();
  const firstRow = await bills.getOcrTask(task.id);
  assert.deepEqual(firstRow.mergedBillIds, [selected[0]]);
  assert.equal(firstRow.remainingCount, 1);
  await review.merge();
  assert.equal(review.data.remaining, 0);
  assert.equal(review.data.receipt.total, '¥50.00');
  review.showEntries();
  assert.equal(review.data.receipt.total, '¥80.01');
  assert.equal((await bills.getOcrTask(task.id)).merged, true);
  const merged = await bills.listBills({ keyword: '合成 OCR' });
  assert.equal(merged.length, 2);
  assert(merged.every(b => b.status === 'unpaid' && b.paidAmount === 0));
  assert.equal(payments, 0);
  // Clear local state to represent a second phone.
  memory.clear();
  memory.set('demeter:auth:user', uploader.data.user);
  assert.equal((await bills.listOcrTasks())[0].merged, true);
  const paid = merged.find(b => b.shipper === '合成 OCR 甲');
  const suffix = task.id + '-1';
  const command = (await bills.preparePayment(paid.id, 'ocr-payment-' + suffix)).command;
  const owner = bills.currentActorId();
  const journal = 'demeter:ocr:merge-journal:v1:' + owner + ':' + task.id;
  const entry = { status: 'paid', createdId: paid.id, paymentCommand: command,
    createCommand: bills.prepareCreateBill(task.bills[0], 'ocr-merge-' + suffix) };
  memory.set(journal, { [selected[0]]: entry });
  dropPayment = true;
  await assert.rejects(bills.markPaid(paid.id, command), /simulated lost response/);
  await assert.rejects(bills.preparePayment(paid.id), /已登记/);
  const active = await bills.getOcrTask(task.id);
  assert.equal(active.booked[0].payment, 'active');
  assert.equal(active.history.byId.get(paid.id).paidAmount, 30.01);
  assert.deepEqual(memory.get(journal), {});
  const path = '/bills/' + paid.id + '/payments';
  const ledger = await request({ url: path });
  assert.equal(ledger.data.totalElements, 1);
  await request({ url: path + '/' + ledger.data.content[0].id + '/reversal', method: 'POST',
    header: { 'Idempotency-Key': randomUUID() }, data: { reason: '合成冲正' } });
  memory.set(journal, { [selected[0]]: entry });
  const pendingKey = 'demeter:bill:pending-payment:v1:' + owner + ':' + paid.id;
  memory.set(pendingKey, command);
  await assert.rejects(bills.preparePayment(paid.id), /已冲正/);
  assert.equal(memory.has(pendingKey), false);
  memory.set(pendingKey, command);
  const reversed = await bills.getOcrTask(task.id);
  assert.equal(reversed.booked[0].payment, 'reversed');
  assert.equal(reversed.history.byId.get(paid.id).outstandingAmount, 30.01);
  const recovered = page('ocr-review');
  await recovered.onLoad({ id: task.id });
  const row = recovered.data.receipt.items.find(r => r.id === paid.id);
  assert.match(row.balance, /已冲正.*待收 ¥30\.01/);
  assert.equal(memory.has(pendingKey), false);
  assert.equal((await bills.mergeOcrTask(task.id, selected, edits, true)).count, 0);
  assert.equal(payments, 1);
  assert.equal((await request({ url: path })).data.totalElements, 1);
  console.log('Lost create, second device, old lost payment and reversal passed, no automatic receipts');
  console.log('Mini Program stale draft and filtered 101-row export passed');
}
main().catch(error => { console.error(error); process.exitCode = 1; });
