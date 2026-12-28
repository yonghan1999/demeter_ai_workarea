const api = require('./api-client');

const SEARCH_HISTORY_PREFIX = 'demeter:search-history:v2';
const USER_KEY = 'demeter:auth:user';
const PENDING_SAVE_PREFIX = 'demeter:bill:pending-save:v1';
const BILL_DRAFT_PREFIX = 'demeter:bill:form-draft:v1';
const PENDING_PAYMENT_PREFIX = 'demeter:bill:pending-payment:v1';

function currentActorId() {
  const user = wx.getStorageSync(USER_KEY);
  return user && user.id && user.tenantId ? `${user.tenantId}:${user.id}` : '';
}

async function activeActorId() {
  let actorId = currentActorId();
  if (!actorId) {
    await api.ensureLogin();
    actorId = currentActorId();
  }
  if (!actorId) {
    throw new Error('无法确认当前用户，请重新登录');
  }
  return actorId;
}

function requireSameActor(actorId) {
  if (currentActorId() !== actorId) {
    throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请重新打开页面后操作');
  }
}

async function actorStorageKey(prefix, suffix = '') {
  const actorId = await activeActorId();
  requireSameActor(actorId);
  return `${prefix}:${actorId}${suffix}`;
}

function pendingError(code, message) {
  const error = new Error(message);
  error.code = code;
  return error;
}

function isUncertainResult(error) {
  return error.code !== 'AUTH_IDENTITY_CHANGED' && error.code !== 'AUTH_CHANGED' && (
    !error.statusCode || error.code === 'CONCURRENT_OPERATION'
    || error.statusCode === 408 || error.statusCode === 429
    || error.statusCode >= 500
  );
}

function statusText(status) {
  const map = {
    unpaid: '未收款',
    partially_paid: '部分收款',
    paid: '已收款'
  };
  return map[status] || '未收款';
}

function billViewModel(bill, etag = '') {
  const status = bill.status || 'unpaid';
  return {
    ...bill,
    id: Number(bill.id),
    amount: Number(bill.amount || 0),
    paidAmount: Number(bill.paidAmount || 0),
    outstandingAmount: Number(bill.outstandingAmount || 0),
    status,
    statusText: bill.statusText || statusText(status),
    amountLabel: bill.amountLabel || '账单金额',
    dueDate: bill.dueDate || '',
    tags: Array.isArray(bill.tags) ? bill.tags : [],
    _etag: etag || bill._etag || ''
  };
}

function responseHeader(response, name) {
  const headers = response && response.header ? response.header : {};
  const expected = name.toLowerCase();
  const key = Object.keys(headers).find((item) => item.toLowerCase() === expected);
  return key ? headers[key] : '';
}

function billQuery(filters = {}) {
  const query = {
    page: 0,
    size: 100,
    sort: 'date,desc'
  };
  const fields = ['keyword', 'code', 'shipper', 'startDate', 'endDate', 'tag'];
  fields.forEach((field) => {
    if (filters[field]) query[field] = filters[field];
  });
  if (filters.status && filters.status !== 'all') query.status = filters.status;
  return query;
}

async function listBills(filters = {}) {
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const first = await listBillsPage(filters, 0, 100, actorId);
  requireSameActor(actorId);
  const pages = [first];
  const totalPages = Math.max(1, Number(first.totalPages || 1));
  if (totalPages > 1) {
    const responses = await Promise.all(Array.from({ length: totalPages - 1 }, (_, index) => (
      listBillsPage(filters, index + 1, 100, actorId)
    )));
    requireSameActor(actorId);
    pages.push(...responses);
  }
  const bills = pages.flatMap((page) => page.content);
  // Server-side shipper filtering also matches names containing the search text.
  return filters.exactShipper ? bills.filter(bill => bill.shipper === filters.shipper) : bills;
}

async function listBillsPage(filters = {}, page = 0, size = 100, expectedActor = '') {
  const actorId = expectedActor || await activeActorId();
  requireSameActor(actorId);
  const response = await api.request({
    url: '/bills',
    data: { ...billQuery(filters), page, size }
  });
  requireSameActor(actorId);
  const raw = response && response.data && typeof response.data === 'object'
    ? response.data
    : {};
  return {
    content: Array.isArray(raw.content)
      ? raw.content.filter(Boolean).map((bill) => billViewModel(bill))
      : [],
    totalPages: Number(raw.totalPages || 1),
    totalElements: Number(raw.totalElements || 0)
  };
}

