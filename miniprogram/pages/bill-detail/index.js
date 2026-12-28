const bills = require('../../services/bill-service');
const { safeBack, withSystemLayout } = require('../../utils/system');
const { methods, displayBill, paymentPreview, paymentSubmission, receipt } = require('./presentation');

const ACCOUNT_CHANGED = '登录账号已变化，请返回账本重新打开';
const PENDING_NOTICE = '收款结果待确认，请核对上次收款，避免重复登记。';

function paymentFailure(error) {
  if (error.code === 'PAYMENT_REVERSED') return { failure: error.message, canRetry: false };
  if (error.statusCode === 404) return { failure: '账单不存在或已删除', canRetry: false };
  if (error.statusCode === 409 || error.code === 'BUSINESS_RULE_VIOLATION') {
    return { failure: '待收金额可能已变化，请重新加载账单并核对余额。', canRetry: true };
  }
  return { failure: '未能登记收款，请重新加载账单并核对金额。', canRetry: true };
}

function setBar(blue) {
  if (wx.setNavigationBarColor) wx.setNavigationBarColor({
    frontColor: blue ? '#ffffff' : '#000000',
    backgroundColor: blue ? '#244fe5' : '#ffffff'
  });
}

function emptyPayment() {
  return {
    method: 'wechat', note: '', preview: null, pending: false, legacyOcr: false,
    error: '', receipt: null, submitting: false
  };
}

