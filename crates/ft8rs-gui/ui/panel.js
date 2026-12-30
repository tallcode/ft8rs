import {h, render} from './vendor.js'
import {Dialogs} from './dialogs.js'
import {send, connect} from './bridge.js'

const root = document.getElementById('app')
root.replaceChildren()
window.addEventListener('ft8rs-close', () => {
  document.activeElement?.blur()
  send('dialog', null)
})
connect(state => {
  document.documentElement.lang = state.zh ? 'zh-CN' : 'en'
  render(h(Dialogs,{state,send}),root)
})
