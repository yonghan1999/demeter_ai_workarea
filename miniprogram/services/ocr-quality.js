// Compare fine detail with the strength of visible strokes. Ignore the outer
// margin and flat paper so brightness and large blank areas matter less.
function qualityOf(data, width, height) {
  if (!data || data.length !== width * height * 4 || Math.min(width, height) < 24) return 'unknown';
  const gray = new Uint8Array(width * height);
  for (let i = 0, j = 0; i < gray.length; i++, j += 4) {
    gray[i] = (77 * data[j] + 150 * data[j + 1] + 29 * data[j + 2]) >> 8;
  }
  const left = Math.ceil(width * 0.06);
  const top = Math.ceil(height * 0.06);
  let edges = 0;
  let gradient = 0;
  let detail = 0;
  for (let y = top; y < height - top; y++) {
    for (let x = left; x < width - left; x++) {
      const i = y * width + x;
      const dx = gray[i + 1] - gray[i - 1];
      const dy = gray[i + width] - gray[i - width];
      const strength = dx * dx + dy * dy;
      if (strength < 20 * 20) continue;
      const lap = gray[i + 1] + gray[i - 1] + gray[i + width] + gray[i - width] - 4 * gray[i];
      detail += lap * lap;
      gradient += strength;
      edges++;
    }
  }
  if (edges < width * height * 0.001) return 'faint';
  return detail / gradient < 0.12 ? 'blur' : 'ok';
}

// A local hint only. Unsupported devices, decode errors and timeouts must not
// block recognition. Neither pixels nor a second file are retained.
function checkOcrPhoto(path, cancelled) {
  if (!wx.createOffscreenCanvas) return Promise.resolve('unknown');
  return new Promise(resolve => {
    let image;
    let done = false;
    const timer = setTimeout(() => finish('unknown'), 2000);
    function finish(result) {
      if (done) return;
      done = true;
      clearTimeout(timer);
      if (image) image.onload = image.onerror = null;
      resolve(result);
    }
    try {
      const canvas = wx.createOffscreenCanvas({ type: '2d', width: 1, height: 1 });
      image = canvas.createImage();
      image.onerror = () => finish('unknown');
      image.onload = () => {
        if (done || (cancelled && cancelled())) return finish('unknown');
        try {
          const scale = Math.min(1, 768 / Math.max(image.width, image.height));
          const width = Math.round(image.width * scale);
          const height = Math.round(image.height * scale);
          if (!width || !height) return finish('unknown');
          canvas.width = width;
          canvas.height = height;
          const ctx = canvas.getContext('2d');
          ctx.drawImage(image, 0, 0, width, height);
          finish(qualityOf(ctx.getImageData(0, 0, width, height).data, width, height));
        } catch (error) {
          finish('unknown');
        }
      };
      image.src = path;
    } catch (error) {
      finish('unknown');
    }
  });
}

module.exports = { qualityOf, checkOcrPhoto };
