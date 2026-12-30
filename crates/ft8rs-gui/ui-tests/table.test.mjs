import assert from 'node:assert/strict'
import test from 'node:test'
import { breaks, History, pathLabels, role } from '../ui/table.js'

function sample(slot = null) {
  return {
    words: [
      'K8VAR',
      'RR73;',
      'W9XYZ',
      '<EA8/DL1ABC>',
      '+04',
    ],
    calls: [0, 2, 3],
    sender: 3,
    utc: '000015',
    db: '-20',
    dt: '0.2',
    freq: '444',
    tag: 'exp',
    status: 'formal',
    slot,
  }
}

test('DX shows the short path from my grid, including due north and ambiguous bearings', () => {
  const path = {
    from: 'PM00',
    to: 'OR99',
    km: 6571,
    azimuth: 0,
  }
  const north = pathLabels(path, false)
  assert.equal(north.distance, '≈ 6571 km')
  assert.equal(north.bearing, '000°')
  assert.match(north.title, /PM00 → OR99.*true north/s)
  const west = pathLabels({
    from: 'PM00',
    to: 'LG89',
    km: 8869,
    azimuth: 239,
  }, true)
  assert.equal(west.bearing, '239°')
  assert.match(west.title, /本台真北顺时针/)
  const same = pathLabels({
    ...path,
    to: 'PM00',
    km: 0,
    azimuth: null,
  }, true)
  assert.equal(same.distance, '同一网格')
  assert.equal(same.bearing, '—')
  const opposite = pathLabels({
    ...path,
    to: 'GF09',
    km: 20004,
    azimuth: null,
  }, false)
  assert.equal(opposite.distance, '≈ 20004 km')
  assert.equal(opposite.bearing, '—')
})

test('complete calls only, sender in red outside DX, own role takes priority', () => {
  const row = {
    words: ['BG5ATV', '<E51A>', 'PM00'],
    calls: [0, 1],
    sender: 1,
  }
  const context = { own: 'BG5ATV', target: 'E51A' }
  assert.equal(role(row, 0, context), 'rx-own')
  assert.equal(role(row, 1, context), 'rx-target')
  assert.equal(role(row, 1, { ...context, dx: true }), '')
  assert.equal(role(row, 1, { ...context, own: 'E51A' }), 'rx-own')
  assert.equal(role(row, 2, { ...context, own: 'PM00' }), '')
  assert.equal(role(row, 0, { target: 'BG5ATV' }), '')
  assert.equal(role({
    ...row,
    words: ['BG5ATV', 'E51A/P', 'PM00'],
  }, 1, context), '')
})

test('wrapping preserves callsign roles and is independent of the method column', () => {
  const row = sample('UTC - 20m')
  for (const cols of [
    16,
    19,
    21,
    22,
    23,
    30,
    35,
    60,
    row.words.join(' ').length,
  ]) {
    const starts = breaks(row, cols)
    for (const tag of ['', 'a7', 'NN', 'a7 exp NN']) {
      assert.deepEqual(breaks({ ...row, tag }, cols), starts)
    }
    const lines = starts.map((i, j) => row.words.slice(i, starts[j + 1]).join(' '))
    assert.equal(lines.join(' '), row.words.join(' '))
    if (cols >= row.words.join(' ').length)
      assert.equal(lines.length, 1)
    assert.ok(lines.every(s => s.length <= cols))
    for (const own of ['K8VAR', 'W9XYZ']) {
      const roles = row.words.map((_, i) => role(row, i, { own, target: 'EA8/DL1ABC' }))
      assert.deepEqual(roles.filter(Boolean), ['rx-own', 'rx-target'])
    }
  }
})

test('trace upgrade reflows one message; a new slot preserves mounted row identity', () => {
  const h = new History()
  h.layout(21)
  h.apply({
    drop: 0,
    keep: 0,
    rows: [
      {
        ...sample('A'),
        words: ['—'],
        tag: '',
        status: 'trace',
      },
    ],
  })
  const one = h.height
  const revised = sample('A')
  h.apply({
    drop: 0,
    keep: 0,
    rows: [revised],
  })
  assert.equal(h.rows.length, 1)
  assert.ok(h.height > one)
  h.apply({
    drop: 0,
    keep: 1,
    rows: [
      sample('B'),
    ],
  })
  assert.equal(h.rows[0], revised)
  h.layout(80)
  assert.equal(h.height, 2 * one)
  h.apply({ drop: 0, keep: 0, rows: [] })
  assert.equal(h.height, 0)
  assert.deepEqual(h.visible(0, 500), [])
})

test('viewport remains bounded and retains a partial slot divider at 20k messages', () => {
  const h = new History()
  h.layout(40)
  h.apply({
    drop: 0,
    keep: 0,
    rows: Array.from({ length: 20_000 }, (_, i) => sample(i % 5
      ? null
      : `Slot ${i}`)),
  })
  const before = h.height
  const anchor = h.rows[100].y
  h.apply({
    drop: 1,
    keep: 19_999,
    head: 'Slot 0',
    rows: [
      sample('Slot 20000'),
    ],
  })
  assert.equal(h.rows.length, 20_000)
  assert.equal(h.rows[0].slot, 'Slot 0')
  assert.equal(h.rows[99].y, anchor)
  assert.equal(h.visible(0, 600)[0].slot, 'Slot 0')
  assert.equal(h.visible(h.height - 600, 600).at(-1).slot, 'Slot 20000')
  assert.ok(h.visible(h.height / 2, 600).length < 50)
  assert.ok(h.height > before)
  const height = h.height
  h.layout(40)
  assert.equal(h.height, height)
})
