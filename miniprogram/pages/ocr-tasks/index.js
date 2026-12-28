const billService = require('../../services/bill-service');
const watch = require('../../services/ocr-watch');
const { formatTaskTime } = require('../../utils/format');
const { failureText, expired, needsReview } = require('../../utils/ocr-state');
const { withSystemLayout, safeBack } = require('../../utils/system');

function item(task) {
  const base = { id: task.id, time: formatTaskTime(task.createdAt), status: task.status, merged: task.merged };
  const booked = task.mergedBillIds.length;
  const left = task.remainingCount;
  if (task.legacyReviewRequired) return { ...base, label: '旧版记录', info: '请到账本核对，避免重复入账。' };
  if (task.status === 'unavailable') return {
    ...base, label: '暂时不可用', info: '请先在账本核对已入账记录。', action: '重新查看'
  };
  if (task.status === 'processing') return { ...base, label: '识别中', info: '正在读取手写内容…' };
  if (task.status === 'failed' && !task.merged) return {
    ...base, label: '未完成', info: failureText(task), retryable: task.retryable && task.retained,
    action: left ? '继续补录 ' + left + ' 笔' : ''
  };
  if (task.merged) return { ...base, label: '已完成',
    info: booked ? '已入账 ' + booked + ' 笔' : '本页已跳过，可点开恢复', action: '查看核对记录' };
  if (left === null) return { ...base, label: '待核对', info: '打开查看识别结果', action: '查看识别结果' };
  if (!left) return { ...base, label: '未读到明细', info: task.retained ? '可对照原图逐笔补录' : '原图已不可用',
    action: task.retained ? '查看照片或补录' : '查看详情' };
  const progress = booked ? '已入账 ' + booked + ' 笔，剩余 ' + left + ' 笔'
    : task.count === left ? '识别到 ' + left + ' 笔' : '还有 ' + left + ' 笔未入账';
  const hint = !task.retained ? ' · 原图已不可用' : task.incomplete ? ' · 请核对末行和趟数' : '';
  return { ...base, label: '待核对', info: progress + hint, action: (booked ? '继续核对 ' : '核对 ') + left + ' 笔' };
}

Page(withSystemLayout({
  data: { tasks: [], loading: true, loadFailed: false, notice: '', retryingId: '', waiting: 0, activeCount: 0 },

  onShow() {
    this.active = true;
    this.opening = false;
    return this.loadTasks();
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
          unavailable: tasks.some(t => t.status === 'unavailable'),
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
    if (!this.active || this.opening || this.data.retryingId) return;
    if (this.owner !== billService.currentActorId()) return this.loadTasks();
    const id = event.currentTarget.dataset.id;
    if (!id || !this.data.tasks.some(task => task.id === id)) return;
    this.opening = true;
    wx.navigateTo({
      url: '/pages/ocr-review/index?id=' + encodeURIComponent(id),
      fail: () => {
        this.opening = false;
        if (this.active) wx.showToast({ title: '无法打开任务，请返回账本后重试', icon: 'none' });
      }
    });
  },

  newCapture() {
    wx.navigateTo({ url: '/pages/ocr-camera/index' });
  },

  back() {
    safeBack();
  }
}));
