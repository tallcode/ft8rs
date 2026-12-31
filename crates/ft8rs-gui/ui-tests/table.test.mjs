import assert from 'node:assert/strict'
import test from 'node:test'
import { filterSummary, filterTerms } from '../ui/call-filter.js'
import { alertDeviceHint, breaks, databaseLabel, History, pathLabels, role, rowOrigin } from '../ui/table.js'

test('DX only enables the beep for a confirmed available output', () => {
  assert.equal(alertDeviceHint('unselected', true), '请先设置提示音设备')
  assert.equal(alertDeviceHint('unavailable', true), '提示音设备不可用')
  assert.match(alertDeviceHint('unavailable', false), /unavailable/)
  assert.match(alertDeviceHint(undefined, false), /Select/)
  assert.equal(alertDeviceHint('ready', true), '')
})

test('DX shows the database date only when the header supplies it', () => {
  assert.equal(databaseLabel({ state: 'ready', date: '2025-12-17' }, true), '2025-12-17')
  assert.equal(databaseLabel({ state: 'ready', date: null }, true), '就绪')
  assert.equal(databaseLabel({ state: 'unreadable' }, false), 'Unreadable')
  assert.equal(databaseLabel({ state: 'missing' }, true), '未找到')
  assert.equal(databaseLabel({ state: 'empty' }, false), 'Empty')
})

test('disabling comparison preserves external and paired history without hiding methods', () => {
  const off = { compare: false, zh: true }
  const on = { compare: true, zh: false }
  const external = { source: 'external', tag: '' }
  const both = { source: 'both', tag: '' }
  assert.equal(rowOrigin(external, off).cls, rowOrigin(external, on).cls)
  assert.equal(rowOrigin(external, off).tag, 'UDP')
  assert.equal(rowOrigin(external, on).tag, '')
  assert.equal(rowOrigin(both, off).tag, '+UDP')
  assert.equal(rowOrigin({ ...both, tag: 'exp' }, off).tag, 'exp')
  assert.match(rowOrigin(both, off).label, /本地和外部/)
  assert.match(rowOrigin(both, on).label, /Local and external/)
  assert.equal(rowOrigin({ source: 'local' }, off).cls, '')
  assert.equal(rowOrigin({ status: 'trace' }, off).cls, ' rx-hint')
})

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

test('filter options combine, deduplicate and summarize the applied callsigns', () => {
  const selection = {
    own: true,
    target: true,
    custom: true,
    query: 'bg5atv, K1ABC，dl1abc/p  ja1xyz、K1ABC',
  }
  const terms = filterTerms(selection, { own: 'BG5ATV', target: '3B8FF' })
  assert.deepEqual(terms, [
    'BG5ATV',
    '3B8FF',
    'K1ABC',
    'DL1ABC/P',
    'JA1XYZ',
  ])
  assert.equal(filterSummary(terms, true), 'BG5ATV 等 5 个呼号')
  assert.equal(filterSummary(['BG5ATV'], false), 'BG5ATV')
  assert.deepEqual(filterTerms({ own: true, target: true }, { target: '3B8FF' }), ['3B8FF'])
  assert.deepEqual(filterTerms({ custom: false, query: 'BG5ATV' }, {}), [])
})

test('match any substring of message text regardless of callsign role or parser metadata', () => {
  const h = new History()
  h.layout(35)
  const rows = [
    {
      slot: 'A',
      words: ['K1ABC', '3B8FF', '-07'],
    },
    {
      words: ['3B8FF', 'K8VAR', 'RR73'],
    },
    sample('B'),
    {
      words: ['CQ', 'bg5atv/p', 'PM95'],
      calls: [],
      tag: 'NN',
    },
  ]
  h.apply({ drop: 0, keep: 0, rows })
  h.setFilter(['3B8FF'])
  assert.deepEqual(h.rows, rows.slice(0, 2))
  h.setFilter(['K8VAR', 'BG5ATV'])
  assert.deepEqual(h.rows.map(r => r.slot), ['A', 'B', null])
  assert.deepEqual(h.rows.map(r => r.position - h.offset), [1, 2, 3])
  h.setFilter(['DL1ABC'])
  assert.deepEqual(h.rows, [rows[2]])
  h.setFilter(['NN'])
  assert.equal(h.rows.length, 0)
  h.setFilter([])
  assert.deepEqual(h.rows.map(r => r.slot), ['A', null, 'B', null])
})

test('active call filter survives late revisions, partial slot eviction and clear', () => {
  const h = new History()
  h.layout(35)
  h.setFilter(['K8VAR'])
  const miss = {
    words: ['CQ', 'W1XYZ', 'FN42'],
    calls: [1],
    sender: 1,
    slot: 'A',
  }
  h.apply({
    drop: 0,
    keep: 0,
    rows: [
      miss,
      sample(),
      sample(),
      sample('B'),
    ],
  })
  assert.deepEqual(h.rows.map(r => r.slot), ['A', null, 'B'])
  const y = h.rows[2].y
  h.apply({
    drop: 2,
    keep: 2,
    head: 'A',
    rows: [],
  })
  assert.equal(h.rows[1].y, y)
  assert.deepEqual(h.rows.map(r => r.slot), ['A', 'B'])
  assert.deepEqual(h.rows.map(r => r.position - h.offset), [0, 1])
  h.apply({
    drop: 0,
    keep: 1,
    rows: [
      { ...miss, slot: 'B' },
    ],
  })
  assert.deepEqual(h.rows.map(r => r.slot), ['A'])
  h.apply({
    drop: 0,
    keep: 1,
    rows: [
      sample('B'),
    ],
  })
  assert.deepEqual(h.rows.map(r => r.slot), ['A', 'B'])
  h.apply({ drop: 0, keep: 0, rows: [] })
  h.setFilter([])
  assert.equal(h.height, 0)
  assert.equal(h.records.length, 0)
})
