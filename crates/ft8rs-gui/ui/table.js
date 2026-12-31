// Rust owns comparisons, message-type filters, revisions and the three-turn history.
// Keep WebView nodes only for the visible section of the shared decode log.
import { mountFilter } from './call-filter.js'

const LINE = 21
const SLOT = 23
const names = {
  formal: ['Decoded', '正式'],
  weak: ['Weak candidate', '弱候选'],
  trace: ['Trace', '疑似'],
  miss: ['No decode', '无解码'],
}
function make(tag, cls, text) {
  const el = document.createElement(tag)
  el.className = cls
  if (text != null)
    el.textContent = text
  return el
}
const div = (cls, text) => make('div', cls, text)
const span = (cls = '', text) => make('span', cls, text)

function indicator(status, zh) {
  const name = status || 'miss'
  const dot = span(`rx-dot rx-${name}`)
  dot.title = names[name][zh ? 1 : 0]
  dot.setAttribute('role', 'img')
  dot.setAttribute('aria-label', dot.title)
  return dot
}

// Only complete calls identified by the Rust protocol model can be marked.
// Both addressed calls in a compound Fox reply can be the local operator.
function callAt(row, i) {
  return row.words[i].replace(/^<+|>+$/g, '').toUpperCase()
}

export function role(row, i, context) {
  if (!row.calls.includes(i))
    return ''
  const token = callAt(row, i)
  if (token === context.own)
    return 'rx-own'
  if (!context.dx && row.sender === i && token === context.target)
    return 'rx-target'
  return ''
}

// Line starts index the original message words, preserving callsign roles.
// The separate method column never changes wrapping.
export function breaks(row, columns) {
  const starts = [0]
  let used = 0
  for (let i = 0; i < row.words.length; i++) {
    const length = row.words[i].length
    if (used && used + length > columns) {
      starts.push(i)
      used = 0
    }
    used += length + 1
  }
  return starts
}

function renderMessage(row, context) {
  const body = span('rx-message')
  let line = 1
  row.words.forEach((word, i) => {
    if (i === row.lines[line]) {
      body.append(document.createElement('br'))
      line++
    }
    else if (i) {
      body.append(' ')
    }
    const cls = role(row, i, context)
    body.append(cls
      ? make('mark', cls, word)
      : word)
  })
  body.title = row.words.join(' ')
  return body
}

// Turning off UDP changes future reception. Keep the source of earlier
// observations visible without recoloring every ordinary local row.
export function rowOrigin(row, { compare, zh }) {
  if (row.source === 'external') {
    return {
      cls: ' rx-external',
      label: zh ? '仅外部 UDP' : 'External UDP only',
      tag: compare ? '' : 'UDP',
    }
  }
  if (row.source === 'both') {
    return {
      cls: compare ? ' rx-both' : ' rx-paired',
      label: zh ? '本地和外部 UDP' : 'Local and external UDP',
      tag: row.tag || (compare ? '' : '+UDP'),
    }
  }
  return {
    cls: compare
      ? ' rx-local'
      : row.status === 'trace'
        ? ' rx-hint'
        : '',
    label: '',
    tag: row.tag,
  }
}

function renderRow(row, context) {
  const item = div('rx-item')
  if (row.slot)
    item.append(div('rx-slot', row.slot))
  const origin = rowOrigin(row, context)
  const line = div(`rx-cols rx-line${origin.cls}`)
  // Keep rendered rows aligned with the virtual index.
  line.style.height = `${row.lines.length * LINE}px`
  for (const text of [row.utc, row.db, row.dt, row.freq]) line.append(span('', text))
  const method = span('rx-method', origin.tag)
  if (row.tag)
    method.title = row.tag
  const message = renderMessage(row, context)
  if (origin.label) {
    line.title = origin.label
    message.title += `\n${origin.label}`
  }
  line.append(message, method)
  if (context.dx) {
    const marker = span('rx-confidence')
    marker.append(indicator(row.status, context.zh))
    line.append(marker)
  }
  item.append(line)
  // The DOM holds this reference only while mounted. The history has no DOM links.
  item.row = row
  return item
}

// Offsets remain absolute as the 20,000-row cap retires old messages. Only a
// changed suffix (or a change of column width) needs a new line index.
export class History {
  // Keep original indices for revision-checked double-clicks. The filtered
  // view borrows the same rows and has its own first visible row per slot.
  records = []
  offset = 0
  terms = []
  rows = []
  height = 0
  columns = 0
  get origin() { return this.rows[0]?.y || 0 }

  setFilter(terms) {
    if (terms.length === this.terms.length && terms.every((value, i) => value === this.terms[i]))
      return false
    this.terms = terms
    this.rows = []
    for (const row of this.records) this.include(row)
    this.layout(this.columns)
    return true
  }

