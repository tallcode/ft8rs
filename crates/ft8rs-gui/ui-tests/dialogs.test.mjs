import assert from 'node:assert/strict'
import test from 'node:test'
import { audioLevel, deviceChoices } from '../ui/audio-settings.js'
import { DecoderPicker } from '../ui/decoder-picker.js'
import { Credits, modelActions, Settings, SettingsEditor } from '../ui/dialogs.js'
import { clean } from '../ui/fields.js'
import { Picker, pickerView } from '../ui/picker.js'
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
  if (tree.type === Picker) {
    return [
      tree,
      ...nodes(pickerView(tree.props, null)),
    ]
  }
  if (typeof tree.type === 'function' && tree.type !== SettingsEditor)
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
    picker: name => view.find(x => x.type === Picker && x.props.name === name)?.props,
    fields: view.filter(x => x.type !== Picker && x.props?.name).map(x => x.props.name),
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

test('toolbar and settings use the same labelled combobox for every dropdown', () => {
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
  assert.ok(!view.some(el => el.type === 'select'))
  const selects = view.filter(el => el.props?.role === 'combobox').map(el => el.props)
  for (const select of selects) {
    assert.ok(select['aria-label'])
    assert.ok(select.class.split(' ').includes('picker'))
  }
  assert.deepEqual(selects.map(s => s.name), [
    'mode',
    'profile',
    'language',
    'selected_device',
    'input_channel',
    'alert_device',
    'profile',
  ])
  assert.deepEqual(sent, [])
})

test('settings menus commit language and channel choices once and allow cancellation', () => {
  for (const [tab, name, value, expected] of [
    ['general', 'language', 'auto', 'en'],
    [
      'audio',
      'input_channel',
      'mono',
      'left',
    ],
  ]) {
    const page = renderPage(tab, { [name]: value })
    const menu = menuFor(page.picker(name), page.sent)
    menu.key('Enter')
    menu.key('ArrowDown')
    menu.key('Escape')
    assert.deepEqual(page.sent, [])
    menu.key(' ')
    menu.key('ArrowDown')
    menu.key('Enter')
    assert.deepEqual(page.sent, [
      [
        'edit',
        { [name]: expected },
      ],
    ])
  }
})

