// Lazy settings and credits. The Rust controller owns committed preferences,
// device IDs, validation, downloads and the list of trusted external links.
import { DecoderPicker } from './decoder-picker.js'
import { clean } from './fields.js'
import { Picker } from './picker.js'
import { html, useEffect, useState } from './vendor.js'

const tabs = [
  [
    'general',
    'General',
    '通用',
    'M20 21a8 8 0 0 0-16 0M16 7a4 4 0 1 1-8 0 4 4 0 0 1 8 0',
  ],
  [
    'audio',
    'Audio',
    '音频',
    'M3 10v4m4-9v14m5-17v20m5-15v10m4-7v4',
  ],
  [
    'decode',
    'Decode',
    '解码',
    'M9 7l-5 5 5 5m6-10 5 5-5 5',
  ],
  [
    'frequency',
    'Frequency',
    '频率',
    'M2 12c5 0 4-8 7-8s3 16 6 16 2-8 7-8',
  ],
  [
    'compare',
    'Compare',
    '对比',
    'M3 7h17l-4-4m5 14H4l4 4',
  ],
  [
    'output',
    'Output',
    '输出',
    'M11 4H4v16h7m-1-8h11l-4-4m4 4-4 4',
  ],
  [
    'advanced',
    'Advanced',
    '高级',
    'M3 6h4m5 0h9M3 12h10m5 0h3M3 18h3m5 0h10M7 4v4h5V4zM13 10v4h5v-4zM6 16v4h5v-4z',
  ],
  [
    'updates',
    'Check for updates',
    '检查更新',
    'M20 11a8 8 0 0 0-14-4L4 9m0-5v5h5M4 13a8 8 0 0 0 14 4l2-2m0 5v-5h-5',
  ],
]

export function deviceChoices(devices, selected, emptyLabel, missingLabel = selected) {
  const counts = new Map()
  for (const { name } of devices) counts.set(name, (counts.get(name) || 0) + 1)
  const choices = [
    ['', emptyLabel],
  ]
  for (const { id, name, host, index } of devices) {
    const label = counts.get(name) > 1
      ? `${name} (${host}, #${index})`
      : name
    choices.push([
      `id:${id}`,
      label,
      false,
      `${host} / ${id}`,
    ])
  }
  // A disconnected device keeps its ID, even when another device has the same name.
  if (selected && !choices.some(([id]) => id === selected))
    choices.push([selected, missingLabel, true])
  return choices
}

export function audioLevel(peak, zh, status) {
  if (status === 'error') {
    return [
      'danger',
      zh ? '已停止' : 'Stopped',
    ]
  }
  if (status === 'idle') {
    return [
      '',
      zh ? '监听时显示' : 'Shown while monitoring',
    ]
  }
  if (peak == null) {
    return [
      '',
      zh ? '等待音频' : 'Waiting for audio',
    ]
  }
  if (peak <= 0) {
    return [
      'danger',
      zh ? '静音（−inf dBFS）' : 'silent (−inf dBFS)',
    ]
  }
  const db = 20 * Math.log10(peak)
  const clip = db >= -0.1
  const hint = clip
    ? (zh ? '（接近削波）' : ' (near clipping)')
    : ''
  return [
    clip || db <= -60
      ? 'danger'
      : 'success',
    `${db.toFixed(1)} dBFS${hint}`,
  ]
}

export function modelActions(status) {
  return {
    usable: status === 'Ready' || status === 'MainOnly',
    repair: status === 'Invalid' || status === 'MainOnly',
    download: status !== 'Ready',
  }
}

function Link({ send, id, children }) {
  return html`<button type="button" class="dlg-link" onClick=${() => send('link', id)}>${children}</button>`
}

