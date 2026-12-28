const billService = require('../../services/bill-service');
const { withSystemLayout, safeBack } = require('../../utils/system');
const { openLedger } = require('../../utils/ledger');

Page(withSystemLayout({
  data: {
    query: '', history: [], suggestions: [], suggestionsLoading: false,
    matchCount: null, filterOpen: false, busy: false
  },

  onShow() {
    const actor = billService.currentActorId();
    if (this.owner && this.owner !== actor) {
      this.clearQuery();
      this.setData({ history: [], filterOpen: false, filters: {} });
    }
    this.owner = actor;
    this.loadHistory();
    if (this.data.query.trim()) this.scheduleSuggestions();
  },

  onUnload() {
    this.disposed = true;
    clearTimeout(this.timer);
  },

  current() {
    return !this.disposed && this.owner && this.owner === billService.currentActorId();
  },

  async loadHistory() {
    const owner = this.owner;
    try {
      const history = await billService.getSearchHistory();
      if (!owner && !this.owner) this.owner = billService.currentActorId();
      if (this.current() && (!owner || this.owner === owner)) this.setData({ history: history.slice(0, 3) });
    } catch (error) {
      if (!this.disposed && this.owner === owner) this.setData({ history: [] });
    }
  },

  onInput(event) {
    this.setData({ query: event.detail.value });
    this.scheduleSuggestions();
  },

  scheduleSuggestions() {
    clearTimeout(this.timer);
    const query = this.data.query.trim();
    const seq = (this.sequence || 0) + 1;
    this.sequence = seq;
    this.setData({ suggestions: [], matchCount: null, suggestionsLoading: Boolean(query) });
    if (query) this.timer = setTimeout(() => this.loadSuggestions(query, seq), 200);
  },

  async loadSuggestions(query, seq) {
    // Show shipper counts only when the complete matching set fits on this page.
    const [suggestions, page] = await Promise.all([
      billService.suggestBillKeywords(query).catch(() => []),
      billService.listBillsPage({ keyword: query }, 0, 30).catch(() => null)
    ]);
    if (seq !== this.sequence || !this.current()) return;
    const counts = new Map();
    if (page && page.content.length === page.totalElements) {
      page.content.forEach(bill => counts.set(bill.shipper, (counts.get(bill.shipper) || 0) + 1));
    }
    this.setData({
      suggestions: suggestions.map(item => ({
        ...item, count: item.type === '托运人' ? counts.get(item.text) || 0 : 0
      })),
      suggestionsLoading: false, matchCount: page ? page.totalElements : null
    });
  },

  async confirmSearch(event) {
    const dataset = event && event.currentTarget && event.currentTarget.dataset || {};
    const query = String(dataset.value || this.data.query).trim();
    if (!query || this.data.busy) return;
    if (!this.current()) {
      wx.showToast({ title: '暂时无法确认账号，请返回账本重试', icon: 'none' });
      return;
    }
    const owner = this.owner;
    this.setData({ busy: true, query });
    try {
      await billService.saveSearchKeyword(query);
    } catch (error) {
      if (this.current()) wx.showToast({ title: '未能保存搜索记录', icon: 'none' });
    } finally {
      if (!this.disposed) this.setData({ busy: false });
    }
    if (!this.current() || owner !== this.owner) return;
    openLedger(dataset.type === '托运人' ? { shipper: query, exactShipper: true } : { keyword: query }, owner);
  },

  clearQuery() {
    this.setData({ query: '' });
    this.scheduleSuggestions();
  },
  advanced() {
    this.setData({ filterOpen: true, filters: { keyword: this.data.query.trim() } });
  },
  closeFilter() { this.setData({ filterOpen: false }); },
  applyFilter(event) {
    this.closeFilter();
    if (this.current()) openLedger(event.detail, this.owner);
  },

  clearHistory() {
    const owner = this.owner;
    if (!this.current()) return;
    wx.showModal({
      title: '清除搜索记录？', content: '清除后无法恢复。', confirmText: '清除', confirmColor: '#c63830',
      success: async res => {
        if (!res.confirm || !this.current() || this.owner !== owner) return;
        try {
          await billService.clearSearchHistory();
          if (this.current() && this.owner === owner) this.setData({ history: [] });
        } catch (error) {
          if (this.current()) wx.showToast({ title: '清除失败，请重试', icon: 'none' });
        }
      }
    });
  },

  async deleteHistoryItem(event) {
    if (!this.current()) return;
    const owner = this.owner;
    try {
      const history = await billService.removeSearchKeyword(event.currentTarget.dataset.value);
      if (this.current() && this.owner === owner) this.setData({ history: history.slice(0, 3) });
    } catch (error) {
      if (this.current()) wx.showToast({ title: '删除搜索记录失败', icon: 'none' });
    }
  },
  back() { safeBack(); }
}));
