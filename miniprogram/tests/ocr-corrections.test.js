const test = require('node:test');
const assert = require('node:assert/strict');
const { setup, trip, event } = require('./ocr-fixture');

const id = n => 'paper-' + (n - 1);
const filter = filter => ({ currentTarget: { dataset: { filter } } });
const select = (n, field, value) => ({ currentTarget: { dataset: { id: id(n), field, value } } });
const get = (view, n) => view.data.reviewBills.find(r => r.id === id(n));

function uncertain(field, overrides) {
  const row = trip(overrides);
  row.fieldConfidences[field] = 0.43;
  return row;
}

function names() {
  return [1, 2, 3].map(n => uncertain('shipper', { shipper: '陈玮', amount: 100 * n }));
}

function example() {
  const rows = [
    uncertain('shipper', { shipper: '陈玮', from: '嘉兴', to: '南京', vehicleCargo: '75挖机', amount: 860 }),
    trip({ shipper: '王师傅', from: '120挖机', to: '余杭', vehicleCargo: '临平', amount: 1250 }),
    uncertain('shipper', { shipper: '陈玮', from: '绍兴', to: '宁波', amount: 760 }),
    trip({ shipper: '陈炜', from: '义乌', to: '杭州', vehicleCargo: '高栏车', amount: 980 }),
    uncertain('shipper', { shipper: '陈玮', from: '湖州', to: '苏州', vehicleCargo: '75挖机', amount: 1150 }),
    trip({ shipper: '东海水产', from: '宁波', to: '上海', vehicleCargo: '冷藏车', amount: 1420 })
  ];
  rows.forEach((r, i) => { r.rowBox = [20, 100 + 110 * i, 970, 170 + 110 * i]; });
  const history = ['陈炜', '陈伟', '王师傅', '陈伟'].map((shipper, index) => trip({
    shipper, id: index + 1, amount: index + 1, from: '临平', to: '余杭', vehicleCargo: '120挖机'
  }));
  return setup(rows, { history });
}

test('six-trip prototype: focus, compare, explicitly link, swap, advance and return to all before booking', async () => {
  const env = example();
  let downloads = 0;
  env.api.downloadOriginal = async () => 'tmp:sheet-' + ++downloads;
  wx.getImageInfo = options => options.success({ width: 1000, height: 1200 });
  const view = await env.open();
  assert.equal(view.data.issueCount, 4);
  assert.deepEqual(get(view, 1).flags, { shipper: true });
  assert.deepEqual(get(view, 2).flags, { from: true, vehicleCargo: true });
  assert.deepEqual(view.data.selectedIds, [id(4), id(6)]);
  assert.equal(view.data.total, '¥2,400.00');
  view.setFilter(filter('issues'));
  view.toggleAll();
  view.toggle(event(id(4)));
  view.openDates();
  assert.equal(view.data.dateRange, null);
  assert.equal(view.data.editor, null);
  await view.merge();
  assert.equal(env.requests.some(r => r.method === 'POST'), false);
  await view.openNext();
  assert.equal(view.data.editor.active, 'shipper');
  assert.equal(view.data.editor.choices[0], '陈伟');
  assert.equal(view.data.editor.score, undefined);
  view.chooseWord(select(1, 'shipper', '陈伟'));
  const link = view.data.editor.link;
  assert.deepEqual(link.matches.map(m => [m.position, m.selected]), [[3, false], [5, false]]);
  assert.equal(link.count, 0);
  assert.ok(view.data.rowPreview.crops[id(3)]);
  view.toggleMatch(event(id(5)));
  assert.equal(view.data.editor.link.count, 1);
  view.toggleMatch(event());
  assert.equal(view.data.editor.link.count, 2);
  assert.equal(get(view, 3).shipper, '陈玮');
  await view.confirmAndNext(event());
  assert.equal(view.data.editor.id, id(2));
  assert.equal(view.data.editor.swap, 'from');
  assert.equal(view.data.syncNotice.positions, '3、5');
  assert.equal(get(view, 4).shipper, '陈炜');
  assert.deepEqual(view.data.selectedIds, [id(1), id(4), id(6)]);
  assert.equal(view.data.issueCount, 3);
  assert.equal(view.data.rowPreview.id, id(2));
  assert.equal(view.data.editor.choices[0], '临平');
  view.swapFields();
  assert.deepEqual([view.data.editor.from, view.data.editor.vehicleCargo], ['临平', '120挖机']);
  assert.equal(view.data.editor.link, null);
  view.swapFields();
  assert.equal(view.data.editor.from, '120挖机');
  view.swapFields();
  await view.confirmAndNext(event());
  for (const n of [3, 5]) {
    assert.equal(view.data.editor.id, id(n));
    assert.equal(view.data.editor.shipper, '陈伟');
    assert.equal(view.data.editor.selected, false);
    await view.confirmAndNext(event());
  }
  assert.equal(view.data.editor, null);
  assert.equal(view.data.issueCount, 0);
  assert.equal(view.data.syncNotice, null);
  assert.equal(view.data.onlyIssues, true);
  assert.equal(downloads, 1);
  assert.deepEqual(env.unlinked, ['tmp:sheet-1']);
  assert.equal(view.data.total, '¥6,420.00');
  await view.merge();
  assert.equal(env.requests.length, 2);
  view.setFilter(filter('all'));
  await view.merge();
  assert.equal(view.data.receipt.total, '¥6,420.00');
  assert.equal(view.data.receipt.items.length, 6);
  const saves = env.requests.filter(r => r.method === 'POST');
  assert.equal(saves.length, 6);
  assert.deepEqual(saves.map(r => r.data.shipper), ['陈伟', '王师傅', '陈伟', '陈炜', '陈伟', '东海水产']);
  assert.equal(saves[1].data.from, '临平');
  assert.equal(saves[1].data.vehicleCargo, '120挖机');
  assert.ok(saves.every(r => r.url === '/bills' && r.data.status === 'unpaid'));
  assert.doesNotMatch(JSON.stringify(saves), /rowBox|linked|flags|touched|choices|tmp:sheet/);
});

