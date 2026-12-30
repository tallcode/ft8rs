import { Picker } from './picker.js'
import { html } from './vendor.js'

// The toolbar and Decode settings share the same profile descriptions.
function profileChoices(prefs, zh) {
  const t = (en, cn) => zh ? cn : en
  const dxHint = prefs.mode === 'FT4'
    ? t('FT8 only', '仅支持 FT8 模式')
    : prefs.dx_needs_call
      ? t('Enter a target callsign first', '请先输入目标呼号')
      : null
  return [
    {
      id: 'wsjtx',
      label: 'WSJT-X',
      description: t('Original WSJT-X decoder', '原版 WSJT-X 解码器'),
    },
    {
      id: 'wsjtx-plus',
      label: 'WSJT-X+',
      description: t('Enhanced WSJT-X decoder', '增强版 WSJT-X 解码器'),
    },
    {
      id: 'jtdx',
      label: 'JTDX',
      description: t('Original JTDX decoder', '原版 JTDX 解码器'),
    },
    {
      id: 'hybrid',
      label: 'Hybrid',
      description: t('Hybrid decoding with multiple decoders', '多种解码器混合解码'),
    },
    {
      id: 'dx',
      label: 'DX',
      description: dxHint ?? t('Designed for chasing DXpeditions (FT8 only)', '专为追逐远征台设计，仅支持 FT8'),
      disabled: Boolean(dxHint),
    },
  ]
}

export function DecoderPicker({ name, prefs, zh, send, toolbar }) {
  const profile = name === 'profile'
  const choices = profile
    ? profileChoices(prefs, zh)
    : [
        { id: 'FT8', label: 'FT8' },
        { id: 'FT4', label: 'FT4', disabled: prefs.profile === 'dx' },
      ]
  const label = profile
    ? (zh ? '解码方案' : 'Profile')
    : (zh ? '解码模式' : 'Mode')
  return html`<${Picker} name=${name} value=${prefs[name]} choices=${choices} label=${label}
    toolbar=${toolbar} send=${send} />`
}
