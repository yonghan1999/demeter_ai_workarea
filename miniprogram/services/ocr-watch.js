const { nextDelay } = require('../utils/ocr-state');

// Keep terminal items in memory. Rotate through up to four live tasks per
// round so that a large queue cannot monopolize the user request budget.
module.exports = function watch(service, { unread = false, update, error }) {
  let owner = service.currentActorId();
  let tasks;
  let timer;
  let stopped = false;
  let failures = 0;
  let offset = 0;

  function stop() {
    stopped = true;
    clearTimeout(timer);
  }

  function current() {
    if (stopped) return false;
    if (!owner || owner === service.currentActorId()) return true;
    stop();
    error({ code: 'AUTH_IDENTITY_CHANGED' });
    return false;
  }

  async function round() {
    if (!current()) return;
    try {
      if (!tasks) {
        const options = { includeResults: false, includeUnfinished: true };
        tasks = unread ? await service.listUnreadOcrTasks(options) : await service.listOcrTasks(options);
        if (!current()) return;
        owner = owner || service.currentActorId();
        if (tasks.some(task => task.owner && task.owner !== owner)) {
          stop();
          error({ code: 'AUTH_IDENTITY_CHANGED' });
          return;
        }
      } else {
        const active = tasks.filter(task => task.status === 'processing');
        for (let i = 0; i < Math.min(active.length, 4); i += 1) {
          const task = active[offset++ % active.length];
          let result;
          try {
            result = await service.getOcrTask(task.id, { owner, summary: true });
          } catch (failure) {
            if (![404, 410].includes(failure.statusCode)) throw failure;
            // A missing task must not stop progress updates for other uploads.
            result = { ...task, status: 'unavailable' };
          }
          if (!current()) return;
          tasks[tasks.indexOf(task)] = result;
        }
      }
      if (!unread) {
        try {
          await service.markOcrTasksViewed(tasks);
        } catch (markError) {
          // The badge is best effort. Never hide tasks if device storage is full.
          if (markError.code === 'AUTH_IDENTITY_CHANGED') throw markError;
        }
      }
      if (!current()) return;
      failures = 0;
      update(tasks);
      if (tasks.some(t => t.status === 'processing')) timer = setTimeout(round, nextDelay(null, 0));
    } catch (failure) {
      if (!current()) return;
      error(failure);
      if (failure.code === 'AUTH_IDENTITY_CHANGED' || [400, 401, 403, 404].includes(failure.statusCode)) return;
      if (tasks || failure.statusCode === 429) timer = setTimeout(round, nextDelay(failure, ++failures));
    }
  }

  return { stop, start: round };
};