test('changing the proposed replacement resets approval, closing or confirming without consent leaves others alone', async () => {
  const env = setup(names());
  const view = await env.open();
  await view.openNext();
  view.setField(event(id(1), 'shipper', '陈伟'));
  view.toggleMatch(event(id(2)));
  view.setField(event(id(1), 'shipper', '陈威'));
  assert.equal(view.data.editor.link.count, 0);
  view.toggleMatch(event());
  view.closeEditor();
  assert.deepEqual(view.data.reviewBills.map(r => r.shipper), ['陈威', '陈玮', '陈玮']);
  const next = await env.open();
  await next.openNext();
  next.setField(event(id(1), 'shipper', '陈伟'));
  next.confirmRow(event());
  assert.deepEqual(next.data.reviewBills.map(r => r.shipper), ['陈伟', '陈玮', '陈玮']);
  assert.equal(next.data.syncNotice, null);
});

test('linking one row preserves other low readings, blocks select-all and service writes until checked', async () => {
  const rows = names();
  rows[1].fieldConfidences.amount = 0.1;
  const env = setup(rows);
  const view = await env.open();
  view.openNext();
  view.setField(event(id(1), 'shipper', '陈伟'));
  view.toggleMatch(event(id(2)));
  view.setField(event(id(1), 'amount', '560'));
  assert.equal(view.data.editor.link.count, 1);
  view.confirmRow(event());
  const linked = get(view, 2);
  assert.deepEqual([linked.shipper, linked.amount, linked.selected, linked.checked], ['陈伟', 200, false, false]);
  assert.deepEqual(linked.flags, { amount: true });
  assert.equal(linked.reason, '核对金额');
  assert.equal(get(view, 3).shipper, '陈玮');
  view.toggleAll();
  view.toggleAll();
  assert.deepEqual(view.data.selectedIds, [id(1)]);
  await assert.rejects(env.service.mergeOcrTask('paper', [id(2)], {
    [id(2)]: { eligible: true, selected: true }
  }), { code: 'OCR_REVIEW_REQUIRED' });
  assert.equal(env.requests.some(r => r.method === 'POST'), false);
  await view.merge();
  assert.equal(view.data.receipt.items.length, 1);
  const reopened = await env.open();
  assert.equal(reopened.data.syncNotice.positions, '2');
  assert.deepEqual(get(reopened, 2).flags, { amount: true });
  reopened.openNext();
  reopened.undoSync();
  assert.equal(reopened.data.editor.shipper, '陈玮');
  assert.equal(reopened.data.syncNotice, null);
  assert.deepEqual(get(reopened, 2).flags, { shipper: true, amount: true });
  assert.equal(env.history.at(-1).shipper, '陈伟');
  assert.equal(env.history.at(-1).amount, 560);
  assert.equal((await env.open()).data.syncNotice, null);
});

