const assert = require('node:assert/strict');
const { fields } = require('../utils/ocr-review');

const user = { id: 7, tenantId: 'north' };

function trip(change = {}) {
  return {
    shipper: '合成运输', from: '南京', to: '嘉兴', date: '2026-06-18', vehicleCargo: '平板车',
    amount: 100, fieldConfidences: Object.fromEntries(fields.map(f => [f, 0.96])),
    confidence: 0.96, status: 'PAID', ...change
  };
}

function four() {
  return [
    trip({ shipper: '和丰粮油', from: '嘉兴', to: '南京', amount: null, confidence: 0.6 }),
    trip({ shipper: '平安物流', from: '杭州', to: '宁波', amount: 3600, vehicleCargo: '9.6 米厢车' }),
    trip({ shipper: '东海水产', from: '宁波', to: '上海', date: '2026-06-17', amount: 1420, vehicleCargo: '冷藏车' }),
    trip({ shipper: '兴达五金', from: '义乌', to: '杭州', date: '2026-06-17', amount: 980 })
  ];
}

const event = (id, field, value, choice) => ({ currentTarget: { dataset: { id, field, choice } }, detail: { value } });

function page(name) {
  const path = require.resolve('../pages/' + name + '/index');
  let definition;
  global.Page = options => { definition = options; };
  delete require.cache[path];
  require(path);
  const view = { ...definition, data: structuredClone(definition.data) };
  view.setData = (data, done) => {
    Object.assign(view.data, structuredClone(data));
    if (done) done();
  };
  return view;
}

function setup(rows = four(), opts = {}) {
  const storage = new Map([['demeter:auth:user', user]]);
  const requests = [];
  const modals = [];
  const toasts = [];
  const nav = [];
  const unlinked = [];
  const history = opts.history || [{ ...four()[1], id: 83, code: '083', paidAmount: 1200,
    outstandingAmount: 2400, status: 'partially_paid' }];
  const id = 'paper';
  const releaseImage = p => unlinked.push(p);
  let key = 0;
  global.wx = {
    getStorageSync: k => structuredClone(storage.get(k)),
    setStorageSync: (k, v) => storage.set(k, structuredClone(v)),
    removeStorageSync: k => storage.delete(k),
    getWindowInfo: () => ({ windowWidth: 390, statusBarHeight: 44, screenHeight: 844, safeArea: { bottom: 810 } }),
    showModal: options => modals.push(options), showToast: options => toasts.push(options),
    pageScrollTo: () => {}, navigateTo: options => nav.push(options.url), redirectTo: options => nav.push(options.url)
  };
  function raw() {
    return { id, status: 'succeeded', review: { candidateCount: rows.length, booked: [], retained: true },
      result: { bills: rows }, ...opts.raw };
  }
  const api = {
    async request(options) {
      requests.push(structuredClone(options));
      if (opts.request) {
        const special = await opts.request(options);
        if (special) return special;
      }
      const { url, method, data } = options;
      if (url === '/ocr/tasks/' + id) return { data: structuredClone(raw()) };
      if (url === '/ocr/tasks') return { data: { content: [{ ...raw(), result: null }], totalPages: 1 } };
      if (url === '/bills' && method !== 'POST') {
        return { data: { content: history.slice(100 * data.page, 100 * data.page + 100), totalPages: Math.ceil(history.length / 100) } };
      }
      if (url === '/bills' && method === 'POST') {
        assert.equal(data.status, 'unpaid');
        const saved = { ...data, id: 3000 + history.length, outstandingAmount: data.amount, paidAmount: 0 };
        history.push(saved);
        return { data: saved };
      }
      throw new Error('unexpected ' + url);
    },
    releaseImage, downloadOriginal: async () => 'tmp:original', newIdempotencyKey: prefix => prefix + '-' + ++key
  };
  const apiPath = require.resolve('../services/api-client');
  require.cache[apiPath] = { id: apiPath, filename: apiPath, loaded: true, exports: api };
  delete require.cache[require.resolve('../services/bill-service')];
  const service = require('../services/bill-service');
  async function open() {
    const view = page('ocr-review');
    await view.onLoad({ id });
    return view;
  }
  return { id, storage, service, nav, requests, modals, toasts, unlinked, open, history, api };
}

module.exports = { setup, trip, four, event, page };
