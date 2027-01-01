const review = require('../../utils/ocr-review');
const correction = require('../../utils/ocr-corrections');
const { names } = require('../../utils/ocr-vocabulary');

function eventId(event) {
  return event && event.currentTarget.dataset.id;
}

function stale(event, row) {
  return eventId(event) && eventId(event) !== row.id;
}

function nextIssue(rows, after) {
  const pending = rows.filter(row => row.needsReview && (!after || row.id !== after.id));
  return (after && pending.find(row => row.position > after.position)) || pending[0];
}

function editorState(row, rows, history, focus, link = null, exchanged = '') {
  const positions = row.sameRows ? row.sameRows.split('、').map(Number) : [];
  const peers = rows.filter(r => positions.includes(r.position)).map(r => ({
    ...review.values(r), amountText: r.amountText, position: r.position, id: r.id
  }));
  const active = focus || row.swapKey || Object.keys(row.flags || {})[0] || (row.linked && row.linked.field) || 'shipper';
  const choices = !row.pending && history && history.choices ? history.choices(active, row, rows) : [];
  const swap = exchanged || row.swapKey || (['from', 'to'].includes(active) ? active : '');
  const canSwap = !row.pending && swap && row[swap] && row.vehicleCargo && row[swap] !== row.vehicleCargo;
  const title = row.pending ? '确认上次提交' : row.needsDecision ? '核对疑似重复'
    : row.manual ? '补录一趟' : '核对第 ' + row.position + ' 笔';
  return { ...row, peers, title, active, choices, link, exchanged, swap: canSwap ? swap : '', swapName: names[swap] || '',
    hasNext: Boolean(nextIssue(rows, row)),
    choiceTitle: active === 'shipper' ? '常用姓名' : active === 'vehicleCargo' ? '常用车型' : '常用地点' };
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
    return this.openEditor(eventId(event));
  },

  openEditor(id) {
    if (this.data.merging || this.data.batch || !this.sameOwner()) return;
    const row = this.data.reviewBills.find(item => item.id === id);
    if (!row || row.skipped) return;
    this.beforeEdit = this.data.reviewBills;
    this.renderEditor(row);
    return this.previewRow(row);
  },

  openNext() {
    if (this.data.editor || this.data.dateRange || this.data.receipt) return;
    const row = nextIssue(this.data.reviewBills);
    if (row) return this.openEditor(row.id);
  },

  renderEditor(row, focus, link, exchanged) {
    this.setData({ editor: editorState(row, this.data.reviewBills, this.context && this.context.history,
      focus, link, exchanged) });
  },

  closeEditor() {
    const { editor, reviewBills } = this.data;
    if (editor && this.beforeEdit) {
      const before = this.beforeEdit.find(row => row.id === editor.id);
      const current = reviewBills.find(row => row.id === editor.id);
      // “稍后核对” keeps live edits. They must not be lost with an earlier undo.
      if (before && current && !current.checked && !current.skipped
          && review.fields.some(field => before[field] !== current[field])) this.keepUndo(this.beforeEdit);
    }
    this.releasePhoto();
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
    if (this.data.editor || this.data.batch || this.data.merging || !this.sameOwner() || !this.undoStack.length) return;
    const before = this.undoStack.pop();
    this.setData({ undoAvailable: this.undoStack.length > 0 });
    this.applyReviewBills(before);
  },

  inspect(rows) {
    const updated = review.inspectRows(rows, this.context && this.context.history, this.data.task && this.data.task.incomplete);
    this.applyReviewBills(updated);
    return updated;
  },

  updateRows(id, change) {
    const rows = this.data.reviewBills.map(row => row.id === id ? { ...row, ...change } : row);
    return this.inspect(rows).find(row => row.id === id);
  },

  focusField(event) {
    const editor = this.data.editor;
    const field = event.currentTarget.dataset.field;
    if (!editor || editor.pending || editor.id !== eventId(event) || !this.sameOwner()) return;
    const row = this.data.reviewBills.find(item => item.id === editor.id);
    this.renderEditor(row, field, editor.link, editor.exchanged);
  },

  chooseWord(event) {
    const editor = this.data.editor;
    const { field, value } = event.currentTarget.dataset;
    if (!editor || editor.active !== field || editor[field] === value || !editor.choices.includes(value)) return;
    this.setField({ currentTarget: event.currentTarget, detail: { value } }, field);
  },

  swapFields(event) {
    const editor = this.data.editor;
    if (!editor || stale(event, editor) || !editor.swap || editor.pending || this.data.merging || !this.sameOwner()) return;
    const row = this.data.reviewBills.find(item => item.id === editor.id);
    const field = editor.swap;
    const updated = this.updateRows(row.id, correction.change(row, { [field]: row.vehicleCargo, vehicleCargo: row[field] }));
    const link = editor.link && ![field, 'vehicleCargo'].includes(editor.link.field) ? editor.link : null;
    this.renderEditor(updated, field, link, editor.exchanged ? '' : field);
  },

  toggleMatch(event) {
    const editor = this.data.editor;
    if (!editor || !editor.link || this.data.merging || !this.sameOwner()) return;
    this.setData({ editor: { ...editor, link: correction.toggle(editor.link, eventId(event)) } });
  },

  toggleMatches() {
    const editor = this.data.editor;
    if (!editor || !editor.link || !this.sameOwner()) return;
    this.setData({ editor: { ...editor, link: { ...editor.link, expanded: !editor.link.expanded } } });
  },

  undoSync() {
    const { editor, syncNotice, reviewBills } = this.data;
    if (!syncNotice || this.data.merging || !this.sameOwner()) return;
    this.undoStack = [];
    this.setData({ undoAvailable: false });
    const rows = this.inspect(correction.undo(reviewBills, syncNotice));
    if (!editor) return;
    this.beforeEdit = rows;
    const row = rows.find(item => item.id === editor.id);
    this.renderEditor(row, editor.active, null, editor.exchanged);
  },

  setDate(event) {
    this.setField(event, 'date');
  },

  setField(event, field = event.currentTarget.dataset.field) {
    if (this.data.merging || !this.sameOwner() || !review.fields.includes(field)) return;
    const id = eventId(event);
    const original = this.data.reviewBills.find(row => row.id === id);
    const editor = this.data.editor;
    if (!original || original.pending || original.skipped || (editor && editor.id !== id)) return;
    const row = this.updateRows(id, correction.change(original, { [field]: event.detail.value }));
    if (!editor) return;
    const exchanged = [editor.exchanged, 'vehicleCargo'].includes(field) ? '' : editor.exchanged;
    const previous = editor.link;
    const key = previous && (previous.count || !names[field]) ? previous.field : field;
    const link = correction.proposal(this.context, this.data.reviewBills, row, key, previous);
    this.renderEditor(row, field, link, exchanged);
  },

  confirmAndNext(event) {
    // A second tap can arrive after the next row has already been rendered.
    if (Number.isFinite(event.timeStamp) && event.timeStamp - this.lastAdvance < 400) return;
    return this.confirmRow(event, true);
  },

  confirmRow(event, advance = false) {
    const row = this.data.editor;
    if (!row || stale(event, row) || this.data.merging || !this.sameOwner()) return;
    const checked = review.withErrors(row);
    if (checked.validationMessage) {
      const reviewBills = this.data.reviewBills.map(item => item.id === row.id ? review.withErrors(item) : item);
      this.setData({ editor: checked, reviewBills });
      wx.showToast({ title: '请检查标红字段', icon: 'none' });
      return;
    }
    const distinct = row.distinct || (event.currentTarget.dataset.choice === 'distinct' && row.duplicate);
    if (row.needsDecision && !distinct) return;
    let rows = this.data.reviewBills;
    if (row.link && row.link.count) {
      const link = correction.proposal(this.context, rows, row, row.link.field, row.link);
      if (!link || link.count !== row.link.count) {
        this.setData({ editor: { ...row, link } });
        wx.showToast({ title: '请重新选择同步记录', icon: 'none' });
        return;
      }
      rows = correction.apply(rows, link);
      this.undoStack = [];
      this.setData({ undoAvailable: false });
    } else {
      this.keepUndo(this.beforeEdit || rows);
    }
    const updated = this.inspect(rows.map(item => item.id === row.id
      ? { ...item, checked: true, selected: true, distinct, validationChecked: true, linked: null } : item));
    const next = advance && nextIssue(updated, row);
    if (next) {
      this.lastAdvance = event.timeStamp;
      return this.openEditor(next.id);
    }
    this.closeEditor();
  },

  skipRow(event) {
    const row = this.data.editor;
    if (!row || stale(event, row) || this.data.merging || row.pending || !this.sameOwner()) return;
    this.keepUndo(this.data.reviewBills);
    this.updateRows(row.id, { skipped: true, selected: false, distinct: false, linked: null });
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
      this.renderEditor(rows[rows.length - 1]);
    } catch (error) {
      wx.showToast({ title: error.message, icon: 'none' });
    }
  },

  openDates() {
    if (this.data.onlyIssues || this.data.batch || this.data.merging || !this.sameOwner()) return;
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
      ? correction.change(row, { date: range.date }) : row);
    this.applyReviewBills(review.inspectRows(rows, this.context.history, this.context.incomplete));
    this.closeEditor();
  }
});
