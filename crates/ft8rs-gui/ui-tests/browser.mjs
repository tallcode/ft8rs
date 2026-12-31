// Use real DOM events, layout and ResizeObserver. No native IPC or audio.
import { LINE, SLOT } from '../ui/decode-history.js'
import { Settings } from '../ui/dialogs.js'
import { mountTable } from '../ui/table.js'
import { h, render } from '../ui/vendor.js'

const fixture = document.querySelector('#fixture')
const result = document.querySelector('output')
const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
function check(ok, label) {
  if (!ok)
    throw new Error(label)
}

async function settings() {
  const actions = []
  const send = (...args) => actions.push(args)
  const state = {
    tab: 'general',
    prefs: {
      mygrid: 'PM95',
      language: 'en',
      theme: 'auto',
      input_channel: 'mono',
      alert_device: '',
    },
    update: {},
    clock: {},
    devices: [],
    alert_devices: [
      { id: 'speaker', name: 'Speakers' },
    ],
  }
  const draw = () => render(h(Settings, {
    state,
    send,
    t: en => en,
  }), fixture)
  draw()
  const grid = fixture.querySelector('[name=mygrid]')
  grid.focus()
  grid.value = 'ZZ99'
  grid.dispatchEvent(new Event('input', { bubbles: true }))
  await frame()
  grid.blur()
  await frame()
  check(grid.value === 'PM95' && !actions.length, 'Invalid grid must restore the previous value')

  state.tab = 'audio'
  for (const id of ['', 'id:offline', 'id:speaker']) {
    state.prefs.alert_device = id
    draw()
    fixture.querySelector('.dlg-test-alert').click()
  }
  check(actions.length === 1 && actions[0][0] === 'test_alert' && actions[0][1] === 'id:speaker', 'Test should use only the explicitly selected available speaker')
  render(null, fixture)
}

async function scrolling() {
  const table = mountTable(fixture, () => {})
  const scroll = fixture.querySelector('.rx-scroll')
  const latest = fixture.querySelector('.rx-latest')
  const context = {
    dx: false,
    zh: false,
    compare: false,
    target: '',
    own: '',
  }
  let revision = 0
  const rows = (first, count) => Array.from({ length: count }, (_, index) => ({
    id: first + index,
    slot: index % 5
      ? null
      : 'UTC',
    words: [
      'K8VAR',
      'RR73;',
      'W9XYZ',
      '<EA8/DL1ABC>',
      '+04',
    ],
    calls: [0, 2, 3],
    sender: 3,
  }))
  const update = (keep, rows) => table.update({
    revision: ++revision,
    context,
    patch: { drop: 0, keep, rows },
  })
  const bottom = () => scroll.scrollHeight - scroll.clientHeight
  update(0, rows(0, 100))
  await frame()
  scroll.scrollTop = bottom() - 8
  await frame()
  check(!latest.hidden, 'Scrolling upward should pause near the bottom')
  scroll.scrollTop = bottom() - 2 * LINE
  await frame()
  scroll.scrollTop = bottom() - LINE - 1
  await frame()
  check(!latest.hidden, 'Remain paused outside the threshold')
  scroll.scrollTop = bottom() - LINE
  await frame()
  check(latest.hidden && scroll.scrollTop === bottom(), 'Snap within one line when scrolling down')
  update(100, rows(100, 5))
  check(scroll.scrollTop === bottom(), 'Keep following appended messages')

  scroll.scrollTop = 303
  await frame()
  const top = () => scroll.getBoundingClientRect().top
  const first = [
    ...scroll.querySelectorAll('.rx-line'),
  ].find(line => line.getBoundingClientRect().bottom > top() + SLOT)
  const id = first.parentElement.row.id
  const y = first.getBoundingClientRect().top - top()
  const stable = () => {
    const row = [
      ...scroll.querySelectorAll('.rx-item'),
    ].find(item => item.row.id === id)
    check(row?.querySelector('.rx-line').getBoundingClientRect().top - top() === y, 'Reading position moved')
  }
  update(5, [
    ...rows(105, 5),
    ...rows(5, 100),
  ])
  stable()
  for (const width of [490, 760]) {
    fixture.style.width = `${width}px`
    await frame()
    await frame()
    stable()
  }
  latest.click()
  scroll.scrollTop = bottom() - 10
  await frame()
  fixture.style.height = '480px'
  await frame()
  await frame()
  check(!latest.hidden, 'Resizing to the end must not resume live following')
  latest.click()
  check(latest.hidden && scroll.scrollTop === bottom(), 'Latest button should resume following')
  table.destroy()
}

async function run() {
  await settings()
  await scrolling()
  result.textContent = 'Browser checks passed'
  result.dataset.status = 'passed'
}

run().catch((error) => {
  result.textContent = error.message
  result.dataset.status = 'failed'
  throw error
})