// A text editor owns its draft until blur. In particular, periodic audio-level
// changes must not reset the cursor or submit an incomplete callsign.
function Editor({ name, label, value, send, hint = 'text' }) {
  const [draft, setDraft] = useState(null)
  const numeric = name === 'udp_in_tol'
  function input(e) {
    const el = e.currentTarget
    const next = clean(name, el.value)
    if (next !== el.value) {
      const caret = clean(name, el.value.slice(0, el.selectionStart)).length
      el.value = next
      el.setSelectionRange(caret, caret)
    }
    setDraft(next)
  }
  function commit(e) {
    let next = clean(name, e.currentTarget.value)
    if (numeric) {
      next = next === ''
        ? value
        : Math.max(0, Math.min(10, Number(next)))
    }
    if (next !== value)
      send('edit', { [name]: next })
    setDraft(null)
  }
  return html`<label class="dlg-row">
    <span>${label}</span>
    <input name=${name} type=${numeric ? 'number' : 'text'} inputMode=${hint}
      min=${numeric ? 0 : null} max=${numeric ? 10 : null} step=${numeric ? 0.25 : null}
      value=${draft ?? value} spellcheck="false" autoComplete="off" autoCapitalize="off"
      onInput=${input} onBlur=${commit}
      onKeyDown=${(e) => {
        if (e.key === 'Enter' && !e.isComposing)
          e.currentTarget.blur()
      }} />
  </label>`
}

function Updates({ state, send, t }) {
  const { latest, checking, status, error } = state.update
  const failure = {
    Timeout: t('The check timed out. Try again.', '检查超时，请重试。'),
    Network: t('Could not reach ft8.rs. Check your connection and try again.', '无法连接 ft8.rs，请检查网络后重试。'),
    InvalidManifest: t('Invalid release information. Try again later.', '版本信息无效，请稍后重试。'),
    Worker: t('Could not complete the update check. Try again.', '未能完成更新检查，请重试。'),
  }
  let result
  if (status === 'Available') {
    result = html`<div class="dlg-inline">
      ${t('A new version is available.', '有可用的新版本。')}
      <button class="primary" onClick=${() => send('link', 'download')}>${t('Download', '去下载')}</button>
    </div>`
  }
  else if (!checking && !error && status) {
    result = status === 'Current'
      ? t('You have the latest stable version.', '已是最新正式版。')
      : t('Your version is newer than the latest stable release.', '当前版本高于最新正式版。')
  }
  return html`
    <div class="dlg-fields">
      <div class="dlg-row"><span>${t('Current version', '当前版本')}</span><strong>${state.version}</strong></div>
      <div class="dlg-row"><span>${t('Latest stable version', '最新正式版')}</span><strong>${latest || '—'}</strong></div>
    </div>
    <button disabled=${checking} onClick=${() => send('check_updates')}>
      ${checking
        ? t('Checking…', '正在检查…')
        : t('Check now', '立即检查')}
    </button>
    <div role="status">
      ${error && html`<p class="danger">${failure[error] || error}</p>`}
      ${result && html`<div class="dlg-result">${result}</div>`}
    </div>
  `
}

function Neural({ state, send, t, toggle }) {
  const { status, busy, error } = state.nn
  const { usable, repair, download } = modelActions(status)
  const warning = error || (status === 'MainOnly'
    ? t('Screener missing or damaged', '筛选模型缺失或损坏')
    : '')
  return html`
    ${toggle('hybrid_nn', t('Neural network', '神经网络（NN）'), !usable, t('FT8 messages first decoded by the neural network are marked NN.', '由神经网络首先解出的 FT8 消息标记为 NN。'))}
    <div class="dlg-row">
      <span>${t('Model source', '模型来源')}</span>
      <div class="dlg-inline">
        <${Link} send=${send} id="nn">jasiek/ft8-nn · v5<//>
        ${!busy && !warning && status === 'Ready' && html`
          <span class="dlg-verified" role="status">
            <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor"
              stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="m2.5 8 3.5 3.5 7.5-7"/>
            </svg>
            ${t('Verified', '校验通过')}
          </span>`}
        ${busy
          ? t('Downloading…', '正在下载…')
          : download && html`
          <button class=${repair ? 'warning' : ''} onClick=${() => send('download_nn')}
            title=${t('Download missing or damaged files from GitHub (up to 10.73 MB) and verify them.', '从 GitHub 下载缺失或损坏的文件（最多 10.73 MB）并校验。')}>
            ${repair
              ? t('Repair models', '修复模型')
              : t('Download models', '下载模型')}
          </button>`}
      </div>
    </div>
    ${!busy && warning && html`<div class="warning" role="status">${warning}</div>`}
  `
}

