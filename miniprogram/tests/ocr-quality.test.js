const test = require('node:test');
const assert = require('node:assert/strict');
const { setup, page } = require('./ocr-fixture');
const { qualityOf, checkOcrPhoto } = require('../services/ocr-quality');

// The same ink strokes, with an optional spread over nearby pixels.
function strokes(width, height, spread = 0) {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let x = 0; x < width; x++) {
    let ink = 0;
    for (let dx = -spread; dx <= spread; dx++) {
      if ((x + dx + 24) % 24 < 6) ink++;
    }
    const level = 238 - 210 * ink / (2 * spread + 1);
    for (let y = 0; y < height; y++) {
      const i = 4 * (x + y * width);
      data[i] = data[i + 1] = data[i + 2] = level;
      data[i + 3] = 255;
    }
  }
  return data;
}

function canvasMock() {
  const images = [];
  wx.createOffscreenCanvas = options => {
    assert.equal(options.type, '2d');
    const image = { width: 180, height: 240, spread: 0 };
    images.push(image);
    return {
      createImage: () => image,
      getContext: () => ({
        drawImage(file, x, y, w, h) { image.draw = [file.src, x, y, w, h]; },
        getImageData(x, y, w, h) { return { data: strokes(w, h, image.spread) }; }
      })
    };
  };
  return images;
}

function choose(camera, from, path, size = 1024) {
  let work;
  wx.chooseMedia = args => {
    assert.deepEqual(args.sourceType, [from]);
    work = args.success({ tempFiles: [{ tempFilePath: path, size }] });
    args.complete();
  };
  if (from === 'camera') camera.takePhoto();
  else camera.chooseFromAlbum();
  return work;
}

test('local quality separates sharp, smeared and nearly blank pages using the pixels', () => {
  assert.equal(qualityOf(strokes(120, 90), 120, 90), 'ok');
  assert.equal(qualityOf(strokes(120, 90, 5), 120, 90), 'blur');
  assert.equal(qualityOf(new Uint8Array(120 * 90 * 4).fill(230), 120, 90), 'faint');
  assert.equal(qualityOf([], 120, 90), 'unknown');
});

test('a blurry camera image warns locally, optional hint and the unmodified photo upload only on explicit continue', async () => {
  const env = setup();
  const images = canvasMock();
  const uploads = [];
  env.api.uploadFile = async opts => {
    uploads.push(opts);
    return { data: { id: 'paper', status: 'pending' } };
  };
  const camera = page('ocr-camera');
  await camera.onLoad({});
  assert.equal(camera.data.hintOpen, false);
  const check = choose(camera, 'camera', 'tmp:ledger');
  assert.equal(camera.data.checking, true);
  await camera.primaryAction();
  assert.equal(uploads.length, 0);
  const [image] = images;
  Object.assign(image, { width: 3000, height: 4000, spread: 5 });
  image.onload();
  await check;
  assert.deepEqual(image.draw, ['tmp:ledger', 0, 0, 576, 768]);
  assert.equal(image.onload, null);
  assert.equal(camera.data.checking, false);
  assert.match(camera.data.qualityWarning, /模糊/);
  assert.equal(env.requests.length, 0);
  assert.equal(uploads.length, 0);
  camera.toggleHint();
  camera.onRecognitionHintInput({ detail: { value: ' 姓名在第二列 ' } });
  camera.toggleRemember({ detail: { value: true } });
  camera.toggleHint();
  assert.equal(camera.data.hintOpen, false);
  await camera.primaryAction();
  assert.equal(uploads.length, 1);
  assert.equal(uploads[0].filePath, 'tmp:ledger');
  assert.deepEqual(uploads[0].formData, { recognitionHint: '姓名在第二列' });
  assert.deepEqual(env.nav, ['/pages/ocr-review/index?id=paper']);
  const again = page('ocr-camera');
  await again.onLoad({});
  assert.equal(again.data.remember, true);
  assert.equal(again.data.hintOpen, false);
  assert.equal(again.data.recognitionHint, '姓名在第二列');
});

test('retaking, cancellation and oversized files never inherit a stale quality warning', async () => {
  setup();
  const images = canvasMock();
  const camera = page('ocr-camera');
  await camera.onLoad({});
  const old = choose(camera, 'album', 'tmp:old');
  const current = choose(camera, 'camera', 'tmp:current');
  images[1].onload();
  await current;
  images[0].spread = 5;
  images[0].onload();
  await old;
  assert.equal(images[0].draw, undefined);
  assert.equal(camera.data.imagePath, 'tmp:current');
  assert.equal(camera.data.qualityWarning, '');
  const blurry = choose(camera, 'album', 'tmp:blurry');
  images[2].spread = 5;
  images[2].onload();
  await blurry;
  assert.match(camera.data.qualityWarning, /模糊/);
  wx.chooseMedia = args => { args.fail({ errMsg: 'cancel' }); args.complete(); };
  camera.takePhoto();
  assert.equal(camera.data.imagePath, 'tmp:blurry');
  assert.match(camera.data.qualityWarning, /模糊/);
  const retake = choose(camera, 'camera', 'tmp:retake');
  assert.equal(camera.data.qualityWarning, '');
  images[3].onload();
  await retake;
  assert.equal(camera.data.qualityWarning, '');
  await choose(camera, 'album', 'tmp:too-big', 10 * 1024 * 1024 + 1);
  assert.equal(camera.data.imagePath, '');
  assert.match(camera.data.errorMessage, /10 MB/);
  assert.equal(images.length, 4);
});

test('unsupported, failed or stalled offscreen decoding leaves the camera usable', async t => {
  setup();
  assert.equal(await checkOcrPhoto('tmp:no-canvas'), 'unknown');
  wx.createOffscreenCanvas = () => { throw new Error('not supported'); };
  assert.equal(await checkOcrPhoto('tmp:failed'), 'unknown');
  const images = canvasMock();
  const camera = page('ocr-camera');
  await camera.onLoad({});
  const bad = choose(camera, 'camera', 'tmp:decode');
  images[0].onerror();
  await bad;
  assert.equal(camera.data.checking, false);
  let timeout;
  t.mock.method(global, 'setTimeout', cb => { timeout = cb; });
  const slow = choose(camera, 'album', 'tmp:slow');
  const late = images[1].onload;
  timeout();
  await slow;
  late();
  assert.equal(camera.data.checking, false);
  assert.equal(camera.data.imagePath, 'tmp:slow');
  assert.equal(camera.data.qualityWarning, '');
  assert.equal(images[1].draw, undefined);
});

test('unload and account changes invalidate pending checks and clear the previous photo and note', async () => {
  const env = setup();
  const images = canvasMock();
  const camera = page('ocr-camera');
  await camera.onLoad({});
  camera.onRecognitionHintInput({ detail: { value: '旧版式' } });
  const check = choose(camera, 'camera', 'tmp:owner');
  env.storage.set('demeter:auth:user', { tenantId: 'other', id: 7 });
  camera.onShow();
  images[0].onload();
  await check;
  assert.equal(camera.data.imagePath, '');
  assert.equal(camera.data.recognitionHint, '');
  assert.equal(camera.data.blocked, true);
  const next = page('ocr-camera');
  await next.onLoad({});
  const disposed = choose(next, 'album', 'tmp:disposed');
  next.onUnload();
  images[1].onload();
  await disposed;
  assert.equal(images[1].draw, undefined);
  assert.equal(env.requests.length, 0);
});
