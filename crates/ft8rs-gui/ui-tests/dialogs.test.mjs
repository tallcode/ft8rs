import assert from 'node:assert/strict'
import test from 'node:test'
import { audioLevel, Credits, deviceChoices, modelActions, Settings } from '../ui/dialogs.js'
import { clean } from '../ui/fields.js'
import { Toolbar } from '../ui/toolbar.js'

// Inspect the same Preact nodes used in the WebView, stopping at the editor
// boundary where Preact owns text selection and draft state.
function nodes(tree) {
  if (Array.isArray(tree))
    return tree.flatMap(nodes)
  if (tree == null || typeof tree === 'boolean')
    return []
  if (typeof tree === 'string' || typeof tree === 'number') {
    return [
      String(tree),
    ]
  }
  if (typeof tree.type === 'function' && tree.type.name !== 'Editor')
    return nodes(tree.type(tree.props))
  return [
    tree,
    ...nodes(tree.props.children),
  ]
}
function renderPage(tab, prefs = {}, changes = {}) {
  const state = {
    tab,
    prefs,
    update: {},
    nn: {},
    devices: [],
    clock: {},
    ...changes,
  }
  const sent = []
  const t = (en, zh) => state.zh ? zh : en
  const view = nodes(Settings({
    state,
    t,
    send: (...args) => sent.push(args),
  }))
  return {
    sent,
    text: view.filter(x => typeof x === 'string').join(' '),
    fields: view.filter(x => x.props?.name).map(x => x.props.name),
    find: props => view.find(el => Object.entries(props).every(([k, v]) => el.props?.[k] === v))?.props,
    tabs: view.filter(x => x.props?.role === 'tab'),
  }
}

test('station editors preserve portable callsign syntax and filter each grid position', () => {
  assert.equal(clean('mycall', 'k8vaR/P'), 'K8VAR/P')
  assert.equal(clean('mygrid', '-3l?g8x96'), 'LG89')
  assert.equal(clean('mygrid', 'pm'), 'PM')
  assert.equal(clean('udp_host', 'my.Host'), 'my.Host')
})

test('toolbar and settings use the same indicator on labelled native selects', () => {
  const prefs = {
    mode: 'FT8',
    profile: 'hybrid',
    mycall: 'K8VAR',
    language: 'auto',
    input_channel: 'mono',
  }
  const state = {
    prefs,
    update: {},
    nn: {},
    devices: [],
    clock: {},
  }
  const sent = []
  const send = (...args) => sent.push(args)
  const parts = [
    Toolbar({ prefs, send, platform: 'windows' }),
    ...['general', 'audio', 'decode'].map(tab => Settings({
      state: { ...state, tab },
      t: en => en,
      send,
    })),
  ]
  const view = nodes(parts)
  const labels = view.filter(el => el.type === 'label' && el.props.class?.split(' ').includes('picker'))
  const selects = labels.map((label) => {
    const children = [label.props.children].flat()
    const select = children.find(child => child?.type === 'select')
    assert.ok(select?.props['aria-label'] || children.some(child => child?.type === 'span'))
    return select.props
  })
  assert.equal(selects.length, view.filter(el => el.type === 'select').length)
  assert.deepEqual(selects.map(s => s.name), [
    'mode',
    'profile',
    'language',
    'selected_device',
    'input_channel',
    'profile',
  ])
  const device = selects.find(s => s.name === 'selected_device')
  device.onPointerDown()
  device.onChange({
    currentTarget: { value: 'id:usb' },
  })
  assert.deepEqual(sent, [
    ['refresh_devices'],
    [
      'edit',
      { selected_device: 'id:usb' },
    ],
  ])
})