test('same-page matching excludes similar text, other fields, duplicates, frozen and user-managed rows', async () => {
  const rows = Array.from({ length: 11 }, (_, i) => uncertain('shipper', { shipper: '陈玮', amount: 200 + i }));
  rows[2].shipper = '陈炜';
  rows[3].shipper = '陈 玮';
  rows[4].shipper = '他人';
  rows[4].vehicleCargo = '陈玮';
  rows[8].amount = rows[7].amount;
  const env = setup(rows, { raw: { review: { candidateCount: rows.length, booked: [{ index: 9, billId: 88 }] } } });
  const owner = env.service.currentActorId();
  env.storage.set('demeter:ocr:merge-journal:v1:' + owner + ':paper', {
    [id(11)]: { createCommand: { owner, payload: { ...rows[10], status: 'unpaid' } } }
  });
  const view = await env.open();
  view.openEditor(id(6));
  view.skipRow();
  view.openEditor(id(7));
  view.confirmRow(event());
  view.addRow();
  view.setField(event(view.data.editor.id, 'shipper', '陈玮'));
  view.closeEditor();
  view.openEditor(id(1));
  view.setField(event(id(1), 'shipper', '陈伟'));
  assert.deepEqual(view.data.editor.link.matches.map(r => r.position), [2]);
  view.toggleMatch(event());
  view.confirmRow(event());
  assert.deepEqual(view.data.reviewBills.filter(r => r.shipper === '陈伟').map(r => r.position), [1, 2]);
  assert.equal(get(view, 11).pending, true);
  assert.equal(get(view, 10), undefined);
  assert.equal(get(view, 6).skipped, true);
  assert.equal(get(view, 7).checked, true);
  assert.equal(get(view, 8).needsDecision, true);
});

test('a manual change, even if reverted to the same text, never becomes a target', async () => {
  const env = setup(names());
  const view = await env.open();
  await view.openEditor(id(2));
  view.setField(event(id(2), 'shipper', '陈威'));
  view.setField(event(id(2), 'shipper', '陈玮'));
  view.closeEditor();
  const again = await env.open();
  again.openEditor(id(1));
  again.setField(event(id(1), 'shipper', '陈伟'));
  assert.deepEqual(again.data.editor.link.matches.map(r => r.position), [3]);
});

test('undo skips manually reviewed or re-edited targets and never reverts the source', async () => {
  const env = setup([...names(), uncertain('shipper', { shipper: '陈玮', amount: 400 })]);
  const view = await env.open();
  view.openNext();
  view.setField(event(id(1), 'shipper', '陈伟'));
  view.toggleMatch(event());
  await view.confirmAndNext(event());
  await view.confirmAndNext(event());
  assert.equal(view.data.editor.id, id(3));
  view.setField(event(id(3), 'shipper', '陈卫'));
  assert.equal(view.data.syncNotice.positions, '4');
  view.undoSync();
  assert.equal(view.data.editor.shipper, '陈卫');
  view.closeEditor();
  view.undoChange();
  assert.deepEqual(view.data.reviewBills.map(r => r.shipper), ['陈伟', '陈伟', '陈卫', '陈玮']);
  assert.deepEqual(view.data.selectedIds, [id(1), id(2)]);
  assert.equal(view.data.syncNotice, null);
});

test('origin and destination stay separate; a correction creating an impossible route is disabled', async () => {
  for (const field of ['from', 'to']) {
    const other = field === 'from' ? 'to' : 'from';
    const rows = [1, 2, 3, 4].map(i => uncertain(field, { [field]: '临半', amount: i }));
    rows[2][other] = '临平';
    rows[3][field] = '萧山';
    rows[3][other] = '临半';
    const env = setup(rows, { history: [trip({ id: 1, [other]: '临平' })] });
    const view = await env.open();
    view.openNext();
    view.chooseWord(select(1, field, '临平'));
    const link = view.data.editor.link;
    assert.deepEqual(link.matches.map(r => r.position), [2, 3]);
    assert.match(link.matches[1].error, /不能相同/);
    view.toggleMatch(event(id(3)));
    assert.equal(view.data.editor.link.count, 0);
    view.toggleMatch(event());
    assert.equal(view.data.editor.link.count, 1);
    view.confirmRow(event());
    assert.deepEqual(view.data.reviewBills.map(r => r[field]), ['临平', '临平', '临半', '萧山']);
    assert.equal(get(view, 4)[other], '临半');
    assert.equal(get(view, 2).needsReview, true);
  }
});

