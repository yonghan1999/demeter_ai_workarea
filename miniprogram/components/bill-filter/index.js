const { statuses } = require('../../utils/ledger');

const empty = { code: '', shipper: '', keyword: '', startDate: '', endDate: '', status: 'all' };

Component({
  properties: { filters: Object, safeStyle: String },
  data: { statuses, draft: empty, error: '' },
  lifetimes: {
    attached() { this.setData({ draft: { ...empty, ...this.data.filters } }); }
  },
  methods: {
    change(event) {
      const field = event.detail.field || event.currentTarget.dataset.field;
      this.setData({ ['draft.' + field]: event.detail.value, error: '' });
    },
    changeStatus(event) {
      this.setData({ 'draft.status': event.detail.status });
    },
    reset() { this.setData({ draft: { ...empty }, error: '' }); },
    close() { this.triggerEvent('close'); },
    apply() {
      const { status, code, keyword, shipper, startDate, endDate } = this.data.draft;
      if (startDate && endDate && startDate > endDate) {
        return this.setData({ error: '开始日期不能晚于结束日期' });
      }
      this.triggerEvent('apply', {
        exactShipper: !!this.data.draft.exactShipper && shipper.trim() === this.data.filters.shipper,
        status, code: code.trim(), keyword: keyword.trim(), shipper: shipper.trim(), startDate, endDate
      });
    }
  }
});
