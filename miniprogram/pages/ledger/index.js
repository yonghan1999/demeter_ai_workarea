const billService = require('../../services/bill-service');
const { withSystemLayout, safeBack } = require('../../utils/system');
const { summarize, describeScope, openLedger, openDetail } = require('../../utils/ledger');

const MAX_DELETE = 100;
const MAX_EXPORT = 120;

function selectionState(bills) {
  const selected = bills.filter(bill => bill.selected);
  const count = selected.length;
  return {
    bills,
    selectedIds: selected.map(bill => bill.id),
    selectedAmount: '¥' + summarize(selected).total,
    allSelected: count > 0 && count === bills.length,
    selectionLimitMessage: count > MAX_EXPORT ? '已超出导出和删除上限，请减少勾选'
      : count > MAX_DELETE ? '本次可导出，删除请减至 100 笔以内' : ''
  };
}

Page(withSystemLayout({
  data: {
    batch: false, filters: {}, scope: '', filterOpen: false,
    loading: true, failure: '', summary: summarize([]),
    maxDelete: MAX_DELETE, maxExport: MAX_EXPORT,
    deleting: false, confirmation: null, ...selectionState([])
  },

  onLoad() {
    const channel = this.getOpenerEventChannel();
    if (!channel || !channel.on) return this.expire();
    this.scopeTimer = setTimeout(() => this.expire(), 3000);
    channel.on('scope', ({ filters, owner, batch }) => {
      if (this.owner || this.disposed || this.data.expired) return;
      clearTimeout(this.scopeTimer);
      this.owner = owner;
      if (!this.hasCurrentAccountData()) return;
      this.setData({ batch, filters, scope: describeScope(filters) });
      if (this.visible) this.loadData();
    });
  },

  onShow() {
    this.visible = true;
    if (this.owner && !this.data.deleting && !this.data.confirmation) this.loadData();
    else if (this.owner) this.hasCurrentAccountData();
  },

  onHide() { this.visible = false; },
  onUnload() {
    this.disposed = true;
    clearTimeout(this.scopeTimer);
  },

  expire() {
    clearTimeout(this.scopeTimer);
    this.owner = '';
    this.setData({
      ...selectionState([]), summary: summarize([]), scope: '', filters: {}, confirmation: null,
      loading: false, failure: '账单范围已失效，请返回账本重新选择', filterOpen: false, expired: true
    });
  },

  hasCurrentAccountData() {
    if (this.disposed) return false;
    if (this.owner && this.owner === billService.currentActorId()) return true;
    this.expire();
    return false;
  },

  async loadData() {
    if (!this.hasCurrentAccountData()) return;
    const sequence = (this.sequence || 0) + 1;
    this.sequence = sequence;
    this.setData({ loading: true, failure: '' });
    try {
      const bills = await billService.listBills(this.data.filters);
      if (sequence !== this.sequence || !this.hasCurrentAccountData()) return;
      const selected = new Set(this.data.selectedIds);
      this.setData({
        ...selectionState(bills.map(bill => ({ ...bill, selected: selected.has(bill.id) }))),
        summary: summarize(bills), loading: false
      });
    } catch (error) {
      if (sequence !== this.sequence || !this.hasCurrentAccountData()) return;
      this.setData({ ...selectionState([]), loading: false, failure: '暂时没能加载账单，请稍后重试' });
    }
  },

  back() { if (!this.data.deleting) safeBack(); },
  clearFilters() {
    if (this.hasCurrentAccountData()) wx.reLaunch({ url: '/pages/home/index' });
  },
  adjust() { this.setData({ filterOpen: true }); },
  closeFilter() { this.setData({ filterOpen: false }); },
  filter(event) {
    this.setData({ filterOpen: false, filters: event.detail, scope: describeScope(event.detail) });
    return this.loadData();
  },
  manage() {
    if (this.hasCurrentAccountData()) openLedger(this.data.filters, this.owner, true);
  },
  tapBill(event) {
    if (!this.hasCurrentAccountData() || this.data.deleting) return;
    if (!this.data.batch) return openDetail(event.detail.id);
    const bills = this.data.bills.map(bill => bill.id === event.detail.id
      ? { ...bill, selected: !bill.selected } : bill);
    this.setData(selectionState(bills));
  },
  record(event) {
    if (this.hasCurrentAccountData()) openDetail(event.detail.id, 'pay');
  },
  toggleAll() {
    if (this.data.deleting || !this.hasCurrentAccountData()) return;
    const selected = !this.data.allSelected;
    this.setData(selectionState(this.data.bills.map(bill => ({ ...bill, selected }))));
  },

  exportBills() {
    const { loading, deleting, batch, selectedIds, bills, filters } = this.data;
    if (loading || deleting) return;
    const count = batch ? selectedIds.length : bills.length;
    if (!count) return;
    if (count > MAX_EXPORT) {
      wx.showToast({ title: '最多导出 120 笔，请在批量管理中选择', icon: 'none' });
      return;
    }
    if (filters.exactShipper) {
      const ids = batch ? [...selectedIds] : bills.map(bill => bill.id);
      this.openBillExport({ mode: 'selected', ids, expectedShipper: filters.shipper });
    } else {
      this.openBillExport(batch ? { mode: 'selected', ids: [...selectedIds] } : { mode: 'current', filters });
    }
  },

  openBillExport(payload) {
    if (!this.hasCurrentAccountData()) return;
    const service = require('../../services/bill-export-service');
    let session;
    const fail = error => {
      if (session) service.cleanup(null, session);
      wx.showToast({ title: error && error.message || '无法准备导出任务，请重试', icon: 'none' });
    };
    try {
      session = service.createSession(payload);
      wx.navigateTo({ url: '/pages/bill-export/index?sessionId=' + session, fail });
    } catch (error) {
      fail(error);
    }
  },

  deleteSelected() {
    const { selectedIds, bills, deleting } = this.data;
    if (deleting || !selectedIds.length || selectedIds.length > MAX_DELETE || !this.hasCurrentAccountData()) return;
    if (selectedIds.some(billService.hasPendingPayment)) {
      wx.showToast({ title: '所选账单有待确认收款，请先到详情核对', icon: 'none' });
      return;
    }
    const names = new Set(bills.filter(bill => bill.selected).map(bill => bill.shipper));
    const target = names.size === 1 ? [...names][0] : names.size + ' 位托运人';
    this.setData({ confirmation: { ids: [...selectedIds], target }, deleteError: '' });
  },
  cancelDelete() {
    if (!this.data.deleting) this.setData({ confirmation: null });
  },
  async confirmDelete() {
    const { confirmation, deleting } = this.data;
    if (!confirmation || deleting || !this.hasCurrentAccountData()) return;
    const ids = confirmation.ids;
    if (!ids.length || ids.length > MAX_DELETE) return;
    this.setData({ deleting: true, deleteError: '' });
    try {
      const result = await billService.deleteBills(ids);
      if (!this.hasCurrentAccountData()) return;
      if (!result.ok || result.count !== ids.length) throw new Error('批量删除未完成');
      this.setData({ confirmation: null, ...selectionState([]) });
      wx.navigateBack({
        success: () => wx.showToast({ title: '已删除 ' + ids.length + ' 笔账单', icon: 'success' }),
        fail: () => this.loadData()
      });
    } catch (error) {
      if (this.hasCurrentAccountData()) this.setData({
        deleteError: error.code === 'PENDING_PAYMENT' ? error.message : '删除未完成，请核对最新账单后重试'
      });
    } finally {
      if (!this.disposed) this.setData({ deleting: false });
    }
  }
}));