test('cargo can be linked; dates, fees, blanks, and exchanging columns never propagate', async () => {
  const rows = [1, 2, 3].map(i => uncertain('vehicleCargo', { shipper: '张' + i, vehicleCargo: '15挖机' }));
  const env = setup(rows, { history: [trip({ id: 38, vehicleCargo: '75挖机' })] });
  const view = await env.open();
  view.openNext();
  view.setDate(event(id(1), 'date', '2026-03-01'));
  assert.equal(view.data.editor.link, null);
  view.setField(event(id(1), 'amount', '90'));
  assert.equal(view.data.editor.link, null);
  view.setField(event(id(1), 'vehicleCargo', ''));
  assert.equal(view.data.editor.link, null);
  view.focusField(event(id(1), 'vehicleCargo'));
  assert.deepEqual(view.data.editor.choices, ['75挖机']);
  view.chooseWord(select(1, 'vehicleCargo', '75挖机'));
  view.toggleMatch(event(id(3)));
  view.confirmRow(event());
  assert.equal(get(view, 3).amount, 100);
  assert.equal(get(view, 3).date, rows[2].date);
  assert.equal(get(view, 3).vehicleCargo, '75挖机');
  assert.equal(get(view, 2).vehicleCargo, '15挖机');
  view.openEditor(id(3));
  view.setField(event(id(3), 'vehicleCargo', '90挖机'));
  assert.equal(view.data.syncNotice, null);
  view.closeEditor();
  view.openEditor(id(2));
  view.focusField(event(id(2), 'to'));
  view.swapFields();
  assert.equal(view.data.editor.link, null);
  assert.equal(view.data.editor.to, '15挖机');
  view.swapFields();
  assert.equal(view.data.editor.to, rows[1].to);
});

test('a new duplicate after sync still requires a separate trip decision, including after reopening', async () => {
  const rows = names();
  const env = setup(rows, { history: [{ ...rows[1], id: 33, shipper: '陈伟' }] });
  const view = await env.open();
  view.openNext();
  view.setField(event(id(1), 'shipper', '陈伟'));
  view.toggleMatch(event(id(2)));
  view.confirmRow(event());
  assert.equal(get(view, 2).needsDecision, true);
  assert.equal(get(view, 2).selected, false);
  const again = await env.open();
  again.openNext();
  assert.equal(again.data.editor.match.id, 33);
  again.confirmRow(event());
  assert.equal(again.data.editor.id, id(2));
  again.undoSync();
  assert.equal(again.data.editor.needsDecision, false);
  assert.equal(again.data.editor.shipper, '陈玮');
});

test('history suggests a nonstandard vehicle in the destination; a swap must still pass route validation', async () => {
  const env = setup([trip({ from: '临平', to: 'PC200', vehicleCargo: '临平' })],
    { history: [trip({ id: 51, vehicleCargo: 'PC200' })] });
  const view = await env.open();
  assert.equal(view.data.issueCount, 1);
  view.openNext();
  assert.equal(view.data.editor.swapKey, 'to');
  view.swapFields();
  assert.equal(view.data.editor.vehicleCargo, 'PC200');
  view.confirmAndNext(event());
  assert.match(view.data.editor.validationErrors.from, /不能相同/);
  assert.equal(get(view, 1).selected, false);
  view.swapFields();
  assert.equal(view.data.editor.to, 'PC200');
  assert.equal(view.data.editor.validationMessage, '');
});

test('suggestions and undo are scoped to the current account, including a switch during editing', async () => {
  const env = example();
  const view = await env.open();
  view.openNext();
  view.chooseWord(select(1, 'shipper', '陈伟'));
  view.toggleMatch(event());
  await view.confirmAndNext(event());
  assert.ok(view.data.syncNotice);
  env.storage.set('demeter:auth:user', { tenantId: 'south', id: 7 });
  view.swapFields();
  assert.equal(view.context, null);
  assert.equal(view.data.editor, null);
  assert.equal(view.data.syncNotice, null);
  assert.doesNotMatch(JSON.stringify(view.data), /陈伟|王师傅|临平/);
  env.history.length = 0;
  const fresh = await env.open();
  fresh.openNext();
  assert.deepEqual(fresh.data.editor.choices, []);
  assert.equal(fresh.data.editor.shipper, '陈玮');
  assert.equal(fresh.data.syncNotice, null);
});