async function getBill(id) {
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const response = await api.request({ url: `/bills/${id}` });
  requireSameActor(actorId);
  return billViewModel(response.data, responseHeader(response, 'etag'));
}

function billPayload(payload, status) {
  return {
    shipper: String(payload.shipper || '').trim(),
    vehicleCargo: String(payload.vehicleCargo || '').trim() || null,
    date: payload.date,
    from: String(payload.from || '').trim(),
    to: String(payload.to || '').trim(),
    amount: Number(payload.amount || 0),
    status,
    dueDate: payload.dueDate || null,
    tags: Array.isArray(payload.tags) ? [...payload.tags] : []
  };
}

function prepareCreateBill(payload, idempotencyKey = '') {
  return {
    type: 'create',
    owner: currentActorId(),
    idempotencyKey: idempotencyKey || api.newIdempotencyKey('bill-create'),
    payload: billPayload(payload, payload.status || 'unpaid')
  };
}

function prepareUpdateBill(id, payload, original, idempotencyKey = '') {
  if (!original || Number(original.id) !== Number(id)) {
    throw new Error('缺少原始账单，请重新加载');
  }
  const etag = original._etag || (
    Number.isInteger(Number(original.version)) && Number(original.version) >= 0
      ? `"${Number(original.version)}"`
      : ''
  );
  if (!etag) throw new Error('缺少账单版本，请重新加载');
  return {
    type: 'update',
    owner: currentActorId(),
    id: Number(id),
    etag,
    idempotencyKey: idempotencyKey || api.newIdempotencyKey('bill-update'),
    payload: billPayload({ ...original, ...payload }, original.status)
  };
}

async function sendBillSave(command) {
  if (!command || (command.type !== 'create' && command.type !== 'update')) {
    throw new Error('账单保存命令无效');
  }
  const response = await api.request({
    url: command.type === 'create' ? '/bills' : `/bills/${command.id}`,
    method: command.type === 'create' ? 'POST' : 'PUT',
    header: {
      ...(command.type === 'update' ? { 'If-Match': command.etag } : {}),
      'Idempotency-Key': command.idempotencyKey
    },
    data: command.payload
  });
  return billViewModel(response.data, responseHeader(response, 'etag'));
}

async function getPendingBillSave() {
  const key = await actorStorageKey(PENDING_SAVE_PREFIX);
  const pending = wx.getStorageSync(key) || null;
  if (pending && pending.owner !== currentActorId()) {
    throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
  }
  return pending;
}

function draftForm(payload = {}) {
  return {
    amount: String(payload.amount == null ? '' : payload.amount),
    shipper: String(payload.shipper || '').trim(),
    vehicleCargo: String(payload.vehicleCargo || '').trim(),
    date: String(payload.date || ''),
    from: String(payload.from || '').trim(),
    to: String(payload.to || '').trim(),
    status: payload.status === 'paid' ? 'paid' : payload.status === 'partially_paid'
      ? 'partially_paid' : 'unpaid'
  };
}

function draftKey(actorId, billId) {
  return `${BILL_DRAFT_PREFIX}:${actorId}:${Number(billId)}`;
}

async function getBillDraft(billId) {
  const id = Number(billId);
  if (!Number.isSafeInteger(id) || id <= 0) return null;
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const draft = wx.getStorageSync(draftKey(actorId, id)) || null;
  if (!draft || draft.owner !== actorId || Number(draft.billId) !== id
      || !draft.form || typeof draft.form !== 'object') return null;
  return {
    ...draft,
    billId: id,
    form: draftForm(draft.form),
    base: draft.base && typeof draft.base === 'object' ? { ...draft.base } : {}
  };
}

async function saveBillDraft(billId, form, baseBill = {}) {
  const id = Number(billId);
  if (!Number.isSafeInteger(id) || id <= 0) throw new Error('账单草稿缺少有效账单编号');
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const key = draftKey(actorId, id);
  const existing = wx.getStorageSync(key);
  const existingBase = existing && existing.owner === actorId
    && Number(existing.billId) === id && existing.base && typeof existing.base === 'object'
    ? existing.base
    : null;
  const draft = {
    owner: actorId,
    billId: id,
    form: draftForm(form),
    // Keep the first loaded version as the draft's merge base. Replacing it
    // with the latest page object could hide a concurrent edit after reload.
    base: existingBase ? { ...existingBase } : {
      etag: String(baseBill._etag || (
        Number.isInteger(Number(baseBill.version)) ? `"${Number(baseBill.version)}"` : ''
      )),
      version: Number.isInteger(Number(baseBill.version)) ? Number(baseBill.version) : null
    },
    updatedAt: new Date().toISOString()
  };
  wx.setStorageSync(key, draft);
  requireSameActor(actorId);
  return draft;
}

