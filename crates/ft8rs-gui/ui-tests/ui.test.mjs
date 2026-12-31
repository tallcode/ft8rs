import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import test from 'node:test'
import { clean, committedGrid, frequency } from '../ui/fields.js'
import { slotProgress } from '../ui/slot.js'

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
  assert.equal(frequency('3500'), '3500')
  assert.equal(frequency(5000), '5000')
  assert.equal(frequency(5001), '5000')
  assert.equal(frequency('abc'), '0')
})

test('incomplete grids stay editable and never replace a valid grid on blur', () => {
  for (const name of ['mygrid', 'hisgrid']) {
    for (const draft of [
      'P',
      'PM',
      'PM0',
      'ZZ99',
      'AS10',
      'RR73',
      '9999',
      '#?',
    ])
      assert.equal(committedGrid(clean(name, draft), 'LG89'), 'LG89')
    for (const valid of ['', 'aa00', 'pm95', 'rr99'])
      assert.equal(committedGrid(clean(name, valid), 'LG89'), valid.toUpperCase())
  }
})

test('pasted RX is checked as a whole before clamping', () => {
  const commit = text => frequency(clean('nfqso', text), '1430')
  assert.equal(commit('10000'), '5000')
  assert.equal(commit('-100'), '0')
  assert.equal(commit(' 1425.9 '), '1426')
  assert.equal(commit('12x34'), '1430')
  assert.equal(commit(''), '0')
})

test('slot progress follows UTC through half slots, mode changes and midnight', () => {
  const midnight = Date.UTC(2026, 11, 31)
  assert.deepEqual(slotProgress('FT8', midnight - 1), { elapsed: 14.9, duration: 15 })
  assert.deepEqual(slotProgress('FT4', midnight - 1), { elapsed: 7.4, duration: 7.5 })
  assert.deepEqual(slotProgress('FT8', midnight), { elapsed: 0, duration: 15 })
  assert.deepEqual(slotProgress('FT8', midnight + 7500), { elapsed: 7.5, duration: 15 })
  assert.deepEqual(slotProgress('FT4', midnight + 7500), { elapsed: 0, duration: 7.5 })
  assert.deepEqual(slotProgress('FT4', midnight + 16370), { elapsed: 1.3, duration: 7.5 })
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
  assert.match(tokens, /:root\s*\{\s*color-scheme:\s*light/)
  assert.match(tokens, /:root\[data-theme="dark"\]\s*\{\s*color-scheme:\s*dark/)
})

test('the shared window bridge follows the system only in automatic mode', async (t) => {
  const systemDark = new EventTarget()
  systemDark.matches = true
  const root = { dataset: {} }
  let channel
  globalThis.document = { documentElement: root }
  globalThis.window = {
    __TAURI__: {
      core: {
        Channel: class {},
        invoke(kind, args) {
          if (kind === 'connect')
            channel = args.onChange
        },
      },
    },
    dispatchEvent() {},
    matchMedia(query) {
      assert.equal(query, '(prefers-color-scheme: dark)')
      return systemDark
    },
  }
  t.after(() => {
    delete globalThis.window
    delete globalThis.document
  })
  const { connect } = await import('../ui/bridge.js')
  assert.equal(root.dataset.theme, 'dark')
  const rendered = []
  await connect(() => rendered.push(root.dataset.theme))
  const set = theme => channel.onmessage({
    state: { theme },
  })
  const changeSystem = (dark) => {
    systemDark.matches = dark
    systemDark.dispatchEvent(new Event('change'))
  }
  set('dark')
  changeSystem(false)
  assert.equal(root.dataset.theme, 'dark')
  set('light')
  changeSystem(true)
  assert.equal(root.dataset.theme, 'light')
  set('auto')
  assert.equal(root.dataset.theme, 'dark')
  changeSystem(false)
  channel.onmessage({ table: {} })
  assert.deepEqual(rendered, ['dark', 'light', 'dark', 'light'])
})

test('the main window loads no settings, credits or remote assets', () => {
  assert.doesNotMatch(source('index.html') + source('main.js'), /dialogs\.(js|css)|https?:\/\//)
  for (const file of ['index.html', 'panel.html']) {
    for (const [, resource] of source(file).matchAll(/(?:src|href)="([^"]+)"/g)) {
      assert.ok(source(resource).length > 0)
    }
  }
})
