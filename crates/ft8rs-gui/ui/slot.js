import { html, useLayoutEffect, useState } from './vendor.js'

// Both slot lengths divide a UTC day exactly. Reading the clock each time
// keeps the display aligned after a delayed timer or system clock adjustment.
export function slotProgress(mode, utcMs) {
  const duration = mode === 'FT4'
    ? 7.5
    : 15
  const elapsed = Math.floor((utcMs % (duration * 1000)) / 100) / 10
  return { elapsed, duration }
}

export function SlotProgress({ mode, zh }) {
  const [now, setNow] = useState(Date.now)
  useLayoutEffect(() => {
    let timer
    function refresh() {
      clearTimeout(timer)
      if (document.hidden)
        return
      const utc = Date.now()
      setNow(utc)
      timer = setTimeout(refresh, 100 - utc % 100)
    }
    refresh()
    document.addEventListener('visibilitychange', refresh)
    return () => {
      clearTimeout(timer)
      document.removeEventListener('visibilitychange', refresh)
    }
  }, [])
  const { elapsed, duration } = slotProgress(mode, now)
  const label = zh
    ? `监听中 · ${mode} 时隙进度`
    : `Monitoring · ${mode} slot progress`
  return html`
    <span class="slot-progress" role="progressbar" title=${label} aria-label=${label}
      aria-valuemin="0" aria-valuemax=${duration} aria-valuenow=${elapsed}
      style=${{ '--rx-progress': `${elapsed / duration * 100}%` }}>
      ${elapsed.toFixed(1)} / ${duration} s
    </span>
  `
}
