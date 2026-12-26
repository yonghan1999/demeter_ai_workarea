const { draftOf } = require('../utils/ocr-review');

const key = (name, owner, taskId) => 'demeter:ocr:' + name + ':' + owner + (taskId ? ':' + taskId : '');
const mergedKey = owner => key('merged-tasks:v2', owner);
const journalKey = (owner, id) => key('merge-journal:v1', owner, id);
const draftKey = (owner, id) => key('review:v1', owner, id);

function legacy(taskId) {
  const values = wx.getStorageSync('demeter:ocr:merged-tasks:v1');
  return Array.isArray(values) && values.some(item => item === taskId || (item && item.taskId === taskId));
}

function records(owner) {
  const values = wx.getStorageSync(mergedKey(owner));
  return Array.isArray(values) ? values.filter(item => item && item.taskId) : [];
}

function journal(owner, taskId) {
  const entries = wx.getStorageSync(journalKey(owner, taskId));
  return entries && typeof entries === 'object' ? entries : {};
}

function putEntry(owner, taskId, rowId, entry) {
  const entries = journal(owner, taskId);
  if (entry) entries[rowId] = entry;
  else delete entries[rowId];
  wx.setStorageSync(journalKey(owner, taskId), entries);
}

function record(owner, taskId, rowId, billId) {
  const all = records(owner);
  const old = all.find(item => item.taskId === taskId) || {};
  const links = { ...old.links, [rowId]: billId };
  const billIds = [...new Set([...(old.billIds || []), rowId])];
  const next = all.filter(item => item.taskId !== taskId);
  next.push({ taskId, billIds, links });
  wx.setStorageSync(mergedKey(owner), next.slice(-200));
  putEntry(owner, taskId, rowId, null);
}

function drafts(owner, taskId) {
  const draft = wx.getStorageSync(draftKey(owner, taskId));
  return draft && draft.owner === owner && draft.taskId === taskId && draft.rows ? draft.rows : {};
}

function saveRows(task, rows) {
  const pending = {};
  rows.forEach((row) => {
    if (!task.mergedBillIds.includes(row.id)) pending[row.id] = draftOf(row);
  });
  const name = draftKey(task.owner, task.id);
  if (Object.keys(pending).length) {
    wx.setStorageSync(name, { owner: task.owner, taskId: task.id, rows: pending });
  } else {
    wx.removeStorageSync(name);
  }
  task.drafts = pending;
}

module.exports = { key, legacy, records, journal, putEntry, record, drafts, saveRows };