test('the audio picker distinguishes duplicate labels by stable id and keeps unavailable selections', () => {
  const devices = [
    {
      id: 'first',
      name: 'USB',
      host: 'CoreAudio',
      index: 2,
    },
    {
      id: 'second',
      name: 'USB',
      host: 'CoreAudio',
      index: 4,
    },
    {
      id: 'third',
      name: 'DAX Audio RX 1 (FlexRadio Systems DAX Audio)',
      host: 'Test',
      index: 7,
    },
  ]
  const choices = deviceChoices(devices, 'id:detached', 'Default')
  assert.deepEqual(choices[0], ['', 'Default'])
  assert.equal(choices[1][1], 'USB (CoreAudio, #2)')
  assert.equal(choices[2][0], 'id:second')
  assert.equal(choices[3][1], devices[2].name)
  assert.deepEqual(choices.at(-1), ['id:detached', 'id:detached', true])
  assert.equal(deviceChoices(devices, 'id:first', 'Default').length, 4)
  assert.deepEqual(audioLevel(0.5, true), ['success', '-6.0 dBFS'])
  assert.match(audioLevel(1, false)[1], /near clipping/)
  assert.match(audioLevel(0, true)[1], /静音/)
  assert.equal(audioLevel(0.001, true)[0], 'danger')
  assert.equal(audioLevel(null, false)[0], '')
})

test('the input meter follows the main window and clears late capture events after stop', () => {
  for (const zh of [false, true]) {
    const audio = (status, input_peak) => renderPage('audio', {}, {
      zh,
      status,
      input_peak,
      capture_xruns: 1,
    })
    const label = {
      'aria-label': zh ? '输入电平' : 'Input level',
    }
    for (const status of ['idle', 'error']) {
      const page = audio(status, 0.5)
      const meter = page.find(label)
      assert.equal(meter.value, -90)
      assert.equal(meter['aria-valuetext'], status === 'idle'
        ? (zh ? '未监听' : 'Not monitoring')
        : (zh ? '已停止' : 'Stopped'))
      assert.doesNotMatch(page.text, /start monitoring|开始监听|monitoring continues|监听继续|dBFS/i)
    }
    for (const status of ['aligning', 'monitoring']) {
      assert.equal(audio(status, null).find(label)['aria-valuetext'], zh ? '等待音频' : 'Waiting for audio')
      assert.match(audio(status, 0).text, zh ? /静音/ : /silent/)
      const live = audio(status, 0.5)
      assert.equal(live.find(label).value.toFixed(1), '-6.0')
      assert.match(live.text, /-6.0 dBFS/)
      assert.match(live.text, zh ? /监听继续/ : /monitoring continues/)
    }
  }
})

test('all eight settings tabs expose the previous preference keys in both languages', () => {
  const fields = {
    general: ['mycall', 'mygrid', 'language'],
    audio: ['selected_device', 'input_channel'],
    decode: [
      'profile',
      'swl',
      'hybrid_callsign_filter',
      'hybrid_nn',
    ],
    frequency: ['nfa', 'nfb'],
    compare: [
      'udp_in_on',
      'udp_in_host',
      'udp_in_port',
      'udp_in_tol',
    ],
    output: ['udp_on', 'udp_host', 'udp_port'],
    advanced: ['hide_hash', 'hide_contest', 'hide_telemetry'],
    updates: [],
  }
  for (const [tab, expected] of Object.entries(fields)) {
    for (const zh of [true, false]) {
      const page = renderPage(tab, { mode: 'FT8', profile: 'hybrid' }, { zh })
      assert.equal(page.tabs.length, 8)
      assert.deepEqual(page.fields, expected)
      assert.equal(page.find({ id: `tab-${tab}` })['aria-selected'], true)
      page.find({ id: 'tab-audio' }).onClick()
      assert.deepEqual(page.sent, [
        ['tab', 'audio'],
      ])
      assert.match(page.text, zh ? /检查更新/ : /Check for updates/)
    }
  }
  assert.match(renderPage('frequency', {}, { validation: 'Invalid range' }).text, /Invalid range/)
})