function ThemePicker({ value, edit, t }) {
  const choices = [
    [
      'light',
      t('Light', '亮'),
      'M16 10a6 6 0 1 1-12 0 6 6 0 1 1 12 0M10 1v1m0 16v1M1 10h1m16 0h1M3.6 3.6l.8.8m11.2 11.2.8.8m0-12.8-.8.8M4.4 15.6l-.8.8',
    ],
    [
      'dark',
      t('Dark', '暗'),
      'M17.8 12.2A8 8 0 0 1 7.8 2.2a8 8 0 1 0 10 10Z',
    ],
    [
      'auto',
      t('Auto', '自动'),
      'M2 4h16v11H2zM7 18h6m-3-3v3',
    ],
  ]
  return html`<div class="dlg-row">
    <span id="dlg-theme">${t('Theme', '主题')}</span>
    <div role="group" aria-labelledby="dlg-theme" class="dlg-segments">
      ${choices.map(([id, label, icon]) => html`
        <button key=${id} type="button" value=${id} aria-pressed=${value === id}
          title=${id === 'auto'
            ? t('Follow system appearance', '跟随系统外观')
            : label}
          onClick=${() => edit('theme', id)}>
          <svg viewBox="0 0 20 20" aria-hidden="true"><path d=${icon}/></svg>
          ${label}
        </button>`)}
    </div>
  </div>`
}

