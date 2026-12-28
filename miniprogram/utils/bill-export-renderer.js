const { money } = require('./format');

const PAGE_WIDTH = 1684;
const PAGE_HEIGHT = 1190;
const MARGIN = 76;
const CONTENT_WIDTH = PAGE_WIDTH - MARGIN * 2;
const HEADER_HEIGHT = 72;
const ROW_HEIGHT = 72;

const COLORS = {
  ink: '#121d36',
  muted: '#5c6a80',
  line: '#e3e8ef',
  soft: '#f3f6fa',
  blue: '#244fe5'
};

const COLUMNS = [
  { key: 'code', label: '账单号', width: 296 },
  { key: 'shipper', label: '托运人', width: 186 },
  { key: 'vehicleCargo', label: '车型', width: 165 },
  { key: 'date', label: '运输日期', width: 183 },
  { key: 'route', label: '运输路线', width: 210 },
  { key: 'amount', label: '应付金额', width: 164, numeric: true },
  { key: 'paidAmount', label: '已支付', width: 164, numeric: true },
  { key: 'outstandingAmount', label: '待支付', width: 164, numeric: true }
];

function text(value) {
  return String(value || '-');
}

function wrapText(ctx, value, maxWidth, maxLines = 2) {
  const source = text(value);
  const lines = [];
  let line = '';
  Array.from(source).forEach((character) => {
    const candidate = line + character;
    if (!line || ctx.measureText(candidate).width <= maxWidth) {
      line = candidate;
    } else {
      lines.push(line);
      line = character;
    }
  });
  if (line) lines.push(line);
  if (lines.length <= maxLines) return lines;

  const result = lines.slice(0, maxLines);
  let last = result[maxLines - 1];
  while (last && ctx.measureText(`${last}…`).width > maxWidth) {
    last = last.slice(0, -1);
  }
  result[maxLines - 1] = `${last}…`;
  return result;
}

function label(ctx, value, x, y, size, color = COLORS.ink, align = 'left', width, bold = false) {
  ctx.font = (bold ? 'bold ' : '') + size + 'px sans-serif';
  ctx.fillStyle = color;
  ctx.textAlign = align;
  if (width) ctx.fillText(value, x, y, width);
  else ctx.fillText(value, x, y);
}

function line(ctx, y) {
  ctx.fillStyle = COLORS.line;
  ctx.fillRect(MARGIN, y, CONTENT_WIDTH, 2);
}

function drawTableHeader(ctx, y) {
  ctx.fillStyle = COLORS.ink;
  ctx.fillRect(MARGIN, y, CONTENT_WIDTH, HEADER_HEIGHT);
  let x = MARGIN;
  COLUMNS.forEach(column => {
    const start = column.numeric ? x + column.width - 14 : x + 14;
    label(ctx, column.label, start, y + HEADER_HEIGHT / 2, 26, '#fff', column.numeric ? 'right' : 'left');
    x += column.width;
  });
}

function drawRows(ctx, bills, y) {
  bills.forEach((bill, index) => {
    const top = y + index * ROW_HEIGHT;
    const values = {
      ...bill,
      date: text(bill.date).replace(/-/g, '.'),
      route: text(bill.from) + ' → ' + text(bill.to),
      outstandingAmount: (Math.round(bill.amount * 100) - Math.round((bill.paidAmount || 0) * 100)) / 100
    };
    let x = MARGIN;
    COLUMNS.forEach(column => {
      const value = values[column.key];
      const mid = top + ROW_HEIGHT / 2;
      if (column.numeric) {
        // Never truncate a monetary amount, even at the maximum supported fare.
        label(ctx, money(value).slice(1), x + column.width - 14, mid, 25,
          COLORS.ink, 'right', column.width - 22, true);
      } else {
        const size = column.key === 'code' ? 22 : 24;
        ctx.font = size + 'px sans-serif';
        const lines = wrapText(ctx, value, column.width - 24);
        lines.forEach((part, i) => {
          label(ctx, part, x + 14, mid + (i - (lines.length - 1) / 2) * 28, size);
        });
      }
      x += column.width;
    });
    line(ctx, top + ROW_HEIGHT);
  });
}

