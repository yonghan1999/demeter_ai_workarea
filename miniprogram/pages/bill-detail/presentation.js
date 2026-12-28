const { money } = require('../../utils/format');

const methods = [
  { key: 'wechat', text: '微信' },
  { key: 'bank_transfer', text: '银行转账' },
  { key: 'cash', text: '现金' },
  { key: 'alipay', text: '支付宝' },
  { key: 'other', text: '其他' }
];

function displayBill(bill) {
  const settled = bill.status === 'paid' || bill.outstandingAmount === 0;
  const rate = bill.amount > 0 ? Math.round(10000 * bill.paidAmount / bill.amount) / 100 : 0;
  return {
    id: bill.id, code: bill.code, shipper: bill.shipper, from: bill.from, to: bill.to,
    vehicleCargo: bill.vehicleCargo || '未填写',
    date: String(bill.date || '').replace(/^(\d{4})-0?(\d+)-0?(\d+)$/, '$1 年 $2 月 $3 日'),
    settled,
    status: settled ? '已结清' : bill.statusText,
    paidPercent: Math.min(100, Math.max(0, rate)),
    amount: money(bill.amount),
    paid: money(bill.paidAmount),
    outstanding: money(bill.outstandingAmount),
    remaining: money(bill.outstandingAmount).slice(1),
    outstandingCents: Math.round(bill.outstandingAmount * 100)
  };
}

function paymentPreview(value, outstandingCents) {
  const amount = String(value || '').trim();
  const cents = Math.round(Number(amount) * 100);
  let amountError = '';
  if (!/^(?:0|[1-9]\d{0,7})(?:\.\d{1,2})?$/.test(amount) || cents <= 0) {
    amountError = '请输入大于 0 的金额，最多保留两位小数';
  } else if (cents > outstandingCents) {
    amountError = '收款金额不能超过待收金额';
  }
  return {
    amount,
    amountError,
    full: !amountError && cents === outstandingCents,
    after: amountError ? '' : money((outstandingCents - cents) / 100),
    display: amountError ? '' : money(cents / 100)
  };
}

function paymentSubmission(command, data) {
  if (data.pending) return { command };
  const { preview, method } = data;
  if (preview.amountError) return { error: preview.amountError };
  if (!methods.some(item => item.key === method)) return { error: '请选择收款方式' };
  const note = data.note.trim();
  if (note.length > 240) return { error: '备注不能超过 240 个字' };
  if (note.includes('\0')) return { error: '备注包含无效字符，请重新输入' };
  const amount = Number(preview.amount);
  return { command: { ...command, amount, payload: { amount, method, note: note || null } } };
}

function receipt(payload, time) {
  const date = new Date(time);
  const pad = n => String(n).padStart(2, '0');
  const stamp = !time || Number.isNaN(date.getTime()) ? '' :
    `${date.getFullYear()}.${pad(date.getMonth() + 1)}.${pad(date.getDate())}   ${pad(date.getHours())}:${pad(date.getMinutes())}`;
  const method = methods.find(item => item.key === payload.method);
  return {
    amount: money(payload.amount),
    method: method ? method.text : '其他',
    time: stamp
  };
}

module.exports = { methods, displayBill, paymentPreview, paymentSubmission, receipt };