function SettingsPage({ state, send, t }) {
  const { prefs, tab, clock, nn } = state
  const edit = (key, value) => send('edit', { [key]: value })
  const field = (name, label, hint) => html`<${Editor} name=${name} value=${prefs[name]}
    label=${label} send=${send} hint=${hint} />`
  function toggle(key, label, disabled = false, hint = '') {
    return html`<label class="dlg-row dlg-toggle" title=${hint}>
      <span>${label}</span>
      <input type="checkbox" name=${key} disabled=${disabled} checked=${prefs[key]}
        onChange=${e => edit(key, e.currentTarget.checked)} />
    </label>`
  }
  function select(name, label, options, onOpen) {
    const choices = options.map(([id, label, disabled, title]) => ({ id, label, disabled, title }))
    return html`<${Picker} name=${name} value=${prefs[name]} label=${label}
      choices=${choices} send=${send} onOpen=${onOpen} />`
  }
  const dx = prefs.profile === 'dx'
  const hybrid = prefs.profile === 'hybrid'
  switch (tab) {
    case 'general':
      return html`
        <h3>${t('My Station', '本站信息')}</h3>
        <div class="dlg-fields">
          ${field('mycall', t('Callsign', '呼号'))}
          ${field('mygrid', t('Grid', '网格'))}
        </div>
        <h3>${t('Display', '显示')}</h3>
        <div class="dlg-fields">
          ${select('language', t('Language', '语言'), [
            [
              'auto',
              t('Automatic (System)', '自动（跟随系统）'),
            ],
            ['en', 'English'],
            ['zh', '中文'],
          ])}
          <${ThemePicker} value=${prefs.theme} edit=${edit} t=${t} />
        </div>
        <h3>${t('Startup', '启动')}</h3>
        <div class="dlg-fields">
          ${toggle('auto_start_monitor', t('Monitor on startup', '自动开始监听'), false, t('Start monitoring when ft8.rs opens.', '启动 ft8.rs 时自动开始监听。'))}
        </div>
        <h3>${t('Calibrate system time', '校准系统时间')}</h3>
        <button disabled=${clock.busy} onClick=${() => send('sync_clock')}>
          ${clock.busy
            ? t('Calibrating…', '校准中…')
            : t('Calibrate now', '立即校准')}
        </button>
        ${clock.message && !clock.busy && html`
          <p role="status" class=${clock.error ? 'danger' : 'dlg-detail'}>${clock.message}</p>`}
      `
    case 'audio': {
      const active = state.status === 'monitoring' || state.status === 'aligning'
      const peak = active ? state.input_peak : null
      const [tone, level] = audioLevel(peak, state.zh, state.status)
      const inputs = deviceChoices(state.devices, prefs.selected_device, t('Default', '系统默认'))
      const outputs = deviceChoices(
        state.alert_devices ?? [],
        prefs.alert_device,
        t('Not selected', '未选择'),
        `${t('Unavailable', '不可用')} · ${prefs.alert_device_name || prefs.alert_device}`,
      )
      const available = outputs.some(([id, , disabled]) => id && id === prefs.alert_device && !disabled)
      const canTest = available && !state.alert_testing && !state.pending_confirm
      return html`
        <h3 id="dlg-reception">${t('FT8 / FT4 reception', 'FT8 / FT4 接收')}</h3>
        <div class="dlg-fields" role="group" aria-labelledby="dlg-reception">
          ${select('selected_device', t('Input device', '输入设备'), inputs, () => send('refresh_devices'))}
          ${select('input_channel', t('Channel', '声道'), [
            [
              'mono',
              t('Mono', '单声道'),
            ],
            [
              'left',
              t('Left', '左声道'),
            ],
            [
              'right',
              t('Right', '右声道'),
            ],
            [
              'mix',
              t('Mix (average)', '混合（取平均）'),
            ],
          ])}
          <div>
            <div class="dlg-level-heading">
              ${t('Input level', '输入电平')}
              <span class=${tone}>${level}</span>
            </div>
            <div class="dlg-level" title=${t('Start or stop monitoring in the main window', '在主窗口开始或停止监听')}>
              <meter class=${tone} min="-90" max="0" value=${peak > 0
                ? 20 * Math.log10(peak)
                : -90}
                aria-label=${t('Input level', '输入电平')} aria-valuetext=${level}></meter>
            </div>
            ${active && state.capture_xruns > 0 && html`<p class="warning">
              ${t('Audio discontinuity reports', '音频不连续报告')} · ${state.capture_xruns}
              (${t('monitoring continues', '监听继续')})
            </p>`}
          </div>
          ${['mono', 'mix'].includes(prefs.input_channel) && html`<ul class="dlg-detail">
            <li>${t('Mono requests one channel. If unavailable, it uses channel 1.', '单声道优先请求一个声道，不可用时使用声道 1。')}</li>
            <li>${t('Mix averages all channels and can cancel opposite-phase audio.', '混合模式取所有声道的平均值，反相信号可能互相抵消。')}</li>
          </ul>`}
        </div>
        <h3 id="dlg-playback">${t('Beep playback', '提示音播放')}</h3>
        <div class="dlg-fields" role="group" aria-labelledby="dlg-playback">
          <div class="dlg-playback-row">
            ${select('alert_device', t('Output device', '输出设备'), outputs, () => send('refresh_alert_devices'))}
            <button type="button" class="dlg-test-alert" disabled=${!canTest}
              aria-describedby="dlg-playback-warning"
              title=${t('Play one beep on the selected device', '通过所选设备播放一次提示音')}
              onClick=${() => canTest && send('test_alert', prefs.alert_device)}>
              ${state.alert_testing
                ? t('Testing…', '测试中')
                : t('Test', '测试')}
            </button>
          </div>
          ${available && state.alert_test_failed && html`<div class="danger" role="status">
            ${t('Could not play the test sound. Check the output device.', '测试音播放失败，请检查输出设备。')}
          </div>`}
          <div class="dlg-audio-warning" id="dlg-playback-warning" role="note">
            <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true">
              <path d="M12 3 22 21H2Z" stroke="currentColor" stroke-width="2.5" stroke-linejoin="round" fill="currentColor"/>
              <path d="M12 9v5m0 3.5v.1" stroke="var(--caution-mark)" stroke-width="2.5" stroke-linecap="round"/>
            </svg>
            <div>
              <strong>${t('Your computer needs two separate sound cards for alerts.', '使用提示音功能时，您的计算机需配备两个声卡。')}</strong>
              <div class="dlg-detail">${t('Before testing or enabling alerts, make sure you haven’t selected the radio’s sound card.', '测试或开启提示音前，请确认所选输出设备不是无线电设备的声卡。')}</div>
              <div class="dlg-detail">${t('Select speakers or headphones manually. If no device is selected or the selected device is unavailable, alerts stay silent.', '请手动选择扬声器或耳机。未选择或设备不可用时，不播放提示音。')}</div>
            </div>
          </div>
        </div>
      `
    }
    case 'decode':
      return html`
        <div class="dlg-fields">
          <div class="dlg-row">
            <span id="dlg-mode">${t('Mode', '解码模式')}</span>
            <div role="group" aria-labelledby="dlg-mode" class="dlg-segments">
              ${['FT8', 'FT4'].map(mode => html`<button key=${mode}
                disabled=${dx && mode === 'FT4'} aria-pressed=${prefs.mode === mode}
                onClick=${() => edit('mode', mode)}>${mode}</button>`)}
            </div>
          </div>
          <${DecoderPicker} name="profile" prefs=${prefs} zh=${state.zh} send=${send} />
          ${(hybrid || prefs.profile === 'jtdx') && toggle('swl', 'SWL', false, t('Controls both JTDX paths in Hybrid.', '控制 Hybrid 中的两条 JTDX 路径。'))}
          ${hybrid && toggle('hybrid_callsign_filter', t('Callsign check', '呼号校验'), !nn.callsign_ready, t('FT8 and FT4 Hybrid share this callsign format and prefix check. It may hide some special callsigns.', 'FT8 和 FT4 的 Hybrid 共用此开关。校验呼号格式和前缀时，可能过滤部分特殊呼号。'))}
          ${hybrid && !nn.callsign_ready && html`<span class="warning">${t('cty.dat missing or invalid', 'cty.dat 缺失或损坏')}</span>`}
          ${hybrid && (prefs.mode === 'FT8'
            ? html`<${Neural} state=${state} send=${send} t=${t} toggle=${toggle} />`
            : toggle('hybrid_experiment', t('Exp. decoder', '实验解码器'), false, t('Recover weak, overlapping and fading FT4 signals and compensate for linear and curved frequency drift.', '尝试恢复弱信号、频谱重叠和衰落的 FT4 信号，并补偿线性与非线性频漂。')))}
        </div>
      `
    case 'frequency':
      return html`<div class="dlg-fields">
        ${field('nfa', t('Low (Hz)', '下限（Hz）'), 'decimal')}
        ${field('nfb', t('High (Hz)', '上限（Hz）'), 'decimal')}
      </div>`
    case 'output':
      return html`<div class="dlg-fields">
        ${toggle('udp_on', t('UDP reports', 'UDP 上报'), !prefs.udp_on && !!state.validation)}
        ${field('udp_host', t('Host', '主机'))}
        ${field('udp_port', t('Port', '端口'), 'numeric')}
      </div>`
    case 'compare':
      return html`
        <div class="dlg-fields">
          ${toggle('udp_in_on', t('Listen to UDP', '监听 UDP'), !prefs.udp_in_on && !!state.validation)}
          ${field('udp_in_host', t('Host', '主机'))}
          ${field('udp_in_port', t('Port', '端口'), 'numeric')}
          ${field('udp_in_tol', t('Match ± Hz', '匹配容差（± Hz）'), 'decimal')}
        </div>
        <p class="dlg-detail">${t('Merges WSJT-X decodes with the local ones to compare sensitivity.', '合并 WSJT-X 与本地解码结果以对比灵敏度。')}</p>
        <ul class="dlg-legend">
          <li class="dlg-external">${t('only WSJT-X', '仅 WSJT-X')}</li>
          <li class="dlg-local">${t('only ft8.rs', '仅 ft8.rs')}</li>
          <li>${t('both decoders', '两者均解出')}</li>
        </ul>
      `
    case 'advanced':
      return html`
        <div class="dlg-fields">
          ${toggle('hide_hash', t('Hide <...> calls', '隐藏 <...> 呼号'), dx)}
          ${toggle('hide_contest', t('Hide contest messages', '隐藏竞赛消息'))}
          ${toggle('hide_telemetry', t('Hide telemetry', '隐藏遥测'))}
        </div>
        <p class="dlg-detail">${t('Decoder changes take effect at the next slot.', '解码设置将在下一个时隙生效。')}</p>
      `
    case 'updates':
      return html`<${Updates} state=${state} send=${send} t=${t} />`
  }
}

