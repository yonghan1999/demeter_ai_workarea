const { money } = require('../../utils/format');
const { total } = require('../../utils/ocr-review');

function summary(items, recent) {
  return {
    recent, total: total(items),
    items: items.map(item => ({
      ...item, amountText: item.unlinked ? '金额待核实' : item.deleted ? '已删除' : money(item.amount),
      balance: item.unlinked ? '请在账本核对原单' : item.deleted ? '原建单记录保留' : item.payment === 'reversed'
        ? '原收款已冲正 · 待收 ' + money(item.outstandingAmount)
        : item.checkPayment ? '请到账本核对收款' : item.status === 'paid' ? '已收款'
          : item.status === 'partially_paid' ? '待收 ' + money(item.outstandingAmount) : '未收款'
    }))
  };
}

function history(task) {
  const entries = [];
  for (const rowId of task.mergedBillIds) {
    const link = task.booked.find(item => item.rowId === rowId) || {};
    const billId = link.billId || task.localLinks[rowId];
    const bill = task.history.byId.get(billId);
    const pending = task.pending[rowId];
    if (!billId) {
      entries.push({ rowId, shipper: '旧版入账记录', unlinked: true });
      continue;
    }
    entries.push({
      ...(bill || { shipper: '已入账', id: billId, deleted: true }),
      rowId, payment: link.payment, checkPayment: !!pending && pending.status === 'paid' && !link.payment
    });
  }
  return summary(entries, false);
}

module.exports = bills => ({
  showEntries() {
    if (this.data.merging || !this.context || !this.sameOwner()) return;
    this.setData({ receipt: history(this.context) });
    if (wx.pageScrollTo) wx.pageScrollTo({ scrollTop: 0, duration: 0 });
  },

  continueReview() {
    this.setData({ receipt: null, onlyIssues: false });
    wx.pageScrollTo({ scrollTop: 0, duration: 0 });
  },

  openBill(event) {
    const id = Number(event.currentTarget.dataset.id);
    if (!id || !this.sameOwner() || this.data.merging) return;
    this.leaveWithDraftCheck(() => {
      if (!this.sameOwner()) return;
      this.returnToReview = { rowId: this.data.editor && this.data.editor.id, receipt: !!this.data.receipt };
      wx.navigateTo({ url: '/pages/bill-detail/index?id=' + id,
        fail: () => {
          this.returnToReview = null;
          wx.showToast({ title: '暂时无法打开账单', icon: 'none' });
        } });
    });
  },

  async mergeCandidates(candidateIds, edits, resumePendingId = '') {
    if (this.data.onlyIssues || this.data.merging || candidateIds.length === 0 || !this.sameOwner()) return;
    this.setData({ merging: true, mergeDisabled: true, mergeNotice: '' });
    const receipts = [];
    const done = [];
    let attempted = '';
    try {
      for (let i = 0; i < candidateIds.length; i += 1) {
        if (this.disposed || !this.sameOwner()) return;
        attempted = candidateIds[i];
        this.setData({ mergeText: '入账中 ' + (i + 1) + ' / ' + candidateIds.length });
        const result = await bills.mergeOcrTask(this.data.id, [attempted], edits,
          attempted === resumePendingId, this.context);
        if (!result.ok || !result.count) throw new Error('请重新核对入账结果');
        if (this.disposed || !this.sameOwner()) return;
        done.push(attempted);
        receipts.push(...(result.receipts || []));
        this.removeMergedBills(done);
      }
      this.setData({ receipt: summary(receipts, true), mergeNotice: '' });
      if (wx.pageScrollTo) wx.pageScrollTo({ scrollTop: 0, duration: 0 });
    } catch (error) {
      if (this.disposed || !this.sameOwner()) return;
      let confirmed = false;
      try {
        const current = await bills.getOcrTask(this.data.id, { owner: this.owner, manual: this.manualReview });
        if (this.disposed || !this.sameOwner()) return;
        if (current.history) {
          this.context = current;
          this.setData({ task: { ...this.data.task, paymentUncertain: !!current.paymentUncertain } });
        }
        confirmed = current.mergedBillIds.includes(attempted);
        this.removeMergedBills(current.mergedBillIds);
      } catch (ignored) {
        // The original command is frozen even when both POST and GET fail.
        if (this.disposed || !this.sameOwner()) return;
        if (this.context) this.removeMergedBills(this.context.mergedBillIds);
      }
      if (this.disposed || !this.sameOwner()) return;
      const position = edits[attempted] && edits[attempted].position;
      const label = position ? '第 ' + position + ' 笔' : '本笔';
      const frozen = this.data.reviewBills.some(row => row.id === attempted && row.pending);
      const notice = confirmed ? '已通过账本核实入账，请查看明细。' : frozen
        ? '结果待确认，请按首次提交内容继续。'
        : error.code === 'OCR_DUPLICATE' ? '疑似重复，请先核对。' : '未入账，请核对后重试。';
      this.setData({ mergeNotice: label + notice });
      if (confirmed) {
        this.showEntriesAfterMerge = true;
      } else if (error.code === 'PENDING_OCR_MERGE' && error.message.includes('首次提交')) {
        wx.showModal({
          title: '继续上次合并？',
          content: '按首次提交的内容确认这笔账单。当前更改不会覆盖原请求，也不会登记收款。',
          confirmText: '继续确认',
          success: res => {
            if (res.confirm && !this.disposed) this.resumePendingMerge(candidateIds.slice(done.length), edits);
          }
        });
      } else if (error.code === 'PENDING_OCR_MERGE' || error.code === 'LEGACY_OCR_MERGE') {
        wx.showModal({ title: '请核对账单', content: error.message, showCancel: false });
      } else if (receipts.length) {
        this.setData({ receipt: summary(receipts, true) });
        wx.pageScrollTo({ scrollTop: 0, duration: 0 });
      } else {
        wx.showToast({ title: frozen ? '结果待确认，请按原内容继续' : '合并失败，请重试', icon: 'none' });
      }
    } finally {
      if (!this.disposed) {
        this.setData({ merging: false, mergeDisabled: this.data.selectedIds.length === 0 });
        if (this.showEntriesAfterMerge) {
          this.showEntriesAfterMerge = false;
          this.showEntries();
        }
      }
    }
  },

  async resumePendingMerge(candidateIds, edits) {
    const remaining = candidateIds.filter(id => this.data.reviewBills.some(row => row.id === id));
    if (remaining.length) await this.mergeCandidates(remaining, edits, remaining[0]);
  }
});
