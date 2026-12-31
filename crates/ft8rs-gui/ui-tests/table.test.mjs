import assert from 'node:assert/strict'
import test from 'node:test'
import { filterSummary, filterTerms } from '../ui/call-filter.js'
import { breaks, DecodeHistory, LINE } from '../ui/decode-history.js'
import { alertDeviceHint, databaseLabel, pathLabels } from '../ui/dx-panel.js'
import { followsLatest, role, rowOrigin } from '../ui/table.js'

test('scrolling down resumes within a line, but scrolling up pauses even near the end', () => {
  assert.equal(followsLatest(100, 101, LINE + 0.1), false)
  assert.equal(followsLatest(100, 101, LINE), true)
  assert.equal(followsLatest(100, 108, 6.5), true)
  assert.equal(followsLatest(108, 107, 1), false)
  assert.equal(followsLatest(108, 100, 8), false)
  assert.equal(followsLatest(108, 100, LINE), false)
  assert.equal(followsLatest(100, 120, 0), true)
  assert.equal(followsLatest(120, 121, -1), true)
})

test('DX only enables the beep for a confirmed available output', () => {
  assert.equal(alertDeviceHint('unselected', true), '请先设置提示音设备')
  assert.equal(alertDeviceHint('unavailable', true), '提示音设备不可用')
  assert.equal(alertDeviceHint('failed', true), '提示音播放失败，请测试')
  assert.equal(alertDeviceHint('failed', false), 'Beep failed. Test output')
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
  const h = new DecodeHistory()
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
  assert.equal(h.filteredRows.length, 1)
  assert.ok(h.height > one)
  h.apply({
    drop: 0,
    keep: 1,
    rows: [
      sample('B'),
    ],
  })
  assert.equal(h.filteredRows[0], revised)
  h.layout(80)
  assert.equal(h.height, 2 * one)
  h.apply({ drop: 0, keep: 0, rows: [] })
  assert.equal(h.height, 0)
  assert.deepEqual(h.visible(0, 500), [])
})

test('scrolling through history pins the current slot until its successor pushes it away', () => {
  const h = new DecodeHistory()
  const pinned = top => h.pinnedSlot(top, h.visible(top, 200))
  h.layout(40)
  const rows = [
    sample('A'),
    ...Array.from({ length: 50 }, () => sample()),
  ]
  h.apply({ drop: 0, keep: 0, rows })
  assert.equal(pinned(0), null)
  assert.deepEqual(pinned(1), { label: 'A', offset: 0 })
  const bottom = h.height - 200
  assert.equal(h.visible(bottom, 200).some(row => row.dividerLabel), false)
  assert.deepEqual(pinned(bottom), { label: 'A', offset: 0 })

  const next = h.height
  h.apply({
    drop: 0,
    keep: rows.length,
    rows: [
      sample('B'),
      ...Array.from({ length: 20 }, () => sample()),
    ],
  })
  // Appending a slot leaves the reader's older slot pinned. The incoming
  // divider takes over at its actual position without a duplicate at the top.
  assert.deepEqual(pinned(bottom), { label: 'A', offset: 0 })
  assert.deepEqual(pinned(next - 23), { label: 'A', offset: 0 })
  assert.deepEqual(pinned(next - 10), { label: 'A', offset: -13 })
  assert.deepEqual(pinned(next - 1), { label: 'A', offset: -22 })
  assert.equal(pinned(next), null)
  assert.deepEqual(pinned(next + 1), { label: 'B', offset: 0 })

  // Wrapping moves the boundary. Scrolling back must also restore A.
  h.layout(12)
  const wrapped = h.filteredRows[rows.length].y
  assert.ok(wrapped > next)
  assert.deepEqual(pinned(next + 1), { label: 'A', offset: 0 })
  assert.deepEqual(pinned(wrapped - 10), { label: 'A', offset: -13 })
  assert.equal(pinned(wrapped), null)
  assert.deepEqual(pinned(wrapped + 1), { label: 'B', offset: 0 })
})

