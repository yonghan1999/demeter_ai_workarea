// The box belongs to the original candidate, never its current list index.
// A skipped, booked or missing trip must not shift the next crop.
function sourceBox(row, task) {
  const box = row && row.rowBox;
  if (!task || !task.retained || task.incomplete || (task.paperCount && task.paperCount !== task.count)
      || !Array.isArray(box) || box.length !== 4 || row.manual
      || !box.every(n => Number.isInteger(n) && n >= 0 && n <= 1000)) return null;
  const [left, top, right, bottom] = box;
  return right - left >= 100 && bottom - top >= 5 && bottom - top <= 350 ? box : null;
}

// Preserve the photo's native aspect ratio. Clip the same temporary image
// inside a proportional window; no extra canvas files or persistent copies.
function cropStyles(box, image) {
  if (!image || (image.orientation && image.orientation !== 'up')) return null;
  const { width, height } = image;
  if (![width, height].every(n => Number.isFinite(n) && n > 0)) return null;
  const [left, top, right, bottom] = box;
  const w = right - left;
  const h = bottom - top;
  const sourceWidth = width * w / 1000;
  const sourceHeight = height * h / 1000;
  const ratio = sourceHeight / sourceWidth;
  if (ratio > 0.65 || sourceHeight < 8 || sourceWidth < 80) return null;
  return {
    frame: `padding-top:${(100 * ratio).toFixed(4)}%`,
    image: `width:${100000 / w}%;height:${100000 / h}%;left:${-100 * left / w}%;top:${-100 * top / h}%`
  };
}

// The full-page viewer uses aspectFit, which can add bars on either axis.
function markerStyle(box, photo, area) {
  if (!area || !(area.width > 0 && area.height > 0)) return '';
  const scale = Math.min(area.width / photo.width, area.height / photo.height);
  const w = photo.width * scale;
  const h = photo.height * scale;
  const [left, top, right, bottom] = box;
  return `left:${(area.width - w) / 2 + w * left / 1000}px;top:${(area.height - h) / 2 + h * top / 1000}px;`
    + `width:${w * (right - left) / 1000}px;height:${h * (bottom - top) / 1000}px`;
}

module.exports = { sourceBox, cropStyles, markerStyle };
