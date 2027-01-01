const storage = require('./ocr-storage');
const review = require('../utils/ocr-review');
const { checkOcrPhoto } = require('./ocr-quality');
const voice = require('./ocr-voice');

function state(status) {
  const s = String(status || '').toLowerCase();
  if (s === 'succeeded') return 'completed';
  if (s === 'failed') return 'failed';
  return 'processing';
}

function viewed(task) {
  return task.status + ':' + (task.merged ? '1' : '0');
}

function describe(raw, owner, local) {
  const id = raw.id;
  const result = raw.result || {};
  const bills = Array.isArray(result.bills) ? result.bills : [];
  const metadata = raw.review || {};
  const count = Number.isInteger(metadata.candidateCount) ? metadata.candidateCount : bills.length;
  const drafts = storage.drafts(owner, id);
  const booked = (metadata.booked || []).map(link => ({ ...link, rowId: id + '-' + (link.manualId || link.index) }));
  const mergedBillIds = [...new Set([...(local.billIds || []), ...booked.map(link => link.rowId)])];
  const manual = Object.keys(drafts).filter(rowId => drafts[rowId].manual && rowId.startsWith(id + '-extra-'));
  const ids = Array.from({ length: count }, (_, i) => id + '-' + i).concat(manual);
  const remaining = ids.filter(rowId => !mergedBillIds.includes(rowId)
    && !(drafts[rowId] && drafts[rowId].skipped));
  const status = state(raw.status);
  const legacyReviewRequired = storage.legacy(id);
  const known = Number.isInteger(metadata.candidateCount) || Array.isArray(result.bills);
  return {
    id, owner, status, backendStatus: raw.status, createdAt: raw.createdAt, updatedAt: raw.updatedAt,
    count, remainingCount: known ? remaining.length : null,
    merged: !legacyReviewRequired && (ids.length > 0 || mergedBillIds.length > 0) && !remaining.length,
    mergedBillIds, legacyReviewRequired, booked, localLinks: local.links || {},
    retained: metadata.retained !== false, retryable: status === 'failed' && metadata.retryable !== false,
    incomplete: Boolean(metadata.incomplete || result.incomplete),
    paperTotal: review.cents(result.paperTotal) ? result.paperTotal : null, paperCount: result.paperCount || null,
    errorCode: raw.errorCode || '', errorMessage: raw.errorMessage || '', provider: raw.provider || '',
    drafts, bills: bills.map((bill, i) => ({
      ...bill, id: id + '-' + i, position: i + 1, status: 'unpaid',
      amount: review.cents(bill.amount) ? bill.amount : ''
    })).concat(manual.map((rowId, i) => ({
      id: rowId, position: count + i + 1, manual: true, status: 'unpaid', ...drafts[rowId].values
    })))
  };
}

function fileIdentity(path) {
  const fs = wx.getFileInfo ? wx : wx.getFileSystemManager && wx.getFileSystemManager();
  if (!fs || !fs.getFileInfo) return Promise.resolve(path);
  return new Promise((resolve, reject) => fs.getFileInfo({
    filePath: path, digestAlgorithm: 'sha1',
    success: info => resolve(info.digest ? info.size + '-' + info.digest : path),
    fail: () => reject(new Error('图片已失效，请重新选择'))
  }));
}

