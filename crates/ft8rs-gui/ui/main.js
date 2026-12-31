import { connect, send } from './bridge.js'
import { clean, committedGrid, frequency, gridHint, gridPattern } from './fields.js'
import { SlotProgress } from './slot.js'
import { mountTable } from './table.js'
import { Toolbar } from './toolbar.js'
import { html, render, useLayoutEffect, useRef } from './vendor.js'

function Editor({ name, value, label, zh, required }) {
  const field = useRef(null)
  const drag = useRef(null)
  const rx = name === 'nfqso'
  const grid = name === 'hisgrid'
  useLayoutEffect(() => {
    field.current.value = value
  }, [value])
  function commit() {
    const el = field.current
    const draft = clean(name, el.value)
    el.value = rx
      ? frequency(draft, value)
      : grid
        ? committedGrid(draft, value)
        : draft
    if (required && !el.value)
      el.value = value
    if (el.value !== value) {
      send('edit', { [name]: el.value })
      // A rejected live DX edit may never produce a changed snapshot.
      // Only show the proposed call once the backend accepts it for review.
      if (required)
        el.value = value
    }
  }
  function typing(e) {
    if (rx)
      return
    const el = e.currentTarget
    const start = el.selectionStart
    const before = el.value
    el.value = clean(name, before)
    const cursor = clean(name, before.slice(0, start)).length
    el.setSelectionRange(cursor, cursor)
  }
  function key(e) {
    if (e.isComposing)
      return
    if (e.key === 'Escape') {
      e.currentTarget.value = value
      e.currentTarget.blur()
    }
    else if (e.key === 'Enter') {
      e.currentTarget.blur()
    }
    else if (rx && ['ArrowUp', 'ArrowDown'].includes(e.key)) {
      e.preventDefault()
      const step = e.key === 'ArrowUp'
        ? 1
        : -1
      e.currentTarget.value = frequency(Number(frequency(e.currentTarget.value, value)) + step)
      commit()
    }
  }
  return html`
    <label class="rx-input">${label}
      <input ref=${field} name=${name} autocomplete="off" spellcheck="false"
        inputmode=${rx ? 'numeric' : 'text'} onInput=${typing} onBlur=${commit} onKeyDown=${key}
        pattern=${grid ? gridPattern : undefined}
        title=${rx
          ? (zh ? '拖动调整接收频率，或点击输入。' : 'Drag to adjust RX, or click to type.')
          : grid
            ? gridHint(zh)
            : label}
        onPointerDown=${(e) => {
          if (!rx || e.button !== 0)
            return
          e.currentTarget.setPointerCapture(e.pointerId)
          drag.current = {
            x: e.clientX,
            v: Number(frequency(e.currentTarget.value, value)),
          }
        }}
        onPointerMove=${(e) => {
          if (!drag.current)
            return
          const delta = e.clientX - drag.current.x
          if (Math.abs(delta) > 2 || drag.current.moved) {
            drag.current.moved = true
            e.currentTarget.value = frequency(drag.current.v + delta)
          }
        }}
        onLostPointerCapture=${() => {
          if (drag.current?.moved)
            commit()
          drag.current = null
        }}
      />${rx ? 'Hz' : ''}
    </label>
  `
}

function Controls({ zh, prefs: p, status, active_mode: activeMode }) {
  const active = status === 'monitoring' || status === 'aligning'
  const needsCall = p.profile === 'dx' && !p.hiscall.trim()
  const tip = active
    ? (zh ? '停止监听' : 'Stop monitoring')
    : needsCall
      ? (zh ? '请先输入 DX 目标呼号' : 'Enter a DX callsign first')
      : (zh ? '开始监听' : 'Start monitoring')
  const names = zh
    ? {
        idle: '待机',
        aligning: '对齐中',
        monitoring: '监听中',
        error: '已停止',
      }
    : {
        idle: 'Idle',
        aligning: 'Aligning',
        monitoring: 'Monitoring',
        error: 'Stopped',
      }
  return html`
    <${Editor} name="hiscall" value=${p.hiscall} label=${zh ? '呼号' : 'Call'} zh=${zh}
      required=${active && p.profile === 'dx'}/>
    <${Editor} name="hisgrid" value=${p.hisgrid} label=${zh ? '网格' : 'Grid'} zh=${zh}/>
    <${Editor} name="nfqso" value=${p.nfqso} label=${zh ? '接收频率' : 'RX'} zh=${zh}/>
    <span class="status-area">
      ${status === 'monitoring' && html`<${SlotProgress} mode=${activeMode} zh=${zh}/>`}
      <span class=${`status ${status}`}>${names[status]}</span>
    </span>
    <button class=${`monitor ${status}`} aria-label=${tip} title=${tip} disabled=${(!active && needsCall) || status === 'error'}
      onClick=${() => send('monitor')}>
      <svg viewBox="0 0 24 24" aria-hidden="true">${active
        ? html`<rect x="5" y="5" width="14" height="14" rx="1.7"/>`
        : html`<path d="M6.5 4.8q0-1.4 1.3-.6l12 7q1.3.8 0 1.6l-12 7q-1.3.8-1.3-.6Z"/>`}
      </svg>
    </button>
  `
}

