const test = require('node:test');
const assert = require('node:assert/strict');
const { setup, trip, event } = require('./ocr-fixture');
const { sourceBox, cropStyles, markerStyle } = require('../utils/ocr-row');

const first = [100, 120, 900, 180];
const last = [50, 720, 950, 810];
const image = { width: 1200, height: 1800, orientation: 'up' };

function fixture() {
  const env = setup([trip({ rowBox: first }), trip({ amount: 200 }), trip({ amount: 300, rowBox: last })]);
  const downloads = [];
  env.api.downloadOriginal = async id => {
    downloads.push(id);
    return 'tmp:page-' + downloads.length;
  };
  wx.getImageInfo = ({ success }) => success(image);
  return { ...env, downloads };
}

test('clip by full-image coordinates, preserving aspect and ignoring visual row order', () => {
  const task = { retained: true, count: 3 };
  assert.deepEqual(sourceBox({ position: 9, rowBox: first }, task), first);
  const style = cropStyles(first, image);
  assert.equal(style.frame, 'padding-top:11.2500%');
  assert.match(style.image, /width:125%;.*left:-12.5%;top:-200%/);
  assert.equal(cropStyles(first, { width: 1800, height: 1200 }).frame, 'padding-top:5.0000%');
  for (const rowBox of [null, {}, [], [1, 2, 3], [5, 105, 1001, 200], [-1, 100, 901, 150],
    [30, '110', 940, 177], [0, 0, 1000, 1000], [200, 12, 110, 78], [50, 209, 930, 190]]) {
    assert.equal(sourceBox({ rowBox }, task), null);
  }
  assert.equal(sourceBox({ rowBox: first, manual: true }, task), null);
  assert.equal(sourceBox({ rowBox: first }, { ...task, paperCount: 4 }), null);
  for (const meta of [null, {}, { width: 1, height: 1 }, { ...image, orientation: 'right' },
    { ...image, orientation: 'down-mirrored' }, { ...image, width: 0 }]) {
    assert.equal(cropStyles(first, meta), null);
  }
});

test('the full photo highlights the same box with horizontal and vertical letterboxing', () => {
  const box = [100, 200, 900, 300];
  const area = { width: 400, height: 600 };
  assert.equal(markerStyle(box, { width: 800, height: 600 }, area),
    'left:40px;top:210px;width:320px;height:30px');
  assert.equal(markerStyle(box, { width: 600, height: 1200 }, area),
    'left:80px;top:120px;width:240px;height:60px');
  assert.equal(markerStyle(box, image, null), '');
});

test('one temporary image for a single edit and zoom; missing boxes never inherit a crop', async () => {
  const env = fixture();
  const view = await env.open();
  assert.deepEqual(env.downloads, []);
  await view.editRow(event('paper-0'));
  const preview = view.data.rowPreview;
  assert.equal(preview.path, 'tmp:page-1');
  assert.equal(preview.frame, cropStyles(first, image).frame);
  view.setField(event('paper-0', 'shipper', '王师傅'));
  assert.deepEqual(view.data.rowPreview, preview);
  await view.original();
  assert.equal(view.data.imagePath, preview.path);
  let complete;
  wx.createSelectorQuery = () => ({
    select() { return this; },
    boundingClientRect(cb) { complete = cb; return this; },
    exec() {}
  });
  view.markOriginal();
  complete({ width: 400, height: 600 });
  assert.equal(view.data.marker, 'left:40px;top:72px;width:320px;height:36px');
  view.onResize();
  view.closeImage();
  complete({ width: 310, height: 600 });
  assert.equal(view.data.marker, '');
  assert.equal(view.data.imagePath, '');
  assert.deepEqual(view.data.rowPreview, preview);
  assert.equal(view.data.editor.shipper, '王师傅');
  assert.deepEqual(env.downloads, ['paper']);
  assert.deepEqual(env.unlinked, []);
  view.closeEditor();
  assert.equal(view.data.rowPreview, null);
  assert.deepEqual(env.unlinked, ['tmp:page-1']);
  await view.openEditor('paper-1');
  assert.equal(view.data.rowPreview, null);
  assert.match(view.data.rowNote, /整页/);
  view.closeEditor();
  await view.openEditor('paper-2');
  assert.equal(view.data.rowPreview.frame, cropStyles(last, image).frame);
  assert.deepEqual(env.downloads, ['paper', 'paper']);
  assert.deepEqual(env.unlinked, ['tmp:page-1']);
  assert.doesNotMatch(JSON.stringify([...env.storage.values()]), /rowBox|tmp:page/);
  view.onHide();
  assert.deepEqual(env.unlinked, ['tmp:page-1', 'tmp:page-2']);
  assert.equal(view.data.rowPreview, null);
  await view.onShow();
  assert.equal(view.data.rowPreview.path, 'tmp:page-3');
  view.onUnload();
  assert.deepEqual(env.unlinked, ['tmp:page-1', 'tmp:page-2', 'tmp:page-3']);
});

