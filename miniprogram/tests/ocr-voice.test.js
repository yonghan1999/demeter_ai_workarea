const test = require('node:test');
const assert = require('node:assert/strict');
const { setup, four } = require('./ocr-fixture');

async function recorder() {
  const env = setup(four(), { request: req => req.url.endsWith('/assist')
    ? { data: { text: '目的地和出发地反了' } } : null });
  const view = await env.open();
  const files = [];
  const mock = {
    onStart(cb) { this.started = cb; },
    onError(cb) { this.error = cb; },
    onStop(cb) { this.stopped = cb; },
    onInterruptionBegin(cb) { this.interrupted = cb; },
    start(options) { this.options = options; this.started(); },
    stop() { this.stopped({ tempFilePath: 'tmp:audio', fileSize: 1400, duration: 1300 }); }
  };
  wx.authorize = ({ scope, success }) => { assert.equal(scope, 'scope.record'); success(); };
  wx.getRecorderManager = () => mock;
  wx.getFileSystemManager = () => ({
    readFile({ success, complete }) { success({ data: 'synthetic-audio' }); complete(); },
    unlink({ filePath }) { files.push(filePath); }
  });
  view.openBatch();
  view.batchMode({ currentTarget: { dataset: { mode: 'ai' } } });
  return { view, mock, files, requests: env.requests };
}

test('record only by choice, return an editable transcript, never change or book a row on stop', async () => {
  const { view, mock, files, requests } = await recorder();
  const before = structuredClone(view.data.reviewBills);
  assert.equal(mock.options, undefined);
  view.batchText({ detail: { value: '本页所有' } });
  const request = view.batchVoice();
  assert.equal(view.data.batch.busy, 'recording');
  assert.equal(mock.options.duration, 10000);
  await view.batchVoice();
  await request;
  assert.equal(view.data.batch.text, '本页所有，目的地和出发地反了');
  assert.equal(view.data.batch.preview, null);
  assert.deepEqual(files, ['tmp:audio']);
  assert.deepEqual(requests.filter(r => r.method === 'POST'), [{
    method: 'POST', url: '/ocr/tasks/paper/assist', data: { kind: 'voice', audio: 'synthetic-audio' }
  }]);
  view.batchText({ detail: { value: '始发地和车型反了' } });
  assert.equal(view.data.batch.text, '始发地和车型反了');
  view.applyBatch();
  assert.deepEqual(view.data.reviewBills, before);
});

test('permission denial, interruption and navigating away discard audio and do not send it', async () => {
  const { view, files, mock, requests } = await recorder();
  const allow = wx.authorize;
  wx.authorize = opts => opts.fail();
  await view.batchVoice();
  assert.match(view.data.batch.error, /麦克风/);
  assert.equal(view.data.batch.busy, '');
  wx.authorize = allow;
  const interrupted = view.batchVoice();
  mock.interrupted();
  await interrupted;
  assert.match(view.data.batch.error, /录音/);
  const hidden = view.batchVoice();
  view.onHide();
  await hidden;
  assert.equal(view.data.batch, null);
  assert.deepEqual(files, ['tmp:audio', 'tmp:audio']);
  assert.ok(!requests.some(req => req.method === 'POST'));
});

test('unexpected early stop discards audio, while reaching the limit transcribes it once', async () => {
  const { view, mock, requests } = await recorder();
  const early = view.batchVoice();
  mock.stop();
  await early;
  assert.equal(requests.filter(req => req.method === 'POST').length, 0);
  const full = view.batchVoice();
  mock.stopped({ tempFilePath: 'tmp:audio', duration: 10000, fileSize: 40200 });
  await full;
  assert.equal(view.data.batch.text, '目的地和出发地反了');
  assert.equal(requests.filter(req => req.method === 'POST').length, 1);
});

test('closing while waiting for microphone permission cannot start a late recording', async () => {
  const { view, mock, requests } = await recorder();
  let allow;
  wx.authorize = opts => { allow = opts.success; };
  const pending = view.batchVoice();
  view.closeBatch();
  allow();
  await pending;
  assert.equal(mock.options, undefined);
  assert.ok(!requests.some(req => req.method === 'POST'));
});