Page(withSystemLayout({
  data: {
    screen: 'detail', loading: true, failure: '', canRetry: false, bill: null, methods,
    deleting: false, confirmDelete: false, ...emptyPayment()
  },

  onLoad(options) {
    this.owner = bills.currentActorId();
    this.id = /^[1-9]\d*$/.test(options.id) ? Number(options.id) : 0;
    this.directPay = options.pay === '1';
    this.requestDelete = options.remove === '1' && !this.directPay;
    if (!Number.isSafeInteger(this.id) || !this.id) {
      this.setData({ loading: false, failure: '无效的账单编号' });
      return;
    }
    return this.load(this.directPay);
  },

  onShow() {
    if (!this.sameAccount()) return;
    if (this.refreshOnReturn) {
      this.refreshOnReturn = false;
      return this.load(false);
    }
  },

  onUnload() {
    this.disposed = true;
    this.command = null;
  },

  sameAccount() {
    if (this.disposed) return false;
    if (!this.owner || this.owner === bills.currentActorId()) return true;
    this.command = null;
    this.setData({ ...emptyPayment(), bill: null, loading: false, canRetry: false, confirmDelete: false,
      deleting: false, failure: ACCOUNT_CHANGED });
    return false;
  },

  async load(payment) {
    if (!this.sameAccount()) return;
    this.command = null;
    this.previousAmount = '';
    this.setData({ ...emptyPayment(), screen: payment ? 'payment' : 'detail',
      bill: null, loading: true, failure: '', canRetry: true, confirmDelete: false });
    setBar(!payment);
    wx.pageScrollTo({ scrollTop: 0, duration: 0 });
    try {
      const prepared = payment ? await bills.preparePayment(this.id) : null;
      if (!this.sameAccount()) return;
      // A pending command contains the original payload but no cached balance.
      const fresh = (prepared && prepared.bill) || await bills.getBill(this.id);
      if (!this.sameAccount()) return;
      this.owner = this.owner || bills.currentActorId();
      if (!this.owner || !fresh || Number(fresh.id) !== this.id) throw new Error('账单无法核对');
      const bill = displayBill(fresh);
      if (payment && prepared && prepared.command && (prepared.pending || !bill.settled)) {
        this.command = prepared.command;
        const payload = this.command.payload;
        const pending = prepared.pending;
        this.setData({
          loading: false, bill, pending, legacyOcr: !!prepared.legacyOcr,
          method: pending ? payload.method : 'wechat',
          note: pending ? payload.note || '' : '',
          preview: paymentPreview(pending ? Number(payload.amount).toFixed(2) : '', bill.outstandingCents)
        });
      } else {
        this.directPay = false;
        if (payment) setBar(true);
        const pending = bills.hasPendingPayment(this.id);
        this.setData({ loading: false, screen: 'detail', bill, pending, confirmDelete: this.requestDelete && !pending });
        this.requestDelete = false;
        if (payment && bill.settled) wx.showToast({ title: '这笔账单已结清', icon: 'none' });
      }
    } catch (error) {
      if (!this.sameAccount()) return;
      const failure = error.code === 'OCR_PAYMENT_REVIEW' ? error.message
        : error.statusCode === 404 ? '账单不存在或已删除' : '账单加载失败，请检查网络后重试';
      this.setData({ loading: false, bill: null, failure,
        canRetry: error.statusCode !== 404 && error.code !== 'OCR_PAYMENT_REVIEW' });
    }
  },

  retry() {
    if (!this.data.loading && this.data.canRetry) {
      return this.load(this.data.screen === 'payment');
    }
    this.finish();
  },

  canManage() {
    return this.sameAccount() && this.data.screen === 'detail' && !!this.data.bill
      && !this.data.pending && !this.data.deleting;
  },

  edit(event) {
    if (!this.canManage()) return;
    const copy = event.currentTarget.dataset.mode === 'copy';
    this.refreshOnReturn = true;
    wx.navigateTo({
      url: '/pages/bill-form/index?' + (copy ? 'mode=create&copyId=' : 'mode=edit&id=') + this.id,
      fail: () => {
        this.refreshOnReturn = false;
        wx.showToast({ title: '暂时无法打开表单，请重试', icon: 'none' });
      }
    });
  },

  askDelete() {
    if (this.canManage()) this.setData({ confirmDelete: true, error: '' });
  },

  cancelDelete() {
    if (!this.data.deleting) this.setData({ confirmDelete: false, error: '' });
  },

  async remove() {
    if (!this.canManage() || !this.data.confirmDelete) return;
    this.setData({ deleting: true, error: '' });
    try {
      const result = await bills.deleteBills([this.id]);
      if (!this.sameAccount()) return;
      if (!result.ok || result.count !== 1) throw new Error('删除未完成');
      this.setData({ bill: null, confirmDelete: false });
      this.finish();
      wx.showToast({ title: '已删除 1 笔账单', icon: 'success' });
    } catch (error) {
      if (this.sameAccount()) this.setData({ deleting: false, error: '删除未确认，请返回账本核对后重试。' });
    }
  },

  openPayment() {
    if (!this.data.bill || this.data.deleting || this.data.screen !== 'detail') return;
    return this.load(true);
  },

  canEditPayment() {
    return this.sameAccount() && !!this.command && !this.data.pending && !this.data.submitting;
  },

  setAmount(event) {
    if (!this.canEditPayment()) return;
    this.setData({ preview: paymentPreview(event.detail.value, this.data.bill.outstandingCents), error: '' });
  },

  toggleFull() {
    if (!this.canEditPayment()) return;
    const { preview, bill } = this.data;
    if (!preview.full) this.previousAmount = preview.amountError ? '' : preview.amount;
    const value = preview.full ? this.previousAmount : (bill.outstandingCents / 100).toFixed(2);
    this.setData({ preview: paymentPreview(value, bill.outstandingCents), error: '' });
  },

  setMethod(event) {
    if (this.canEditPayment()) this.setData({ method: event.currentTarget.dataset.method, error: '' });
  },

  setNote(event) {
    if (this.canEditPayment()) this.setData({ note: event.detail.value, error: '' });
  },

  async confirmPayment() {
    if (!this.sameAccount() || this.data.submitting || !this.command) return;
    const submission = paymentSubmission(this.command, this.data);
    if (submission.error) {
      this.setData({ error: submission.error });
      return;
    }
    this.setData({ submitting: true, error: '' });
    try {
      const fresh = await bills.markPaid(this.id, submission.command);
      if (!this.sameAccount()) return;
      this.command = null;
      this.setData({ ...emptyPayment(), screen: 'receipt', bill: displayBill(fresh),
        receipt: receipt(submission.command.payload, fresh.paymentTime) });
      wx.pageScrollTo({ scrollTop: 0, duration: 0 });
    } catch (error) {
      if (!this.sameAccount()) return;
      if (error.code === 'PENDING_PAYMENT') return this.load(true);
      if (bills.hasPendingPayment(this.id)) {
        this.command = submission.command;
        const notice = error.code === 'UNVERIFIED_PAYMENT' ? error.message
          : error.statusCode === 429 ? '操作频繁，请稍后核对上次收款。' : PENDING_NOTICE;
        this.setData({ submitting: false, pending: true, legacyOcr: false, error: notice });
        return;
      }
      this.command = null;
      this.setData({ ...emptyPayment(), ...paymentFailure(error), bill: null });
    }
  },

  finish() {
    // A collection can move the bill out of the previously selected status.
    if (this.data.screen === 'receipt') return wx.reLaunch({ url: '/pages/home/index' });
    const pages = getCurrentPages();
    const home = pages.findIndex(page => page.route === 'pages/home/index');
    if (home >= 0) wx.navigateBack({ delta: pages.length - 1 - home });
    else wx.reLaunch({ url: '/pages/home/index' });
  },

  back() {
    if (this.data.deleting || this.data.submitting) return;
    if (this.data.confirmDelete) return this.cancelDelete();
    if (!this.data.loading && this.data.screen === 'payment' && !this.directPay && this.sameAccount()) {
      return this.load(false);
    }
    if (this.data.screen === 'receipt') return this.finish();
    safeBack();
  }
}));