function Prompt({ state: s }) {
  const el = useRef(null)
  const stop = Boolean(s.monitor_error)
  const zh = s.zh
  const done = ok => send(stop ? 'ack_error' : 'confirm', ok)
  useLayoutEffect(() => {
    el.current.showModal()
  }, [])
  function cancel(e) {
    e.preventDefault()
    done(false)
  }
  return html`<dialog ref=${el} onCancel=${cancel}>
    <h2>${stop
      ? (zh ? '音频监听已停止' : 'Audio monitoring stopped')
      : (zh ? '切换 DX 目标' : 'Switch DX target')}</h2>
    <p>${stop
      ? (zh ? '音频输入中断，请检查接收机或音频设备后重新开始监听。' : 'Audio input was interrupted. Check the receiver or audio device, then start monitoring again.')
      : (zh ? '这会清除已收集的 DX 信息。' : 'This clears the collected DX information.')}</p>
    ${stop && html`<p>${s.monitor_error}</p>`}
    <footer>
      ${!stop && html`<button onClick=${() => done(false)}>${zh ? '取消' : 'Cancel'}</button>`}
      <button class="primary" onClick=${() => done(true)}>${stop
        ? (zh ? '确定' : 'OK')
        : (zh ? '切换' : 'Switch')}</button>
    </footer>
  </dialog>`
}

function Notices({ state: s }) {
  return html`
    ${s.error && html`<div class="notice warning"><span>${s.error}</span><button onClick=${() => send('dismiss')}>×</button></div>`}
    ${s.debug && html`<div class=${s.debug.failed ? 'notice warning' : 'notice'}><span title=${s.debug.path}>${s.debug.text}</span><button onClick=${() => send('dismiss_debug')}>×</button></div>`}
    ${(s.pending_confirm || s.monitor_error) && html`<${Prompt} state=${s}/>`}
  `
}

const toolbar = document.getElementById('toolbar')
const controls = document.getElementById('controls')
const messages = document.getElementById('messages')
const table = mountTable(document.getElementById('decodes'), send)
const win = window.__TAURI__.window.getCurrentWindow()
function closeDeveloper(event) {
  const menu = toolbar.querySelector('.developer[open]')
  if (!menu || (event.target instanceof Node && menu.contains(event.target)))
    return
  menu.open = false
}
document.addEventListener('pointerdown', closeDeveloper)
document.addEventListener('focusin', closeDeveloper)
window.addEventListener('blur', (event) => {
  toolbar.classList.add('inactive')
  closeDeveloper(event)
})
window.addEventListener('focus', () => toolbar.classList.remove('inactive'))
document.addEventListener('keydown', (event) => {
  if (event.isComposing || event.defaultPrevented)
    return
  const menu = toolbar.querySelector('.developer[open]')
  if (event.key === 'Escape' && menu) {
    menu.open = false
    menu.querySelector('summary').focus()
    event.preventDefault()
  }
  if (toolbar.dataset.platform === 'windows' && event.ctrlKey && !event.altKey
    && !event.shiftKey && event.key === ',' && !document.querySelector('dialog[open]')) {
    event.preventDefault()
    send('dialog', 'settings')
  }
})
connect((state, patch, recovering) => {
  if (state) {
    document.documentElement.lang = state.zh ? 'zh-CN' : 'en'
    if (!toolbar.dataset.platform) {
      toolbar.dataset.platform = state.platform
      toolbar.replaceChildren()
    }
    toolbar.toggleAttribute('data-fullscreen', state.fullscreen)
    render(html`<${Toolbar} ...${state} send=${send} win=${win}/>`, toolbar)
    render(html`<${Controls} ...${state}/>`, controls)
    render(html`<${Notices} state=${state}/>`, messages)
  }
  if (patch)
    table.update(patch, recovering)
})
