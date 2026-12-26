const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { page } = require('./ocr-fixture');

test('capture and review paths bind existing handlers, including the editor and home ledger', () => {
  const pages = JSON.parse(fs.readFileSync(path.join(__dirname, '../app.json'), 'utf8')).pages;
  for (const name of ['ocr-camera', 'ocr-tasks', 'ocr-review', 'home', 'bill-form']) {
    assert.ok(pages.includes('pages/' + name + '/index'));
    const model = page(name);
    const folder = path.join(__dirname, '../pages', name);
    for (const file of fs.readdirSync(folder).filter(f => f.endsWith('.wxml'))) {
      const markup = fs.readFileSync(path.join(folder, file), 'utf8');
      const handlers = [...markup.matchAll(/\b(?:bind|catch):?[\w-]+="(\w+)"/g)];
      assert.ok(handlers.length, name + '/' + file);
      for (const [, method] of handlers) {
        assert.equal(typeof model[method], 'function', name + '/' + file + ' ' + method);
      }
    }
  }
});