  include(row) {
    if (this.terms.length) {
      const text = row.words.join(' ').toUpperCase()
      if (!this.terms.some(term => text.includes(term)))
        return
    }
    row.slot = this.rows.at(-1)?.group === row.group
      ? null
      : row.group
    this.rows.push(row)
  }

  apply({ drop, keep, head, rows }) {
    if (drop) {
      this.records.splice(0, drop)
      this.offset += drop
      let count = 0
      while (this.rows[count]?.position < this.offset) count++
      this.rows.splice(0, count)
    }
    this.records.length = keep
    while (this.rows.at(-1)?.position >= this.offset + keep) this.rows.pop()
    if (head && keep)
      this.records[0].group = head
    if (drop && this.rows.length && !this.rows[0].slot) {
      const first = this.rows[0]
      this.rows[0] = {
        ...first,
        y: first.y - SLOT,
        height: first.height + SLOT,
        slot: first.group,
      }
      this.records[first.position - this.offset] = this.rows[0]
    }
    const from = this.rows.length
    for (const row of rows) {
      row.position = this.offset + this.records.length
      row.group = row.slot || this.records.at(-1)?.group
      this.records.push(row)
      this.include(row)
    }
    this.layout(this.columns, from)
  }

  layout(columns, start = 0) {
    this.columns = columns
    const prior = this.rows[start - 1]
    let y = prior
      ? prior.y + prior.height
      : 0
    for (let i = start; i < this.rows.length; i++) {
      const row = this.rows[i]
      row.y = y
      row.lines = breaks(row, columns)
      row.height = LINE * row.lines.length + (row.slot ? SLOT : 0)
      y += row.height
    }
    this.height = y - this.origin
  }

  visible(top, height) {
    const y = top + this.origin
    let lo = 0
    let hi = this.rows.length
    while (lo < hi) {
      const mid = (lo + hi) >>> 1
      if (this.rows[mid].y < y)
        lo = mid + 1
      else hi = mid
    }
    const start = Math.max(0, lo - 6)
    while (lo < this.rows.length && this.rows[lo].y < y + height + LINE * 5) lo++
    return this.rows.slice(start, lo)
  }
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
  if (state === 'unavailable')
    return zh ? '提示音设备不可用' : 'Alert output unavailable'
  return zh ? '请先设置提示音设备' : 'Select an alert output'
}