module.exports = function ocrService(deps) {
  const { api, activeActorId, requireSameActor, currentActorId, listBills, pendingError } = deps;
  const mergeOcrTask = require('./ocr-merge')({ ...deps, getOcrTask });

  function localRecords(owner) {
    return new Map(storage.records(owner).map(item => [item.taskId, item]));
  }

  function syncLegacy(task) {
    const { id, owner, pending } = task;
    for (const link of task.booked) {
      const entry = pending[link.rowId];
      if (!entry) continue;
      const command = entry.createCommand;
      const suffix = id + '-' + (link.manualId || (link.index + 1));
      const payment = entry.paymentCommand;
      if (!command || command.owner !== owner || command.idempotencyKey !== 'ocr-merge-' + suffix
        || (entry.createdId && link.billId !== entry.createdId)
        || (payment && (payment.owner !== owner || payment.billId !== link.billId
          || payment.idempotencyKey !== 'ocr-payment-' + suffix))) {
        task.legacyReviewRequired = true;
        continue;
      }
      // Never POST a receipt on resume. Only discard an old pending payment
      // after the authoritative, tenant-scoped command has been located.
      if (entry.status === 'paid' && !link.payment) task.paymentUncertain = true;
      const settled = link.payment === 'active' || link.payment === 'reversed';
      if (settled) {
        const key = deps.pendingPaymentPrefix + ':' + owner + ':' + link.billId;
        const payment = wx.getStorageSync(key);
        if (payment && payment.owner === owner && payment.billId === link.billId
          && payment.idempotencyKey === 'ocr-payment-' + suffix) wx.removeStorageSync(key);
      }
      if (entry.status !== 'paid' || settled) {
        storage.putEntry(owner, id, link.rowId, null);
        delete pending[link.rowId];
      }
    }
  }

  async function getOcrTask(id, options = {}) {
    const owner = options.owner || await activeActorId();
    requireSameActor(owner);
    const response = await api.request({ url: '/ocr/tasks/' + encodeURIComponent(id), data: { review: true } });
    requireSameActor(owner);
    if (!response.data || response.data.id !== id) throw new Error('识别任务不匹配');
    const task = describe(response.data, owner, localRecords(owner).get(id) || {});
    const manual = task.status === 'failed' && (options.manual || task.merged || task.remainingCount);
    if (options.summary || (task.status !== 'completed' && !manual) || task.legacyReviewRequired) return task;
    task.pending = storage.journal(owner, id);
    for (const [rowId, entry] of Object.entries(task.pending)) {
      const command = entry && entry.createCommand;
      if (!command || command.owner !== owner || !command.payload) {
        task.legacyReviewRequired = true;
        return task;
      }
      if (rowId.startsWith(id + '-extra-') && !task.bills.some(b => b.id === rowId)) {
        task.bills.push({ id: rowId, position: task.bills.length + 1, manual: true, status: 'unpaid' });
      }
    }
    syncLegacy(task);
    if (task.legacyReviewRequired) return task;
    const history = await listBills();
    requireSameActor(owner);
    task.history = review.indexBills(history);
    task.bills = review.inspectRows(task.bills, task.history, task.incomplete);
    return task;
  }

  async function listOcrTasks(options = {}) {
    const owner = options.owner || await activeActorId();
    const local = localRecords(owner);
    const all = [];
    let pages = 1;
    for (let page = 0; page < pages; page += 1) {
      requireSameActor(owner);
      const response = await api.request({ url: '/ocr/tasks', data: { page, size: 100, review: true } });
      requireSameActor(owner);
      const data = response.data || {};
      if (page === 0 && Number.isSafeInteger(data.totalPages)) pages = data.totalPages;
      for (const raw of data.content || []) {
        all.push(describe(raw, owner, local.get(raw.id) || {}));
      }
    }
    if (options.includeResults) {
      for (let i = 0; i < all.length; i += 1) {
        if (all[i].status === 'completed') all[i] = await getOcrTask(all[i].id, { owner, summary: true });
      }
    }
    requireSameActor(owner);
    return all;
  }

  async function markOcrTasksViewed(tasks) {
    const owner = await activeActorId();
    requireSameActor(owner);
    const key = storage.key('viewed-tasks:v1', owner);
    const snapshot = wx.getStorageSync(key) || {};
    tasks.forEach((task) => {
      requireSameActor(task.owner || owner);
      snapshot[task.id] = viewed(task);
    });
    wx.setStorageSync(key, snapshot);
  }

  async function listUnreadOcrTasks(options = {}) {
    const owner = await activeActorId();
    const tasks = await listOcrTasks({ ...options, owner });
    requireSameActor(owner);
    const snapshot = wx.getStorageSync(storage.key('viewed-tasks:v1', owner)) || {};
    return tasks.filter(task => snapshot[task.id] !== viewed(task)
      || (options.includeUnfinished && !task.merged && (task.status !== 'failed' || task.remainingCount)));
  }

  async function getOcrRecognitionHint() {
    const owner = await activeActorId();
    requireSameActor(owner);
    // v1 cached every note, including private per-page values without consent.
    const hint = wx.getStorageSync(storage.key('layout-hint:v2', owner));
    return typeof hint === 'string' ? hint : '';
  }

  // Persist a user intent before sending. A phone may lose the response after
  // acceptance. Reuse that key only for the same actor, bytes and trimmed hint.
  async function submit(owner, key, identity, prefix, send) {
    requireSameActor(owner);
    const read = () => {
      const values = wx.getStorageSync(key);
      return Array.isArray(values) ? values : [];
    };
    const pending = read();
    const prior = pending.find(item => item.identity === identity);
    const id = prior ? prior.id : api.newIdempotencyKey(prefix);
    if (!prior) wx.setStorageSync(key, [...pending, { identity, id }]);
    function clear() {
      const latest = read();
      if (latest.some(item => item.id === id)) wx.setStorageSync(key, latest.filter(item => item.id !== id));
    }
    try {
      const response = await send({ 'Idempotency-Key': id });
      requireSameActor(owner);
      if (!response.data || !response.data.id || !response.data.status) throw new Error('无法确认识别任务，请重试');
      clear();
      return describe(response.data, owner, {});
    } catch (error) {
      if (owner === currentActorId() && !deps.isUncertainResult(error)
        && error.code !== 'AUTH_IDENTITY_CHANGED') {
        clear();
      }
      throw error;
    }
  }

  async function createOcrTask(imagePath, options = {}) {
    const owner = options.owner || await activeActorId();
    requireSameActor(owner);
    const recognitionHint = String(options.recognitionHint || '').trim();
    const identity = JSON.stringify([await fileIdentity(imagePath), recognitionHint]);
    requireSameActor(owner);
    if (options.cancelled && options.cancelled()) throw new Error('已取消上传');
    wx.setStorageSync(storage.key('layout-hint:v2', owner), options.remember ? recognitionHint : '');
    return submit(owner, storage.key('upload:v1', owner), identity, 'ocr-upload', header => api.uploadFile({
      url: '/ocr/tasks', filePath: imagePath, name: 'image', header,
      formData: { recognitionHint }, cancelled: options.cancelled, onProgress: options.onProgress, onTaskCreated: options.onTaskCreated
    }));
  }

  async function retryOcrTask(id, expectedOwner) {
    const owner = expectedOwner || await activeActorId();
    const task = await submit(owner, storage.key('retry:v1', owner, id), id, 'ocr-retry',
      header => api.request({ url: '/ocr/tasks/' + encodeURIComponent(id) + '/retry', method: 'POST', header }));
    return { ok: true, task };
  }

  function saveOcrRows(task, rows) {
    requireSameActor(task.owner);
    storage.saveRows(task, rows);
  }

  async function assist(task, data) {
    requireSameActor(task.owner);
    const result = await api.request({
      url: '/ocr/tasks/' + encodeURIComponent(task.id) + '/assist', method: 'POST', data
    });
    requireSameActor(task.owner);
    return result.data;
  }

  function suggestOcrChanges(task, text) {
    return assist(task, { kind: 'text', text });
  }

  function transcribeOcrVoice(task, audio) {
    return assist(task, { kind: 'voice', audio });
  }

  function addOcrRow(task) {
    requireSameActor(task.owner);
    if (task.bills.length >= 100) throw pendingError('OCR_LIMIT', '本页已达 100 笔，请从首页手动记账');
    const row = { id: task.id + '-extra-' + api.newIdempotencyKey('row'),
      position: task.bills.length + 1, manual: true, status: 'unpaid', selected: false, ...review.values({}) };
    task.bills.push(row);
    return row;
  }

  async function originalOcrImage(task) {
    requireSameActor(task.owner);
    const path = await api.downloadOriginal(task.id);
    if (currentActorId() !== task.owner) {
      api.releaseImage(path);
      requireSameActor(task.owner);
    }
    return path;
  }

  function ocrImageInfo(path) {
    return new Promise((resolve, reject) => {
      wx.getImageInfo({ src: path, success: resolve, fail: reject });
    });
  }

  return {
    listOcrTasks, markOcrTasksViewed, listUnreadOcrTasks, createOcrTask, getOcrRecognitionHint, checkOcrPhoto,
    suggestOcrChanges, transcribeOcrVoice, startOcrVoice: voice.start,
    getOcrTask, retryOcrTask, mergeOcrTask, saveOcrRows, addOcrRow, originalOcrImage, ocrImageInfo, releaseOcrImage: api.releaseImage
  };
};
