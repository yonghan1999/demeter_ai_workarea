const { money } = require('./format');
const { normalized, vocabulary, suspectedSwap, names } = require('./ocr-vocabulary');

const fields = ['shipper', 'date', 'from', 'to', 'vehicleCargo', 'amount'];
const labels = { shipper: '托运人', date: '日期', from: '始发地', to: '目的地', vehicleCargo: '车型或货物', amount: '金额' };
const alerts = { shipper: '姓名存疑', from: '始发地存疑', to: '目的地存疑', vehicleCargo: '车型存疑' };

function cents(value) {
  const parts = /^(\d+)(?:\.(\d{1,2}))?$/.exec(String(value == null ? '' : value).trim());
  if (!parts) return 0;
  const n = Number(parts[1]) * 100 + Number(((parts[2] || '') + '00').slice(0, 2));
  return Number.isSafeInteger(n) && n > 0 && n <= 9999999999 ? n : 0;
}

function total(rows) {
  return money(rows.reduce((sum, row) => sum + cents(row.amount), 0) / 100);
}

function validDate(value) {
  return /^\d{4}-\d\d-\d\d$/.test(value) && !value.startsWith('0000')
    && Number.isFinite(Date.parse(value)) && new Date(value).toISOString().slice(0, 10) === value;
}