function decodeInfo({ zh, own, side: { calls, nn_ready: nn, alert, alert_device: output } }, send) {
  const info = div('rx-info')
  info.append(div('rx-section', zh ? '解码信息' : 'Decoder information'))
  const db = div('rx-resource')
  db.title = calls?.date
    ? `ALLCALL7.TXT · ${calls.date}`
    : 'ALLCALL7.TXT'
  db.append(span('rx-label', zh ? '呼号库' : 'Callsign DB'), span(calls?.state === 'ready'
    ? 'rx-ready'
    : '', databaseLabel(calls, zh)))
  const model = div('rx-resource')
  model.append(span('rx-label', zh ? 'NN 模型' : 'NN model'), span(nn ? 'rx-ready' : '', nn
    ? (zh ? '就绪' : 'Ready')
    : (zh ? '未就绪' : 'Not ready')))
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
    radio.disabled = enabled && Boolean(hint)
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

function renderSide(side, context, send) {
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

export function mountTable(container, send) {
  const root = div('rx-table')
  root.style.setProperty('--rx-line', `${LINE}px`)
  root.style.setProperty('--rx-slot', `${SLOT}px`)
  const panel = div('rx-panel')
  // The header rule spans the entire panel. Only the column labels follow
  // the body's client width, which excludes a non-overlay scrollbar.
  const header = div('rx-head')
  const heading = div('rx-cols')
  header.append(heading)
  for (const text of ['UTC', 'dB', 'DT', 'Freq', 'Message']) heading.append(span('', text))
  const confidence = span('rx-confidence', 'Conf.')
  confidence.title = 'Confidence'
  // Leave the method column unlabelled while keeping Conf. aligned with its icons.
  heading.append(span('rx-method'), confidence)
  const scroll = div('rx-scroll')
  scroll.tabIndex = 0
  const surface = div('rx-surface')
  const lines = div('rx-lines')
  surface.append(lines)
  scroll.append(surface)
  const latest = make('button', 'rx-latest')
  latest.hidden = true
  const clear = make('button', 'rx-clear')
  clear.hidden = true
  const side = make('aside', 'rx-side')
  side.hidden = true
  const gauge = span('rx-gauge')
  const history = new History()
  let follow = true
  const holder = span('rx-search')
  const search = mountFilter(holder, (terms) => {
    if (history.setFilter(terms)) {
      follow = true
      lines.replaceChildren()
      reflow()
    }
  })
  heading.children[4].append(holder)
  panel.append(header, scroll, latest, gauge, clear)
  root.append(panel, side)
  container.replaceChildren(root)

  let revision = 0
  let context = {}
  let width = -1
  const action = (name, index) => send('table', { action: name, index, revision })

  function paint() {
    latest.hidden = history.height - scroll.scrollTop - scroll.clientHeight < 4
    const visible = history.visible(scroll.scrollTop, scroll.clientHeight)
    const needed = new Set(visible)
    for (const el of Array.from(lines.children)) {
      if (!needed.has(el.row))
        el.remove()
    }
    lines.style.top = `${visible.length
      ? visible[0].y - history.origin
      : 0}px`
    let next = lines.firstElementChild
    for (const row of visible) {
      if (next?.row === row)
        next = next.nextElementSibling
      else lines.insertBefore(renderRow(row, context), next)
    }
  }

  function reflow() {
    const available = scroll.clientWidth
    if (width !== available) {
      width = available
      heading.style.width = `${width}px`
      const cell = heading.children[4]
      const space = cell.clientWidth - Number.parseFloat(getComputedStyle(cell).paddingLeft)
      const ch = gauge.getBoundingClientRect().width / 10
      const columns = Math.max(8, Math.floor(space / (ch || 9)))
      if (columns !== history.columns) {
        history.layout(columns)
        lines.replaceChildren()
      }
    }
    surface.style.height = `${history.height}px`
    if (follow)
      scroll.scrollTop = history.height
    paint()
  }
  const observer = new ResizeObserver(reflow)
  observer.observe(scroll)
  scroll.onscroll = () => {
    follow = history.height - scroll.scrollTop - scroll.clientHeight < 4
    clear.hidden = true
    paint()
  }
  latest.onclick = () => {
    follow = true
    scroll.scrollTop = history.height
    paint()
  }
  side.onclick = (e) => {
    const track = e.target.closest('button[data-track]')
    if (track)
      action('track', Number(track.dataset.track))
  }
  lines.ondblclick = (e) => {
    const el = e.target.closest('.rx-line')?.parentElement
    if (el && (!context.dx || el.row.status === 'formal'))
      action('choose', el.row.position - history.offset)
  }
  scroll.oncontextmenu = (e) => {
    e.preventDefault()
    if (!history.rows.length)
      return
    clear.hidden = false
    const bounds = panel.getBoundingClientRect()
    clear.style.left = `${Math.max(0, Math.min(e.clientX - bounds.left, bounds.width - clear.offsetWidth))}px`
    clear.style.top = `${Math.max(0, Math.min(e.clientY - bounds.top, bounds.height - clear.offsetHeight))}px`
    clear.focus({ preventScroll: true })
  }
  clear.onblur = () => {
    clear.hidden = true
  }
  clear.onkeydown = (e) => {
    if (e.key === 'Escape')
      scroll.focus()
  }
  clear.onclick = () => {
    clear.hidden = true
    action('clear')
  }

  return {
    update(delta) {
      if (!delta || delta.revision <= revision)
        return
      const old = context
      context = delta.context
      revision = delta.revision
      const modeChanged = context.dx !== old.dx
      if (modeChanged || context.zh !== old.zh) {
        root.classList.toggle('rx-dx', context.dx)
        confidence.hidden = side.hidden = !context.dx
        latest.textContent = context.zh ? '↓ 最新' : '↓ Latest'
        clear.textContent = context.zh ? '清空列表' : 'Clear list'
        scroll.setAttribute('aria-label', context.zh ? '解码列表' : 'Decodes')
        width = -1
      }
      if (modeChanged || context.own !== old.own || context.target !== old.target
        || context.compare !== old.compare || context.zh !== old.zh) {
        lines.replaceChildren()
        search.update(context)
      }
      if (context.dx && (modeChanged || old.zh !== context.zh || context.target !== old.target || context.own !== old.own
        || context.rx !== old.rx || JSON.stringify(old.side) !== JSON.stringify(context.side))) {
        renderSide(side, context, send)
      }
      if (delta.patch) {
        const anchor = history.origin + scroll.scrollTop
        history.apply(delta.patch)
        if (modeChanged || !history.rows.length)
          follow = true
        if (!follow && delta.patch.drop)
          scroll.scrollTop = Math.max(0, anchor - history.origin)
      }
      reflow()
    },
    destroy() {
      observer.disconnect()
      search.destroy()
      root.remove()
    },
  }
}