function drawSummary(ctx, summary) {
  const width = CONTENT_WIDTH / 3;
  ctx.fillStyle = COLORS.soft;
  ctx.fillRect(MARGIN, 195, CONTENT_WIDTH, 165);
  [
    ['应付合计', summary.totalAmount],
    ['已支付', summary.paidAmount],
    ['待支付', summary.outstandingAmount]
  ].forEach(([title, amount], index) => {
    const x = MARGIN + 32 + width * index;
    label(ctx, title, x, 235, 28, COLORS.muted);
    label(ctx, money(amount), x, 298, 48, index === 2 ? COLORS.blue : COLORS.ink, 'left', width - 56, true);
  });
}

function drawPage(ctx, page) {
  ctx.clearRect(0, 0, PAGE_WIDTH, PAGE_HEIGHT);
  ctx.fillStyle = '#fff';
  ctx.fillRect(0, 0, PAGE_WIDTH, PAGE_HEIGHT);
  ctx.fillStyle = COLORS.blue;
  ctx.fillRect(0, 0, PAGE_WIDTH, 15);
  ctx.textBaseline = 'middle';
  label(ctx, '运输对账单', MARGIN, 100, 60, COLORS.ink, 'left', 600, true);
  label(ctx, '对账日期    ' + text(page.generatedDate).replace(/-/g, '.'),
    PAGE_WIDTH - MARGIN, 108, 30, COLORS.muted, 'right');

  const first = page.pageIndex === 0;
  if (first) drawSummary(ctx, page.summary);
  const tableTop = first ? 482 : 246;
  label(ctx, '账单明细     /     ' + page.totalCount + ' 笔', MARGIN, tableTop - 58, 32, COLORS.ink, 'left', 650, true);
  drawTableHeader(ctx, tableTop);
  drawRows(ctx, page.bills, tableTop + HEADER_HEIGHT);

  line(ctx, 1064);
  label(ctx, '本对账单由 Demeter 生成', MARGIN, 1110, 27, COLORS.muted);
  label(ctx, (page.pageIndex + 1) + '   /   ' + page.totalPages, PAGE_WIDTH - MARGIN, 1110, 27, COLORS.muted, 'right');
}

function rowsPerPage(pageIndex) {
  return pageIndex === 0 ? 7 : 10;
}

function pageCount(total) {
  if (total <= rowsPerPage(0)) return 1;
  return 1 + Math.ceil((total - rowsPerPage(0)) / rowsPerPage(1));
}

function renderPages(canvas, data, onProgress, onImage = () => {}, shouldCancel = () => false) {
  const ctx = canvas.getContext('2d');
  canvas.width = PAGE_WIDTH;
  canvas.height = PAGE_HEIGHT;
  const imagePaths = [];
  let cursor = 0;
  let pageIndex = 0;
  const totalPages = pageCount(data.bills.length);

  return new Promise((resolve, reject) => {
    const next = () => {
      try {
        if (shouldCancel()) throw new Error('导出已取消');
        const limit = rowsPerPage(pageIndex);
        const bills = data.bills.slice(cursor, cursor + limit);
        const isLast = cursor + bills.length >= data.bills.length;
        drawPage(ctx, { ...data, bills, pageIndex, totalPages });
        wx.canvasToTempFilePath({
          canvas,
          x: 0,
          y: 0,
          width: PAGE_WIDTH,
          height: PAGE_HEIGHT,
          destWidth: PAGE_WIDTH,
          destHeight: PAGE_HEIGHT,
          fileType: 'jpg',
          quality: 0.92,
          success: (result) => {
            imagePaths.push(result.tempFilePath);
            try {
              onImage(result.tempFilePath);
              if (shouldCancel()) throw new Error('导出已取消');
              onProgress(pageIndex + 1, totalPages);
              if (isLast) {
                resolve(imagePaths);
                return;
              }
              cursor += bills.length;
              pageIndex += 1;
              next();
            } catch (error) {
              reject(error);
            }
          },
          fail: reject
        });
      } catch (error) {
        reject(error);
      }
    };
    next();
  });
}

module.exports = {
  PAGE_WIDTH,
  PAGE_HEIGHT,
  renderPages
};
