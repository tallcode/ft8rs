const { Channel, invoke } = window.__TAURI__.core
let sequence = Promise.resolve()
const channel = new Channel()

// Focus loss may commit a text edit immediately before another command.
export function send(kind, payload = null) {
  const next = sequence.then(() => invoke('action', { kind, payload }))
  sequence = next.catch(() => {})
  return next
}

export function connect(render) {
  let first = true
  channel.onmessage = ({ serial, state, table }) => {
    // Apply every ordered patch, outside the component scheduler. One ack
    // releases the next consolidated update, even while the window is hidden.
    render(state, table)
    if (first) {
      first = false
      window.dispatchEvent(new Event('ft8rs-rendered'))
    }
    send('ack', serial)
  }
  return invoke('connect', { onChange: channel })
}
