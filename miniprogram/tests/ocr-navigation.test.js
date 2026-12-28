const test = require('node:test');
const assert = require('node:assert/strict');
const { setup, trip, event, page } = require('./ocr-fixture');

test('a failed upload reveals the warning above the photo and reuses the task list when already open', async t => {
  const env = setup();
  const camera = page('ocr-camera');
  let calls = 0;
  let previous = 'pages/home/index';
  global.getCurrentPages = () => [{ route: previous }, { route: 'pages/ocr-camera/index' }];
  t.after(() => { delete global.getCurrentPages; });
  const scrolls = [];
  wx.pageScrollTo = options => scrolls.push(options);
  wx.navigateBack = () => env.nav.push('back');
  env.api.uploadFile = async () => { calls++; throw new Error('offline'); };
  await camera.onLoad({});
  camera.data.imagePath = 'tmp:ledger';
  camera.toggleHint();
  assert.equal(scrolls.at(-1).selector, '.disclosure');
  await camera.primaryAction();
  assert.equal(scrolls.at(-1).scrollTop, 0);
  assert.ok(camera.data.errorMessage);
  camera.viewTasks();
  assert.deepEqual(env.nav, ['/pages/ocr-tasks/index']);
  previous = 'pages/ocr-tasks/index';
  camera.viewTasks();
  assert.equal(env.nav.at(-1), 'back');
  assert.equal(calls, 1);
});

test('a historical task opens its own 14 trips, without using the latest 10-trip count or requiring an image', async () => {
  const trips = Array.from({ length: 14 }, (_, i) => trip({ amount: i + 1 }));
  const latest = { id: 'new', status: 'succeeded', review: { candidateCount: 10 } };
  const previous = { id: 'paper', status: 'succeeded', review: {
    candidateCount: 14, retained: false, booked: [{ index: 2, billId: 83 }] } };
  const env = setup(trips, { raw: previous, request: ({ url }) => {
    if (url === '/ocr/tasks') return { data: { content: [latest, previous], totalPages: 1 } };
  } });
  const list = page('ocr-tasks');
  await list.onShow();
  const [first, second] = list.data.tasks;
  assert.equal(first.action, '核对 10 笔');
  assert.equal(second.action, '继续核对 13 笔');
  assert.match(second.info, /已入账 1 笔，剩余 13 笔.*原图已不可用/);
  list.review(event('unknown'));
  list.review(event(second.id));
  list.review(event(first.id));
  assert.deepEqual(env.nav, ['/pages/ocr-review/index?id=paper']);
  list.onHide();
  const review = page('ocr-review');
  await review.onLoad({ id: second.id });
  assert.equal(review.data.reviewTitle, '还有 13 笔未入账');
  assert.equal(review.data.task.retained, false);
  assert.equal(review.data.selectedIds.length, 13);
  assert.equal(review.data.reviewBills[2].position, 4);
  await review.editRow(event('paper-0'));
  assert.equal(review.data.editor.title, '核对第 1 笔');
  assert.equal(review.data.rowPreview, null);
  assert.equal(env.requests.some(request => request.method === 'POST'), false);
});

test('a navigation failure clears the tap lock and the same task can be opened again', async () => {
  const env = setup();
  const list = page('ocr-tasks');
  await list.onShow();
  const navigate = wx.navigateTo;
  wx.navigateTo = options => options.fail();
  list.review(event(env.id));
  assert.match(env.toasts.at(-1).title, /无法打开任务/);
  wx.navigateTo = navigate;
  list.review(event(env.id));
  assert.equal(env.nav.at(-1), '/pages/ocr-review/index?id=paper');
});

test('a missing or incomplete task detail stays recoverable and cannot be booked until reloaded', async () => {
  const errors = [410, 404];
  let missingRows = true;
  const env = setup([trip()], { request: ({ url }) => {
    if (url !== '/ocr/tasks/paper') return;
    if (errors.length) throw Object.assign(new Error('missing'), { statusCode: errors.pop() });
    if (missingRows) {
      missingRows = false;
      return { data: { id: 'paper', status: 'succeeded', review: { candidateCount: 1 }, result: null } };
    }
  } });
  const review = await env.open();
  for (const state of [/无法查看/, /无法查看/, /没有加载完整/]) {
    assert.match(review.data.stateTitle, state);
    assert.equal(review.data.loading, false);
    assert.equal(review.data.loadFailed, true);
    assert.deepEqual(review.data.selectedIds, []);
    await review.merge();
    await review.retryLoad();
  }
  assert.equal(review.data.loadFailed, false);
  assert.equal(review.data.reviewTitle, '识别到 1 笔');
  assert.equal(review.data.total, '¥100.00');
  assert.equal(env.requests.some(request => request.method === 'POST'), false);
});

test('manual rows after an empty scan are never described as automatic recognition', async () => {
  const env = setup([]);
  const view = await env.open();
  assert.equal(view.data.reviewTitle, '未读到明细');
  view.addRow();
  assert.equal(view.data.reviewTitle, '待入账 1 笔');
  view.skipRow();
  assert.equal(view.data.reviewTitle, '本页已处理完');
  const tasks = page('ocr-tasks');
  await tasks.onShow();
  assert.match(tasks.data.tasks[0].info, /跳过/);
});

test('original image supports whole page, 2× and pinch zoom without losing the reviewed trip', async () => {
  const env = setup();
  const view = await env.open();
  await view.openEditor('paper-1');
  await view.original();
  assert.equal(view.data.imageScale, 1);
  view.zoomOriginal(event());
  assert.equal(view.data.imageScale, 2);
  view.trackScale({ detail: { scale: 3.5 } });
  assert.equal(view.data.imageScale, 3.5);
  view.zoomOriginal({ currentTarget: { dataset: { scale: '1' } } });
  assert.equal(view.data.imageScale, 1);
  view.closeImage();
  assert.equal(view.data.editor.id, 'paper-1');
  assert.deepEqual(env.unlinked, ['tmp:original']);
});