async function clearBillDraft(billId) {
  const id = Number(billId);
  if (!Number.isSafeInteger(id) || id <= 0) return;
  const actorId = await activeActorId();
  requireSameActor(actorId);
  wx.removeStorageSync(draftKey(actorId, id));
}

async function submitBillSave(command) {
  const key = await actorStorageKey(PENDING_SAVE_PREFIX);
  const pending = wx.getStorageSync(key);
  if (!command || (command.type !== 'create' && command.type !== 'update')) {
    throw new Error('账单保存命令无效');
  }
  if (!command.owner || command.owner !== currentActorId()) {
    throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
  }
  if (pending && JSON.stringify(pending) !== JSON.stringify(command)) {
    throw pendingError('PENDING_BILL_SAVE', '请先确认上一次账单保存结果');
  }
  const frozen = pending || JSON.parse(JSON.stringify(command));
  if (frozen.owner !== currentActorId()) {
    throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
  }
  wx.setStorageSync(key, frozen);
  try {
    const saved = await sendBillSave(frozen);
    if (currentActorId() !== frozen.owner) {
      throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
    }
    wx.removeStorageSync(key);
    return saved;
  } catch (error) {
    if (!isUncertainResult(error) && error.code !== 'AUTH_IDENTITY_CHANGED'
      && currentActorId() === frozen.owner) wx.removeStorageSync(key);
    throw error;
  }
}

async function createBill(payload, idempotencyKey = '') {
  return submitBillSave(prepareCreateBill(payload, idempotencyKey));
}

async function updateBill(id, payload, original, idempotencyKey = '') {
  return submitBillSave(prepareUpdateBill(id, payload, original, idempotencyKey));
}

async function deleteBill(id) {
  assertNoPendingPayment([id]);
  const response = await api.request({
    url: `/bills/${id}`,
    method: 'DELETE',
    header: {
      'Idempotency-Key': api.newIdempotencyKey('bill-delete')
    },
    data: {}
  });
  return response.data;
}

async function deleteBills(ids) {
  const numericIds = ids.map((id) => Number(id));
  if (numericIds.some((id) => !Number.isInteger(id) || id <= 0)) {
    throw new Error('账单编号无效');
  }
  assertNoPendingPayment(numericIds);
  const response = await api.request({
    url: '/bills/batch-delete',
    method: 'POST',
    header: {
      'Idempotency-Key': api.newIdempotencyKey('bill-batch-delete')
    },
    data: {
      ids: numericIds,
      reason: '用户删除'
    }
  });
  return response.data;
}

// Older OCR versions could leave a frozen collection alongside the merge
// journal. Check the linked ledger command before offering any manual action.
async function prepareLegacyPayment(id, command, storageKey, includeBill) {
  const match = /^ocr-payment-([a-zA-Z0-9-]+)-([1-9]\d{0,2})$/.exec(command.idempotencyKey);
  const mismatch = () => pendingError('OCR_PAYMENT_REVIEW', '旧版收款与原单无法核对，请先查账，勿重复收款。');
  if (!match || command.billId !== Number(id) || !command.payload) throw mismatch();
  const task = await ocr.getOcrTask(match[1], { owner: command.owner, summary: true });
  const link = task.booked.find(item => item.index === Number(match[2]) - 1 && item.billId === command.billId);
  requireSameActor(command.owner);
  const sameCommand = () => JSON.stringify(wx.getStorageSync(storageKey)) === JSON.stringify(command);
  if (!link || link.deleted || !sameCommand()) throw mismatch();
  if (link.payment === 'active' || link.payment === 'reversed') {
    wx.removeStorageSync(storageKey);
    throw pendingError('OCR_PAYMENT_REVIEW', link.payment === 'active'
      ? '旧版收款已登记，请刷新账本核对余额。' : '原收款已冲正，没有重新收款。请刷新账本核对余额。');
  }
  if (link.payment || !includeBill) throw mismatch();
  const bill = await getBill(id);
  requireSameActor(command.owner);
  if (!sameCommand() || !bill || Number(command.amount) > bill.outstandingAmount) throw mismatch();
  return { command, bill, pending: true, legacyOcr: true };
}