function summaryRow(row) {
  return /^(?:本页|本日|当日)?(?:运费)?(?:合计|小计|总计|汇总)(?:$|[:(￥¥\d共])/.test(normalized(row.shipper));
}

// Compare before partial booking or skipping changes the set of source rows.
// The model's total is always labelled as a separate reading from the paper.
function paperCheck(task, rows) {
  const writable = !task.mergedBillIds.length && !rows.some(r => r.skipped);
  const valid = writable && rows.length && rows.every(r => !summaryRow(r) && cents(r.amount) > 0);
  const sum = rows.reduce((n, row) => n + cents(row.amount), 0);
  const written = cents(task.paperTotal);
  const mismatch = Boolean((valid && written && sum !== written)
    || (writable && task.paperCount && rows.length !== task.paperCount));
  return { mismatch,
    written: (written ? '纸面合计 ' + money(task.paperTotal) : '未读到纸面合计')
      + (task.paperCount ? ' · 纸面 ' + task.paperCount + ' 趟' : ''),
    detail: valid ? '明细 ' + rows.length + ' 笔 · ' + money(sum / 100) : '' };
}

function validate(row) {
  const errors = {};
  if (summaryRow(row)) errors.shipper = '合计行不能作为一趟货入账';
  if (!normalized(row.shipper)) errors.shipper = '托运人不能为空';
  if (!normalized(row.from)) errors.from = '请选择始发地';
  if (!normalized(row.to)) errors.to = '请选择目的地';
  if (!validDate(row.date || '')) errors.date = '请选择有效运输日期';
  if (!cents(row.amount)) errors.amount = Number(row.amount) > 0 ? '金额格式或范围无效' : '请输入有效账单金额';
  if (normalized(row.from) && normalized(row.from) === normalized(row.to)) {
    errors.from = '始发地与目的地不能相同';
    errors.to = '始发地与目的地不能相同';
  }
  for (const [key, max] of [['shipper', 120], ['vehicleCargo', 120], ['from', 64], ['to', 64]]) {
    if (String(row[key] || '').trim().length > max) errors[key] = labels[key] + '超出长度限制';
  }
  return errors;
}

function withErrors(row) {
  const validationErrors = validate(row);
  return { ...row, validationChecked: true, validationErrors,
    validationMessage: [...new Set(Object.values(validationErrors))].join('；') };
}

function values(row) {
  const out = {};
  fields.forEach((field) => { out[field] = row[field] == null ? '' : row[field]; });
  return out;
}

function signature(row) {
  const parts = [normalized(row.shipper), row.date, normalized(row.from), normalized(row.to), cents(row.amount)];
  return parts.every(Boolean) ? JSON.stringify(parts) : '';
}

function indexBills(bills) {
  const words = vocabulary();
  const byCode = new Map();
  const byTrip = new Map();
  const byId = new Map();
  function add(bill) {
    words.add(bill);
    byId.set(bill.id, bill);
    if (bill.code) byCode.set(bill.code, bill);
    const key = signature(bill);
    if (key && !byTrip.has(key)) byTrip.set(key, bill);
  }
  bills.forEach(add);
  return { add, byId, find: row => byCode.get(row.code) || byTrip.get(signature(row)),
    choices: words.choices, isCargo: words.isCargo };
}

function flaggedFields(row, errors, swap) {
  const flags = {};
  const scores = row.fieldConfidences || {};
  const touched = row.touched || [];
  for (const field of fields) {
    const uncertain = !row.manual && !touched.includes(field)
      && (!normalized(row[field]) || !Number.isFinite(scores[field]) || scores[field] < 0.85);
    if (errors[field] || (!row.checked && !row.pending && uncertain)) flags[field] = true;
  }
  if (swap) flags[swap] = flags.vehicleCargo = true;
  return flags;
}

function concerns(row, flags) {
  if (row.pending) return ['首次提交结果待确认'];
  if (row.checked) return [];
  const issues = Object.keys(flags);
  if (issues.length === fields.length) return ['请逐项核对'];
  if (issues.length) return issues.map(key => alerts[key] || '核对' + labels[key]);
  if (row.edited) return [row.linked ? '已同步 · 待核对' : '请确认更改'];
  return row.confidence >= 0.85 ? [] : ['请核对原单'];
}

// Keep the original position as identity. Visual order, duplicate groups and
// provider external IDs are not used to construct a write key.
function inspectRows(rows, history, incomplete = false) {
  const trips = new Map();
  rows.filter(r => !r.skipped).forEach((r) => {
    const key = signature(r);
    if (!key) return;
    if (!trips.has(key)) trips.set(key, []);
    trips.get(key).push(r);
  });
  return rows.map((r) => {
    const row = r.validationChecked ? withErrors(r) : { ...r };
    const same = (trips.get(signature(row)) || []).filter(other => other.id !== row.id);
    const existing = history && history.find(row);
    const match = existing ? {
      id: existing.id, code: existing.code, date: existing.date, shipper: existing.shipper,
      route: existing.from + ' → ' + existing.to, vehicleCargo: existing.vehicleCargo,
      amountText: money(existing.amount), paidText: money(existing.paidAmount),
      dueText: money(existing.outstandingAmount)
    } : null;
    const duplicate = Boolean(existing || same.length);
    const needsDecision = duplicate && !row.distinct && !row.pending;
    const errors = validate(row);
    const swapKey = row.pending || row.checked || row.manual ? '' : suspectedSwap(row, history);
    const flags = flaggedFields(row, errors, swapKey);
    const issues = concerns(row, flags);
    const complete = !Object.keys(errors).length;
    const eligible = !row.skipped && complete && !needsDecision
      && (row.pending || (issues.length === 0 && (!incomplete || row.checked)));
    const selected = eligible && (row.selected !== false);
    const reason = row.pending ? '待确认' : summaryRow(row) ? '疑似合计行' : !cents(row.amount) ? '待补金额'
      : needsDecision ? '疑似重复' : !complete ? '待补全'
        : swapKey ? names[swapKey] + '与车型可能填反'
          : !eligible ? issues[0] || '待核对' : row.distinct ? '另跑一趟'
          : row.checked ? '已核对' : '未收款';
    return {
      ...row, selected, eligible, duplicate, needsDecision, reason, match, flags, swapKey,
      needsReview: Boolean(!row.skipped && (!eligible || (row.pending && !row.checked))),
      issues: issues.join('、'), status: 'unpaid',
      sameRows: same.map(other => other.position).join('、'),
      amountText: cents(row.amount) ? money(row.amount) : '补金额 ›',
      dateText: validDate(row.date || '') ? row.date.slice(5).replace('-', '.') : '待补日期'
    };
  });
}

function restoreRows(task, current) {
  const drafts = task.drafts || {};
  const pending = task.pending || {};
  const rows = (current || task.bills).filter(b => !task.mergedBillIds.includes(b.id)).map((bill) => {
    const draft = current ? draftOf(bill) : drafts[bill.id] || {};
    const frozen = pending[bill.id];
    return {
      ...bill, ...(draft.values || {}), ...(frozen ? values(frozen.createCommand.payload) : {}),
      edited: Boolean(draft.edited), checked: !frozen && Boolean(draft.checked), distinct: Boolean(draft.distinct),
      touched: draft.touched || [], linked: frozen ? null : draft.linked || null,
      skipped: !frozen && Boolean(draft.skipped), pending: Boolean(frozen),
      selected: frozen ? true : draft.selected
    };
  });
  return inspectRows(rows, task.history, task.incomplete);
}

function draftOf(row) {
  return {
    values: values(row), edited: Boolean(row.edited), checked: Boolean(row.checked), distinct: Boolean(row.distinct),
    selected: Boolean(row.selected), skipped: Boolean(row.skipped), manual: Boolean(row.manual),
    touched: row.touched || [], linked: row.linked || null
  };
}

module.exports = { fields, cents, total, paperCheck, validate, values, withErrors, indexBills, inspectRows, restoreRows, draftOf };