test('slot handoff follows filtered dividers, suffix revisions and partial slot eviction', () => {
  const h = new DecodeHistory()
  const pinned = top => h.pinnedSlot(top, h.visible(top, 200))
  h.layout(40)
  const hidden = {
    ...sample('B'),
    words: ['CQ', 'W1XYZ'],
  }
  h.apply({
    drop: 0,
    keep: 0,
    rows: [
      sample('A'),
      sample(),
      hidden,
    ],
  })
  h.setFilter(['K8VAR'])
  assert.deepEqual(pinned(1), { label: 'A', offset: 0 })
  h.apply({
    drop: 0,
    keep: 3,
    rows: [
      sample(),
      sample(),
      sample(),
      sample('C'),
      ...Array.from({ length: 15 }, () => sample()),
    ],
  })
  const b = h.filteredRows[2].y
  assert.deepEqual(pinned(b - 10), { label: 'A', offset: -13 })
  assert.equal(pinned(b), null)
  assert.deepEqual(pinned(b + 1), { label: 'B', offset: 0 })

  // Drop A and the original first two rows of B. The retained portion of B
  // receives a divider, and C keeps its absolute offset across the eviction.
  const c = h.filteredRows[5].y
  h.apply({
    drop: 4,
    keep: h.sourceRows.length - 4,
    head: 'B',
    rows: [],
  })
  assert.ok(h.origin > 0)
  assert.equal(pinned(0), null)
  assert.deepEqual(pinned(1), { label: 'B', offset: 0 })
  assert.deepEqual(pinned(c - h.origin - 10), { label: 'B', offset: -13 })
  assert.equal(pinned(c - h.origin), null)
  assert.deepEqual(pinned(c - h.origin + 1), { label: 'C', offset: 0 })

  h.apply({
    drop: 0,
    keep: 2,
    rows: [
      { ...hidden, slot: 'C' },
      sample('D'),
      ...Array.from({ length: 15 }, () => sample()),
    ],
  })
  assert.deepEqual(pinned(c - h.origin + 1), { label: 'D', offset: 0 })
  h.setFilter(['NO_MATCH'])
  assert.equal(pinned(1), null)
  h.apply({ drop: 0, keep: 0, rows: [] })
  assert.equal(pinned(1), null)
})

test('a clock rollback preserves separate dividers with the same label', () => {
  const h = new DecodeHistory()
  h.layout(40)
  h.apply({
    drop: 0,
    keep: 0,
    rows: [
      sample('A'),
      sample(),
      sample('A'),
      sample(),
    ],
  })
  assert.deepEqual(h.filteredRows.map(row => row.dividerLabel), ['A', null, 'A', null])
  const top = h.filteredRows[2].y - 10
  assert.deepEqual(h.pinnedSlot(top, h.visible(top, 200)), { label: 'A', offset: -13 })
  h.apply({
    drop: 1,
    keep: 3,
    head: 'A',
    rows: [],
  })
  h.setFilter(['K8VAR'])
  assert.deepEqual(h.filteredRows.map(row => row.dividerLabel), ['A', 'A', null])
  h.apply({
    drop: 0,
    keep: 1,
    rows: [
      {
        ...sample('B'),
        words: ['CQ', 'W1AW'],
      },
      sample('A'),
    ],
  })
  assert.deepEqual(h.filteredRows.map(row => row.dividerLabel), ['A', 'A'])
})

function anchoredRows(first, count, slot) {
  return Array.from({ length: count }, (_, i) => ({
    ...sample(i === 0
      ? slot
      : null),
    id: first + i,
  }))
}

test('paused reading follows message identity across late slots, folds and divider handoff', () => {
  const h = new DecodeHistory()
  h.layout(80)
  const tail = () => anchoredRows(21, 40, 'B')
  h.apply({
    drop: 0,
    keep: 0,
    rows: [
      ...anchoredRows(1, 20, 'A'),
      ...tail(),
    ],
  })
  const top = 503
  const anchor = h.anchorAt(top, h.visible(top, 350))
  const handoff = h.filteredRows[20].y - 10
  const near = h.anchorAt(handoff, h.visible(handoff, 350))
  assert.equal(near.id, 21)
  assert.equal(anchor.id, 23)
  h.apply({
    drop: 0,
    keep: 60,
    rows: anchoredRows(61, 5, 'C'),
  })
  assert.equal(h.topFor(anchor), top)
  h.apply({
    drop: 0,
    keep: 20,
    rows: [
      ...anchoredRows(66, 5, 'A'),
      ...tail(),
      ...anchoredRows(61, 5, 'C'),
    ],
  })
  assert.equal(h.topFor(near), handoff + 5 * 21 + 23)
  const restored = h.topFor(anchor)
  assert.equal(restored, top + 5 * 21 + 23)
  const next = h.anchorAt(restored, h.visible(restored, 350))
  assert.equal(next.id, anchor.id)
  assert.equal(next.inset, anchor.inset)
  const revised = tail()
  revised[2].words = ['K1ABC', 'W1AW', '-08']
  revised[2].source = 'both'
  h.apply({ drop: 0, keep: 25, rows: revised })
  assert.equal(h.topFor(next), restored)
})

