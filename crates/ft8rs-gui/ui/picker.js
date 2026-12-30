import { html, useLayoutEffect, useRef, useState } from './vendor.js'

export function Picker(props) {
  // Device order can change during refresh. The default device has an empty ID.
  const [activeId, setActiveId] = useState(null)
  const trigger = useRef(null)
  const popup = useRef(null)
  const open = activeId !== null
  // Audio level updates recreate choices without changing the menu's layout.
  const content = open && props.choices.map(item => item.label + (item.description ?? '')).join('\n')
  useLayoutEffect(() => {
    if (!open)
      return
    const anchor = trigger.current.getBoundingClientRect()
    const box = popup.current
    if (!props.toolbar)
      box.style.minWidth = `${anchor.width}px`
    const width = box.getBoundingClientRect().width
    const left = props.toolbar
      ? anchor.left
      : anchor.right - width
    box.style.left = `${Math.max(6, Math.min(left, window.innerWidth - width - 6))}px`
    const below = window.innerHeight - anchor.bottom - 10
    const above = anchor.top - 10
    const up = above > below && box.scrollHeight + 2 > below
    box.style.maxHeight = `${up ? above : below}px`
    box.style.top = up
      ? 'auto'
      : `${anchor.bottom + 4}px`
    box.style.bottom = up
      ? `${window.innerHeight - anchor.top + 4}px`
      : 'auto'
  }, [open, props.toolbar, content])
  useLayoutEffect(() => {
    if (!open)
      return
    const close = () => setActiveId(null)
    // Scrolling the live decode log must not dismiss the toolbar picker.
    const scroller = trigger.current.closest('[role="tabpanel"]')
    window.addEventListener('blur', close)
    window.addEventListener('resize', close)
    scroller?.addEventListener('scroll', close)
    return () => {
      window.removeEventListener('blur', close)
      window.removeEventListener('resize', close)
      scroller?.removeEventListener('scroll', close)
    }
  }, [open])
  useLayoutEffect(() => {
    if (open)
      popup.current.querySelector('.active')?.scrollIntoView({ block: 'nearest' })
  }, [activeId, content, open])
  return pickerView(props, activeId, setActiveId, trigger, popup)
}

export function pickerView({ name, value, choices, label, send, toolbar, onOpen }, activeId, setActiveId, trigger, popup) {
  const selected = choices.find(item => item.id === value)
  const open = activeId !== null
  const active = choices.find(item => item.id === activeId) ?? selected ?? choices[0]
  const close = () => setActiveId(null)
  const listId = `${name}-options`
  const optionId = id => `${name}-${encodeURIComponent(id)}`

  function highlight(item) {
    if (!item)
      return
    if (!open)
      onOpen?.()
    setActiveId(item.id)
  }

  function choose(item) {
    if (item.disabled)
      return
    close()
    if (item.id !== value)
      send('edit', { [name]: item.id })
  }

  function keydown(e) {
    if (e.isComposing || e.ctrlKey || e.metaKey)
      return
    const enabled = choices.filter(item => !item.disabled)
    const index = enabled.indexOf(active)
    switch (e.key) {
      case 'Escape':
        if (!open)
          return
        close()
        break
      case 'ArrowDown':
        highlight(open
          ? enabled[index + 1]
          : active)
        break
      case 'ArrowUp':
        highlight(open
          ? enabled[index < 0
            ? enabled.length - 1
            : index - 1]
          : active)
        break
      case 'Home':
        highlight(enabled[0])
        break
      case 'End':
        highlight(enabled.at(-1))
        break
      case 'Enter':
      case ' ':
        if (open)
          choose(active)
        else
          highlight(active)
        break
      default:
        return
    }
    e.preventDefault()
    e.stopPropagation()
  }

  const List = choices[0]?.description ? 'dl' : 'div'
  return html`<div class=${toolbar ? 'picker-field' : 'dlg-row picker-field'}>
    ${!toolbar && html`<span>${label}</span>`}
    <button type="button" name=${name} role="combobox" ref=${trigger}
      class=${toolbar ? 'picker mode-picker' : 'picker'}
      title=${!toolbar
        ? selected?.label
        : null}
      aria-label=${label} aria-expanded=${open} aria-controls=${open ? listId : null}
      aria-activedescendant=${open
        ? optionId(active.id)
        : null}
      onClick=${(e) => {
        e.currentTarget.focus()
        if (open)
          close()
        else
          highlight(active)
      }} onBlur=${close} onKeyDown=${keydown}>
      <span>${selected?.label}</span>
    </button>
    ${open && html`<${List} class="picker-popup" ref=${popup} role="listbox" id=${listId}
      aria-label=${label} data-tauri-drag-region="false" onMouseDown=${e => e.preventDefault()}>
      ${choices.map(item => html`
        <div key=${item.id} id=${optionId(item.id)} role="option" title=${item.title}
          aria-selected=${selected === item} aria-disabled=${Boolean(item.disabled)}
          aria-labelledby=${item.description && `name-${item.id}`}
          aria-describedby=${item.description && `desc-${item.id}`}
          class=${active === item
            ? 'active'
            : ''} onClick=${() => choose(item)}>
          ${item.description
            ? html`
            <dt id=${`name-${item.id}`}>${item.label}</dt>
            <dd id=${`desc-${item.id}`}>${item.description}</dd>`
            : item.label}
        </div>`)}
    <//>`}
  </div>`
}
