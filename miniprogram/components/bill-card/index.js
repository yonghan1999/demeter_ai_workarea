const { money, shortDate } = require('../../utils/format');

Component({
  properties: {
    bill: { type: Object, value: {} },
    selectable: Boolean,
    selected: Boolean,
    showPayment: Boolean,
    swipe: Boolean
  },
  observers: {
    bill(value) {
      if (!value) return;
      this.setData({
        amount: money(value.amount),
        outstandingAmount: money(value.outstandingAmount),
        dateShort: shortDate(value.date).replace('-', '.'),
        vehicle: String(value.vehicleCargo || '').split('/')[0].trim(),
        shifted: false
      });
    }
  },
  methods: {
    start(event) {
      if (!this.data.swipe) return;
      const { clientX, clientY } = event.touches[0];
      this.touch = { clientX, clientY };
    },
    finish(event) {
      if (!this.touch) return;
      const { clientX, clientY } = event.changedTouches[0];
      const dx = clientX - this.touch.clientX;
      const dy = clientY - this.touch.clientY;
      this.touch = null;
      if (Math.abs(dx) > 36 && Math.abs(dx) > Math.abs(dy)) this.setData({ shifted: dx < 0 });
    },
    onTap() {
      if (this.data.shifted) return this.setData({ shifted: false });
      this.triggerEvent('tapbill', { id: this.data.bill.id });
    },
    onPaymentTap() {
      const { bill, showPayment, selectable } = this.data;
      if (!showPayment || selectable || bill.status === 'paid' || Number(bill.outstandingAmount) <= 0) return;
      this.triggerEvent('paybill', { id: bill.id });
    },
    remove() {
      this.setData({ shifted: false });
      this.triggerEvent('removebill', { id: this.data.bill.id });
    }
  }
});
