// Refresh the small checked-in browser runtime from package-lock.json.
// This is only needed for upgrades. Building the desktop app requires no Node.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'

mkdirSync('ui/vendor', { recursive: true })
for (const [name, entry] of Object.entries({
  preact: 'preact/dist/preact.module.js',
  hooks: 'preact/hooks/dist/hooks.module.js',
  htm: 'htm/dist/htm.module.js',
})) {
  const source = readFileSync(`node_modules/${entry}`, 'utf8')
    .replace(/\/\/# sourceMappingURL=.*$/gm, '')
    .trimEnd()
    .replace('from"preact"', 'from"./preact.js"')
  writeFileSync(`ui/vendor/${name}.js`, `${source}\n`)
}
for (const name of ['preact', 'htm']) {
  writeFileSync(`ui/vendor/${name}.LICENSE.txt`, readFileSync(`node_modules/${name}/LICENSE`))
}
