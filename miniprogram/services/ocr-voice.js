// WeChat shares a single recorder across pages. Keep ownership until the stop event.
let recorder;
let session;
const duration = 10000;

function remove(path) {
  if (path) wx.getFileSystemManager().unlink({ filePath: path, fail: () => {} });
}

function failed() {
  if (!session) return;
  const active = session;
  session = null;
  active.reject(new Error('录音未完成'));
}

function stopped(result) {
  const active = session;
  if (!active || !active.requested) return;
  session = null;
  const path = result.tempFilePath;
  const endedEarly = !active.stopping && result.duration < duration - 250;
  if (active.cancelled || endedEarly || !path || !result.duration || result.duration < 500 || result.fileSize > 46080) {
    remove(path);
    active.reject(new Error('录音不可用'));
    return;
  }
  wx.getFileSystemManager().readFile({
    filePath: path, encoding: 'base64',
    success: ({ data }) => {
      if (!active.cancelled && data && data.length <= 61440) active.resolve(data);
      else active.reject(new Error('录音不可用'));
    },
    fail: active.reject,
    complete: () => remove(path)
  });
}

function bind(manager) {
  if (recorder === manager) return;
  recorder = manager;
  recorder.onStart(() => {
    if (!session || !session.requested) return;
    session.started = true;
    if (session.cancelled) return session.finish();
    session.onStart();
  });
  recorder.onStop(stopped);
  recorder.onError(() => { if (session && session.requested) failed(); });
  if (recorder.onInterruptionBegin) recorder.onInterruptionBegin(() => {
    if (session && session.requested) session.cancel();
  });
}

function start(onStart) {
  const active = {
    onStart,
    finish() {
      if (session === active && active.started && !active.stopping) {
        active.stopping = true;
        try {
          recorder.stop();
        } catch (error) {
          failed();
        }
      }
    },
    cancel() {
      active.cancelled = true;
      if (session === active) {
        if (!active.requested) return failed();
        active.finish();
      }
    }
  };
  active.done = new Promise((resolve, reject) => {
    if (session || !wx.getRecorderManager || !wx.authorize) return reject(new Error('录音不可用'));
    Object.assign(active, { resolve, reject });
    bind(wx.getRecorderManager());
    session = active;
    wx.authorize({
      scope: 'scope.record',
      success() {
        if (active.cancelled || session !== active) return;
        active.requested = true;
        try {
          recorder.start({ format: 'mp3', sampleRate: 16000, numberOfChannels: 1, encodeBitRate: 32000, duration });
        } catch (error) {
          failed();
        }
      },
      fail() {
        if (session === active) failed();
      }
    });
  }).finally(() => {
    if (session === active) session = null;
  });
  return active;
}

module.exports = { start };
