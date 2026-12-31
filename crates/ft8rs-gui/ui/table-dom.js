// Element factories shared by the virtual table and DX panel.
export function make(tag, cls, text) {
  const el = document.createElement(tag)
  el.className = cls
  if (text != null)
    el.textContent = text
  return el
}
export const div = (cls, text) => make('div', cls, text)
export const span = (cls = '', text) => make('span', cls, text)
