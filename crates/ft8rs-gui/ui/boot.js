// The native window is initially hidden. Reveal laid-out controls, or the
// lightweight local shell if a slow system service delays the first packet.
(() => {
  let presented = false
  function reveal() {
    if (presented)
      return
    presented = true
    document.body.getBoundingClientRect()
    window.__TAURI__.core.invoke('ready').catch(console.error)
  }
  function failure(detail) {
    const message = String(detail?.stack || detail)
    const el = document.getElementById('startup-error')
    el.textContent = message
    el.hidden = false
    reveal()
    window.__TAURI__.core.invoke('action', { kind: 'frontend_error', payload: message }).catch(console.error)
  }
  window.addEventListener('error', (e) => {
    if (e.message)
      failure(e.error || e.message)
  })
  window.addEventListener('unhandledrejection', e => failure(e.reason))
  window.addEventListener('ft8rs-rendered', reveal, { once: true })
  setTimeout(reveal, 180)
})()
