const batch = require('../../utils/ocr-batch');

function swap(rows, left, right) {
  const action = { op: 'swap', field: batch.columns[left], other: batch.columns[right] };
  return batch.preview(rows, [{ action }]);
}

function failure(error) {
  if (error.statusCode === 429) return '操作频繁，请稍后再试。';
  if (error.code === 'OCR_INVALID_RESPONSE') return '没能读懂，请换个说法或分开描述。';
  return 'AI 暂时不可用，请稍后重试。也可以直接整列对调。';
}

module.exports = bills => ({
  openBatch() {
    const { batch: panel, reviewBills, merging, editor, dateRange, receipt, onlyIssues } = this.data;
    if (panel || merging || editor || dateRange || receipt || !this.context || !this.sameOwner()) return;
    const rows = reviewBills.filter(row => batch.editable(row, onlyIssues));
    if (!rows.length) return;
    this.batchSession = { rows, source: reviewBills, task: this.context };
    this.setData({ batch: {
      labels: batch.labels, left: 0, right: 1, ai: false, text: '', busy: '', error: '',
      scope: (onlyIssues ? '仅当前待核对项' : '本页未核对的识别项') + ' · ' + rows.length + ' 笔',
      preview: swap(rows, 0, 1)
    } });
  },

  closeBatch() {
    const session = this.batchSession;
    this.batchSession = null;
    if (session && session.recording) session.recording.cancel();
    if (this.data.batch) this.setData({ batch: null });
  },

  currentBatch(session) {
    if (!session || this.disposed || session !== this.batchSession || !this.sameOwner()) return false;
    if (this.data.merging || this.context !== session.task || this.data.reviewBills !== session.source) {
      this.closeBatch();
      return false;
    }
    return true;
  },

  batchMode(event) {
    const panel = this.data.batch;
    const ai = event.currentTarget.dataset.mode === 'ai';
    if (!panel || panel.busy || panel.ai === ai || !this.currentBatch(this.batchSession)) return;
    const preview = ai ? null : swap(this.batchSession.rows, panel.left, panel.right);
    this.setData({ batch: { ...panel, preview, ai, error: '' } });
  },

  pickColumn(event) {
    const panel = this.data.batch;
    if (!panel || panel.ai || !this.currentBatch(this.batchSession)) return;
    const side = event.currentTarget.dataset.side;
    const index = Number(event.detail.value);
    if (!batch.columns[index] || !['left', 'right'].includes(side)) return;
    const other = side === 'left' ? 'right' : 'left';
    const next = { ...panel, [side]: index };
    if (index === panel[other]) next[other] = panel[side];
    next.preview = swap(this.batchSession.rows, next.left, next.right);
    this.setData({ batch: next });
  },

  batchText(event) {
    const panel = this.data.batch;
    if (!panel || !panel.ai || panel.busy || !this.currentBatch(this.batchSession)) return;
    this.setData({ batch: { ...panel, text: event.detail.value, preview: null, error: '' } });
  },

  editInstruction() {
    const panel = this.data.batch;
    if (panel && panel.ai && !panel.busy && this.currentBatch(this.batchSession)) {
      this.setData({ batch: { ...panel, preview: null } });
    }
  },

  async describeBatch() {
    const session = this.batchSession;
    const panel = this.data.batch;
    if (!panel || !panel.ai || panel.busy || !panel.text.trim() || !this.currentBatch(session)) return;
    this.setData({ batch: { ...panel, busy: 'thinking', preview: null, error: '' } });
    try {
      const result = await bills.suggestOcrChanges(session.task, panel.text.trim());
      if (!this.currentBatch(session)) return;
      const preview = batch.preview(session.rows, result.steps, panel.text);
      this.setData({ batch: { ...panel, preview, error: '' } });
    } catch (error) {
      if (this.currentBatch(session)) this.setData({ batch: { ...panel, preview: null, error: failure(error) } });
    }
  },

  async batchVoice() {
    const session = this.batchSession;
    const panel = this.data.batch;
    if (!panel || !panel.ai || !this.currentBatch(session)) return;
    if (panel.busy === 'recording') {
      this.setData({ batch: { ...panel, busy: 'listening' } });
      session.recording.finish();
      return;
    }
    if (panel.busy) return;
    const update = (changes) => this.setData({ batch: { ...panel, preview: null, error: '', ...changes } });
    update({ busy: 'starting' });
    try {
      session.recording = bills.startOcrVoice(() => {
        if (this.currentBatch(session)) update({ busy: 'recording' });
      });
      const audio = await session.recording.done;
      if (!this.currentBatch(session)) return;
      session.recording = null;
      update({ busy: 'listening' });
      const result = await bills.transcribeOcrVoice(session.task, audio);
      if (!this.currentBatch(session)) return;
      if (typeof result.text !== 'string' || !result.text.trim()) throw new Error('没有听清');
      const text = [panel.text.trim(), result.text.trim()].filter(Boolean).join('，');
      if (text.length > 300) return update({ error: '文字超过 300 字，请缩短后重新说。' });
      update({ text });
    } catch (error) {
      if (!this.currentBatch(session)) return;
      update({ error: session.recording ? '录音未完成，请检查麦克风权限，或直接输入文字。' : failure(error) });
      session.recording = null;
    }
  },

  toggleBatch(event) {
    const panel = this.data.batch;
    if (!panel || !panel.preview || !panel.preview.items || !this.currentBatch(this.batchSession)) return;
    this.setData({ batch: { ...panel, preview: batch.selection(panel.preview, event.currentTarget.dataset.id) } });
  },

  applyBatch() {
    const panel = this.data.batch;
    if (!panel || panel.busy || !panel.preview || !panel.preview.count || !this.currentBatch(this.batchSession)) return;
    const before = this.data.reviewBills;
    this.keepUndo(before);
    this.closeBatch();
    this.inspect(batch.apply(before, panel.preview));
    wx.showToast({ title: '已改 ' + panel.preview.count + ' 笔，请核对', icon: 'none' });
  }
});
