function routeSuggestions(bills, field) {
  const counts = new Map();
  bills.forEach(bill => {
    const value = String(bill[field] || '').trim();
    if (value) counts.set(value, (counts.get(value) || 0) + 1);
  });
  return [...counts].sort((a, b) => b[1] - a[1]).slice(0, 8)
    .map(([value]) => ({ id: value, value, label: value }));
}

module.exports = billService => ({
  openSuggestionSheet(event) {
    this.showSuggestions(event.currentTarget.dataset.mode);
  },

  showSuggestions(mode) {
    if (!this.canEdit() || !this.hasOriginalActor()) return;
    const isShipper = mode === 'shipper';
    this.setData({
      suggestionOpen: true,
      suggestionMode: mode,
      suggestionTitle: isShipper ? '选择托运人' : mode === 'from' ? '选择始发地' : '选择目的地',
      suggestionPlaceholder: isShipper ? '搜索姓名或单位，也可以直接输入' : '搜索城市或区县',
      suggestionCaption: isShipper ? '最近使用' : '常用城市',
      suggestionQuery: this.data.form[mode] || ''
    }, () => this.refreshSuggestionItems());
  },

  closeSuggestionSheet() {
    this.cancelSuggestionRequest();
    this.setData({ suggestionOpen: false, suggestionItems: [], resolving: false, suggestionLoading: false });
  },

  cancelSuggestionRequest() {
    clearTimeout(this.suggestionTimer);
    this.suggestionRequestId = (this.suggestionRequestId || 0) + 1;
  },

  setSuggestionQuery(event) {
    if (this.data.resolving || !this.data.suggestionOpen) return;
    this.cancelSuggestionRequest();
    this.setData({
      suggestionQuery: event.detail.value, suggestionItems: [], suggestionLoading: true, suggestionError: ''
    });
    this.suggestionTimer = setTimeout(() => this.refreshSuggestionItems(), 180);
  },

  async refreshSuggestionItems() {
    if (!this.data.suggestionOpen || this.data.resolving || !this.hasOriginalActor()) return;
    const field = this.data.suggestionMode;
    const keyword = this.data.suggestionQuery.trim();
    this.cancelSuggestionRequest();
    const requestId = this.suggestionRequestId;
    this.setData({ suggestionLoading: true, suggestionItems: [], suggestionError: '' });
    try {
      const suggestions = field === 'shipper'
        ? await billService.suggestShippers(keyword)
        : await this.suggestLocations(field, keyword);
      if (requestId !== this.suggestionRequestId || !this.hasOriginalActor()) return;
      this.setData({ suggestionItems: suggestions, suggestionLoading: false });
    } catch (error) {
      if (requestId !== this.suggestionRequestId || !this.hasOriginalActor()) return;
      this.setData({ suggestionLoading: false, suggestionError: '建议加载失败，可重试或直接输入' });
    }
  },

  async suggestLocations(field, keyword) {
    const page = await billService.listBillsPage({ keyword }, 0, 30, this.openedActor);
    return routeSuggestions(page.content.filter(bill =>
      !keyword || String(bill[field] || '').includes(keyword)
    ), field);
  },

  chooseFormSuggestion(event) {
    if (!this.data.resolving) this.applySuggestion(event.currentTarget.dataset.value);
  },

  applySuggestion(value) {
    if (!value || !this.canEdit() || !this.data.suggestionOpen || !this.hasOriginalActor()) return;
    const field = this.data.suggestionMode;
    this.closeSuggestionSheet();
    const form = { ...this.data.form, [field]: value };
    const routeError = form.from && form.from === form.to ? '目的地不能和始发地相同，请重新选择。' : '';
    this.setData({
      form,
      [`errors.${field}`]: '',
      'errors.to': routeError,
      errorSummary: routeError
    }, () => {
      this.refreshSaveAppearance();
      this.queueDraftSave();
    });
  },

  async onSuggestionConfirm() {
    const input = this.data.suggestionQuery.trim();
    if (!input || !this.canEdit() || !this.data.suggestionOpen || this.data.resolving || !this.hasOriginalActor()) return;
    if (this.data.suggestionMode !== 'shipper') {
      this.applySuggestion(input.replace(/市$/, '') || input);
      return;
    }
    this.cancelSuggestionRequest();
    const requestId = this.suggestionRequestId;
    this.setData({ resolving: true, suggestionLoading: false, suggestionError: '' });
    try {
      const result = await billService.resolveShipperName(input);
      if (requestId !== this.suggestionRequestId) return;
      if (!result || !result.value) throw new Error('missing resolved shipper');
      this.applySuggestion(result.value);
      if (result.exists && result.value !== input) {
        wx.showToast({ title: '已选择现有托运人', icon: 'none' });
      }
    } catch (error) {
      if (requestId === this.suggestionRequestId && this.hasOriginalActor()) {
        this.setData({ resolving: false, suggestionError: '托运人校验失败，请重试' });
      }
    }
  }
});
