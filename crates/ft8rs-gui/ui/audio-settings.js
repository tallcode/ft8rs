// Reception follows the chosen input or the system default. Beep playback
// requires a specific output, including when triggering a manual test.
import { html } from './vendor.js'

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

function Reception({ state, send, t, select }) {
  const { prefs } = state
  const active = state.status === 'monitoring' || state.status === 'aligning'
  const peak = active ? state.input_peak : null
  const [tone, level] = audioLevel(peak, state.zh, state.status)
  const inputs = deviceChoices(state.devices, prefs.selected_device, t('Default', '系统默认'))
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
  `
}

function BeepPlayback({ state, send, t, select }) {
  const { prefs } = state
  const outputs = deviceChoices(
    state.alert_devices ?? [],
    prefs.alert_device,
    t('Not selected', '未选择'),
    `${t('Unavailable', '不可用')} · ${prefs.alert_device_name || prefs.alert_device}`,
  )
  const available = outputs.some(([id, , disabled]) => id && id === prefs.alert_device && !disabled)
  const canTest = available && !state.alert_testing && !state.pending_confirm
  return html`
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

export function AudioSettings(props) {
  return html`
    <${Reception} ...${props} />
    <${BeepPlayback} ...${props} />
  `
}
