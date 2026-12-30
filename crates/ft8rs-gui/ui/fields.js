export const profiles = [
  ['wsjtx', 'WSJT-X'],
  ['wsjtx-plus', 'WSJT-X+'],
  ['jtdx', 'JTDX'],
  ['hybrid', 'Hybrid'],
  ['dx', 'DX'],
]

export function clean(name, text) {
  if (name === 'hiscall' || name === 'mycall') {
    // Filter before case conversion so non-ASCII letters cannot expand into a call.
    return text.replace(/[^A-Z0-9/]/gi, '').toUpperCase()
  }
  if (name === 'nfqso')
    return text.replace(/\D/g, '').slice(0, 4)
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
  return grid
}

export function frequency(value) {
  return String(Math.max(0, Math.min(3000, Math.round(Number(value) || 0))))
}
