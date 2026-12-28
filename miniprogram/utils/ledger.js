const { money } = require('./format');

const statuses = [
  { key: 'all', text: '全部' },
  { key: 'unpaid', text: '未收款' },
  { key: 'partially_paid', text: '部分收款' },
  { key: 'paid', text: '已结清' }
];

function summarize(bills) {
  let amount = 0;
  let paid = 0;
  for (const bill of bills) {
    amount += Math.round(Number(bill.amount || 0) * 100);
    paid += Math.round(Number(bill.paidAmount || 0) * 100);
  }
  return {
    total: money(amount / 100).slice(1),
    paid: money(paid / 100).slice(1),
    due: money((amount - paid) / 100).slice(1)
  };
}

function describeScope({ keyword, code, shipper, startDate, endDate, status }) {
  const state = statuses.find(item => item.key === status && status !== 'all');
  const range = startDate || endDate ? (startDate || '不限') + ' 至 ' + (endDate || '不限') : '';
  return [keyword, shipper, code, state && state.text, range].filter(Boolean).join(' · ') || '全部账单';
}

function openLedger(filters, owner, batch = false) {
  if (!owner) return;
  wx.navigateTo({
    url: '/pages/ledger/index',
    success: ({ eventChannel }) => eventChannel.emit('scope', { filters, owner, batch }),
    fail: () => wx.showToast({ title: '暂时无法打开账单列表，请重试', icon: 'none' })
  });
}

function openDetail(id, action) {
  const query = action === 'pay' || action === 'remove' ? '&' + action + '=1' : '';
  wx.navigateTo({
    url: '/pages/bill-detail/index?id=' + encodeURIComponent(id) + query,
    fail: () => wx.showToast({ title: '暂时无法打开账单，请重试', icon: 'none' })
  });
}

module.exports = { statuses, summarize, describeScope, openLedger, openDetail };
