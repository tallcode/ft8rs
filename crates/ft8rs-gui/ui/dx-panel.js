import { div, make, span } from './table-dom.js'

const names = {
  formal: ['Decoded', '正式'],
  weak: ['Weak candidate', '弱候选'],
  trace: ['Trace', '疑似'],
  miss: ['No decode', '无解码'],
}
export function indicator(status, zh) {
  const name = status || 'miss'
  const dot = span(`rx-dot rx-${name}`)
  dot.title = names[name][zh ? 1 : 0]
  dot.setAttribute('role', 'img')
  dot.setAttribute('aria-label', dot.title)
  return dot
}

export function pathLabels({ from, to, km, azimuth }, zh) {
  const same = from === to
  const distance = same
    ? (zh ? '同一网格' : 'Same grid')
    : `≈ ${km} km`
  const bearing = azimuth == null
    ? '—'
    : `${String(azimuth).padStart(3, '0')}°`
  const description = azimuth == null
    ? (zh ? '网格中心重合或对跖，无法确定唯一方位。' : 'Coincident or antipodal grid centers have no unique bearing.')
    : (zh
        ? '按网格中心估算短路径，方位角从本台真北顺时针计算。'
        : 'Short path between grid centers. Initial bearing clockwise from true north at your station.')
  return { distance, bearing, title: `${from} → ${to}\n${description}` }
}

function renderPath(path, zh) {
  const { distance, bearing, title } = pathLabels(path, zh)
  const row = div('rx-path')
  row.title = title
  const direction = span('rx-bearing')
  if (path.azimuth != null) {
    const needle = span('rx-needle')
    needle.setAttribute('aria-hidden', 'true')
    needle.style.transform = `rotate(${path.azimuth}deg)`
    direction.append(needle)
  }
  direction.append(bearing)
  row.append(span('', distance), direction)
  return row
}

export function databaseLabel(calls, zh) {
  switch (calls?.state) {
    case 'ready': return calls.date || (zh ? '就绪' : 'Ready')
    case 'empty': return zh ? '空文件' : 'Empty'
    case 'unreadable': return zh ? '无法读取' : 'Unreadable'
    default: return zh ? '未找到' : 'Missing'
  }
}

export function alertDeviceHint(state, zh) {
  if (state === 'ready')
    return ''
  if (state === 'failed')
    return zh ? '提示音播放失败，请测试' : 'Beep failed. Test output'
  if (state === 'unavailable')
    return zh ? '提示音设备不可用' : 'Alert output unavailable'
  return zh ? '请先设置提示音设备' : 'Select an alert output'
}

function decodeInfo({ zh, own, side: { calls, nn_ready: nn, checking, alert, alert_device: output } }, send) {
  const info = div('rx-info')
  info.append(div('rx-section', zh ? '解码信息' : 'Decoder information'))
  const db = div('rx-resource')
  const checkingLabel = zh ? '检查中…' : 'Checking…'
  db.title = !checking && calls?.date
    ? `ALLCALL7.TXT · ${calls.date}`
    : 'ALLCALL7.TXT'
  db.append(span('rx-label', zh ? '呼号库' : 'Callsign DB'), span(!checking && calls?.state === 'ready'
    ? 'rx-ready'
    : '', checking
    ? checkingLabel
    : databaseLabel(calls, zh)))
  const model = div('rx-resource')
  const modelLabel = nn
    ? (zh ? '就绪' : 'Ready')
    : (zh ? '未就绪' : 'Not ready')
  model.append(span('rx-label', zh ? 'NN 模型' : 'NN model'), span(!checking && nn
    ? 'rx-ready'
    : '', checking ? checkingLabel : modelLabel))
  const group = make('fieldset', 'rx-alert')
  const hint = alertDeviceHint(output, zh)
  group.append(make('legend', 'rx-section', zh ? '目标台呼叫本台时' : 'When the target calls me'))
  for (const enabled of [false, true]) {
    const label = make('label', '')
    const radio = make('input', '')
    radio.type = 'radio'
    radio.name = 'dx-alert'
    radio.value = String(enabled)
    radio.checked = Boolean(alert) === enabled
    radio.disabled = enabled && output !== 'ready' && output !== 'failed'
    radio.onchange = () => {
      if (radio.checked)
        send('edit', { dx_alert: enabled })
    }
    label.append(radio, enabled
      ? (zh ? '提示音' : 'Beep')
      : (zh ? '关闭' : 'Off'))
    group.append(label)
  }
  if (hint) {
    const link = make('button', 'rx-label rx-alert-settings', hint)
    link.type = 'button'
    link.title = zh ? '打开音频设置' : 'Open audio settings'
    link.onclick = () => send('alert_settings')
    group.append(link)
  }
  else if (alert && !own) {
    group.append(div('rx-label', zh ? '请先在设置中填写本台呼号' : 'Set your call in Settings.'))
  }
  info.append(db, model, group)
  return info
}

export function renderDxPanel(side, context, send) {
  const { zh, target, rx, side: { grid, path, last, tracks } } = context
  const title = div('rx-head rx-side-head', zh ? 'DX 信息' : 'DX information')
  const content = div('rx-side-body')
  const identity = div('rx-identity')
  const station = div('rx-station')
  const call = make('strong', 'rx-call', target || '—')
  if (target.length > 6)
    call.style.fontSize = `${Math.max(11, 135 / target.length)}px`
  station.append(call, span('rx-label', zh ? '网格' : 'Grid'), span('', grid || '—'))
  const time = div('rx-time')
  time.append(span('rx-label', zh ? '上次解码' : 'Last decode'), span('', last
    ? `${last} UTC`
    : '—'))
  identity.append(station)
  if (path)
    identity.append(renderPath(path, zh))
  identity.append(time)
  const positions = div('rx-tracks')
  const labels = div('rx-track rx-track-labels')
  for (const text of ['Hz', 'T-2', 'T-1', 'T']) labels.append(span('', text))
  positions.append(labels)
  if (!tracks.length)
    positions.append(div('rx-tracks-empty', zh ? '暂未解码' : 'No decodes yet'))
  tracks.forEach(({ freq, rounds }, index) => {
    const button = make('button', 'rx-track')
    button.type = 'button'
    button.dataset.track = index
    button.title = `RX ${freq} Hz`
    button.setAttribute('aria-pressed', String(Number(freq) === Number(rx)))
    const hz = span(rounds[2] ? '' : 'rx-absent', freq)
    button.append(hz)
    for (const status of rounds) {
      const cell = span()
      cell.append(indicator(status, zh))
      button.append(cell)
    }
    positions.append(button)
  })
  content.append(identity, positions, decodeInfo(context, send))
  const top = side.lastElementChild?.scrollTop || 0
  const tracksTop = side.querySelector('.rx-tracks')?.scrollTop || 0
  const focused = side.querySelector('input:focus')?.value
  side.replaceChildren(title, content)
  content.scrollTop = top
  positions.scrollTop = tracksTop
  if (focused)
    side.querySelector(`input[value="${focused}"]`)?.focus({ preventScroll: true })
}