test('the mutually exclusive FT4 and DX choices are disabled in both directions', () => {
  const dx = renderPage('decode', { mode: 'FT8', profile: 'dx' })
  assert.equal(dx.find({ children: 'FT4' }).disabled, true)
  assert.deepEqual(dx.fields, ['profile'])
  const ft4 = renderPage('decode', { mode: 'FT4', profile: 'hybrid' })
  assert.equal(ft4.find({ value: 'dx' }).disabled, true)
  assert.equal(ft4.find({ value: 'wsjtx-plus' }).disabled, false)
  assert.ok(ft4.fields.includes('hybrid_experiment'))
  assert.ok(!ft4.fields.includes('hybrid_nn'))
  assert.equal(renderPage('advanced', { profile: 'dx' }).find({ name: 'hide_hash' }).disabled, true)
})

test('verified is a passive status distinct from the model source link', () => {
  const prefs = { mode: 'FT8', profile: 'hybrid' }
  for (const zh of [false, true]) {
    const page = renderPage('decode', prefs, {
      zh,
      nn: { status: 'Ready', callsign_ready: true },
    })
    assert.match(page.text, zh ? /校验通过/ : /Verified/)
    const status = page.find({ class: 'dlg-verified', role: 'status' })
    assert.ok(status && !status.onClick)
    page.find({ class: 'dlg-link' }).onClick()
    assert.deepEqual(page.sent, [
      ['link', 'nn'],
    ])
  }
  for (const nn of [
    { status: 'MainOnly' },
    { status: 'Ready', busy: true },
    { status: 'Ready', error: 'Failed' },
  ]) {
    assert.equal(renderPage('decode', prefs, { nn }).find({ class: 'dlg-verified' }), undefined)
  }
})

test('a verified standalone main model permits NN but still offers repair', () => {
  assert.deepEqual(modelActions('Ready'), { usable: true, repair: false, download: false })
  assert.deepEqual(modelActions('MainOnly'), { usable: true, repair: true, download: true })
  for (const status of ['Missing', 'Invalid']) assert.equal(modelActions(status).usable, false)
  const prefs = { mode: 'FT8', profile: 'hybrid' }
  const main = renderPage('decode', prefs, {
    nn: { status: 'MainOnly', callsign_ready: false },
  })
  assert.equal(main.find({ name: 'hybrid_callsign_filter' }).disabled, true)
  assert.equal(main.find({ name: 'hybrid_nn' }).disabled, false)
  main.find({ children: 'Repair models' }).onClick()
  assert.deepEqual(main.sent, [
    ['download_nn'],
  ])
  assert.match(renderPage('decode', prefs, {
    nn: { busy: true },
  }).text, /Downloading/)
})

test('a failed recheck keeps available downloads and suppresses stale current status', () => {
  const update = { status: 'Available', latest: '1.2.3', error: 'Network' }
  const page = renderPage('updates', {}, { update })
  assert.match(page.text, /Could not reach/)
  page.find({ children: 'Download' }).onClick()
  assert.deepEqual(page.sent, [
    ['link', 'download'],
  ])
  update.status = 'Current'
  assert.doesNotMatch(renderPage('updates', {}, { update }).text, /You have the latest/)
})

test('About sends trusted link ids and exposes the complete Rust-provided notice', () => {
  const sent = []
  const about = {
    attributions: [
      { name: 'WSJT-X', url: 'ignored' },
    ],
    libraries: [],
    notice: 'Verbatim copyright text\nsecond line',
  }
  const view = dialog => nodes(Credits({
    state: { dialog, about },
    send: (...args) => sent.push(args),
  }))
  const credits = view('about')
  credits.find(x => x.props?.children === 'WSJT-X').props.onClick()
  credits.find(x => x.props?.children === 'WSJT-X copyright notice').props.onClick()
  assert.deepEqual(sent, [
    ['link', 'attribution-0'],
    ['dialog', 'copyright'],
  ])
  assert.ok(view('copyright').includes(about.notice))
})
