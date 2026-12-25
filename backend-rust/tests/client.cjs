// Use the actual Mini Program services. Only platform APIs and rasterization are in memory.
const assert = require('node:assert/strict');
const { randomUUID } = require('node:crypto');
const port = Number(process.argv[2]);
assert(Number.isInteger(port) && port > 0 && port < 65536);
const base = 'http://127.0.0.1:' + port + '/api/v1';
const memory = new Map();
global.wx = {
  env: { USER_DATA_PATH: '/memory' },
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
async function request({ url, method = 'GET', header, data }) {
  const query = method === 'GET' && data ? '?' + new URLSearchParams(data) : '';
  const res = await fetch(base + url + query, {
    method, redirect: 'error',
    headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + token, ...header },
    body: method === 'GET' ? undefined : JSON.stringify(data)
  });
  const value = await res.json();
  if (!res.ok) throw Object.assign(new Error(value.detail), { statusCode: res.status, code: value.code });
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
  const payload = { shipper: '合成', from: '上海', to: '成都', amount: 10, date: '2025-12-31', tags: ['甲','甲'] };
  const first = await bills.createBill(payload);
  await bills.saveBillDraft(first.id, payload, first);
  const edited = await bills.updateBill(first.id, { vehicleCargo: '合成' }, first);
  await bills.saveBillDraft(first.id, payload, edited);
  const draft = await bills.getBillDraft(first.id);
  assert.equal(draft.base.etag, first._etag);
  await assert.rejects(bills.updateBill(first.id, draft.form, first), { code: 'RESOURCE_CONFLICT' });
  for (let i = 0; i < 100; ++i) await bills.createBill(payload);
  await bills.createBill({ ...payload, tags: ['乙'] });
  const id = exporter.createSession({ mode: 'filtered', filters: { tag: '甲', status: 'unpaid' } });
  const report = await exporter.generate(id, {});
  assert.equal(report.totalCount, 101);
  assert.equal(report.summary.totalAmount, 1010);
  await exporter.cleanup(report, id);
  console.log('Mini Program stale draft and filtered 101-row export passed');
}
main().catch(error => { console.error(error); process.exitCode = 1; });