function paymentKey(owner, id) {
  return `${PENDING_PAYMENT_PREFIX}:${owner}:${Number(id)}`;
}

function hasPendingPayment(id) {
  const owner = currentActorId();
  if (!owner) return false;
  const command = wx.getStorageSync(paymentKey(owner, id));
  return !!command && command.owner === owner && Number(command.billId) === Number(id);
}

function assertNoPendingPayment(ids) {
  if (ids.some(hasPendingPayment)) {
    throw pendingError('PENDING_PAYMENT', '账单有待确认收款，请先到详情核对');
  }
}

async function preparePaymentCommand(id, idempotencyKey = '', persist = false, includeBill = false) {
  const owner = await activeActorId();
  requireSameActor(owner);
  const storageKey = paymentKey(owner, id);
  const pending = wx.getStorageSync(storageKey);
  if (pending) {
    if (pending.owner !== owner) {
      throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
    }
    if (String(pending.idempotencyKey).startsWith('ocr-payment-')) {
      return prepareLegacyPayment(id, pending, storageKey, includeBill);
    }
    return includeBill ? { command: pending, bill: null, pending: true } : pending;
  }
  const bill = await getBill(id);
  if (currentActorId() !== owner) {
    throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
  }
  if (!bill) return null;
  const outstanding = Number(bill.outstandingAmount || 0);
  if (outstanding <= 0 || bill.status === 'paid') {
    const command = { billId: Number(id), owner, alreadyPaid: true, bill };
    return includeBill ? { command, bill, pending: false } : command;
  }
  const command = {
    billId: Number(id),
    owner,
    amount: outstanding,
    idempotencyKey: idempotencyKey || api.newIdempotencyKey('bill-payment'),
    payload: {
      amount: outstanding,
      method: 'other',
      note: '小程序标记收款'
    }
  };
  if (persist) wx.setStorageSync(storageKey, command);
  return includeBill ? { command, bill, pending: false } : command;
}

async function prepareMarkPaid(id, idempotencyKey = '') {
  return preparePaymentCommand(id, idempotencyKey, true);
}

// Build a payment draft without reserving it in local storage. The command is
// persisted by markPaid only after the user confirms the editable draft.
async function preparePayment(id, idempotencyKey = '') {
  return preparePaymentCommand(id, idempotencyKey, false, true);
}

function verifyReceipt(receipt, command) {
  if (!receipt || Number(receipt.billId) !== Number(command.billId)
      || receipt.currency !== 'CNY' || Number(receipt.amount) !== Number(command.amount)
      || receipt.method !== command.payload.method || !receipt.paidAt
      || !['active', 'reversed'].includes(receipt.status)) {
    throw pendingError('UNVERIFIED_PAYMENT', '收款回执无法核对，请用原记录重新确认。');
  }
}

async function markPaid(id, commandOrKey = '') {
  const command = typeof commandOrKey === 'object' && commandOrKey !== null
    ? commandOrKey
    : await prepareMarkPaid(id, commandOrKey);
  if (!command) return null;
  if (Number(command.billId) !== Number(id)) throw new Error('收款命令与账单不匹配');
  if (!command.owner || command.owner !== currentActorId()) {
    throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
  }
  if (command.alreadyPaid) return command.bill;
  if (!command.idempotencyKey || !Number.isFinite(Number(command.amount)) || Number(command.amount) <= 0) {
    throw new Error('收款命令无效');
  }
  const storageKey = paymentKey(command.owner, id);
  const pending = wx.getStorageSync(storageKey);
  if (pending && JSON.stringify(pending) !== JSON.stringify(command)) {
    throw pendingError('PENDING_PAYMENT', '请先确认上一次收款结果');
  }
  const frozen = pending || JSON.parse(JSON.stringify(command));
  if (frozen.owner !== currentActorId()) {
    throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
  }
  if (!frozen.payload || Number(frozen.payload.amount) !== Number(frozen.amount)) {
    throw new Error('收款命令内容无效');
  }
  wx.setStorageSync(storageKey, frozen);
  // An older in-flight replay must never clear a newer collection on the same bill.
  const clearIfCurrent = () => {
    const current = wx.getStorageSync(storageKey);
    if (current && current.idempotencyKey === frozen.idempotencyKey) wx.removeStorageSync(storageKey);
  };
  let receipt;
  try {
    receipt = await api.request({
      url: `/bills/${id}/payments`,
      method: 'POST',
      header: { 'Idempotency-Key': frozen.idempotencyKey },
      data: frozen.payload
    });
  } catch (error) {
    if (!isUncertainResult(error) && error.code !== 'AUTH_IDENTITY_CHANGED'
      && currentActorId() === frozen.owner) clearIfCurrent();
    throw error;
  }
  // Refresh may fail after payment commits, so keep the original command until it succeeds.
  if (currentActorId() !== frozen.owner) {
    throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
  }
  verifyReceipt(receipt.data, frozen);
  const bill = await getBill(id);
  if (currentActorId() !== frozen.owner) {
    throw pendingError('AUTH_IDENTITY_CHANGED', '登录账号已变化，请切回原账号确认');
  }
  if (bill.id !== Number(id)) throw pendingError('UNVERIFIED_PAYMENT', '收款账单无法核对。');
  clearIfCurrent();
  if (receipt.data.status === 'reversed') {
    throw pendingError('PAYMENT_REVERSED', '原收款已冲正，没有重新收款。请核对最新余额。');
  }
  return { ...bill, paymentTime: receipt.data.paidAt };
}

