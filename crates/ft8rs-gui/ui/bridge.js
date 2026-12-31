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

function offerReload() {
  const zh = document.documentElement.lang === 'zh-CN'
  const error = document.getElementById('startup-error')
  const button = document.createElement('button')
  button.type = 'button'
  button.textContent = zh ? '重新加载窗口' : 'Reload window'
  button.onclick = () => window.location.reload()
  error.replaceChildren(zh ? '界面更新失败。' : 'Could not refresh this window. ', button)
  error.hidden = false
}

export function connect(render) {
  let first = true
  let failures = 0
  channel.onmessage = ({ serial, state, table }) => {
    try {
      if (state && state.theme !== theme) {
        theme = state.theme
        applyTheme()
      }
      render(state, table, failures > 0)
    }
    catch (error) {
      // Acknowledge only complete renders. Limit consecutive full snapshots
      // in case the same deterministic failure affects every retry.
      send('frontend_error', String(error)).catch(console.error)
      if (++failures <= 2)
        send('resync', serial).catch(offerReload)
      else
        offerReload()
      return
    }
    failures = 0
    if (first) {
      first = false
      window.dispatchEvent(new Event('ft8rs-rendered'))
    }
    send('ack', serial).catch(offerReload)
  }
  return invoke('connect', { onChange: channel })
}
