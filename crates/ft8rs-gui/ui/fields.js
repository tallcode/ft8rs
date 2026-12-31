export function clean(name, text) {
  if (name === 'hiscall' || name === 'mycall') {
    // Filter before case conversion so non-ASCII letters cannot expand into a call.
    return text.replace(/[^A-Z0-9/]/gi, '').toUpperCase()
  }
  // Leave RX intact until commit. Stripping the sign or truncating pasted
  // digits can turn an out-of-range frequency into a different valid one.
  if (name !== 'hisgrid' && name !== 'mygrid')
    return text
  const upper = text.replace(/[a-z]/g, c => c.toUpperCase())
  let grid = ''
  for (const c of upper) {
    if ((grid.length < 2
      ? /[A-Z]/
      : /\d/).test(c)) {
      grid += c
    }
    if (grid.length === 4)
      break
  }
  // Pasting only invalid characters must not look like an intentional clear.
  return grid || text.trim()
}

export const gridPattern = '(?!RR73)[A-R]{2}\\d{2}'
const completeGrid = new RegExp(`^${gridPattern}$`)

export function committedGrid(draft, previous) {
  return !draft || completeGrid.test(draft)
    ? draft
    : previous
}

export function gridHint(zh) {
  return zh
    ? '网格需为两个 A–R 字母和两位数字，例如 PM95。可留空，RR73 除外。'
    : 'Use two letters A–R and two digits, e.g. PM95, or leave blank. RR73 is reserved.'
}

export function frequency(value, previous = '0') {
  if (typeof value === 'string' && value.trim() && !/^[+-]?\d+(?:\.\d+)?$/.test(value.trim()))
    return previous
  return String(Math.max(0, Math.min(5000, Math.round(Number(value) || 0))))
}