export function Settings({ state, send, t }) {
  const { tab, update, validation } = state
  const current = tabs.findIndex(([id]) => id === tab)
  function navigate(e) {
    const next = {
      ArrowUp: (current + tabs.length - 1) % tabs.length,
      ArrowDown: (current + 1) % tabs.length,
      Home: 0,
      End: tabs.length - 1,
    }[e.key]
    if (next == null)
      return
    e.preventDefault()
    e.currentTarget.children[next].focus()
    send('tab', tabs[next][0])
  }
  return html`<div class="dlg-settings">
    <nav role="tablist" aria-label=${t('Settings', '设置')} aria-orientation="vertical" onKeyDown=${navigate}>
      ${tabs.map(([id, en, zh, path]) => html`
        <button key=${id} id=${`tab-${id}`} role="tab" aria-selected=${tab === id} aria-controls="dlg-panel"
          tabIndex=${tab === id
            ? 0
            : -1} onClick=${() => send('tab', id)}>
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d=${path} /></svg>
          ${t(en, zh)}
          ${id === 'updates' && update.status === 'Available' && html`<span class="dlg-dot" aria-label=${t('Update available', '有更新')} />`}
        </button>`)}
    </nav>
    <section role="tabpanel" key=${tab} id="dlg-panel" aria-labelledby=${`tab-${tab}`}>
      ${tab !== 'general' && tab !== 'audio' && html`<h3>${t(tabs[current][1], tabs[current][2])}</h3>`}
      <${SettingsPage} state=${state} t=${t} send=${send} />
      ${validation && html`<p role="alert" class="danger">${validation}</p>`}
      ${state.retained && html`
        <p class="dlg-detail">
          ${t(`Not applied. Kept ${state.retained}.`, `未应用，已保留原设置 ${state.retained}。`)}
          <button type="button" class="dlg-link" onClick=${() => send('discard_draft')}>${t('Revert', '恢复原值')}</button>
        </p>
      `}
    </section>
  </div>`
}

