import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import test from 'node:test'
import { clean, frequency } from '../ui/fields.js'

const ui = new URL('../ui/', import.meta.url)
const source = file => readFileSync(new URL(file, ui), 'utf8')

test('both callsign fields keep only ASCII alphanumerics and portable separators', () => {
  for (const name of ['hiscall', 'mycall']) {
    assert.equal(clean(name, ' <ea8/dl1abc/p> '), 'EA8/DL1ABC/P')
    assert.equal(clean(name, 'b#g5_@a中tßv!'), 'BG5ATV')
    assert.equal(clean(name, ' Ａ９😊%?-+.\t\n'), '')
    assert.equal(clean(name, ''), '')
  }
})

test('receiver edits preserve portable callsigns, normalize grids and bound RX', () => {
  assert.equal(clean('hiscall', 'ea8/dl1abc/p'), 'EA8/DL1ABC/P')
  assert.equal(clean('hisgrid', '1L-g8x99'), 'LG89')
  assert.equal(frequency(-30), '0')
  assert.equal(frequency(3001), '3000')
  assert.equal(frequency('abc'), '0')
})

test('components reference defined semantic color roles, all literals live in tokens.css', () => {
  const files = readdirSync(ui).filter(file => file.endsWith('.css') && file !== 'tokens.css')
  const css = files.map(source).join('\n')
  const tokens = source('tokens.css')
  assert.doesNotMatch(css, /#[\da-f]{3,8}\b|\b(?:rgb|hsl|oklch|lab)a?\s*\(/i)
  for (const [, role] of css.matchAll(/var\((--[\w-]+)/g)) {
    if (!role.startsWith('--rx-'))
      assert.ok(tokens.includes(`${role}:`), role)
  }
  assert.doesNotMatch(css + tokens, /prefers-color-scheme|color-scheme:\s*dark/)
})
test('the main window loads no settings, credits or remote assets', () => {
  assert.doesNotMatch(source('index.html') + source('main.js'), /dialogs\.(js|css)|https?:\/\//)
  for (const file of ['index.html', 'panel.html']) {
    for (const [, resource] of source(file).matchAll(/(?:src|href)="([^"]+)"/g)) {
      assert.ok(source(resource).length > 0)
    }
  }
})
