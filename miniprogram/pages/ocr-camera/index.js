const billService = require('../../services/bill-service');
const { uploadFailure } = require('../../utils/ocr-state');
const { withSystemLayout, safeBack } = require('../../utils/system');

Page(withSystemLayout({
  data: {
    imagePath: '', recognitionHint: '', remember: false, recognitionHintLoading: true,
    hintOpen: false, checking: false, qualityWarning: '', qualityOk: false,
    submitting: false, cameraDenied: false, errorMessage: '', uploadProgress: 0, blocked: false
  },

  async onLoad(options) {
    this.owner = billService.currentActorId();
    this.attempt = 0;
    this.photoSeq = 0;
    if (options.capture === '1') this.takePhoto();
    try {
      const recognitionHint = await billService.getOcrRecognitionHint();
      if (this.disposed || !this.sameOwner()) return;
      this.owner = billService.currentActorId();
      if (!this.recognitionHintEdited && !this.data.submitting) {
        this.setData({ recognitionHint, remember: Boolean(recognitionHint) });
      }
    } catch (error) {
      if (!this.disposed) this.sameOwner();
    } finally {
      if (!this.disposed) this.setData({ recognitionHintLoading: false });
    }
  },

  sameOwner() {
    if (!this.owner || this.owner === billService.currentActorId()) return !this.data.blocked;
    this.attempt += 1;
    if (this.uploadTask) this.uploadTask.abort();
    this.uploadTask = null;
    this.photoSeq++;
    this.setData({ imagePath: '', recognitionHint: '', hintOpen: false, remember: false, submitting: false, blocked: true,
      qualityWarning: '', qualityOk: false, checking: false,
      errorMessage: '登录账号已变化，请重新打开页面' });
    return false;
  },

  onShow() {
    this.sameOwner();
  },

  onUnload() {
    this.disposed = true;
    this.photoSeq++;
    this.attempt += 1;
    if (this.uploadTask) this.uploadTask.abort();
  },

  chooseImage(sourceType) {
    if (this.choosing || this.data.submitting || !this.sameOwner()) return;
    this.choosing = true;
    wx.chooseMedia({
      count: 1, mediaType: ['image'], sourceType: [sourceType],
      success: (res) => {
        if (this.disposed || !this.sameOwner()) return;
        const file = res.tempFiles && res.tempFiles[0];
        if (!file || !file.tempFilePath) return;
        return this.checkPhoto(file);
      },
      fail: (error) => {
        if (this.disposed || !this.sameOwner() || /cancel/i.test(error.errMsg || '')) return;
        if (sourceType === 'camera' && /auth|authorize|permission|deny/i.test(error.errMsg || '')) {
          this.setData({ cameraDenied: true });
          return;
        }
        wx.showToast({ title: '无法获取照片，请重试', icon: 'none' });
      },
      complete: () => { this.choosing = false; }
    });
  },

  async checkPhoto(file) {
    const seq = ++this.photoSeq;
    if (file.size > 10 * 1024 * 1024) {
      this.setData({ imagePath: '', checking: false, qualityWarning: '', qualityOk: false,
        errorMessage: '图片超过 10 MB，请从相册选择较小的原图或分开拍摄。' });
      return;
    }
    this.setData({ imagePath: file.tempFilePath, checking: true, qualityWarning: '', qualityOk: false,
      cameraDenied: false, errorMessage: '', uploadProgress: 0 });
    const cancelled = () => this.disposed || seq !== this.photoSeq;
    const quality = await billService.checkOcrPhoto(file.tempFilePath, cancelled);
    if (cancelled() || !this.sameOwner()) return;
    const qualityWarning = quality === 'blur' ? '字迹可能模糊，建议拿稳手机重新拍清楚。'
      : quality === 'faint' ? '没看清字迹，请检查光线和拍摄距离。' : '';
    this.setData({ checking: false, qualityWarning, qualityOk: quality === 'ok' });
  },

  preview() {
    if (!this.sameOwner() || this.data.submitting) return;
    if (this.data.imagePath) wx.previewImage({ urls: [this.data.imagePath] });
    else this.takePhoto();
  },

  toggleHint() {
    if (!this.sameOwner() || this.data.submitting) return;
    this.setData({ hintOpen: !this.data.hintOpen }, () => {
      if (this.disposed) return;
      const target = this.data.hintOpen
        ? { selector: '.disclosure', offsetTop: -this.data.systemLayout.navHeight } : { scrollTop: 0 };
      wx.pageScrollTo({ ...target, duration: 180 });
    });
  },

  viewTasks() {
    if (this.data.submitting || !this.sameOwner()) return;
    const stack = getCurrentPages();
    const previous = stack[stack.length - 2];
    if (previous && previous.route === 'pages/ocr-tasks/index') safeBack();
    else wx.redirectTo({ url: '/pages/ocr-tasks/index',
      fail: () => wx.showToast({ title: '请从账本打开识别任务', icon: 'none' }) });
  },

  uploadStopped(errorMessage) {
    this.setData({ submitting: false, uploadProgress: 0, errorMessage });
    if (wx.pageScrollTo) wx.pageScrollTo({ scrollTop: 0, duration: 180 });
  },

  onRecognitionHintInput(event) {
    if (this.data.submitting || !this.sameOwner()) return;
    this.setData({ recognitionHint: event.detail.value, remember: !!this.explicitRemember });
    this.recognitionHintEdited = true;
  },

  toggleRemember(event) {
    if (this.data.submitting || !this.sameOwner()) return;
    this.explicitRemember = event.detail.value;
    this.setData({ remember: event.detail.value });
  },

  async createTask(imagePath) {
    if (this.choosing || this.data.checking || this.data.submitting || this.data.recognitionHintLoading || !this.sameOwner()) return;
    this.uploadTask = null;
    const attempt = (this.attempt || 0) + 1;
    this.attempt = attempt;
    const cancelled = () => this.disposed || attempt !== this.attempt;
    this.setData({ submitting: true, errorMessage: '', uploadProgress: 0 });
    try {
      const task = await billService.createOcrTask(imagePath, {
        owner: this.owner, cancelled, remember: this.data.remember,
        recognitionHint: String(this.data.recognitionHint || '').trim(),
        onProgress: progress => {
          if (!cancelled()) this.setData({ uploadProgress: Math.max(0, Math.min(100, progress)) });
        },
        onTaskCreated: request => {
          if (cancelled()) request.abort();
          else this.uploadTask = request;
        }
      });
      if (cancelled() || !this.sameOwner()) return;
      wx.redirectTo({ url: '/pages/ocr-review/index?id=' + encodeURIComponent(task.id),
        fail: () => { if (!cancelled()) wx.reLaunch({ url: '/pages/ocr-tasks/index' }); } });
    } catch (error) {
      if (cancelled() || !this.sameOwner()) return;
      this.uploadStopped(uploadFailure(error));
    } finally {
      if (!cancelled()) this.uploadTask = null;
    }
  },

  primaryAction() {
    if (this.data.imagePath) return this.createTask(this.data.imagePath);
    this.takePhoto();
  },

  takePhoto() {
    this.chooseImage('camera');
  },

  chooseFromAlbum() {
    this.chooseImage('album');
  },

  cancelUpload() {
    if (!this.data.submitting) return;
    this.attempt += 1;
    if (this.uploadTask) this.uploadTask.abort();
    this.uploadTask = null;
    this.uploadStopped('已停止上传。如服务器已受理，请在识别任务中查看。');
  },

  openSettings() {
    wx.openSetting({ success: result => {
      if (!this.disposed && result.authSetting && result.authSetting['scope.camera']) {
        this.setData({ cameraDenied: false });
      }
    } });
  },

  back() {
    if (!this.data.submitting) safeBack();
  }
}));
