const { change } = require('./ocr-corrections');
const { validate } = require('./ocr-review');
const { names } = require('./ocr-vocabulary');

const columns = ['from', 'to', 'shipper', 'vehicleCargo'];
const labels = columns.map(key => key === 'shipper' ? '托运人' : names[key]);
const label = key => labels[columns.indexOf(key)];

function editable(row, onlyIssues) {
  return !row.pending && !row.skipped && !row.checked && !row.manual && (!onlyIssues || row.needsReview);
}

function validStep(step, text) {
  if (!step || !step.action) return false;
  const { range, action } = step;
  if (range != null && (!Array.isArray(range) || range.length !== 2 || !range.every(Number.isInteger)
      || range[0] < 1 || range[0] > range[1] || range[1] > 100)) return false;
  const { op, field, other, old, value } = action;
  if (!columns.includes(field)) return false;
  if (op === 'swap') return field !== other && columns.includes(other);
  const max = ['from', 'to'].includes(field) ? 64 : 120;
  const literal = word => typeof word === 'string' && word && word.length <= max && word.trim() === word
    && !/[\u0000-\u001f\u007f]/.test(word) && text.includes(word);
  return literal(value) && (op === 'set' || (op === 'replace' && old !== value && literal(old)));
}

function description({ range, action }) {
  const { op, field, other, old, value } = action;
  const where = range ? '第 ' + (range[0] === range[1] ? range[0] : range.join('–')) + ' 笔' : '本次范围';
  const what = op === 'swap' ? label(field) + ' ⇄ ' + label(other)
    : label(field) + (op === 'replace' ? '「' + old + '」改为' : '统一改为') + '「' + value + '」';
  return where + ' · ' + what;
}

function previewRow(row, steps, hits) {
  const values = {};
  columns.forEach(key => { values[key] = row[key] || ''; });
  steps.forEach(({ range, action }, index) => {
    if (range && (row.position < range[0] || row.position > range[1])) return;
    const { op, field, other, old, value } = action;
    if (op === 'replace' && values[field] !== old) return;
    if (op === 'swap') [values[field], values[other]] = [values[other], values[field]];
    else values[field] = value;
    hits[index]++;
  });
  const fields = columns.filter(key => values[key] !== (row[key] || ''));
  if (!fields.length) return null;
  const errors = validate({ ...row, ...values });
  const error = fields.map(field => errors[field]).find(Boolean) || '';
  const edited = fields.some(key => (row.touched || []).includes(key));
  return {
    id: row.id, position: row.position, error, edited, selected: !error && !edited,
    changes: fields.map(key => ({ key, name: label(key), before: row[key] || '', after: values[key] }))
  };
}

function selection(preview, id) {
  const all = preview.count === preview.available;
  const items = preview.items.map(item => item.error || (id && item.id !== id)
    ? item : { ...item, selected: id ? !item.selected : !all });
  return { ...preview, items, count: items.filter(item => item.selected).length };
}

function preview(rows, steps, text = '') {
  if (!Array.isArray(steps) || !steps.length || steps.length > 6 || !steps.every(step => validStep(step, text))) {
    return { error: '请说明要对调的两列，或写清哪一列的什么内容要改成什么。' };
  }
  const hits = steps.map(() => 0);
  const items = rows.map(row => previewRow(row, steps, hits)).filter(Boolean);
  const missing = hits.indexOf(0);
  if (missing >= 0) return { error: '没有匹配的明细，请检查笔号或原文。' + description(steps[missing]) };
  if (!items.length) return { error: '没有需要修改的内容，请检查列名或原文。' };
  return {
    descriptions: steps.map(description), items, available: items.filter(item => !item.error).length,
    count: items.filter(item => item.selected).length
  };
}

function apply(rows, proposal) {
  const chosen = new Map(proposal.items.filter(item => item.selected && !item.error).map(item => [item.id, item]));
  return rows.map(row => {
    const item = chosen.get(row.id);
    if (!item) return row;
    const patch = {};
    item.changes.forEach(({ key, after }) => { patch[key] = after; });
    return change(row, patch);
  });
}

module.exports = { columns, labels, editable, preview, selection, apply };
