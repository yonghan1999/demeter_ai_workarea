const review = require('./ocr-review');
const { names } = require('./ocr-vocabulary');

const linkFields = ['shipper', 'from', 'to', 'vehicleCargo'];

function change(row, values) {
  const touched = [...new Set([...(row.touched || []), ...Object.keys(values)])];
  return { ...row, ...values, touched, edited: true, checked: false, selected: false, distinct: false, linked: null };
}

function canLink(row) {
  return row && !row.manual && !row.pending && !row.checked && !row.skipped && !row.duplicate;
}

// Only original readings from the same task and same column can match.
// Use literal equality even though duplicate detection normalizes text.
function proposal(task, rows, source, field, previous) {
  if (!task || !linkFields.includes(field) || !canLink(source)) return null;
  const originals = new Map(task.bills.map(row => [row.id, row]));
  const original = originals.get(source.id);
  if (!canLink(original) || (original.swapKey && [original.swapKey, 'vehicleCargo'].includes(field))) return null;
  const read = original[field];
  const value = String(source[field] || '').trim();
  if (typeof read !== 'string' || !read.trim() || !value || value === read.trim() || review.validate(source)[field]) return null;
  const keep = previous && previous.field === field && previous.value === value;
  const selected = new Set(keep ? previous.matches.filter(item => item.selected).map(item => item.id) : []);
  const matches = [];
  for (const target of rows) {
    const raw = originals.get(target.id);
    if (target.id === source.id || !canLink(target) || !canLink(raw) || target.edited
        || target[field] !== read || raw[field] !== read || (target.eligible && !target.selected)
        || (target.swapKey && [target.swapKey, 'vehicleCargo'].includes(field))) continue;
    const error = review.validate({ ...target, [field]: value })[field] || '';
    matches.push({
      id: target.id, position: target.position, amount: target.amountText,
      route: (target.from || '始发地') + ' → ' + (target.to || '目的地'),
      error, selected: !error && selected.has(target.id)
    });
  }
  if (!matches.length) return null;
  return { field, label: names[field], read, value, matches, expanded: matches.length <= 3 || (keep && previous.expanded) || false,
    count: matches.filter(item => item.selected).length, available: matches.filter(item => !item.error).length };
}

function toggle(proposal, id) {
  const all = proposal.count === proposal.available;
  const matches = proposal.matches.map(item => {
    if (item.error || (id && item.id !== id)) return item;
    return { ...item, selected: id ? !item.selected : !all };
  });
  return { ...proposal, matches, count: matches.filter(item => item.selected).length };
}

function apply(rows, proposal) {
  const targets = new Set(proposal.matches.filter(item => item.selected && !item.error).map(item => item.id));
  const batch = rows.reduce((n, row) => row.linked ? Math.max(n, row.linked.batch) : n, 0) + 1;
  return rows.map(row => targets.has(row.id) ? {
    ...change(row, { [proposal.field]: proposal.value }),
    linked: { field: proposal.field, selected: row.selected, batch }
  } : row);
}

// Store only the task-local batch and previous selection in each draft.
// Confirming, skipping, or manually editing a target retires its undo marker.
function lastBatch(task, rows) {
  const targets = rows.filter(row => row.linked && !row.pending && !row.skipped && !row.checked);
  if (!targets.length || !task) return null;
  const batch = Math.max(...targets.map(row => row.linked.batch));
  const active = targets.filter(row => row.linked.batch === batch);
  const first = active[0];
  const field = first.linked.field;
  const original = task.bills.find(row => row.id === first.id);
  if (!original || !linkFields.includes(field)) return null;
  return { batch, field, read: original[field], value: first[field], label: names[field], count: active.length,
    positions: active.map(row => row.position).join('、') };
}

function undo(rows, notice) {
  return rows.map(row => {
    if (row.pending || row.checked || row.skipped || !row.linked || row.linked.batch !== notice.batch
        || row.linked.field !== notice.field || row[notice.field] !== notice.value) return row;
    return { ...row, [notice.field]: notice.read, selected: row.linked.selected, edited: false, touched: [], linked: null };
  });
}

module.exports = { change, proposal, toggle, apply, lastBatch, undo };