test('the review queue wraps around and ignores skipped, booked, or already confirmed trips', async () => {
  const env = setup(names());
  const view = await env.open();
  view.openEditor(id(2));
  view.skipRow();
  view.setFilter(filter('issues'));
  assert.equal(view.data.issueCount, 2);
  view.openEditor(id(3));
  await view.confirmAndNext(event());
  assert.equal(view.data.editor.id, id(1));
  await view.confirmAndNext(event());
  assert.equal(view.data.editor, null);
  assert.equal(view.data.issueCount, 0);
  view.setFilter(filter('all'));
  view.restoreRow(event(id(2)));
  assert.equal(view.data.issueCount, 1);
  await view.merge();
  assert.equal(view.data.receipt.items.length, 2);
  view.continueReview();
  assert.equal(view.data.issueCount, 1);
  view.openNext();
  assert.equal(view.data.editor.id, id(2));
});

test('rapid or late taps cannot confirm, skip or edit the next trip', async () => {
  const view = await setup(names()).open();
  await view.openNext();
  const tap = { ...event(id(1)), timeStamp: 1200 };
  await view.confirmAndNext(tap);
  await view.confirmAndNext({ ...event(id(2)), timeStamp: 1360 });
  await view.confirmAndNext({ ...tap, timeStamp: 2020 });
  view.skipRow(tap);
  view.setField(event(id(1), 'shipper', '延迟输入'));
  assert.deepEqual(view.data.selectedIds, [id(1)]);
  assert.equal(view.data.editor.id, id(2));
  assert.equal(view.data.editor.shipper, '陈玮');
  await view.confirmAndNext({ ...event(id(2)), timeStamp: 2200 });
  assert.equal(view.data.editor.id, id(3));
});

test('the full 100-trip page shares one original and keeps all 99 linked drafts out of booking', async () => {
  const rows = Array.from({ length: 100 }, (_, i) => uncertain('shipper', {
    amount: i + 1, shipper: '同一读数', rowBox: [25, 10 * i, 975, 10 * i + 9]
  }));
  const env = setup(rows);
  let downloads = 0;
  env.api.downloadOriginal = async () => 'tmp:page-' + ++downloads;
  wx.getImageInfo = options => options.success({ width: 1600, height: 4000 });
  const view = await env.open();
  await view.openNext();
  view.setField(event(id(1), 'shipper', '已更正'));
  assert.equal(view.data.editor.link.matches.length, 99);
  assert.equal(view.data.editor.link.count, 0);
  assert.equal(view.data.editor.link.expanded, false);
  view.toggleMatches();
  assert.equal(view.data.editor.link.expanded, true);
  view.toggleMatchPhoto(event(id(100)));
  assert.equal(view.data.editor.compareId, id(100));
  view.toggleMatch(event());
  assert.equal(view.data.editor.link.count, 99);
  assert.ok(Buffer.byteLength(JSON.stringify(view.data)) < 1024 * 1024);
  await view.confirmAndNext(event(id(1)));
  assert.equal(view.data.issueCount, 99);
  assert.deepEqual(view.data.selectedIds, [id(1)]);
  assert.equal(downloads, 1);
  view.undoSync();
  assert.deepEqual(view.data.reviewBills.slice(1).map(r => r.shipper), Array(99).fill('同一读数'));
  assert.equal(env.requests.length, 2);
  view.closeEditor();
});

test('new accounts can reuse just-confirmed terms without learning from unchecked OCR rows', async () => {
  const env = setup(names(), { history: [] });
  const view = await env.open();
  view.openNext();
  assert.deepEqual(view.data.editor.choices, []);
  view.setField(event(id(1), 'shipper', '陈伟'));
  await view.confirmAndNext(event());
  assert.deepEqual(view.data.editor.choices, ['陈伟']);
  view.focusField(event(id(2), 'vehicleCargo'));
  assert.deepEqual(view.data.editor.choices, ['平板车']);
  view.focusField(event(id(2), 'from'));
  assert.deepEqual(view.data.editor.choices, ['南京']);
  view.focusField(event(id(2), 'shipper'));
  view.chooseWord(select(2, 'shipper', '陈伟'));
  assert.equal(view.data.editor.shipper, '陈伟');
  assert.equal(env.requests.length, 2);
});

test('ordinary undo after deferring an edit does not undo the previous confirmed trip', async () => {
  const view = await setup(names()).open();
  view.openNext();
  await view.confirmAndNext(event(id(1)));
  view.setField(event(id(2), 'shipper', '暂存'));
  view.closeEditor();
  view.undoChange();
  assert.equal(get(view, 1).checked, true);
  assert.equal(get(view, 2).shipper, '陈玮');
  view.undoChange();
  assert.equal(get(view, 1).checked, false);
});