test('late downloads, close and account switches cannot attach another trip or leak the original', async () => {
  const env = fixture();
  const view = await env.open();
  let finish;
  env.api.downloadOriginal = () => new Promise(resolve => { finish = resolve; });
  const slow = view.openEditor('paper-0');
  assert.equal(view.data.imageLoading, true);
  const next = view.openEditor('paper-2');
  finish('tmp:shared');
  await Promise.all([slow, next]);
  assert.equal(view.data.rowPreview.id, 'paper-2');
  assert.equal(view.data.rowPreview.frame, cropStyles(last, image).frame);
  view.onHide();
  const beforeClose = view.onShow();
  view.closeEditor();
  finish('tmp:late');
  await beforeClose;
  assert.equal(view.data.rowPreview, null);
  assert.deepEqual(env.unlinked, ['tmp:shared', 'tmp:late']);
  const beforeSwitch = view.openEditor('paper-0');
  env.storage.set('demeter:auth:user', { tenantId: 'other', id: 9 });
  finish('tmp:changed');
  await beforeSwitch;
  assert.equal(view.data.rowPreview, null);
  assert.equal(view.context, null);
  assert.deepEqual(env.unlinked, ['tmp:shared', 'tmp:late', 'tmp:changed']);
});

test('no auto-download for old, expired, incomplete or manually added rows', async () => {
  for (const review of [{ retained: false }, { incomplete: true }]) {
    const env = setup([trip({ rowBox: first })], { raw: { review } });
    const view = await env.open();
    let calls = 0;
    env.api.downloadOriginal = async () => { calls += 1; };
    await view.openEditor('paper-0');
    assert.equal(calls, 0);
    assert.equal(view.data.rowPreview, null);
  }
  const env = fixture();
  const view = await env.open();
  await view.openEditor('paper-1');
  view.closeEditor();
  view.addRow();
  assert.equal(view.data.rowPreview, null);
  assert.deepEqual(env.downloads, []);
});

test('download and metadata errors leave the form usable and protect expired images', async () => {
  for (const statusCode of [404, 410, 503]) {
    const env = fixture();
    env.api.downloadOriginal = async () => { throw Object.assign(new Error('failed'), { statusCode }); };
    const view = await env.open();
    await view.openEditor('paper-0');
    assert.equal(view.data.task.retained, statusCode === 503);
    assert.equal(view.data.rowPreview, null);
    assert.equal(view.data.imageLoading, false);
    view.setField(event('paper-0', 'shipper', '手动修正'));
    assert.equal(view.data.editor.shipper, '手动修正');
  }
  const env = fixture();
  wx.getImageInfo = ({ fail }) => fail(new Error('bad orientation'));
  const view = await env.open();
  await view.openEditor('paper-0');
  assert.equal(view.data.rowPreview, null);
  assert.match(view.data.rowNote, /整页/);
  await view.original();
  assert.ok(view.data.imagePath);
  view.badImage();
  assert.equal(view.data.imagePath, '');
  assert.deepEqual(env.unlinked, ['tmp:page-1', 'tmp:page-2']);
});

test('uncertain orientation and rendering failures keep the whole-page fallback available', async () => {
  const env = fixture();
  wx.getImageInfo = ({ success }) => success({ ...image, orientation: 'right' });
  const view = await env.open();
  await view.openEditor('paper-0');
  assert.equal(view.data.rowPreview, null);
  assert.match(view.data.rowNote, /整页/);
  await view.original();
  assert.equal(view.data.imagePath, 'tmp:page-1');
  view.closeImage();
  view.closeEditor();
  wx.getImageInfo = ({ success }) => success(image);
  await view.openEditor('paper-2');
  view.badPreview(event('paper-0'));
  assert.equal(view.data.rowPreview.id, 'paper-2');
  view.badPreview(event('paper-2'));
  assert.equal(view.data.rowPreview, null);
  assert.equal(view.data.editor.id, 'paper-2');
  assert.match(view.data.rowNote, /整页/);
  assert.deepEqual(env.unlinked, ['tmp:page-1', 'tmp:page-2']);
});

test('the box stays with its original trip after a partial booking and never enters a save command', async () => {
  const env = fixture();
  const view = await env.open();
  await view.openEditor('paper-0');
  view.confirmRow(event());
  view.toggle(event('paper-2'));
  await view.merge();
  const commands = env.requests.filter(req => req.method === 'POST');
  assert.equal(commands.length, 2);
  assert.doesNotMatch(JSON.stringify(commands), /rowBox|tmp:page/);
  assert.deepEqual(env.unlinked, ['tmp:page-1']);
  view.continueReview();
  assert.equal(view.data.reviewBills[0].position, 3);
  await view.openEditor('paper-2');
  assert.equal(view.data.rowPreview.frame, cropStyles(last, image).frame);
});
