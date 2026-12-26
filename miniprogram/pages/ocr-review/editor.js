const review = require('../../utils/ocr-review');

function eventId(event) {
  return event && event.currentTarget.dataset.id;
}

function editorState(row, rows) {
  const positions = row.sameRows ? row.sameRows.split('、').map(Number) : [];
  const peers = rows.filter(r => positions.includes(r.position)).map(r => ({
    ...review.values(r), amountText: r.amountText, position: r.position, id: r.id
  }));
  return { ...row, peers, title: row.pending ? '确认上次提交' : row.needsDecision ? '核对疑似重复'
    : row.manual ? '补录一趟' : '对照原单核对',
    score: Number.isFinite(row.confidence) ? Math.round(row.confidence * 100) + '%' : '' };
}

function datePreview(data, range) {
  const valid = [range.start, range.end].every(n => /^[1-9]\d{0,2}$/.test(n)
    && data.reviewBills.some(row => row.position >= Number(n)));
  const targets = data.reviewBills.filter(row => valid && !row.skipped && !row.pending
    && row.position >= Number(range.start) && row.position <= Number(range.end));
  const positions = targets.map(row => row.position);
  return { ...range, positions, preview: positions.join('、'),
    changed: targets.filter(row => row.date && row.date !== range.date).length };
}

module.exports = bills => ({
  editRow(event) {
    this.openEditor(eventId(event));
  },

  openEditor(id) {
    if (this.data.merging || !this.sameOwner()) return;
    const row = this.data.reviewBills.find(item => item.id === id);
    if (!row || row.skipped) return;
    this.beforeEdit = this.data.reviewBills;
    this.setData({ editor: editorState(row, this.data.reviewBills) });
  },

  closeEditor() {
    if (this.data.imageLoading) this.closeImage();
    this.beforeEdit = null;
    this.setData({ editor: null, dateRange: null });
  },

  keepUndo(rows) {
    if (!this.undoStack) this.undoStack = [];
    if (this.undoStack.length >= 8) this.undoStack.shift();
    this.undoStack.push(rows);
    this.setData({ undoAvailable: true });
  },

  undoChange() {
    if (this.data.merging || !this.sameOwner() || !this.undoStack.length) return;
    const before = this.undoStack.pop();
    this.setData({ undoAvailable: this.undoStack.length > 0 });
    this.applyReviewBills(before);
  },

  updateRows(id, change) {
    const rows = this.data.reviewBills.map(row => row.id === id ? { ...row, ...change } : row);
    const updated = review.inspectRows(rows, this.context && this.context.history, this.data.task && this.data.task.incomplete);
    this.applyReviewBills(updated);
    return updated.find(row => row.id === id);
  },

  setDate(event) {
    this.setField(event, 'date');
  },

  setField(event, field = event.currentTarget.dataset.field) {
    if (this.data.merging || !this.sameOwner() || !review.fields.includes(field)) return;
    const id = eventId(event);
    const original = this.data.reviewBills.find(row => row.id === id);
    if (!original || original.pending || original.skipped) return;
    const row = this.updateRows(id, {
      [field]: event.detail.value, checked: false, edited: true, selected: false, distinct: false
    });
    if (this.data.editor) this.setData({ editor: editorState(row, this.data.reviewBills) });
  },

  confirmRow(event) {
    const row = this.data.editor;
    if (!row || this.data.merging || !this.sameOwner()) return;
    const checked = review.withErrors(row);
    if (checked.validationMessage) {
      this.setData({ editor: checked });
      wx.showToast({ title: '请检查标红字段', icon: 'none' });
      return;
    }
    const distinct = row.distinct || (event.currentTarget.dataset.choice === 'distinct' && row.duplicate);
    if (row.needsDecision && !distinct) return;
    this.keepUndo(this.beforeEdit || this.data.reviewBills);
    this.updateRows(row.id, { checked: true, selected: true, distinct, validationChecked: true });
    this.closeEditor();
  },

  skipRow() {
    const row = this.data.editor;
    if (!row || this.data.merging || row.pending || !this.sameOwner()) return;
    this.keepUndo(this.data.reviewBills);
    this.updateRows(row.id, { skipped: true, selected: false, distinct: false });
    this.closeEditor();
  },

  restoreRow(event) {
    if (this.data.merging || !this.sameOwner()) return;
    this.keepUndo(this.data.reviewBills);
    this.updateRows(eventId(event), { skipped: false, selected: false });
  },

  addRow() {
    if (this.data.merging || !this.sameOwner() || !this.context) return;
    try {
      const row = bills.addOcrRow(this.context);
      this.undoStack = [];
      this.setData({ undoAvailable: false });
      const rows = review.inspectRows([...this.data.reviewBills, row], this.context.history, this.context.incomplete);
      this.applyReviewBills(rows);
      this.beforeEdit = rows;
      this.setData({ editor: editorState(rows[rows.length - 1], rows) });
    } catch (error) {
      wx.showToast({ title: error.message, icon: 'none' });
    }
  },

  openDates() {
    if (this.data.merging || !this.sameOwner()) return;
    const rows = this.data.reviewBills.filter(row => !row.skipped && !row.pending);
    if (!rows.length) return;
    const range = { start: rows[0].position, end: rows[rows.length - 1].position, date: '' };
    this.setData({ dateRange: datePreview(this.data, range) });
  },

  changeRange(event) {
    if (!this.data.dateRange || !this.sameOwner()) return;
    const key = event.currentTarget.dataset.field;
    this.setData({ dateRange: datePreview(this.data, { ...this.data.dateRange, [key]: event.detail.value }) });
  },

  applyDates() {
    const range = this.data.dateRange;
    if (!range || !range.date || !range.positions.length || this.data.merging || !this.sameOwner()) return;
    this.keepUndo(this.data.reviewBills);
    const rows = this.data.reviewBills.map(row => range.positions.includes(row.position) && row.date !== range.date
      ? { ...row, date: range.date, edited: true, checked: false, distinct: false, selected: false } : row);
    this.applyReviewBills(review.inspectRows(rows, this.context.history, this.context.incomplete));
    this.closeEditor();
  },

  async original() {
    if (this.data.imageLoading || !this.context || !this.sameOwner() || !this.data.task.retained) return;
    this.imageSeq = (this.imageSeq || 0) + 1;
    const seq = this.imageSeq;
    this.setData({ imageLoading: true });
    try {
      const path = await bills.originalOcrImage(this.context);
      if (this.imageSeq !== seq || !this.active || !this.sameOwner()) {
        bills.releaseOcrImage(path);
        return;
      }
      this.setData({ imagePath: path });
    } catch (error) {
      if (this.imageSeq !== seq || !this.sameOwner()) return;
      const missing = [404, 410].includes(error.statusCode);
      if (missing) this.setData({ task: { ...this.data.task, retained: false } });
      wx.showToast({ title: missing ? '原图已不可用' : '原图暂时无法打开，请稍后重试', icon: 'none' });
    } finally {
      if (this.imageSeq === seq) this.setData({ imageLoading: false });
    }
  },

  closeImage() {
    this.imageSeq = (this.imageSeq || 0) + 1;
    if (this.data.imagePath) bills.releaseOcrImage(this.data.imagePath);
    if (this.data.imagePath || this.data.imageLoading) this.setData({ imagePath: '', imageLoading: false });
  },

  badImage() {
    this.closeImage();
    wx.showToast({ title: '无法显示原图，请重新拍摄', icon: 'none' });
  }
});