// Keep credits in English and use the same Rust-provided notices as the CLI.
export function Credits({ state, send }) {
  const info = state.about
  if (!info)
    return null
  if (state.dialog === 'copyright') {
    return html`<div class="dlg-credits">
    <p class="dlg-detail">ft8.rs uses FT8 and FT4 decoders based on WSJT-X and JTDX.</p>
    <div class="dlg-notice">${info.notice}</div>
  </div>`
  }
  return html`<div class="dlg-credits">
    <div class="dlg-brand">
      <img width="72" height="72" src="logo.png" alt="" />
      <strong>ft8.rs</strong>
      <span>Version ${info.version} · FFT engine ${info.fft}</span>
      <span>${info.copyright} · ${info.license}</span>
      <div class="dlg-inline">
        <${Link} send=${send} id="homepage">ft8.rs<//>
        <${Link} send=${send} id="source">github.com/tallcode/ft8rs<//>
      </div>
    </div>
    <p>${info.warranty}</p>
    <${Link} send=${send} id="license">${info.license_url}<//>
    <h3>Derived from</h3>
    ${info.attributions.map((a, i) => html`
      <div class="dlg-credit" key=${a.name}>
        <${Link} send=${send} id=${`attribution-${i}`}>${a.name}<//> — ${a.detail}
        <div class="dlg-detail">${a.copyright} · ${a.license}</div>
      </div>`)}
    <button onClick=${() => send('dialog', 'copyright')}>WSJT-X copyright notice</button>
    <h3>Neural network models</h3>
    <${Link} send=${send} id="nn">ft8-nn v5<//> by jasiek and contributors
    <h3>Also built with</h3>
    <ul>${info.libraries.map(([name, role]) => html`<li key=${name}>${name} — ${role}</li>`)}</ul>
    <p class="dlg-detail">Thanks to the amateur-radio community.</p>
  </div>`
}

export function Dialogs({ state, send }) {
  const { dialog, pending_confirm } = state
  useEffect(() => {
    if (!dialog || pending_confirm)
      return
    // These are independent desktop windows. Commit any focused editor
    // before switching windows or asking the controller to dismiss this one.
    function finishEdit() {
      if (document.activeElement?.matches('.dlg input'))
        document.activeElement.blur()
    }
    function escape(e) {
      if (e.key !== 'Escape' || e.isComposing || e.defaultPrevented)
        return
      e.preventDefault()
      finishEdit()
      send('dialog', null)
    }
    window.addEventListener('keydown', escape)
    window.addEventListener('blur', finishEdit)
    return () => {
      window.removeEventListener('keydown', escape)
      window.removeEventListener('blur', finishEdit)
    }
  }, [dialog, pending_confirm, send])
  if (!dialog)
    return null
  const settings = dialog === 'settings'
  const t = (en, zh) => settings && state.zh
    ? zh
    : en
  return html`<div class="dlg" lang=${t('en', 'zh')} inert=${Boolean(pending_confirm)}>
    ${settings
      ? html`<${Settings} state=${state} send=${send} t=${t} />`
      : html`<${Credits} key=${dialog} state=${state} send=${send} />`}
  </div>`
}
