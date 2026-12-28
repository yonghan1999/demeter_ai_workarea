const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { page } = require('./ocr-fixture');

test('the WeChat compiler can collect review modules before Page registration', () => {
  const folder = path.join(__dirname, '../pages/ocr-review');
  const code = fs.readFileSync(path.join(folder, 'index.js'), 'utf8');
  // Node loads inline spread imports that the WeChat dependency collector can miss.
  const imports = code.slice(0, code.indexOf('Page('));
  const modules = [...imports.matchAll(/^const \w+ = require\(['"](\.\/\w+)['"]\)/gm)].map(match => match[1]);
  for (const name of ['./entries', './editor', './source']) {
    assert.ok(modules.includes(name), 'missing top-level import for ' + name);
    assert.ok(fs.existsSync(path.join(folder, name + '.js')));
  }
  assert.doesNotMatch(code, /\.\.\.\s*require\(/);
});

test('every registered page has loadable dependencies and matching event handlers', () => {
  const pages = JSON.parse(fs.readFileSync(path.join(__dirname, '../app.json'), 'utf8')).pages;
  for (const route of pages) {
    const name = path.basename(path.dirname(route));
    const model = page(name);
    const folder = path.join(__dirname, '../pages', name);
    const code = fs.readFileSync(path.join(folder, 'index.js'), 'utf8');
    assert.doesNotMatch(code, /\.\.\.\s*require\(/, name);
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
