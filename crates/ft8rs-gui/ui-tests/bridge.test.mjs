import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate } from 'node:timers/promises'

test('only complete renders are acknowledged, failed renders request bounded full snapshots', async (t) => {
  const sent = []
  const error = {
    hidden: true,
    replaceChildren: (text, button) => { error.retry = button },
  }
  let channel
  let revealed = 0
  let reloads = 0
  globalThis.document = {
    documentElement: { dataset: {}, lang: 'zh-CN' },
    getElementById: id => id === 'startup-error' && error,
    createElement: () => ({}),
  }
  globalThis.window = {
    __TAURI__: {
      core: {
        Channel: class {},
        invoke(command, args) {
          if (command === 'connect')
            channel = args.onChange
          else if (args.kind !== 'frontend_error')
            sent.push([args.kind, args.payload])
        },
      },
    },
    matchMedia: () => new EventTarget(),
    dispatchEvent: () => revealed++,
    location: {
      reload: () => reloads++,
    },
  }
  t.after(() => {
    delete globalThis.window
    delete globalThis.document
  })

  const { connect } = await import('../ui/bridge.js')
  const recovering = []
  await connect((state, table, retry) => {
    recovering.push(retry)
    if (table.fail)
      throw new Error('Unable to render the table')
  })
  async function packet(serial, fail) {
    channel.onmessage({
      serial,
      table: { fail },
    })
    await setImmediate()
  }
  await packet(1, true)
  assert.equal(revealed, 0)
  await packet(2, false)
  assert.equal(revealed, 1)
  await packet(3, true)
  await packet(4, true)
  assert.equal(error.hidden, true)
  await packet(5, true)
  assert.deepEqual(recovering, [false, true, false, true, true])
  assert.deepEqual(sent, [
    ['resync', 1],
    ['ack', 2],
    ['resync', 3],
    ['resync', 4],
  ])
  assert.equal(error.hidden, false)
  assert.equal(reloads, 0)
  error.retry.onclick()
  assert.equal(reloads, 1)
})
