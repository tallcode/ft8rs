const { Channel, invoke } = window.__TAURI__.core
let sequence = Promise.resolve()
const channel = new Channel()

// The native window already has the saved appearance while the shell loads.
const systemDark = window.matchMedia('(prefers-color-scheme: dark)')
let theme = 'auto'
function applyTheme() {
  const dark = theme === 'dark' || (theme === 'auto' && systemDark.matches)
  document.documentElement.dataset.theme = dark ? 'dark' : 'light'
}
systemDark.addEventListener('change', applyTheme)
applyTheme()

// Focus loss may commit a text edit immediately before another command.
export function send(kind, payload = null) {
  const next = sequence.then(() => invoke('action', { kind, payload }))
  sequence = next.catch(() => {})
  return next
}

export function connect(render) {
  let first = true
  channel.onmessage = ({ serial, state, table }) => {
    if (state && state.theme !== theme) {
      theme = state.theme
      applyTheme()
    }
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
