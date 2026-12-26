function nextDelay(error, failures) {
  const seconds = Number(error && error.retryAfter) || 0;
  return Math.max(seconds * 1000, Math.min(30000, 2000 * (2 ** Math.min(failures, 4))));
}

function needsReview(task) {
  if (task.merged) return false;
  // Older services omit counts. A known empty page can still be opened from
  // the task list, but must not hide a page with actual unfinished trips.
  if (task.status === 'completed') return task.remainingCount !== 0 || !!task.legacyReviewRequired;
  return task.status === 'failed' && task.remainingCount > 0;
}

function uploadFailure(error) {
  if (error.code === 'OCR_STORAGE_UNAVAILABLE') return '原图存储暂不可用，请稍后重试或先手动记账。';
  if (error.statusCode === 429) {
    const wait = error.retryAfter > 0 ? Math.ceil(error.retryAfter) + ' 秒后' : '稍后';
    return '上传较频繁，请' + wait + '用同一照片重试。';
  }
  if (error.statusCode === 413) return '图片过大，请从相册选择较小的原图或分开拍摄。';
  if (error.statusCode === 409) return '请先在识别任务中核对上一次上传的结果。';
  if (error.statusCode === 401 || error.statusCode === 403) return '登录已失效，请返回账本重新登录。';
  if (!error.statusCode || error.statusCode >= 500 || error.statusCode === 408) {
    return '暂时无法确认上传结果。请用同一照片重试，或在识别任务中查看。';
  }
  return /[\u4e00-\u9fff]/.test(error.message) ? error.message : '无法读取照片，请检查图片和说明后重试。';
}

function failureText(task) {
  if (!task.retained) return '原图已过保留期，请重新拍摄。';
  const messages = {
    OCR_PROVIDER_INVALID_INPUT: '图片无法识别，请拍清整页或从相册重新选择。',
    OCR_PROVIDER_QUOTA_EXCEEDED: '识别额度暂不可用，可以先手动记账。',
    OCR_PROVIDER_RETRYABLE: '识别服务暂时繁忙，稍后可以重试。',
    OCR_DOCUMENT_UNAVAILABLE: '暂时无法读取原图，请稍后重试或重新拍摄。',
    OCR_ATTEMPTS_EXHAUSTED: '识别多次中断，可以重新识别或手动录入。',
    OCR_INVALID_RESPONSE: '未能读完整页，请检查照片或手动录入。'
  };
  return messages[task.errorCode] || '未能识别照片，请重拍或手动录入。';
}

function expired(error) {
  return error.statusCode === 400 && /retention|过期|保留期/i.test(error.message);
}

module.exports = { nextDelay, needsReview, uploadFailure, failureText, expired };
