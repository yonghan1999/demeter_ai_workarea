const { sourceBox, cropStyles, markerStyle } = require('../../utils/ocr-row');

// The row strip and the full viewer share one authenticated download. The
// original and its metadata never enter the draft or the bill payload.
function photoFor(page, bills) {
  if (page.photo && page.photo.task === page.context) return page.photo;
  if (page.photo) page.releasePhoto();
  const photo = { task: page.context };
  page.photo = photo;
  photo.download = bills.originalOcrImage(photo.task).then(path => {
    if (page.photo !== photo) {
      bills.releaseOcrImage(path);
      return '';
    }
    photo.path = path;
    return path;
  });
  return photo;
}

async function display(page, bills, row, box) {
  if (!page.active || !page.context || !page.sameOwner() || !page.data.task || !page.data.task.retained) return;
  const photo = photoFor(page, bills);
  page.imageSeq = (page.imageSeq || 0) + 1;
  const seq = page.imageSeq;
  const current = () => page.imageSeq === seq && page.active && page.sameOwner()
    && page.context === photo.task && (!row || (page.data.editor && page.data.editor.id === row.id));
  page.setData({ imageLoading: true });
  try {
    const path = await photo.download;
    if (!current() || !path) return;
    if (!row) {
      page.setData({ imagePath: path, imageScale: 1 });
      return;
    }
    if (!photo.info) photo.info = bills.ocrImageInfo(path);
    const info = await photo.info;
    if (!current()) return;
    const style = cropStyles(box, info);
    if (!style) {
      page.setData({ rowNote: '无法单独截取这一笔，请查看整页' });
      return;
    }
    if (!photo.crops) {
      photo.crops = {};
      for (const item of photo.task.bills) {
        const other = sourceBox(item, photo.task);
        if (other) photo.crops[item.id] = cropStyles(other, info);
      }
    }
    page.setData({ rowPreview: { id: row.id, path, width: info.width, height: info.height, crops: photo.crops, ...style },
      rowNote: '' });
  } catch (error) {
    if (!current()) return;
    const missing = error && (error.statusCode === 404 || error.statusCode === 410);
    page.releasePhoto();
    if (missing) page.setData({ task: { ...page.data.task, retained: false } });
    if (row) page.setData({ rowNote: missing ? '' : '未能加载这一行，请查看整页' });
    else wx.showToast({ title: missing ? '原图已不可用' : '原图暂时无法打开，请稍后重试', icon: 'none' });
  } finally {
    if (page.imageSeq === seq) page.setData({ imageLoading: false });
  }
}

module.exports = bills => ({
  toggleMatchPhoto(event) {
    const { editor, rowPreview } = this.data;
    const id = event.currentTarget.dataset.id;
    if (!editor || !editor.link || !rowPreview || !rowPreview.crops[id] || !this.sameOwner()) return;
    this.setData({ editor: { ...editor, compareId: editor.compareId === id ? '' : id } });
  },

  previewRow(row) {
    const box = sourceBox(row, this.context);
    const canViewOriginal = !row.manual && this.data.task && this.data.task.retained;
    if (!box || !canViewOriginal) {
      this.releasePhoto();
      if (canViewOriginal) this.setData({ rowNote: '未能定位这一笔，请查看整页' });
      return;
    }
    this.setData({ rowPreview: null, rowNote: '正在加载手写原单…', marker: '' });
    return display(this, bills, row, box);
  },

  original() {
    if (this.data.imageLoading) return;
    return display(this, bills);
  },

  releasePhoto() {
    this.imageSeq = (this.imageSeq || 0) + 1;
    if (this.photo && this.photo.path) bills.releaseOcrImage(this.photo.path);
    this.photo = null;
    this.setData({ rowPreview: null, rowNote: '', marker: '', imagePath: '', imageLoading: false });
  },

  closeImage() {
    if (this.data.rowPreview) this.setData({ imagePath: '', marker: '' });
    else this.releasePhoto();
  },

  zoomOriginal(event) {
    if (!this.data.imagePath || !this.sameOwner()) return;
    const target = Number(event.currentTarget.dataset.scale);
    const imageScale = target || (this.data.imageScale > 1 ? 1 : 2);
    this.setData({ imageScale });
  },

  trackScale(event) {
    const scale = event.detail.scale;
    if (this.data.imagePath && scale && scale !== this.data.imageScale) this.setData({ imageScale: scale });
  },

  markOriginal() {
    const { rowPreview, imagePath, editor } = this.data;
    if (!imagePath || !editor || !rowPreview || !wx.createSelectorQuery) return;
    const seq = this.imageSeq;
    wx.createSelectorQuery().select('.photo-area').boundingClientRect(area => {
      if (seq !== this.imageSeq || this.data.imagePath !== imagePath || !this.active || !this.sameOwner()) return;
      this.setData({ marker: markerStyle(editor.rowBox, rowPreview, area) });
    }).exec();
  },

  onResize() {
    if (!this.data.imagePath || !this.data.rowPreview) return;
    this.setData({ marker: '' }, () => this.markOriginal());
  },

  badPreview(event) {
    if (!this.data.rowPreview || event.currentTarget.dataset.id !== this.data.rowPreview.id) return;
    this.releasePhoto();
    this.setData({ rowNote: '这一行显示失败，请查看整页' });
  },

  badImage() {
    this.releasePhoto();
    wx.showToast({ title: '无法显示原图，请重新拍摄', icon: 'none' });
  }
});
