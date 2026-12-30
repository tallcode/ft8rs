import { profiles } from './fields.js'
import { html } from './vendor.js'

function Picker({ name, value, choices, label, disabled, send }) {
  return html`<label class="picker mode-picker">
    ${choices.find(([key]) => key === value)?.[1]}
    <select aria-label=${label} name=${name} value=${value}
        onChange=${e => send('edit', { [name]: e.currentTarget.value })}>
      ${choices.map(([id, title]) => html`<option key=${id} value=${id} disabled=${id === disabled}>${title}</option>`)}
    </select>
  </label>`
}

function WindowButtons({ win, zh }) {
  const close = zh ? '关闭' : 'Close'
  const minimize = zh ? '最小化' : 'Minimize'
  return html`<div class="caption" data-tauri-drag-region="false">
    <button class="minimize" title=${minimize} aria-label=${minimize} onClick=${() => win.minimize()}>
      <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M0 5h10"/></svg>
    </button>
    <button class="close" title=${close} aria-label=${close} onClick=${() => win.close()}>
      <svg viewBox="0 0 10 10" aria-hidden="true"><path d="m.5 .5 9 9m0-9-9 9"/></svg>
    </button>
  </div>`
}

function Developer({ developer, zh, send }) {
  const title = zh ? '开发者模式' : 'Developer Mode'
  const run = (event, kind) => {
    const menu = event.currentTarget.closest('details')
    menu.open = false
    menu.querySelector('summary').focus()
    send(kind)
  }
  return html`<details class="developer" data-tauri-drag-region="false">
    <summary title=${title} aria-label=${title} class=${developer.active ? 'collecting' : ''}>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="m7 7-5 5 5 5m10-10 5 5-5 5M14 4l-4 16"/>
      </svg>
    </summary>
    <div class="developer-actions">
      <button aria-pressed=${developer.active} onClick=${e => run(e, 'debug:collect')}>
        ${zh ? '搜集调试信息' : 'Collect Debug Information'}
      </button>
      <button disabled=${!developer.can_save} onClick=${e => run(e, 'debug:save')}>
        ${zh ? '保存调试信息' : 'Save Debug Information'}
      </button>
      <button onClick=${e => run(e, 'debug:open')}>
        ${zh ? '打开调试信息目录' : 'Open Debug Information Folder'}
      </button>
    </div>
  </details>`
}

export function Toolbar({ prefs: p, zh, developer, platform, send, win }) {
  const settings = zh ? '设置' : 'Settings'
  const about = zh ? '关于 ft8.rs' : 'About ft8.rs'
  return html`
    <button class="brand" title=${about} aria-label=${about} onClick=${() => send('dialog', 'about')}>
      <img src="logo.png" draggable="false" alt=""/><span>ft8.rs</span>
    </button>
    <span class="divider"></span>
    <div class="modes">
      <${Picker} send=${send} name="mode" label=${zh ? '解码模式' : 'Mode'} choices=${[
        ['FT8', 'FT8'],
        ['FT4', 'FT4'],
      ]}
        value=${p.mode} disabled=${p.profile === 'dx'
          ? 'FT4'
          : ''}/>
      <${Picker} send=${send} name="profile" label=${zh ? '解码方案' : 'Profile'} choices=${profiles}
        value=${p.profile} disabled=${p.mode === 'FT4'
          ? 'dx'
          : ''}/>
    </div>
    <span class="station-id" title=${zh ? '本台呼号' : 'My callsign'}>${p.mycall}</span>
    ${developer && html`<${Developer} developer=${developer} zh=${zh} send=${send}/>`}
    <button class="gear" aria-label=${settings} title=${settings} onClick=${() => send('dialog', 'settings')}>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M9.6 3.6 10.2 2h3.6l.6 1.6 1.9.8 1.6-.7 2.5 2.5-.7 1.6.8 1.9 1.5.6v3.5l-1.5.6-.8 1.9.7 1.6-2.5 2.5-1.6-.7-1.9.8-.6 1.5h-3.6l-.6-1.5-1.9-.8-1.6.7-2.5-2.5.7-1.6-.8-1.9-1.5-.6v-3.5l1.5-.6.8-1.9-.7-1.6 2.5-2.5 1.6.7z"/>
        <circle cx="12" cy="12" r="3.4"/>
      </svg>
    </button>
    ${platform === 'windows' && html`<${WindowButtons} win=${win} zh=${zh}/>`}
  `
}
