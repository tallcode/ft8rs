import { html, render, useLayoutEffect, useRef, useState } from './vendor.js'

const empty = {
  own: false,
  target: false,
  custom: false,
  query: '',
}

export function filterTerms(selection, { own, target }) {
  const terms = [
    selection.own && own,
    selection.target && target,
    ...(selection.custom
      ? selection.query.split(/[\s,，、;；]+/)
      : []),
  ]
  return [
    ...new Set(terms.filter(Boolean).map(value => value.toUpperCase())),
  ]
}

export function filterSummary(terms, zh) {
  if (terms.length <= 1)
    return terms[0] || ''
  return zh
    ? `${terms[0]} 等 ${terms.length} 个呼号`
    : `${terms[0]} + ${terms.length - 1} more`
}

function CallFilter({ context, onApply }) {
  const { zh, own, target } = context
  const [applied, setApplied] = useState(empty)
  const [draft, setDraft] = useState(null)
  const trigger = useRef(null)
  const popup = useRef(null)
  const input = useRef(null)
  const open = draft !== null
  const terms = filterTerms(applied, context)
  const shortcut = document.getElementById('toolbar')?.dataset.platform === 'macos'
    ? '⌘F'
    : 'Ctrl+F'
  const heading = zh ? '筛选呼号' : 'Filter callsigns'
  const title = [
    `${heading} (${shortcut})`,
    terms.join(', '),
  ].filter(Boolean).join('\n')

  // Live rows and setting changes should never commit an open draft.
  useLayoutEffect(() => {
    onApply(filterTerms(applied, { own, target }))
  }, [applied, own, target, onApply])

  function show() {
    if (open)
      input.current.select()
    else
      setDraft(applied)
  }
  function close() {
    setDraft(null)
    trigger.current.focus({ preventScroll: true })
  }
  useLayoutEffect(() => {
    function shortcutKey(e) {
      if (e.isComposing || e.defaultPrevented || document.querySelector('dialog[open]'))
        return
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'f') {
        e.preventDefault()
        show()
      }
      else if (open && e.key === 'Escape') {
        e.preventDefault()
        close()
      }
    }
    document.addEventListener('keydown', shortcutKey)
    return () => document.removeEventListener('keydown', shortcutKey)
  }, [open, applied])

  useLayoutEffect(() => {
    if (!open)
      return
    const box = popup.current
    const place = () => {
      const rect = trigger.current.getBoundingClientRect()
      box.style.left = `${Math.max(8, Math.min(rect.left, window.innerWidth - box.offsetWidth - 8))}px`
      box.style.top = `${rect.bottom + 6}px`
    }
    const outside = (e) => {
      if (!box.contains(e.target) && !trigger.current.contains(e.target))
        setDraft(null)
    }
    place()
    input.current.focus()
    input.current.select()
    window.addEventListener('resize', place)
    document.addEventListener('pointerdown', outside)
    document.addEventListener('focusin', outside)
    return () => {
      window.removeEventListener('resize', place)
      document.removeEventListener('pointerdown', outside)
      document.removeEventListener('focusin', outside)
    }
  }, [open])

  function option(key, label, value, hint) {
    const disabled = key !== 'custom' && !value
    return html`
      <label class="rx-choice" title=${disabled ? hint : undefined}>
        <input type="checkbox" name=${key} checked=${!disabled && draft[key]} disabled=${disabled}
          onChange=${(e) => {
            const checked = e.currentTarget.checked
            setDraft({ ...draft, [key]: checked })
            if (key === 'custom' && checked)
              input.current.focus()
          }}/>
        ${label}
        ${value && html`<span>${value}</span>`}
      </label>
    `
  }
  function confirm(e) {
    e.preventDefault()
    if (draft.custom && !filterTerms({ custom: true, query: draft.query }, context).length) {
      input.current.focus()
      return
    }
    setApplied({ ...draft, own: draft.own && !!own, target: draft.target && !!target })
    close()
  }
  return html`
    <button type="button" class="rx-find" ref=${trigger} title=${title}
      data-filtered=${terms.length > 0} aria-label=${title} aria-haspopup="dialog"
      aria-expanded=${open} onClick=${open ? close : show}>
      <svg viewBox="0 0 20 20" aria-hidden="true">
        <path d="M2 3.5h16l-6.3 7.2v4.8l-3.4 1.6v-6.4Z"/>
      </svg>
      ${terms.length > 0 && html`<span>${filterSummary(terms, zh)}</span>`}
    </button>
    ${open && html`
      <form ref=${popup} class="rx-filter" role="dialog" aria-label=${heading} onSubmit=${confirm}>
        ${option('own', zh ? '本台' : 'My callsign', own, zh ? '请先在设置中填写本台呼号' : 'Set your callsign in Settings first')}
        ${option('target', zh ? '目标台' : 'Target callsign', target, zh ? '请先输入目标呼号' : 'Enter a target callsign first')}
        ${option('custom', zh ? '指定呼号' : 'Specific callsigns')}
        <input type="text" class="rx-query" ref=${input} value=${draft.query} spellcheck="false"
          aria-label=${zh ? '指定呼号' : 'Specific callsigns'} autocomplete="off"
          placeholder=${zh ? '多个呼号用空格或逗号分隔' : 'Separate calls with spaces or commas'}
          onInput=${(e) => {
            const query = e.currentTarget.value
            setDraft({ ...draft, query, custom: !!query.trim() })
          }}/>
        <div class="rx-filter-actions">
          <button type="button" onClick=${() => setDraft(empty)}>${zh ? '清空' : 'Clear'}</button>
          <button type="button" onClick=${close}>${zh ? '取消' : 'Cancel'}</button>
          <button class="primary" type="submit">${zh ? '确定' : 'Apply'}</button>
        </div>
      </form>
    `}
  `
}

export function mountFilter(container, onApply) {
  return {
    update(context) {
      render(html`<${CallFilter} context=${context} onApply=${onApply}/>`, container)
    },
    destroy() {
      render(null, container)
    },
  }
}
