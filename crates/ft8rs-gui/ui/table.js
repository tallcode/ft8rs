// Rust owns comparisons, message-type filters, revisions and the three-turn history.
// Keep WebView nodes only for the visible section of the shared decode log.
import { mountFilter } from './call-filter.js'
import { DecodeHistory, LINE, SLOT } from './decode-history.js'
import { indicator, renderDxPanel } from './dx-panel.js'
import { div, make, span } from './table-dom.js'

// Wheel and trackpad movements often end a few pixels short of the bottom.
// A small upward movement should let the user pause immediately.
export function followsLatest(previousTop, top, remaining) {
  return remaining <= 0 || (top > previousTop && remaining <= LINE)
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
  if (row.dividerLabel)
    item.append(div('rx-slot', row.dividerLabel))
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
  // The original divider belongs to a virtual row that can scroll out of the DOM.
  const pinned = div('rx-slot rx-pinned-slot')
  pinned.setAttribute('aria-hidden', 'true')
  pinned.hidden = true
  const surface = div('rx-surface')
  const lines = div('rx-lines')
  surface.append(lines)
  scroll.append(pinned, surface)
  const latest = make('button', 'rx-latest')
  latest.hidden = true
  const clear = make('button', 'rx-clear')
  clear.hidden = true
  const side = make('aside', 'rx-side')
  side.hidden = true
  const gauge = span('rx-gauge')
  const history = new DecodeHistory()
  let follow = true
  let anchor = null
  let paintedTop = 0
  let paintedHeight = 0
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
    const top = scroll.scrollTop
    const height = scroll.clientHeight
    paintedTop = top
    paintedHeight = height
    latest.hidden = follow
    const visible = history.visible(top, height)
    anchor = follow
      ? null
      : history.anchorAt(top, visible)
    const slot = history.pinnedSlot(top, visible)
    pinned.hidden = !slot
    if (slot) {
      if (pinned.textContent !== slot.label)
        pinned.textContent = slot.label
      pinned.style.transform = slot.offset
        ? `translateY(${slot.offset}px)`
        : ''
    }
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
    // Restore after publishing the new height, before the browser paints.
    // The old scroll range can truncate a correction after a late insert.
    const top = follow
      ? history.height
      : history.topFor(anchor)
    if (scroll.scrollTop !== top)
      scroll.scrollTop = top
    paint()
  }
  const observer = new ResizeObserver(reflow)
  observer.observe(scroll)
  function readScroll() {
    // Layout, clamping and programmatic scrolling also emit scroll events.
    // Only a user move should resume following the live tail.
    if (scroll.scrollTop === paintedTop || scroll.clientHeight !== paintedHeight)
      return
    const remaining = history.height - scroll.scrollTop - scroll.clientHeight
    follow = followsLatest(paintedTop, scroll.scrollTop, remaining)
    if (follow && remaining > 0)
      scroll.scrollTop = history.height
    clear.hidden = true
    paint()
  }
  scroll.onscroll = readScroll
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
    if (!history.filteredRows.length)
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
    update(delta, recovering = false) {
      if (!delta || delta.revision <= revision)
        return
      // A wheel movement can reach the viewport before its scroll event.
      // Apply an incoming patch against the position the user just chose.
      if (!recovering)
        readScroll()
      const old = context
      context = delta.context
      revision = delta.revision
      const dxViewChanged = context.dx !== old.dx
      const rebuildView = recovering || dxViewChanged || context.zh !== old.zh
      if (rebuildView) {
        root.classList.toggle('rx-dx', context.dx)
        confidence.hidden = side.hidden = !context.dx
        latest.textContent = context.zh ? '↓ 最新' : '↓ Latest'
        clear.textContent = context.zh ? '清空列表' : 'Clear list'
        scroll.setAttribute('aria-label', context.zh ? '解码列表' : 'Decodes')
        width = -1
      }
      if (rebuildView || context.own !== old.own || context.target !== old.target
        || context.compare !== old.compare) {
        lines.replaceChildren()
        search.update(context)
      }
      if (context.dx && (rebuildView || context.target !== old.target || context.own !== old.own
        || context.rx !== old.rx || JSON.stringify(old.side) !== JSON.stringify(context.side))) {
        renderDxPanel(side, context, send)
      }
      if (delta.patch) {
        history.apply(delta.patch)
        if (dxViewChanged || !history.sourceRows.length)
          follow = true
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
