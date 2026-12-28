const test = require('node:test');
const assert = require('node:assert/strict');
const { setup, page } = require('./ocr-fixture');

function timers(t) {
  const scheduled = new Set();
  t.mock.method(global, 'setTimeout', (action, delay) => {
    const entry = { action, delay };
    scheduled.add(entry);
    return entry;
  });
  t.mock.method(global, 'clearTimeout', entry => scheduled.delete(entry));
  return { scheduled, async run(delay) {
    assert.equal(scheduled.size, 1);
    const [entry] = scheduled;
    assert.equal(entry.delay, delay);
    scheduled.delete(entry);
    await entry.action();
  } };
}

test('101 tasks load in two pages, only active task polls; 429 respects Retry-After and resumes', async t => {
  const clock = timers(t);
  let checks = 0;
  const tasks = Array.from({ length: 101 }, (_, i) => ({
    id: 'task-' + i, status: i === 4 ? 'processing' : 'succeeded',
    review: { candidateCount: 1, booked: i === 4 ? [] : [{ index: 0, billId: i + 10 }] }
  }));
  const env = setup([], { request: async ({ url, data }) => {
    assert(data.review);
    if (url === '/ocr/tasks') return { data: { totalPages: 2, content: tasks.slice(data.page * 100, data.page * 100 + 100) } };
    assert.equal(url, '/ocr/tasks/task-4');
    checks += 1;
    if (checks === 1) throw Object.assign(new Error('busy'), { statusCode: 429, retryAfter: 21 });
    return { data: { ...tasks[4], status: 'succeeded' } };
  } });
  const view = page('ocr-tasks');
  view.active = true;
  await view.loadTasks();
  assert.equal(view.data.tasks.length, 101);
  assert.equal(env.requests.length, 2);
  assert.equal(view.data.activeCount, 1);
  assert.equal(view.data.waiting, 0);
  await clock.run(2000);
  assert.equal(env.requests.length, 3);
  assert.match(view.data.notice, /稍后/);
  assert.equal(view.data.tasks.length, 101);
  await clock.run(21000);
  assert.equal(env.requests.length, 4);
  assert.equal(view.data.waiting, 1);
  assert.equal(view.data.activeCount, 0);
  assert.equal(clock.scheduled.size, 0);
  assert.equal(view.data.notice, '');
  const unread = await env.service.listUnreadOcrTasks({ includeUnfinished: true });
  assert.equal(unread[0].id, 'task-4');
});

test('an unavailable upload does not stop the other active task from becoming reviewable', async t => {
  const clock = timers(t);
  const tasks = ['old', 'live'].map(id => ({ id, status: 'processing' }));
  setup([], { request: ({ url }) => {
    if (url === '/ocr/tasks') return { data: { content: tasks, totalPages: 1 } };
    if (url === '/ocr/tasks/old') throw Object.assign(new Error('missing'), { statusCode: 410 });
    if (url === '/ocr/tasks/live') return { data: { id: 'live', status: 'succeeded', review: { candidateCount: 2 } } };
  } });
  const list = page('ocr-tasks');
  await list.onShow();
  assert.equal(list.data.activeCount, 2);
  await clock.run(2000);
  assert.equal(list.data.tasks[0].label, '暂时不可用');
  assert.equal(list.data.tasks[1].action, '核对 2 笔');
  assert.equal(list.data.waiting, 1);
  assert.equal(clock.scheduled.size, 0);
});

test('OCR failure leaves a working home ledger, and old requests cannot repopulate an account', async t => {
  const clock = timers(t);
  let release;
  let attempt = 0;
  const env = setup([], { request: async ({ url }) => {
    if (url === '/ocr/tasks') {
      if (!attempt++) throw Object.assign(new Error('busy'), { statusCode: 429 });
      return new Promise(resolve => { release = resolve; });
    }
  } });
  const home = page('home');
  await home.loadData();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(home.data.total, 1);
  assert.equal(home.data.bills[0].id, 83);
  assert.equal(home.data.loadFailed, false);
  assert.equal(home.data.ocrError, true);
  assert.equal(env.toasts.length, 0);
  assert.equal(clock.scheduled.size, 1);
  const refresh = home.loadOcr();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(clock.scheduled.size, 0);
  env.storage.set('demeter:auth:user', { id: 9, tenantId: 'south' });
  release({ data: { content: [{ id: 'north-task', status: 'succeeded' }], totalPages: 1 } });
  await refresh;
  assert.equal(home.data.total, 0);
  assert.equal(home.data.ocrResume, null);
  assert.equal(home.data.ocrError, false);
});

