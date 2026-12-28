const storage = require('./ocr-storage');
const review = require('../utils/ocr-review');

// Only an explicitly confirmed payment on the ledger can collect money. An OCR
// batch creates unpaid bills, even if an older result or draft says "paid".
module.exports = function createMerge(deps) {
  const { activeActorId, requireSameActor, currentActorId, pendingError, prepareCreateBill,
    getOcrTask, sendBillSave, isUncertainResult } = deps;

  function commandFor(task, row, edit) {
    const fields = review.values({ ...row, ...edit });
    const suffix = row.manual ? row.id.slice(task.id.length + 1) : row.position;
    return prepareCreateBill({ ...fields, status: 'unpaid', dueDate: '', tags: [] },
      'ocr-merge-' + task.id + '-' + suffix);
  }

  function plan(task, selected, edits, resume) {
    const journal = storage.journal(task.owner, task.id);
    const commands = [];
    const rows = review.restoreRows(task).map(row => {
      if (journal[row.id]) return row;
      const edit = edits[row.id] || {};
      const values = review.values({ ...row, ...edit });
      const changed = review.fields.some(field => values[field] !== (row[field] == null ? '' : row[field]));
      return {
        ...row, ...values, edited: row.edited || changed || !!edit.edited,
        checked: edit.checked === true || (!changed && row.checked && edit.checked !== false),
        skipped: row.skipped || !!edit.skipped,
        distinct: !!edit.distinct
      };
    });
    for (const row of review.inspectRows(rows, task.history, task.incomplete)) {
      if (!selected.has(row.id)) continue;
      const edit = edits[row.id] || {};
      const proposed = commandFor(task, row, edit);
      const entry = journal[row.id];
      if (entry) {
        const frozen = entry.createCommand;
        if (!frozen || frozen.owner !== task.owner || frozen.idempotencyKey !== proposed.idempotencyKey
          || frozen.type !== 'create' || frozen.payload.status !== 'unpaid') {
          throw pendingError('PENDING_OCR_MERGE', '原建单记录无法核实，请到账本核对');
        }
        if (!resume && (entry.status === 'paid' || JSON.stringify(frozen) !== JSON.stringify(proposed))) {
          throw pendingError('PENDING_OCR_MERGE', '请确认是否按首次提交的内容继续建单，不会登记收款');
        }
      } else {
        const invalid = review.validate(row);
        if (Object.keys(invalid).length || row.skipped) {
          throw pendingError('OCR_INVALID', '请先核对标记的字段');
        }
        if (row.needsDecision) {
          throw pendingError('OCR_DUPLICATE', '请先确认疑似重复的账单');
        }
        if (!row.eligible) throw pendingError('OCR_REVIEW_REQUIRED', '请先核对这笔账单');
      }
      commands.push({ row, entry: entry || { createCommand: proposed, status: 'unpaid' } });
    }
    return commands;
  }

  async function createOne(task, row, entry) {
    const { owner, id } = task;
    requireSameActor(owner);
    if (row.manual && !task.drafts[row.id]) throw pendingError('OCR_DRAFT', '请先保存补录的内容');
    storage.putEntry(owner, id, row.id, entry);
    task.pending[row.id] = entry;
    let created;
    try {
      created = await sendBillSave(entry.createCommand);
    } catch (error) {
      if (error.code === 'AUTH_IDENTITY_CHANGED' || owner !== currentActorId()) throw error;
      if (!isUncertainResult(error)) {
        if (entry.createdId || error.statusCode === 409) {
          throw pendingError('PENDING_OCR_MERGE', '原账单已变更，请到账单列表中核对');
        }
        storage.putEntry(owner, id, row.id, null);
        delete task.pending[row.id];
      }
      throw error;
    }
    requireSameActor(owner);
    if (!created.id || (entry.createdId && created.id !== entry.createdId)) {
      throw pendingError('PENDING_OCR_MERGE', '原账单标识无法确认，请到账本核对');
    }
    storage.record(owner, id, row.id, created.id);
    delete task.pending[row.id];
    task.mergedBillIds.push(row.id);
    task.localLinks[row.id] = created.id;
    task.history.add(created);
    return { ...created, rowId: row.id, position: row.position, checkPayment: entry.status === 'paid' };
  }

  return async function mergeOcrTask(taskId, selectedIds, edits = {}, resumePending = false, context) {
    const owner = context ? context.owner : await activeActorId();
    requireSameActor(owner);
    if (storage.legacy(taskId)) {
      throw pendingError('LEGACY_OCR_MERGE', '此任务在旧版本中已有合并记录，请到账单列表核对后人工处理');
    }
    const task = context || await getOcrTask(taskId, { owner });
    requireSameActor(owner);
    if (task.id !== taskId || task.owner !== owner || task.legacyReviewRequired) {
      throw pendingError('LEGACY_OCR_MERGE', '任务身份不匹配，请重新打开核对');
    }
    const selected = new Set(selectedIds);
    const manualOnly = task.status === 'failed' && task.bills.every(r => r.manual);
    if (task.status !== 'completed' && !manualOnly) return { ok: false };
    if (!selected.size || !task.bills.some(r => selected.has(r.id))) return { ok: false };
    const commands = plan(task, selected, edits, resumePending);
    const receipts = [];
    for (const { row, entry } of commands) receipts.push(await createOne(task, row, entry));
    return { ok: true, count: receipts.length, receipts };
  };
};