test('device refresh preserves the highlighted ID across reordering and disconnection', () => {
  const devices = [
    {
      id: 'usb 1',
      name: 'USB',
      host: 'Test',
      index: 1,
    },
    {
      id: 'other',
      name: 'Other',
      host: 'Test',
      index: 2,
    },
  ]
  const page = renderPage('audio', { selected_device: '' }, { devices })
  const props = page.picker('selected_device')
  const menu = menuFor(props, page.sent)
  menu.key('Enter')
  assert.equal(menu.option('')['aria-selected'], true)
  menu.key('ArrowDown')
  assert.equal(menu.option('id:usb 1').title, 'Test / usb 1')
  props.choices.reverse()
  menu.key('Enter')
  assert.deepEqual(page.sent, [
    ['refresh_devices'],
    [
      'edit',
      { selected_device: 'id:usb 1' },
    ],
  ])
  const missing = renderPage('audio', { selected_device: 'id:offline' }, { devices })
  const other = menuFor(missing.picker('selected_device'), missing.sent)
  other.click()
  assert.equal(other.option('id:offline')['aria-selected'], true)
  assert.equal(other.option('id:offline')['aria-disabled'], true)
  other.option('id:offline').onClick()
  other.key('Enter')
  assert.deepEqual(missing.sent, [
    ['refresh_devices'],
  ])
  other.option('').onClick()
  assert.deepEqual(missing.sent, [
    ['refresh_devices'],
    [
      'edit',
      { selected_device: '' },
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

test('Audio keeps the input meter with the receiver and requires an explicit beep output', () => {
  const outputs = ['a', 'b'].map((id, index) => ({ id, name: 'USB', host: 'Test', index }))
  for (const zh of [true, false]) {
    const page = renderPage('audio', {
      selected_device: '',
      input_channel: 'mono',
      alert_device: '',
    }, { zh, alert_devices: outputs })
    assert.match(page.text, zh
      ? /FT8 \/ FT4 接收 输入设备 系统默认 声道 单声道 输入电平 .*提示音播放 输出设备 未选择/
      : /FT8 \/ FT4 reception Input device Default Channel Mono Input level .*Beep playback Output device Not selected/)
    const warning = nodes(page.find({ class: 'dlg-audio-warning' }).children)
    assert.ok(warning.some(el => el.type === 'svg'))
    const message = warning.filter(el => typeof el === 'string').join(' ')
    assert.match(message, zh ? /您的计算机需配备两个声卡/ : /two separate sound cards/i)
    assert.match(message, zh ? /确认所选输出设备不是无线电设备的声卡/ : /haven’t selected the radio’s sound card/i)
    assert.match(message, zh ? /请手动选择扬声器或耳机。未选择或设备不可用时，不播放提示音。/ : /select speakers or headphones manually.*alerts stay silent/i)
    assert.equal(warning.filter(el => el.props?.class === 'dlg-detail').length, 2)
    assert.equal(page.find({ class: 'dlg-test-alert' }).disabled, true)
    const receiver = page.find({ 'aria-labelledby': 'dlg-reception' })
    assert.ok(nodes(receiver.children).some(el => el.type === 'meter'))
    const picker = page.picker('alert_device')
    assert.deepEqual(picker.choices.map(item => item.label), [
      zh ? '未选择' : 'Not selected',
      'USB (Test, #0)',
      'USB (Test, #1)',
    ])
    const menu = menuFor(picker, page.sent)
    menu.click()
    assert.equal(menu.option('')['aria-selected'], true)
    menu.option('id:b').onClick()
    assert.deepEqual(page.sent, [
      ['refresh_alert_devices'],
      [
        'edit',
        { alert_device: 'id:b' },
      ],
    ])
  }
})

test('an offline beep output stays visible and can be cleared even with a same-name replacement', () => {
  for (const zh of [true, false]) {
    const page = renderPage('audio', {
      alert_device: 'id:offline',
      alert_device_name: 'Headphones',
    }, {
      zh,
      alert_devices: [
        {
          id: 'other',
          name: 'Headphones',
          host: 'Test',
          index: 1,
        },
      ],
    })
    assert.match(page.text, zh ? /不可用 · Headphones/ : /Unavailable · Headphones/)
    assert.equal(page.find({ class: 'dlg-test-alert' }).disabled, true)
    const menu = menuFor(page.picker('alert_device'), page.sent)
    menu.key('Enter')
    assert.equal(menu.option('id:offline')['aria-disabled'], true)
    assert.equal(menu.option('id:offline')['aria-selected'], true)
    assert.equal(menu.option('id:other')['aria-selected'], false)
    menu.key('Home')
    menu.key('Enter')
    assert.deepEqual(page.sent, [
      ['refresh_alert_devices'],
      [
        'edit',
        { alert_device: '' },
      ],
    ])
  }
})

test('the beep test sends only the selected output ID and waits for the current test or confirmation', () => {
  const outputs = ['a', 'b'].map((id, index) => ({ id, name: 'USB', host: 'Test', index }))
  for (const zh of [true, false]) {
    const audio = changes => renderPage('audio', { alert_device: 'id:b' }, {
      zh,
      alert_devices: outputs,
      alert_testing: false,
      pending_confirm: false,
      ...changes,
    })
    const page = audio()
    const button = page.find({ class: 'dlg-test-alert' })
    assert.equal(button.disabled, false)
    assert.deepEqual(page.sent, [])
    button.onClick()
    assert.deepEqual(page.sent, [
      ['test_alert', 'id:b'],
    ])
    for (const state of [
      { alert_testing: true },
      { pending_confirm: true },
    ]) {
      const blocked = audio(state)
      const testButton = blocked.find({ class: 'dlg-test-alert' })
      assert.equal(testButton.disabled, true)
      testButton.onClick()
      assert.deepEqual(blocked.sent, [])
    }
    const failure = zh ? /测试音播放失败/ : /Could not play the test sound/
    assert.match(audio({ alert_test_failed: true }).text, failure)
    assert.doesNotMatch(audio({ alert_test_failed: true, alert_devices: [] }).text, failure)
  }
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
        ? (zh ? '监听时显示' : 'Shown while monitoring')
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

test('Display offers light, dark and automatic themes independently of language', () => {
  for (const zh of [true, false]) {
    const page = renderPage('general', { theme: 'dark', language: 'auto' }, { zh })
    assert.match(page.text, zh ? /主题 亮 暗 自动/ : /Theme Light Dark Auto/)
    for (const value of ['light', 'dark', 'auto']) {
      const button = page.find({ type: 'button', value })
      assert.equal(button['aria-pressed'], value === 'dark')
      button.onClick()
      assert.deepEqual(page.sent.pop(), [
        'edit',
        { theme: value },
      ])
    }
  }
})

test('General separates display and startup settings above clock calibration in both languages', () => {
  for (const zh of [true, false]) {
    const page = renderPage('general', { auto_start_monitor: false }, { zh })
    assert.match(page.text, zh
      ? /显示 语言 .*启动 自动开始监听 校准系统时间/
      : /Display Language .*Startup Monitor on startup Calibrate system time/)
    const checkbox = page.find({ name: 'auto_start_monitor' })
    assert.equal(checkbox.type, 'checkbox')
    assert.equal(checkbox.checked, false)
    checkbox.onChange({
      currentTarget: { checked: true },
    })
    assert.deepEqual(page.sent, [
      [
        'edit',
        { auto_start_monitor: true },
      ],
    ])
    const saved = renderPage('general', { auto_start_monitor: true }, { zh })
    assert.equal(saved.find({ name: 'auto_start_monitor' }).checked, true)
  }
})

test('invalid UDP drafts show the retained endpoint and still allow switching off', () => {
  for (const [tab, name] of [
    ['output', 'udp_on'],
    ['compare', 'udp_in_on'],
  ]) {
    const draft = { validation: 'Invalid port', retained: '127.0.0.1:2238' }
    const active = renderPage(tab, { [name]: true }, draft)
    assert.match(active.text, /Not applied.*127\.0\.0\.1:2238/)
    assert.equal(active.find({ name }).disabled, false)
    const idle = renderPage(tab, { [name]: false }, { ...draft, zh: true })
    assert.match(idle.text, /未应用.*127\.0\.0\.1:2238/)
    idle.find({ class: 'dlg-link' }).onClick()
    assert.deepEqual(idle.sent, [
      ['discard_draft'],
    ])
    assert.equal(idle.find({ name }).disabled, true)
    assert.equal(renderPage(tab, { [name]: false }).find({ name }).disabled, false)
  }
})

test('all eight settings tabs expose the expected preference keys in both languages', () => {
  const fields = {
    general: [
      'mycall',
      'mygrid',
      'language',
      'auto_start_monitor',
    ],
    audio: ['selected_device', 'input_channel', 'alert_device'],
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

function pickerMenu(name, mode, zh, toolbar, profile = 'hybrid', dxNeedsCall = false) {
  const sent = []
  const props = {
    name,
    prefs: { mode, profile, dx_needs_call: dxNeedsCall },
    zh,
    toolbar,
    send: (...args) => sent.push(args),
  }
  return menuFor(DecoderPicker(props).props, sent)
}

function menuFor(props, sent) {
  let active = null
  function find(key, value) {
    const view = nodes(pickerView(props, active, i => active = i))
    return view.find(el => el.props?.[key] === value)?.props
  }
  return {
    sent,
    click: () => find('role', 'combobox').onClick({
      currentTarget: {
        focus() {},
      },
    }),
    option: id => find('id', `${props.name}-${encodeURIComponent(id)}`),
    description: id => find('id', `desc-${id}`)?.children,
    active: () => find('role', 'combobox')['aria-activedescendant'],
    key: key => find('role', 'combobox').onKeyDown({
      key,
      preventDefault() {},
      stopPropagation() {},
    }),
  }
}

test('toolbar mode options have just their name and respect the DX restriction', () => {
  const menu = pickerMenu('mode', 'FT8', true, true)
  menu.key(' ')
  for (const id of ['FT8', 'FT4']) {
    const option = menu.option(id)
    assert.equal(option.children, id)
    assert.equal(option['aria-describedby'], undefined)
  }
  menu.key('ArrowDown')
  assert.equal(menu.active(), 'mode-FT4')
  menu.key('Enter')
  assert.deepEqual(menu.sent, [
    [
      'edit',
      { mode: 'FT4' },
    ],
  ])
  assert.equal(menu.option('FT4'), undefined)
  const dx = pickerMenu('mode', 'FT8', false, true, 'dx')
  dx.key('End')
  assert.equal(dx.active(), 'mode-FT8')
  assert.equal(dx.option('FT4')['aria-disabled'], true)
  dx.option('FT4').onClick()
  dx.key('Escape')
  assert.deepEqual(dx.sent, [])
})

test('both profile menus show a localized description under every name when opened', () => {
  for (const toolbar of [true, false]) {
    for (const zh of [true, false]) {
      const menu = pickerMenu('profile', 'FT8', zh, toolbar)
      const ft4Menu = pickerMenu('profile', 'FT4', zh, toolbar)
      menu.key('ArrowDown')
      ft4Menu.key('ArrowDown')
      const descriptions = new Set()
      for (const [id, name] of Object.entries({
        'wsjtx': 'WSJT-X',
        'wsjtx-plus': 'WSJT-X+',
        'jtdx': 'JTDX',
        'hybrid': 'Hybrid',
        'dx': 'DX',
      })) {
        const item = menu.option(id)
        const parts = nodes(item.children).filter(el => el.type === 'dt' || el.type === 'dd')
        assert.deepEqual(parts.map(el => el.type), ['dt', 'dd'])
        assert.equal(parts[0].props.children, name)
        const description = parts[1].props.children
        if (id !== 'dx')
          assert.equal(ft4Menu.description(id), description)
        assert.match(description, zh ? /\p{Script=Han}/u : /[a-z]+ /)
        descriptions.add(description)
      }
      assert.equal(menu.active(), 'profile-hybrid')
      assert.equal(descriptions.size, 5)
      assert.deepEqual(menu.sent, [])
      menu.option('dx').onClick()
      assert.deepEqual(menu.sent, [
        [
          'edit',
          { profile: 'dx' },
        ],
      ])
      assert.equal(menu.option('dx'), undefined)
    }
  }
})

test('live DX without a target is unavailable by mouse or keyboard in both windows', () => {
  for (const toolbar of [true, false]) {
    for (const zh of [true, false]) {
      const menu = pickerMenu('profile', 'FT8', zh, toolbar, 'hybrid', true)
      menu.key('End')
      assert.equal(menu.active(), 'profile-hybrid')
      assert.equal(menu.option('dx')['aria-disabled'], true)
      assert.equal(menu.description('dx'), zh ? '请先输入目标呼号' : 'Enter a target callsign first')
      menu.option('dx').onClick()
      menu.key('ArrowDown')
      assert.equal(menu.active(), 'profile-hybrid')
      menu.key('Enter')
      assert.deepEqual(menu.sent, [])
      const ft4 = pickerMenu('profile', 'FT4', zh, toolbar, 'hybrid', true)
      ft4.key('End')
      assert.equal(ft4.description('dx'), zh ? '仅支持 FT8 模式' : 'FT8 only')
    }
  }
})

test('the mutually exclusive FT4 and DX choices are disabled in both directions', () => {
  const dx = renderPage('decode', { mode: 'FT8', profile: 'dx' })
  assert.equal(dx.find({ children: 'FT4' }).disabled, true)
  assert.deepEqual(dx.fields, ['profile'])
  const ft4 = renderPage('decode', { mode: 'FT4', profile: 'hybrid' })
  const menu = pickerMenu('profile', 'FT4', false, false)
  menu.key('End')
  assert.equal(menu.option('dx')['aria-disabled'], true)
  assert.equal(menu.active(), 'profile-hybrid')
  assert.match(menu.description('dx'), /FT8 only/)
  menu.option('dx').onClick()
  menu.key('Escape')
  assert.equal(menu.option('dx'), undefined)
  assert.deepEqual(menu.sent, [])
  menu.key('Home')
  menu.key('ArrowDown')
  assert.equal(menu.active(), 'profile-wsjtx-plus')
  menu.key('Enter')
  assert.deepEqual(menu.sent, [
    [
      'edit',
      { profile: 'wsjtx-plus' },
    ],
  ])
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

test('pending validation never offers a download or reports a missing callsign database', () => {
  for (const mode of ['FT8', 'FT4']) {
    const page = renderPage('decode', { mode, profile: 'hybrid' }, {
      nn: { checking: true, status: 'Missing', callsign_ready: false },
    })
    assert.match(page.text, /Checking/)
    assert.doesNotMatch(page.text, /Download models|Repair models|cty.dat missing|Verified/)
    assert.equal(page.find({ name: 'hybrid_callsign_filter' }).disabled, true)
    if (mode === 'FT8')
      assert.equal(page.find({ name: 'hybrid_nn' }).disabled, true)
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
