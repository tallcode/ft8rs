export const LINE = 21
export const SLOT = 23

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

// Offsets remain absolute as the 20,000-row cap retires old messages. Only a
// changed suffix (or a change of column width) needs a new line index.
export class DecodeHistory {
  // Keep original indices for revision-checked double-clicks. The filtered
  // view borrows the same rows and has its own first visible row per slot.
  sourceRows = []
  offset = 0
  terms = []
  filteredRows = []
  height = 0
  columns = 0
  get origin() { return this.filteredRows[0]?.y || 0 }

  setFilter(terms) {
    if (terms.length === this.terms.length && terms.every((value, i) => value === this.terms[i]))
      return false
    this.terms = terms
    this.filteredRows = []
    for (const row of this.sourceRows) this.include(row)
    this.layout(this.columns)
    return true
  }

  include(row) {
    if (this.terms.length) {
      const text = row.words.join(' ').toUpperCase()
      if (!this.terms.some(term => text.includes(term))) {
        row.y = undefined
        return
      }
    }
    row.dividerLabel = this.filteredRows.at(-1)?.slotGroup === row.slotGroup
      ? null
      : row.slotGroup?.label
    this.filteredRows.push(row)
  }

  apply({ drop, keep, head, rows }) {
    if (drop) {
      this.sourceRows.splice(0, drop)
      this.offset += drop
      let count = 0
      while (this.filteredRows[count]?.position < this.offset) count++
      this.filteredRows.splice(0, count)
    }
    this.sourceRows.length = keep
    while (this.filteredRows.at(-1)?.position >= this.offset + keep) this.filteredRows.pop()
    if (head && keep)
      this.sourceRows[0].slotGroup.label = head
    if (drop && this.filteredRows.length && !this.filteredRows[0].dividerLabel) {
      const first = this.filteredRows[0]
      this.filteredRows[0] = {
        ...first,
        y: first.y - SLOT,
        height: first.height + SLOT,
        dividerLabel: first.slotGroup.label,
      }
      this.sourceRows[first.position - this.offset] = this.filteredRows[0]
    }
    const from = this.filteredRows.length
    for (const row of rows) {
      row.position = this.offset + this.sourceRows.length
      // The wire field "slot" starts a group. Its object identity survives
      // filtering even when two consecutive clock segments share a label.
      row.slotGroup = row.slot
        ? { label: row.slot }
        : this.sourceRows.at(-1)?.slotGroup
      this.sourceRows.push(row)
      this.include(row)
    }
    this.layout(this.columns, from)
  }

  layout(columns, start = 0) {
    this.columns = columns
    const prior = this.filteredRows[start - 1]
    let y = prior
      ? prior.y + prior.height
      : 0
    for (let i = start; i < this.filteredRows.length; i++) {
      const row = this.filteredRows[i]
      row.y = y
      row.lines = breaks(row, columns)
      row.height = LINE * row.lines.length + (row.dividerLabel ? SLOT : 0)
      y += row.height
    }
    this.height = y - this.origin
  }

  // Anchor the first readable message below the sticky divider. A divider
  // can be added or removed independently of the message it precedes.
  anchorAt(top, visible) {
    const edge = this.origin + top + SLOT
    const row = visible.find(r => r.y + r.height > edge)
    if (!row)
      return null
    const inset = edge - row.y - (row.dividerLabel ? SLOT : 0)
    return { id: row.id, position: row.position, inset }
  }

  topFor(anchor) {
    if (!anchor || !this.filteredRows.length)
      return 0
    // Appends, rewraps and prefix eviction normally keep the absolute
    // position. Only a rewritten suffix can move a surviving message.
    let row = this.sourceRows[anchor.position - this.offset]
    if (!row || row.id !== anchor.id || row.y == null)
      row = this.filteredRows.find(r => r.id === anchor.id)
    if (!row) {
      // The original message was evicted or no longer passes the filter.
      const next = this.filteredRows.find(r => r.position >= anchor.position) || this.filteredRows.at(-1)
      return Math.max(0, next.y - this.origin - (next.dividerLabel ? 0 : SLOT))
    }
    // If the message got shorter, keep its last remaining line readable.
    const inset = anchor.inset >= row.lines.length * LINE
      ? (row.lines.length - 1) * LINE + anchor.inset % LINE
      : anchor.inset
    return Math.max(0, row.y + (row.dividerLabel ? SLOT : 0) + inset - this.origin - SLOT)
  }

  pinnedSlot(top, visible) {
    const y = top + this.origin
    let current
    let offset = 0
    // The row at the top knows its slot even when the divider is off screen.
    for (const row of visible) {
      if (row.y <= y) {
        current = row
      }
      else if (row.y >= y + SLOT) {
        break
      }
      else if (row.dividerLabel) {
        offset = row.y - y - SLOT
        break
      }
    }
    if (!current?.slotGroup || (current.dividerLabel && current.y === y))
      return null
    return { label: current.slotGroup.label, offset }
  }

  visible(top, height) {
    const y = top + this.origin
    let lo = 0
    let hi = this.filteredRows.length
    while (lo < hi) {
      const mid = (lo + hi) >>> 1
      if (this.filteredRows[mid].y < y)
        lo = mid + 1
      else hi = mid
    }
    const start = Math.max(0, lo - 6)
    while (lo < this.filteredRows.length && this.filteredRows[lo].y < y + height + LINE * 5) lo++
    return this.filteredRows.slice(start, lo)
  }
}
