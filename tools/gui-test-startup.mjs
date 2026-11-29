// The second, short part of the GUI test (tools/gui-test.ps1): the window was started with a
// project file as its argument, as a double-click on a .crucible file starts it (D-046). It has
// to open that project by itself.
//
//   node tools/gui-test-startup.mjs <debugging port> <the project's name>
const [port, name] = process.argv.slice(2)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

let page
for (let i = 0; i < 60 && !page; i++) {
  try { page = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((t) => t.type === 'page') } catch { /* not up yet */ }
  if (!page) await sleep(250)
}
if (!page) { console.log('FAIL  started with a project file: the window did not open its debugging port'); process.exit(2) }
const ws = new WebSocket(page.webSocketDebuggerUrl)
await new Promise((r) => ws.addEventListener('open', r))
let id = 0
const waits = new Map()
ws.addEventListener('message', (m) => { const d = JSON.parse(m.data); if (d.id && waits.has(d.id)) { waits.get(d.id)(d); waits.delete(d.id) } })
const send = (method, params = {}) => new Promise((r) => { const i = ++id; waits.set(i, r); ws.send(JSON.stringify({ id: i, method, params })) })
const js = async (expression) => (await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })).result?.result?.value

let seen = null
for (let i = 0; i < 80; i++) {
  seen = await js(`(async () => { if (!(window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke)) return null
    const r = await window.__TAURI_INTERNALS__.invoke('exec', { line: 'project.info', since: null })
    return { name: r.state.project.name, tracks: r.state.project.tracks.length, file: r.state.file ?? null, title: document.querySelector('#proj')?.textContent ?? '' } })()`).catch(() => null)
  if (seen && seen.name === name && seen.tracks > 0 && seen.title.includes(name)) break
  await sleep(250)
}
const ok = !!seen && seen.name === name && seen.tracks > 0 && /\.crucible$/i.test(seen.file ?? '') && seen.title.includes(name)
console.log(`${ok ? 'PASS' : 'FAIL'}  started with a project file, the window opens it  (${JSON.stringify(seen)})`)
ws.close()
process.exit(ok ? 0 : 1)
