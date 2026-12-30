import htm from './vendor/htm.js'
import { h } from './vendor/preact.js'

export { useEffect, useLayoutEffect, useRef, useState } from './vendor/hooks.js'
export { h, render } from './vendor/preact.js'
export const html = htm.bind(h)
