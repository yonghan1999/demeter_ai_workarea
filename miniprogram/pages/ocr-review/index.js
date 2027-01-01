const billService = require('../../services/bill-service');
const { withSystemLayout, safeBack } = require('../../utils/system');
const { formatTaskTime } = require('../../utils/format');
const review = require('../../utils/ocr-review');
const { lastBatch } = require('../../utils/ocr-corrections');
const { failureText, nextDelay, expired, needsReview } = require('../../utils/ocr-state');
const entries = require('./entries');
const editor = require('./editor');
const source = require('./source');
const batch = require('./batch');
const { editable } = require('../../utils/ocr-batch');

function taskState(task) {
  return {
    id: task.id, retained: task.retained !== false, incomplete: !!task.incomplete,
    count: task.count || 0, paymentUncertain: !!task.paymentUncertain
  };
}

function reviewTitle(task, rows, remaining) {
  const booked = task ? task.mergedBillIds.length : 0;
  if (!remaining) return booked || rows.length ? '本页已处理完' : '未读到明细';
  if (booked || remaining !== rows.length) return '还有 ' + remaining + ' 笔未入账';
  return task && task.count === remaining ? '识别到 ' + remaining + ' 笔' : '待入账 ' + remaining + ' 笔';
}

Page(withSystemLayout({
  ...entries(billService),
  ...editor(billService),
  ...source(billService),
  ...batch(billService),
  data: {
    id: '', task: null, reviewBills: [], selectedIds: [], total: '¥0.00',
    loading: true, loadFailed: false, processing: false, retryable: false, retrying: false, failedImage: false,
    stateTitle: '暂无待核对账单', stateText: '请拍摄完整账本，或手动记账。', taskTime: '', ledgerOnly: false,
    merging: false, mergeDisabled: true, mergeText: '', mergeNotice: '',
    duplicateCount: 0, skippedCount: 0, bookedCount: 0,
    remaining: 0, reviewTitle: '', allText: '选中可入账项', receipt: null, editor: null,
    dateRange: null, undoAvailable: false, imagePath: '', imageLoading: false, draftError: '',
    batch: null, batchCount: 0, batchIssueCount: 0,
    rowPreview: null, rowNote: '', marker: '', issueCount: 0, onlyIssues: false, syncNotice: null
  },

  async onLoad(options) {
    this.active = true;
    this.owner = billService.currentActorId();
    this.reviewLoadSeq = (this.reviewLoadSeq || 0) + 1;
    const seq = this.reviewLoadSeq;
    this.failures = 0;
    this.undoStack = [];
    try {
      let id = options.id || '';
      if (!id) {
        const tasks = await billService.listOcrTasks({ includeResults: false });
        if (seq !== this.reviewLoadSeq) return;
        const available = tasks.find(needsReview);
        id = available ? available.id : '';
      }
      this.setData({ id });
      if (id) await this.loadTask(id, seq);
      else this.setData({ loading: false });
    } catch (error) {
      if (seq === this.reviewLoadSeq) this.loadError(error);
    }
  },

  sameOwner() {
    if (!this.owner || this.owner === billService.currentActorId()) return true;
    this.closeBatch();
    this.reviewLoadSeq += 1;
    this.releasePhoto();
    clearTimeout(this.timer);
    this.context = null;
    this.beforeEdit = null;
    this.returnToReview = null;
    this.undoStack = [];
    this.setData({
      task: null, reviewBills: [], receipt: null, editor: null, dateRange: null,
      selectedIds: [], loading: false, processing: false, retryable: false, loadFailed: false, failedImage: false,
      total: '¥0.00', mergeNotice: '', paper: null, draftError: '', syncNotice: null, onlyIssues: false, issueCount: 0,
      ledgerOnly: true, taskTime: '', stateTitle: '登录账号已变化', stateText: '请返回账本，重新打开识别任务。'
    });
    return false;
  },

  onShow() {
    this.active = true;
    if (!this.sameOwner()) return;
    if (this.data.processing || this.returnToReview) return this.retryLoad();
    if (this.data.editor && !this.data.imagePath && !this.data.rowPreview && !this.data.imageLoading) {
      return this.previewRow(this.data.editor);
    }
  },

  onHide() {
    this.active = false;
    this.closeBatch();
    this.releasePhoto();
    clearTimeout(this.timer);
  },

  onUnload() {
    this.disposed = true;
    this.onHide();
    this.reviewLoadSeq += 1;
  },

  poll(error) {
    clearTimeout(this.timer);
    if (!this.active) return;
    this.timer = setTimeout(() => this.loadTask(this.data.id), nextDelay(error, this.failures));
  },

  loadError(error) {
    if (!this.sameOwner()) return;
    if (this.data.id && ((this.data.processing && ![400, 401, 403, 404, 410].includes(error.statusCode))
        || error.statusCode === 429)) {
      this.failures = Math.min((this.failures || 0) + 1, 4);
      this.setData({ loading: false, processing: true, stateTitle: '正在重新连接',
        stateText: '稍后自动查询结果。可以先回到账本，任务会保留。' });
      this.poll(error);
    } else {
      const missing = error.statusCode === 404 || error.statusCode === 410;
      this.setData({ loading: false, processing: false, loadFailed: true, task: null, receipt: null,
        reviewBills: [], selectedIds: [], editor: null, failedImage: false, retryable: false,
        stateTitle: missing ? '暂时无法查看这条任务' : '识别结果加载失败',
        stateText: missing ? '请返回识别任务刷新列表，重新记账前先在账本核对。' : '请检查网络后重试。' });
    }
  },

  async loadTask(id, seq = this.reviewLoadSeq) {
    try {
      const task = await billService.getOcrTask(id, { owner: this.owner, manual: this.manualReview });
      if (seq !== this.reviewLoadSeq || !this.sameOwner()) return;
      this.owner = task.owner || this.owner;
      this.failures = 0;
      const loaded = { loading: false, loadFailed: false, processing: false, retryable: false, failedImage: false,
        ledgerOnly: false, taskTime: formatTaskTime(task.createdAt) };
      if (task.legacyReviewRequired) {
        this.setData({ ...loaded, task: null, reviewBills: [], selectedIds: [], ledgerOnly: true, stateTitle: '旧版合并记录待核对',
          stateText: '此任务在旧版本中已有合并记录，请到账单列表核对，勿再次合并。' });
        return;
      }
      if (task.status === 'processing') {
        this.setData({ ...loaded, processing: true, stateTitle: '正在读取手写内容…',
          stateText: '识别好后自动进入核对。也可以先回到账本，稍后从识别任务继续。' });
        this.poll();
        return;
      }
      if (task.status === 'failed' && !this.manualReview && !task.history) {
        this.setData({ ...loaded, stateTitle: '未能读取照片', stateText: failureText(task),
          failedImage: !!(task.retained || task.bills.length || task.mergedBillIds.length),
          retryable: task.retained && task.retryable });
        return;
      }
      if (task.status === 'completed' && !task.merged && task.count > task.bills.filter(row => !row.manual).length) {
        this.setData({ ...loaded, task: null, loadFailed: true, stateTitle: '识别明细没有加载完整',
          stateText: '请重新加载。重新拍照前，请先核对账本中的已有记录。' });
        return;
      }
      const rows = review.restoreRows(task);
      const resume = this.returnToReview;
      this.returnToReview = null;
      this.context = task;
      this.beforeEdit = null;
      this.undoStack = [];
      this.applyReviewBills(rows, false, { ...loaded, task: taskState(task), receipt: null, draftError: '', mergeNotice: '',
        bookedCount: task.mergedBillIds.length, editor: null, undoAvailable: false });
      if ((task.merged || (resume && resume.receipt)) && task.mergedBillIds.length) this.showEntries();
      else if (resume && resume.rowId) this.openEditor(resume.rowId);
    } catch (error) {
      if (seq === this.reviewLoadSeq) this.loadError(error);
    }
  },

  reviewByHand() {
    this.manualReview = true;
    return this.retryLoad();
  },

  retryLoad() {
    this.closeBatch();
    clearTimeout(this.timer);
    this.releasePhoto();
    if (!this.data.id) {
      this.setData({ loading: true, loadFailed: false });
      return this.onLoad({});
    }
    this.reviewLoadSeq += 1;
    this.setData({ loading: true, loadFailed: false, task: null, editor: null, receipt: null, dateRange: null });
    return this.loadTask(this.data.id);
  },

  async retryTask() {
    if (!this.data.retryable || this.data.retrying || !this.sameOwner()) return;
    this.setData({ retrying: true });
    try {
      await billService.retryOcrTask(this.data.id, this.owner);
      if (!this.disposed && this.sameOwner()) await this.retryLoad();
    } catch (error) {
      if (expired(error)) this.setData({ retryable: false, stateText: '原图已过保留期，请重新拍摄。' });
      else wx.showToast({ title: '重试失败，请稍后再试', icon: 'none' });
    } finally {
      if (!this.disposed) this.setData({ retrying: false });
    }
  },

  toggle(event) {
    if (this.data.merging || !this.sameOwner()) return;
    const id = event.currentTarget.dataset.id;
    const target = this.data.reviewBills.find(row => row.id === id);
    if (!target || target.skipped || (this.data.onlyIssues && !target.needsReview)) return;
    if (this.data.onlyIssues) return this.editRow(event);
    if (!target.eligible) return this.editRow(event);
    this.applyReviewBills(this.data.reviewBills.map(row => row.id === id
      ? { ...row, selected: !row.selected } : row));
  },

  toggleAll() {
    if (this.data.merging || this.data.onlyIssues || !this.sameOwner()) return;
    const shouldSelect = this.data.reviewBills.some(row => row.eligible && !row.selected);
    this.applyReviewBills(this.data.reviewBills.map(row => ({
      ...row, selected: Boolean(shouldSelect && row.eligible)
    })));
  },

  setFilter(event) {
    if (this.data.merging || this.data.editor || this.data.batch || !this.sameOwner()) return;
    this.setData({ onlyIssues: event.currentTarget.dataset.filter === 'issues' });
    if (wx.pageScrollTo) wx.pageScrollTo({ scrollTop: 0, duration: 0 });
  },

  applyReviewBills(rows, save = true, initial = {}) {
    const selected = rows.filter(row => row.selected && !row.skipped);
    const remaining = rows.filter(row => !row.skipped);
    const patch = {
      ...initial, reviewTitle: reviewTitle(this.context, rows, remaining.length),
      paper: this.context ? review.paperCheck(this.context, rows) : null,
      reviewBills: rows, selectedIds: selected.map(row => row.id), remaining: remaining.length,
      issueCount: remaining.filter(row => row.needsReview).length, syncNotice: lastBatch(this.context, rows),
      skippedCount: rows.length - remaining.length, total: review.total(selected),
      duplicateCount: remaining.filter(row => row.needsDecision).length,
      pendingCount: remaining.filter(row => row.pending).length,
      eligibleCount: remaining.filter(row => row.eligible).length,
      batchCount: remaining.filter(row => editable(row, false)).length,
      batchIssueCount: remaining.filter(row => editable(row, true)).length,
      mergeDisabled: !selected.length, allText: rows.some(row => row.eligible && !row.selected)
        ? '选中可入账项' : '取消全选'
    };
    if (save && this.context) {
      try {
        billService.saveOcrRows(this.context, rows);
        patch.draftError = '';
      } catch (error) {
        if (!this.sameOwner()) return;
        patch.draftError = '草稿未保存，请保持此页并检查微信存储空间。';
      }
    }
    this.setData(patch);
  },

  removeMergedBills(ids) {
    if (this.photo) this.releasePhoto();
    this.undoStack = [];
    const merged = new Set(ids);
    const rows = this.data.reviewBills.filter(row => !merged.has(row.id));
    this.setData({ undoAvailable: false, bookedCount: this.context
      ? this.context.mergedBillIds.length : this.data.bookedCount + this.data.reviewBills.length - rows.length });
    this.applyReviewBills(this.context ? review.restoreRows(this.context, rows) : rows);
  },

  async merge() {
    if (this.data.onlyIssues || this.data.batch || !this.data.selectedIds.length || this.data.merging || this.data.editor || this.data.dateRange
      || this.data.receipt || !this.sameOwner()) return;
    const rows = this.data.reviewBills.map(row => row.selected ? review.withErrors(row) : row);
    this.setData({ reviewBills: rows });
    if (rows.some(r => r.selected && (r.validationMessage || r.skipped || r.needsDecision || r.eligible === false))) {
      wx.showToast({ title: '请检查标红字段', icon: 'none' });
      return;
    }
    const edits = {};
    rows.forEach(row => { edits[row.id] = row; });
    const ids = [...this.data.selectedIds];
    if (this.data.task && (this.data.task.incomplete || this.data.paper.mismatch)) {
      wx.showModal({ title: this.data.task.incomplete ? '这页可能没有读完' : '明细和纸面记录不一致', content: '请对照原单末行和趟数。只记已选的 ' + ids.length + ' 笔，缺少的还可以补录。',
        confirmText: '已核对', success: res => {
          if (res.confirm && !this.disposed) this.mergeCandidates(ids, edits);
        } });
      return;
    }
    await this.mergeCandidates(ids, edits);
  },

  leaveWithDraftCheck(navigate) {
    if (this.data.merging || this.disposed) return;
    if (!this.data.draftError) return navigate();
    wx.showModal({ title: '草稿未保存', content: '离开会丢失当前更改。', confirmText: '仍要离开',
      success: res => { if (res.confirm && !this.disposed && !this.data.merging) navigate(); } });
  },

  retake() {
    this.leaveWithDraftCheck(() => wx.redirectTo({ url: '/pages/ocr-camera/index' }));
  },

  manual() {
    wx.navigateTo({ url: '/pages/bill-form/index?mode=create' });
  },

  home() {
    this.leaveWithDraftCheck(() => wx.reLaunch({ url: '/pages/home/index' }));
  },

  back() {
    if (this.data.merging) return;
    if (this.data.batch) return this.closeBatch();
    if (this.data.imagePath) return this.closeImage();
    if (this.data.editor || this.data.dateRange) return this.closeEditor();
    if (this.data.receipt) return this.continueReview();
    this.leaveWithDraftCheck(safeBack);
  }
}));