function readSearchHistory(key) {
  try {
    const history = wx.getStorageSync(key);
    return Array.isArray(history) ? history : [];
  } catch (error) {
    return [];
  }
}

async function getSearchHistory() {
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const key = `${SEARCH_HISTORY_PREFIX}:${actorId}`;
  return readSearchHistory(key);
}

async function saveSearchKeyword(keyword) {
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const key = `${SEARCH_HISTORY_PREFIX}:${actorId}`;
  const value = String(keyword || '').trim();
  if (!value) return readSearchHistory(key);
  const history = [value, ...readSearchHistory(key).filter((item) => item !== value)].slice(0, 8);
  wx.setStorageSync(key, history);
  return history;
}

async function removeSearchKeyword(keyword) {
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const key = `${SEARCH_HISTORY_PREFIX}:${actorId}`;
  const value = String(keyword || '').trim();
  if (!value) return readSearchHistory(key);
  const history = readSearchHistory(key).filter((item) => item !== value);
  wx.setStorageSync(key, history);
  return history;
}

async function clearSearchHistory() {
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const key = `${SEARCH_HISTORY_PREFIX}:${actorId}`;
  wx.removeStorageSync(key);
  return [];
}

async function suggestShippers(keyword) {
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const response = await api.request({
    url: '/bills/shipper-suggestions',
    data: { keyword: String(keyword || '').trim(), limit: 3 }
  });
  requireSameActor(actorId);
  return response && Array.isArray(response.data) ? response.data : [];
}

async function resolveShipperName(value) {
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const response = await api.request({
    url: '/bills/resolve-shipper',
    method: 'POST',
    data: { name: String(value || '').trim() }
  });
  requireSameActor(actorId);
  return response && response.data && typeof response.data === 'object' ? response.data : null;
}

async function suggestBillKeywords(keyword) {
  const value = String(keyword || '').trim();
  if (!value) return [];
  const actorId = await activeActorId();
  requireSameActor(actorId);
  const response = await api.request({
    url: '/bills/search-suggestions',
    data: { keyword: value, limit: 6 }
  });
  requireSameActor(actorId);
  return response && Array.isArray(response.data) ? response.data : [];
}

const ocr = require('./ocr-service')({
  api, activeActorId, requireSameActor, currentActorId, isUncertainResult,
  pendingError, listBills, prepareCreateBill, sendBillSave,
  pendingPaymentPrefix: PENDING_PAYMENT_PREFIX
});

module.exports = {
  currentActorId,
  listBills,
  listBillsPage,
  getBill,
  getBillDraft,
  saveBillDraft,
  clearBillDraft,
  prepareCreateBill,
  prepareUpdateBill,
  getPendingBillSave,
  submitBillSave,
  createBill,
  updateBill,
  deleteBill,
  deleteBills,
  prepareMarkPaid,
  preparePayment,
  hasPendingPayment,
  markPaid,
  getSearchHistory,
  saveSearchKeyword,
  removeSearchKeyword,
  clearSearchHistory,
  suggestShippers,
  resolveShipperName,
  suggestBillKeywords,
  ...ocr,
  statusText,
  billViewModel
};
