// One index per open task. No cross-account cache or extra suggestion requests.
const groups = { shipper: 'shipper', from: 'place', to: 'place', vehicleCargo: 'vehicleCargo' };
const names = { shipper: '姓名', from: '始发地', to: '目的地', vehicleCargo: '车型或货物' };

function normalized(value) {
  const s = String(value || '').trim();
  return (s.normalize ? s.normalize('NFKC') : s).replace(/\s+/g, '').toLowerCase();
}

function vocabulary() {
  const lists = { shipper: new Map(), place: new Map(), vehicleCargo: new Map() };
  const ordered = {};
  function add(bill) {
    for (const field of Object.keys(groups)) {
      const text = String(bill[field] || '').trim();
      const key = normalized(text);
      if (!key || text.length > (groups[field] === 'place' ? 64 : 120)) continue;
      const list = lists[groups[field]];
      const item = list.get(key) || { key, text, count: 0, date: '' };
      item.count++;
      if (bill.date > item.date) {
        item.date = bill.date;
        item.text = text;
      }
      list.set(key, item);
      delete ordered[groups[field]];
    }
  }

  function choices(field, row, rows = []) {
    const group = groups[field];
    if (!group) return [];
    if (!ordered[group]) {
      ordered[group] = Array.from(lists[group].values()).sort((a, b) =>
        b.count - a.count || b.date.localeCompare(a.date));
    }
    const current = normalized(row[field]);
    const other = field === 'from' ? row.to : field === 'to' ? row.from : '';
    const blocked = normalized(other);
    const prefix = [];
    const similar = [];
    const common = [];
    function offer(key, text) {
      if (!key || key === blocked) return;
      const picks = key.startsWith(current) ? prefix : key[0] === current[0] ? similar : common;
      if (picks.length < 3) picks.push(text);
    }
    for (const { key, text } of ordered[group]) {
      if (prefix.length === 3) break;
      offer(key, text);
    }
    const seen = new Set();
    for (const other of rows) {
      if (other.id === row.id || !other.checked || other.pending || other.skipped || other.needsDecision) continue;
      for (const column of group === 'place' ? ['from', 'to'] : [field]) {
        const text = String(other[column] || '').trim();
        const key = normalized(text);
        if (!seen.has(key) && !lists[group].has(key)) offer(key, text);
        seen.add(key);
      }
    }
    return prefix.concat(similar, common).slice(0, 3);
  }

  function isCargo(value) {
    return lists.vehicleCargo.has(value) && !lists.place.has(value);
  }

  return { add, choices, isCargo };
}

// Suggest a swap only, never infer a location from the vehicle name.
const machine = /(?:挖掘机|挖机|装载机|铲车|叉车|吊车|推土机|压路机|泵车|随车吊|拖车|半挂车|平板车|高栏车|厢式车|厢车|冷藏车|货车|自卸车|搅拌车|板车|罐车)$/;

function suspectedSwap(row, history) {
  const cargo = normalized(row.vehicleCargo);
  if (!cargo || machine.test(cargo)) return '';
  const known = value => history && history.isCargo && history.isCargo(value);
  if (known(cargo)) return '';
  const matches = ['from', 'to'].filter(field => {
    const place = normalized(row[field]);
    return place && place !== cargo && (machine.test(place) || known(place));
  });
  return matches.length === 1 ? matches[0] : '';
}

module.exports = { normalized, vocabulary, suspectedSwap, names };
