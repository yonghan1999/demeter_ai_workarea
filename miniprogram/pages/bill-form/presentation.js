const { money } = require('../../utils/format');

const LABELS = {
  shipper: '托运人', vehicleCargo: '车型', amount: '运费', date: '运输日期', from: '始发地', to: '目的地'
};

function today() {
  const now = new Date();
  return [now.getFullYear(), now.getMonth() + 1, now.getDate()]
    .map(part => String(part).padStart(2, '0')).join('-');
}

function dateLabel(value) {
  const [year, month, day] = String(value || '').split('-');
  return day ? year + ' 年 ' + Number(month) + ' 月 ' + Number(day) + ' 日' : '';
}

function amountLabel(value) {
  return /^\d+(?:\.\d{0,2})?$/.test(value) ? money(value).slice(1) : '';
}

function comparison(latest, draft) {
  const rows = Object.keys(LABELS).map(key => {
    const display = value => {
      if (value === null || value === undefined || value === '') return '未填写';
      return key === 'amount' && Number.isFinite(Number(value)) ? money(value) : String(value);
    };
    const local = display(draft.form[key]);
    const remote = display(latest[key]);
    return { key, label: LABELS[key], local, remote, changed: local !== remote };
  });
  const changes = rows.filter(row => row.changed);
  return {
    conflictLatestBill: latest,
    conflictRows: rows,
    conflictDraftText: changes.length
      ? '有变动的字段：' + changes.map(row => row.label).join('、')
      : '本机草稿与最新账单内容一致'
  };
}

function saveAction(form, edit, errors) {
  if (!form.amount || errors.amount) return { label: '填写运费', field: 'amount' };
  if (!form.shipper) return { label: '填写托运人', field: 'shipper' };
  if (!form.date) return { label: '选择运输日期', field: 'date' };
  if (!form.from) return { label: '填写始发地', field: 'from' };
  if (!form.to || errors.to) return { label: errors.to ? '重新选择目的地' : '填写目的地', field: 'to' };
  return { label: edit ? '保存修改' : '保存账单', field: '' };
}

module.exports = { today, dateLabel, amountLabel, comparison, saveAction };