test('a paused, filtered message stays in place across wrapping and a shorter replacement', () => {
  const h = new DecodeHistory()
  h.layout(80)
  h.setFilter(['K8VAR'])
  const rows = anchoredRows(1, 50, 'A')
  rows[3].words = ['OTHER']
  h.apply({ drop: 0, keep: 0, rows })
  const top = 10 * 21 + 8
  const before = h.anchorAt(top, h.visible(top, 300))
  assert.equal(before.id, 12)
  h.layout(12)
  const narrow = h.topFor(before)
  assert.ok(narrow > top)
  assert.deepEqual(h.anchorAt(narrow, h.visible(narrow, 300)), before)
  const secondLine = h.anchorAt(narrow + 21, h.visible(narrow + 21, 300))
  h.layout(80)
  assert.equal(h.topFor(secondLine), top)
  const updated = anchoredRows(11, 40, 'B')
  updated[1].words = ['OTHER']
  h.apply({ drop: 0, keep: 10, rows: updated })
  const fallback = h.topFor(before)
  assert.equal(h.anchorAt(fallback, h.visible(fallback, 300)).id, 13)
  h.apply({ drop: 0, keep: 0, rows: [] })
  assert.equal(h.topFor(before), 0)
})

test('viewport remains bounded and retains a partial slot divider at 20k messages', () => {
  const h = new DecodeHistory()
  h.layout(40)
  h.apply({
    drop: 0,
    keep: 0,
    rows: Array.from({ length: 20_000 }, (_, i) => ({
      ...sample(i % 5
        ? null
        : `Slot ${i}`),
      id: i,
    })),
  })
  const before = h.height
  const anchor = h.filteredRows[100].y
  const reading = h.anchorAt(303, h.visible(303, 358))
  assert.equal(reading.id, 12)
  h.apply({
    drop: 1,
    keep: 19_999,
    head: 'Slot 0',
    rows: [
      {
        ...sample('Slot 20000'),
        id: 20_000,
      },
    ],
  })
  assert.equal(h.filteredRows.length, 20_000)
  assert.equal(h.filteredRows[0].dividerLabel, 'Slot 0')
  assert.equal(h.filteredRows[99].y, anchor)
  assert.equal(h.topFor(reading), 282)
  assert.equal(h.visible(0, 600)[0].dividerLabel, 'Slot 0')
  assert.equal(h.visible(h.height - 600, 600).at(-1).dividerLabel, 'Slot 20000')
  assert.ok(h.visible(h.height / 2, 600).length < 50)
  assert.ok(h.height > before)
  const height = h.height
  h.layout(40)
  assert.equal(h.height, height)
  h.apply({
    drop: 11,
    keep: 19_989,
    head: 'Slot 10',
    rows: anchoredRows(20_001, 11, 'Next'),
  })
  assert.equal(h.topFor(reading), 5)
  h.apply({
    drop: 1,
    keep: 19_999,
    head: 'Slot 10',
    rows: anchoredRows(20_012, 1, 'Last'),
  })
  assert.equal(h.topFor(reading), 0)
  assert.equal(h.anchorAt(0, h.visible(0, 358)).id, 13)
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
  const h = new DecodeHistory()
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
  assert.deepEqual(h.filteredRows, rows.slice(0, 2))
  h.setFilter(['K8VAR', 'BG5ATV'])
  assert.deepEqual(h.filteredRows.map(r => r.dividerLabel), ['A', 'B', null])
  assert.deepEqual(h.filteredRows.map(r => r.position - h.offset), [1, 2, 3])
  h.setFilter(['DL1ABC'])
  assert.deepEqual(h.filteredRows, [rows[2]])
  h.setFilter(['NN'])
  assert.equal(h.filteredRows.length, 0)
  h.setFilter([])
  assert.deepEqual(h.filteredRows.map(r => r.dividerLabel), ['A', null, 'B', null])
})

test('active call filter survives late revisions, partial slot eviction and clear', () => {
  const h = new DecodeHistory()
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
  assert.deepEqual(h.filteredRows.map(r => r.dividerLabel), ['A', null, 'B'])
  const y = h.filteredRows[2].y
  h.apply({
    drop: 2,
    keep: 2,
    head: 'A',
    rows: [],
  })
  assert.equal(h.filteredRows[1].y, y)
  assert.deepEqual(h.filteredRows.map(r => r.dividerLabel), ['A', 'B'])
  assert.deepEqual(h.filteredRows.map(r => r.position - h.offset), [0, 1])
  h.apply({
    drop: 0,
    keep: 1,
    rows: [
      { ...miss, slot: 'B' },
    ],
  })
  assert.deepEqual(h.filteredRows.map(r => r.dividerLabel), ['A'])
  h.apply({
    drop: 0,
    keep: 1,
    rows: [
      sample('B'),
    ],
  })
  assert.deepEqual(h.filteredRows.map(r => r.dividerLabel), ['A', 'B'])
  h.apply({ drop: 0, keep: 0, rows: [] })
  h.setFilter([])
  assert.equal(h.height, 0)
  assert.equal(h.sourceRows.length, 0)
})