test('opening a finished task is not completion; its remaining rows stay on the home page', async () => {
  const env = setup();
  const list = await env.service.listOcrTasks();
  await env.service.markOcrTasksViewed(list);
  const home = page('home');
  await home.loadData();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(home.data.ocrResume, { id: 'paper', count: 4 });
  home.resumeOcr();
  assert.equal(env.nav.at(-1), '/pages/ocr-review/index?id=paper');
  home.captureOcr();
  assert.equal(env.nav.at(-1), '/pages/ocr-camera/index');
  home.copyTrip();
  assert.equal(env.nav.at(-1), '/pages/bill-form/index?mode=create&copyId=83');
});

test('legacy records remain listed but cannot displace an actionable review on an empty ledger', async () => {
  const tasks = ['old', 'new'].map(id => ({ id, status: 'succeeded', review: { candidateCount: 10 } }));
  const env = setup([], { history: [], request: ({ url }) => {
    if (url === '/ocr/tasks') return { data: { content: tasks, totalPages: 1 } };
  } });
  env.storage.set('demeter:ocr:merged-tasks:v1', [{ taskId: 'old', billIds: ['legacy-line'] }]);
  const home = page('home');
  await home.loadData();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(home.data.ocrResume, { id: 'new', count: 10 });
  const list = page('ocr-tasks');
  await list.onShow();
  assert.equal(list.data.waiting, 1);
  assert.equal(list.data.tasks[0].label, '旧版记录');
  tasks.pop();
  await home.loadOcr();
  assert.equal(home.data.ocrResume, null);
});

test('expired tasks explain retention, omit retry and offer a new capture', async () => {
  const env = setup([], { raw: { status: 'failed', review: { retained: false, retryable: false } } });
  const tasks = page('ocr-tasks');
  tasks.active = true;
  await tasks.loadTasks();
  assert.equal(tasks.data.tasks[0].retryable, false);
  assert.match(tasks.data.tasks[0].info, /保留期/);
  const review = await env.open();
  assert.equal(review.data.retryable, false);
  assert.match(review.data.stateText, /重新拍摄/);
  assert.equal(env.requests.length, 2);
});

test('cancel while obtaining a file digest prevents the upload even when the digest arrives late', async () => {
  const env = setup();
  const camera = page('ocr-camera');
  let digest;
  wx.getFileInfo = options => { digest = options; };
  env.api.uploadFile = () => assert.fail('upload must not start');
  await camera.onLoad({});
  const upload = camera.createTask('/synthetic/file');
  camera.cancelUpload();
  digest.success({ size: 60, digest: 'synthetic' });
  await upload;
  assert.equal(camera.data.submitting, false);
  assert.match(camera.data.errorMessage, /停止/);
  assert.deepEqual(env.nav, []);
});

test('a newer empty result stays accessible without displacing genuine unfinished trips', async () => {
  const env = setup(undefined, { request: ({ url }) => {
    if (url === '/ocr/tasks') return { data: { totalPages: 1, content: [
      { id: 'empty', status: 'succeeded', review: { candidateCount: 0 } },
      { id: 'paper', status: 'succeeded', review: { candidateCount: 4 } }
    ] } };
  } });
  const tasks = page('ocr-tasks');
  tasks.active = true;
  await tasks.loadTasks();
  assert.equal(tasks.data.waiting, 1);
  assert.equal(tasks.data.tasks[0].label, '未读到明细');
  const home = page('home');
  await home.loadOcr();
  assert.deepEqual(home.data.ocrResume, { id: 'paper', count: 4 });
  assert.equal(home.data.unmergedOcr, 1);
  const view = page('ocr-review');
  await view.onLoad({});
  assert.equal(view.data.id, env.id);
});

test('upload throttling explains Retry-After and leaves the photo and upload key ready to reuse', async () => {
  const env = setup();
  const camera = page('ocr-camera');
  await camera.onLoad({});
  camera.data.imagePath = 'synthetic-photo';
  const keys = [];
  env.api.uploadFile = async ({ header }) => {
    keys.push(header['Idempotency-Key']);
    if (keys.length === 1) throw Object.assign(new Error('too many requests'), { statusCode: 429, retryAfter: 17 });
    return { data: { id: 'paper', status: 'pending' } };
  };
  await camera.primaryAction();
  assert.match(camera.data.errorMessage, /17 秒后/);
  assert.equal(camera.data.imagePath, 'synthetic-photo');
  assert.equal(env.nav.length, 0);
  await camera.primaryAction();
  assert.equal(keys.length, 2);
  assert.equal(keys[0], keys[1]);
  assert.deepEqual(env.nav, ['/pages/ocr-review/index?id=paper']);
});
