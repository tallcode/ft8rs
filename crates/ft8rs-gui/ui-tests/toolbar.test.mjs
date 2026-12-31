import assert from 'node:assert/strict'
import test from 'node:test'
import { Picker, pickerView } from '../ui/picker.js'
import { Toolbar } from '../ui/toolbar.js'

function mount(platform, developer, options = {}) {
  const sent = []
  const items = []
  function visit(node) {
    if (Array.isArray(node))
      return node.forEach(visit)
    if (!node?.props)
      return
    if (node.type === Picker)
      return visit(pickerView(node.props, null))
    if (typeof node.type === 'function')
      return visit(node.type(node.props))
    items.push(node.props)
    visit(node.props.children)
  }
  visit(Toolbar({
    ...options,
    platform,
    developer,
    prefs: { mode: 'FT8', profile: 'dx', mycall: 'K8VAR' },
    win: {
      close: () => sent.push('close'),
      minimize: () => sent.push('minimize'),
    },
    send: (...args) => sent.push(args),
  }))
  return {
    sent,
    classes: items.map(item => item.class),
    byClass: name => items.find(item => item.class === name),
    byText: text => items.find(item => item.children === text),
  }
}

test('windows has two caption controls and retains About and Settings without a menu bar', () => {
  const { sent, byClass } = mount('windows')
  for (const name of ['minimize', 'brand', 'gear', 'close']) byClass(name).onClick()
  assert.deepEqual(sent, [
    'minimize',
    ['dialog', 'about'],
    ['dialog', 'settings'],
    'close',
  ])
  assert.equal(byClass('developer'), undefined)
  assert.equal(mount('macos').byClass('caption'), undefined)
})

test('the settings gear shows an update dot without changing its action', () => {
  for (const zh of [false, true]) {
    const current = mount('windows', null, { zh, update_available: false })
    assert.equal(current.byClass('update-dot'), undefined)
    assert.equal(current.byClass('gear')['aria-label'], zh ? '设置' : 'Settings')
    const available = mount('windows', null, { zh, update_available: true })
    assert.ok(available.byClass('update-dot'))
    const gear = available.byClass('gear')
    assert.equal(gear['aria-label'], zh ? '设置（有更新）' : 'Settings (update available)')
    gear.onClick()
    assert.deepEqual(available.sent, [
      ['dialog', 'settings'],
    ])
  }
})

test('right-hand controls follow the callsign, with Windows close at the far edge', () => {
  const right = [
    'station-id',
    'developer',
    'gear',
    'minimize',
    'close',
  ]
  for (const platform of ['macos', 'windows']) {
    const { classes } = mount(platform, { active: false, can_save: false })
    assert.deepEqual(classes.filter(name => right.includes(name)), platform === 'windows'
      ? right
      : right.slice(0, 3))
  }
})

test('developer dropdown follows the same collection and save state on both platforms', () => {
  for (const platform of ['windows', 'macos']) {
    for (const active of [false, true]) {
      const view = mount(platform, { active, can_save: active })
      assert.equal(view.byClass('developer')['data-tauri-drag-region'], 'false')
      assert.equal(view.byText('Collect Debug Information')['aria-pressed'], active)
      assert.equal(view.byText('Save Debug Information').disabled, !active)
      const menu = {
        open: true,
        querySelector: () => ({
          focus() {},
        }),
      }
      view.byText('Collect Debug Information').onClick({
        currentTarget: {
          closest: () => menu,
        },
      })
      assert.equal(menu.open, false)
      assert.deepEqual(view.sent, [
        ['debug:collect'],
      ])
    }
  }
})
