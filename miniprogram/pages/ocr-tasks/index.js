const billService = require('../../services/bill-service');
const watch = require('../../services/ocr-watch');
const { formatTaskTime } = require('../../utils/format');
const { failureText, expired, needsReview } = require('../../utils/ocr-state');
const { withSystemLayout, safeBack } = require('../../utils/system');

function item(task) {
  const base = { id: task.id, time: formatTaskTime(task.createdAt), status: task.status, merged: task.merged };
  if (task.legacyReviewRequired) return { ...base, label: '待核对', info: '旧版记录，请到账本核对。' };
  if (task.status === 'processing') return { ...base, label: '识别中', info: '可先回账本，稍后继续。' };
  if (task.status === 'failed' && !task.merged) return {
    ...base, label: '识别失败', info: failureText(task), retryable: task.retryable,
    action: task.remainingCount ? '继续补录 ' + task.remainingCount + ' 笔' : ''
  };
  if (task.merged) return { ...base, label: '已核对', info: '已入账 ' + task.mergedBillIds.length + ' 笔 · 查看详情 ›' };
  if (task.remainingCount === null) return { ...base, label: '待核对', action: '查看识别结果' };
  if (!task.remainingCount) return { ...base, label: '未读到明细', action: '查看照片或补录' };
  return { ...base, label: '待核对', info: '识别到 ' + task.count + ' 笔'
    + (task.incomplete ? ' · 请核对末行和趟数' : ''), action: '继续核对 ' + task.remainingCount + ' 笔' };
}

Page(withSystemLayout({
  data: { tasks: [], loading: true, loadFailed: false, notice: '', retryingId: '', waiting: 0, activeCount: 0 },

  onShow() {
    this.active = true;
    this.loadTasks();
  },

  onHide() {
    this.active = false;
    if (this.watcher) this.watcher.stop();
  },

  onUnload() {
    this.onHide();
  },

  loadTasks() {
    if (this.watcher) this.watcher.stop();
    this.owner = billService.currentActorId();
    this.setData({ loading: true, loadFailed: false, tasks: [], retryingId: '', notice: '' });
    this.watcher = watch(billService, {
      update: tasks => {
        this.owner = billService.currentActorId();
        this.setData({
          loading: false, loadFailed: false, notice: '', tasks: tasks.map(item),
          activeCount: tasks.filter(t => t.status === 'processing').length,
          waiting: tasks.filter(needsReview).length
        });
      },
      error: failure => {
        const changed = failure.code === 'AUTH_IDENTITY_CHANGED';
        const tasks = changed ? [] : this.data.tasks;
        this.setData({ loading: false, loadFailed: !tasks.length, tasks,
          notice: changed ? '登录账号已变化，请重新加载。' : failure.statusCode === 429
            ? '查询较频繁，稍后自动更新。' : '暂时无法获取最新进度。' });
      }
    });
    return this.watcher.start();
  },

  async retryTask(event) {
    const id = event.currentTarget.dataset.id;
    const task = this.data.tasks.find(t => t.id === id);
    if (!task || !task.retryable || this.data.retryingId || !this.active) return;
    if (this.owner !== billService.currentActorId()) return this.loadTasks();
    const watcher = this.watcher;
    this.setData({ retryingId: id });
    try {
      await billService.retryOcrTask(id, this.owner);
      if (this.active && watcher === this.watcher) await this.loadTasks();
    } catch (error) {
      if (!this.active || watcher !== this.watcher) return;
      if (expired(error) || error.code === 'AUTH_IDENTITY_CHANGED') await this.loadTasks();
      else wx.showToast({ title: '重试失败，请稍后再试', icon: 'none' });
    } finally {
      if (this.active && watcher === this.watcher) this.setData({ retryingId: '' });
    }
  },

  review(event) {
    if (this.owner !== billService.currentActorId()) return this.loadTasks();
    const id = event.currentTarget.dataset.id;
    if (!this.data.retryingId) wx.navigateTo({ url: '/pages/ocr-review/index?id=' + encodeURIComponent(id) });
  },

  newCapture() {
    wx.navigateTo({ url: '/pages/ocr-camera/index?capture=1' });
  },

  back() {
    safeBack();
  }
}));
