// Rust owns comparisons, filters, signal revisions and the three-turn history.
// Keep WebView nodes only for the visible section of the shared decode log.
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
export function role(row, i, context) {
  if (!row.calls.includes(i))
    return ''
  const token = row.words[i].replace(/^<+|>+$/g, '').toUpperCase()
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

function renderRow(row, context) {
  const item = div('rx-item')
  if (row.slot)
    item.append(div('rx-slot', row.slot))
  const cls = context.compare
    ? ` rx-${row.source}`
    : row.status === 'trace'
      ? ' rx-hint'
      : ''
  const line = div(`rx-cols rx-line${cls}`)
  // Keep rendered rows aligned with the virtual index.
  line.style.height = `${row.lines.length * LINE}px`
  for (const text of [row.utc, row.db, row.dt, row.freq]) line.append(span('', text))
  const method = span('rx-method', row.tag)
  if (row.tag)
    method.title = row.tag
  line.append(renderMessage(row, context), method)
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
  rows = []
  height = 0
  columns = 0
  get origin() { return this.rows[0]?.y || 0 }

  apply({ drop, keep, head, rows }) {
    if (drop)
      this.rows.splice(0, drop)
    this.rows.length = keep
    if (head && !this.rows[0].slot) {
      const first = this.rows[0]
      this.rows[0] = {
        ...first,
        y: first.y - SLOT,
        height: first.height + SLOT,
        slot: head,
      }
    }
    for (const row of rows) this.rows.push(row)
    this.layout(this.columns, keep)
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

function renderSide(side, context) {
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
  content.append(identity, positions)
  const top = side.lastElementChild?.scrollTop || 0
  side.replaceChildren(title, content)
  content.scrollTop = top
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
  panel.append(header, scroll, latest, gauge, clear)
  root.append(panel, side)
  container.replaceChildren(root)

  const history = new History()
  let revision = 0
  let context = {}
  let follow = true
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
      action('choose', history.rows.indexOf(el.row))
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
      }
      if (context.dx && (modeChanged || old.zh !== context.zh || context.target !== old.target
        || context.rx !== old.rx || JSON.stringify(old.side) !== JSON.stringify(context.side))) {
        renderSide(side, context)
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
      root.remove()
    },
  }
}
