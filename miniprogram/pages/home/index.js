const billService = require('../../services/bill-service');
const watchOcr = require('../../services/ocr-watch');
const { needsReview } = require('../../utils/ocr-state');
const { statuses, summarize, openLedger, openDetail } = require('../../utils/ledger');
const { withSystemLayout } = require('../../utils/system');

Page(withSystemLayout({
  data: {
    tabs: statuses, activeStatus: 'all',
    bills: [], total: 0, summary: summarize([]),
    loading: true, initialLoading: true, loadFailed: false,
    pendingOcr: 0, unmergedOcr: 0, ocrError: false, ocrResume: null,
    filterOpen: false, collapsed: false, notice: ''
  },

  async onShow() {
    this.hidden = false;
    this.clearPreviousAccountData();
    require('../../services/bill-export-service').cleanupStaleFiles();
    await this.loadData();
    if (this.saved && !this.hidden && this.loadedActor === this.saved.owner) {
      this.setData({ notice: this.saved.code ? '已保存  ·  ' + this.saved.code : '已保存' });
      this.saved = null;
      this.noticeTimer = setTimeout(() => this.setData({ notice: '' }), 2600);
    }
  },

  onHide() {
    this.hidden = true;
    clearTimeout(this.noticeTimer);
    if (this.data.notice) this.setData({ notice: '' });
    if (this.ocrWatcher) this.ocrWatcher.stop();
  },

  onUnload() {
    this.onHide();
    this.loadSeq = (this.loadSeq || 0) + 1;
  },

  clearPreviousAccountData() {
    if (!this.loadedActor || this.loadedActor === billService.currentActorId()) return false;
    this.clearAccountData();
    this.setData({ activeStatus: 'all' });
    return true;
  },

  clearAccountData() {
    if (this.ocrWatcher) this.ocrWatcher.stop();
    this.loadSeq = (this.loadSeq || 0) + 1;
    this.loadedActor = '';
    this.saved = null;
    this.setData({
      bills: [], total: 0, summary: summarize([]), filterOpen: false, notice: '',
      pendingOcr: 0, unmergedOcr: 0, ocrResume: null, ocrError: false
    });
  },

  hasCurrentAccountData() {
    if (this.clearPreviousAccountData()) {
      this.loadData();
      return false;
    }
    if (this.data.loading || !this.loadedActor) {
      wx.showToast({ title: '账单同步中，请稍候', icon: 'none' });
      return false;
    }
    return true;
  },

  async loadData() {
    this.clearPreviousAccountData();
    const owner = billService.currentActorId();
    const sequence = (this.loadSeq || 0) + 1;
    this.loadSeq = sequence;
    this.setData({ loading: true, initialLoading: !this.data.bills.length, loadFailed: false });
    try {
      const bills = await billService.listBills({ status: this.data.activeStatus });
      if (sequence !== this.loadSeq) return;
      const actor = billService.currentActorId();
      if (!actor || (owner && owner !== actor)) throw new Error('登录账号已变化');
      this.loadedActor = actor;
      this.setData({
        bills, total: bills.length, summary: summarize(bills),
        loading: false, initialLoading: false, loadFailed: false
      });
      if (!this.hidden) this.loadOcr();
    } catch (error) {
      if (sequence !== this.loadSeq) return;
      this.clearAccountData();
      this.setData({ loading: false, initialLoading: false, loadFailed: true, collapsed: false });
      wx.showToast({ title: '账单加载失败，请重试', icon: 'none' });
    }
  },

  loadOcr() {
    if (this.ocrWatcher) this.ocrWatcher.stop();
    this.ocrWatcher = watchOcr(billService, {
      unread: true,
      update: tasks => {
        if (this.clearPreviousAccountData()) return;
        const remaining = tasks.filter(needsReview);
        const next = remaining[0];
        this.setData({
          pendingOcr: tasks.filter(t => t.status === 'processing').length,
          unmergedOcr: remaining.length, ocrError: false,
          ocrResume: next ? { id: next.id, count: next.remainingCount } : null
        });
      },
      error: () => {
        if (!this.clearPreviousAccountData()) this.setData({ ocrError: true });
      }
    });
    return this.ocrWatcher.start();
  },

  onScroll(event) {
    const collapsed = event.detail.scrollTop >= 171;
    if (collapsed !== this.data.collapsed) this.setData({ collapsed });
  },

  onTabTap(event) {
    const status = event.currentTarget.dataset.key;
    if (status === this.data.activeStatus) return;
    this.setData({ activeStatus: status, collapsed: false, bills: [], total: 0, summary: summarize([]) });
    return this.loadData();
  },

  goFilter() { this.setData({ filterOpen: true, filters: { status: this.data.activeStatus } }); },
  closeFilter() { this.setData({ filterOpen: false }); },
  applyFilter(event) {
    if (!this.hasCurrentAccountData()) return;
    this.closeFilter();
    openLedger(event.detail, this.loadedActor);
  },
  goSelect() {
    if (this.hasCurrentAccountData()) openLedger({ status: this.data.activeStatus }, this.loadedActor, true);
  },
  openBill(event) {
    if (this.hasCurrentAccountData()) openDetail(event.detail.id);
  },
  openPayment(event) {
    if (this.hasCurrentAccountData()) openDetail(event.detail.id, 'pay');
  },
  removeBill(event) {
    if (this.hasCurrentAccountData()) openDetail(event.detail.id, 'remove');
  },
  openSearch() { wx.navigateTo({ url: '/pages/search/index' }); },
  openProfile() { wx.navigateTo({ url: '/pages/profile/index' }); },
  goOcrTasks() { wx.navigateTo({ url: '/pages/ocr-tasks/index' }); },
  resumeOcr() {
    if (!this.hasCurrentAccountData() || !this.data.ocrResume) return;
    wx.navigateTo({ url: '/pages/ocr-review/index?id=' + encodeURIComponent(this.data.ocrResume.id) });
  },
  captureOcr() { wx.navigateTo({ url: '/pages/ocr-camera/index' }); },
  copyTrip() {
    if (this.hasCurrentAccountData() && this.data.bills.length) this.goCreate(null, this.data.bills[0].id);
  },
  goCreate(event, copyId) {
    const owner = billService.currentActorId();
    wx.navigateTo({
      url: '/pages/bill-form/index?mode=create' + (copyId ? '&copyId=' + copyId : ''),
      events: { saved: ({ code }) => {
        if (!owner || owner !== billService.currentActorId()) return;
        this.saved = { owner, code };
        this.setData({ activeStatus: 'all', collapsed: false, bills: [], total: 0, summary: summarize([]) });
      } }
    });
  }
}));
