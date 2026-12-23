// The real window, started with folders of its own and driven the way a hand does it. Shared by the
// checks (gui-test.ts) and by the random run (gui-chaos.ts).
//
// Mouse and keys go in through WebView2's debugging port as real input events (a press, about 90 ms,
// a release), not as script calls, so a click is lost here exactly when a person's would be. The
// machine's real projects, plugins and plugin list are left alone, and the system's own pickers,
// which no script can work, are answered from the environment (`pick` in app/src-tauri/src/main.rs).
//
// PLATFORM: Windows (WebView2's debugging port; devtool's Win32 calls). macOS and Linux: start the
// window with its web inspector's remote port instead; the rest is portable.
import { spawn, spawnSync, type ChildProcess } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

export const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..')
/** Ticks per beat: must equal `PPQ` in crucible-project (D-050). */
export const PPQ = 9_600_000
export const sleep = (ms: number): Promise<void> => new Promise((r) => setTimeout(r, ms))
export const alive = (pid: number | undefined) => { try { process.kill(Number(pid), 0); return true } catch { return false } }

/** What a run needs: the helpers built, and folders of its own named after it. Ends the program if
 *  something is missing. */
export function setUp(exe: string, port: string, name: string) {
  // The test instrument (crates/crucible-test-synth) and the dev tool, built if they are not.
  spawnSync('cargo', ['build', '--release', '-p', 'crucible-test-synth', '-p', 'crucible-devtool'], { cwd: repo, stdio: 'ignore' })
  const devtool = join(repo, 'target', 'release', 'devtool.exe')
  const synth = join(repo, 'target', 'release', 'crucible_test_synth.dll')
  const missing = [exe, devtool, synth].filter((f) => !existsSync(f))
  if (missing.length) { console.log(`FAIL  missing: ${missing.join(', ')}`); process.exit(2) }

  // Where the pickers' answers point: an empty folder to save projects in, and a file to import. The
  // file is a copy: audio is used where it is (D-049), and the test moves it to make it go missing.
  const mine = `crucible-${name}-${process.pid}`, saveRoot = join(tmpdir(), mine)
  mkdirSync(saveRoot, { recursive: true })
  const cdPath = join(repo, 'dist', 'test-audio', 'cd-44k1.wav')
  const cdFile = existsSync(cdPath) ? join(`${saveRoot}-in`, 'cd-44k1.wav') : ''
  if (cdFile) { mkdirSync(dirname(cdFile), { recursive: true }); copyFileSync(cdPath, cdFile) }
  // Plugins (D-044): a folder holding the test instrument, and a plugin list of the run's own.
  const plugins = `${saveRoot}-plugins`, inner = join(plugins, 'vst3', 'Crucible Test Tone.vst3', 'Contents', 'x86_64-win')
  mkdirSync(inner, { recursive: true })
  copyFileSync(synth, join(inner, 'Crucible Test Tone.vst3'))
  const env: Record<string, string> = {
    ...(process.env as Record<string, string>),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    // A browser profile of its own: the person's layout and last folder stay as they are, and the
    // run works beside an open Crucible, whose browser has no debugging port.
    WEBVIEW2_USER_DATA_FOLDER: `${saveRoot}-browser`,
    CRUCIBLE_TEST_PICK_FOLDER: saveRoot,
    CRUCIBLE_TEST_PICK_SAVE: join(saveRoot, 'Picked name.wav'),
    // The window's per-user files (projects' working files, unsaved projects' audio, D-046).
    CRUCIBLE_DATA_DIR: `${saveRoot}-data`,
    CRUCIBLE_VST3_PATH: join(plugins, 'vst3'),
    CRUCIBLE_PLUGIN_CATALOG: join(plugins, 'plugins.json'),
    ...(cdFile ? { CRUCIBLE_TEST_PICK_FILES: cdFile } : {}),
  }
  return {
    devtool, saveRoot, cdFile, env,
    logFile: join(dirname(exe), 'crucible-app.log'),
    /** Run a devtool command and collect what it says. */
    tool: (...args: string[]): Promise<string> => new Promise((done) => {
      let out = ''
      const p = spawn(devtool, args)
      p.stdout.on('data', (d) => { out += d })
      p.stderr.on('data', (d) => { out += d })
      p.on('close', () => done(out))
    }),
    start: (...args: string[]): ChildProcess => spawn(exe, args, { env, stdio: 'ignore' }),
    /** Close the window as its X does; after four seconds, end it. */
    async stop(app: ChildProcess) {
      if (!alive(app.pid)) return
      spawnSync(devtool, ['close-window', '--pid', String(app.pid)])
      for (let i = 0; i < 40 && alive(app.pid); i++) await sleep(100)
      if (alive(app.pid)) app.kill()
    },
    /** Everything this run made: the folders whose names begin with its own. The browser lets go of
     *  its profile a moment after the window is gone. */
    async cleanUp() {
      for (const d of readdirSync(tmpdir()).filter((d) => d.startsWith(mine)).map((d) => join(tmpdir(), d))) {
        for (let i = 0; existsSync(d); i++) {
          try { rmSync(d, { recursive: true, force: true }) } catch { if (i === 60) { console.log(`left behind: ${d}`); break } }
          if (existsSync(d)) await sleep(250)
        }
      }
    },
  }
}

/** The page of the window on the debugging port, once it is up and has built itself. Null: never. */
export async function attach(port: string) {
  let page: any = null
  for (let i = 0; i < 60 && !page; i++) {
    try { page = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((t: any) => t.type === 'page') } catch { /* not up yet */ }
    if (!page) await sleep(250)
  }
  if (!page) return null
  const ws = new WebSocket(page.webSocketDebuggerUrl)
  await new Promise((r) => ws.addEventListener('open', r))
  let id = 0
  const waits = new Map<number, (d: any) => void>()
  const pageErrors: string[] = []
  ws.addEventListener('message', (m) => {
    const d = JSON.parse(String(m.data))
    if (d.id && waits.has(d.id)) { waits.get(d.id)!(d); waits.delete(d.id) }
    if (d.method === 'Runtime.exceptionThrown') pageErrors.push(d.params.exceptionDetails.exception?.description ?? d.params.exceptionDetails.text)
  })
  // The window gone: nothing is waited for any more.
  ws.addEventListener('close', () => { for (const w of waits.values()) w({}); waits.clear() })
  const send = (method: string, params = {}): Promise<any> => new Promise((r) => {
    if (ws.readyState !== WebSocket.OPEN) return r({})
    const i = ++id
    waits.set(i, r)
    ws.send(JSON.stringify({ id: i, method, params }))
  })
  await send('Runtime.enable')
  const js = async (expression: string): Promise<any> => {
    const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })
    if (r.result?.exceptionDetails) throw new Error(`in the page: ${r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails.text}\n${expression.slice(0, 200)}`)
    return r.result?.result?.value
  }
  // The port answers before the page has loaded.
  for (let i = 0; i < 80; i++) {
    if (await js(`!!(window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke && document.getElementById('t-play'))`).catch(() => false)) break
    await sleep(125)
  }
  return { ws, send, js, pageErrors, ...hand(send, js) }
}

/** Mouse, keys, and what is on the screen. */
function hand(send: (method: string, params?: object) => Promise<any>, js: (expression: string) => Promise<any>) {
  /** A command straight to the engine, past the window (which learns of it at its next look). */
  const exec = (line: string) => js(`window.__TAURI_INTERNALS__.invoke('exec', { line: ${JSON.stringify(line)}, since: null }).then((r) => r.replies.map((x) => ({ ok: x.ok, text: x.text ?? x.message ?? '', data: x.data ?? null, code: x.code })))`)
  const status = async () => (await exec('transport.status'))[0].data
  const project = () => js(`window.__TAURI_INTERNALS__.invoke('exec', { line: 'project.info', since: null }).then((r) => r.state.project)`)

  const rectOf = (sel: string, nth = 0) => js(`(() => { const e = document.querySelectorAll(${JSON.stringify(sel)})[${nth}]; if (!e) return null; const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height, cx: r.x + r.width / 2, cy: r.y + r.height / 2 } })()`)
  const mouse = (type: string, x: number, y: number, extra = {}) => send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1, ...extra })
  async function clickAt(x: number, y: number, hold = 90, count = 1) {
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })
    await mouse('mousePressed', x, y, { clickCount: count })
    await sleep(hold)
    await mouse('mouseReleased', x, y, { clickCount: count })
  }
  async function click(sel: string, nth = 0, hold = 90) {
    const r = await rectOf(sel, nth)
    if (!r) throw new Error(`nothing matches ${sel} [${nth}]`)
    if (!r.w || !r.h) throw new Error(`${sel} [${nth}] is there but not to be seen`)
    await clickAt(r.cx, r.cy, hold)
    await sleep(160)
  }
  async function rightClick(sel: string, nth = 0) {
    const r = await rectOf(sel, nth)
    if (!r) throw new Error(`nothing matches ${sel} [${nth}]`)
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: r.cx, y: r.cy })
    await mouse('mousePressed', r.cx, r.cy, { button: 'right' })
    await sleep(90)
    await mouse('mouseReleased', r.cx, r.cy, { button: 'right' })
    await sleep(160)
  }
  /** The open menu's lines, and a click on the first whose text starts with `text`. */
  const menuLines = () => js(`[...document.querySelectorAll('#layer .menu button')].map((b) => b.textContent)`)
  async function menuPick(text: string) {
    const i = (await menuLines()).findIndex((x: string) => x.startsWith(text))
    if (i < 0) throw new Error(`the menu has no "${text}": ${(await menuLines()).join(' | ')}`)
    await click('#layer .menu button', i)
  }
  /** Open the options (the wrench) of the last track, or of track row `nth`. */
  async function trackOptions(nth = -1) {
    const n = nth < 0 ? (await js(`document.querySelectorAll('#header-rows .tbtn.opt').length`)) + nth : nth
    await click('#header-rows .tbtn.opt', n)
    await sleep(150)
  }
  /** `modifiers`: 1 Alt, 2 Ctrl, 8 Shift, added up. */
  async function dragWith(x0: number, y0: number, x1: number, y1: number, modifiers = 0) {
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: x0, y: y0, modifiers })
    await mouse('mousePressed', x0, y0, { modifiers })
    for (let i = 1; i <= 8; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: x0 + (x1 - x0) * i / 8, y: y0 + (y1 - y0) * i / 8, button: 'left', buttons: 1, modifiers }); await sleep(15) }
    await mouse('mouseReleased', x1, y1, { modifiers })
    await sleep(250)
  }
  const drag = (x0: number, y0: number, x1: number, y1: number) => dragWith(x0, y0, x1, y1)
  async function key(k: string, code: string, vk: number, mods = 0, text?: string) {
    await send('Input.dispatchKeyEvent', { type: 'keyDown', key: k, code, windowsVirtualKeyCode: vk, modifiers: mods, ...(text ? { text } : {}) })
    await send('Input.dispatchKeyEvent', { type: 'keyUp', key: k, code, windowsVirtualKeyCode: vk, modifiers: mods })
    await sleep(160)
  }
  const wheel = async (x: number, y: number, deltaY: number, modifiers = 0) => { await send('Input.dispatchMouseEvent', { type: 'mouseWheel', x, y, deltaX: 0, deltaY, modifiers }); await sleep(120) }
  /** Files dropped on the window, as Windows hands them over: a real drag from Explorer cannot be
   *  made here, so the event Tauri would send is sent. `x`, `y` in the page. */
  const drop = (paths: string[], x: number, y: number) => js(`window.__TAURI_INTERNALS__.invoke('plugin:event|emit_to', { target: { kind: 'Webview', label: 'main' }, event: 'tauri://drag-drop', payload: { paths: ${JSON.stringify(paths)}, position: { x: ${x} * devicePixelRatio, y: ${y} * devicePixelRatio } } })`)

  /** Everything a popup must be: on screen, a real size, and nothing with text squashed flat. */
  const popupProblems = () => js(`(() => {
    const out = []
    for (const el of document.querySelectorAll('#layer .dialog, #layer .menu')) {
      const r = el.getBoundingClientRect()
      if (r.width < 80 || r.height < 30) out.push('tiny: ' + Math.round(r.width) + 'x' + Math.round(r.height))
      if (r.left < 0 || r.top < 0 || r.right > innerWidth + 1 || r.bottom > innerHeight + 1) out.push('partly off screen')
      for (const c of el.querySelectorAll('*')) {
        if (!c.children.length && c.textContent.trim() && c.tagName !== 'OPTION' && c.getClientRects().length) {
          const cr = c.getBoundingClientRect()
          if (cr.height < 4 || cr.width < 4) out.push('squashed: "' + c.textContent.trim().slice(0, 30) + '"')
        }
        if (c.classList && c.classList.contains('list') && c.children.length && c.getBoundingClientRect().height < 10) out.push('a list is collapsed')
      }
    }
    return out
  })()`)
  return {
    exec, status, project, rectOf, mouse, clickAt, click, rightClick, menuLines, menuPick, trackOptions, drag, dragWith, key, wheel, drop, popupProblems,
    escape: () => key('Escape', 'Escape', 27),
    layerOpen: () => js(`document.getElementById('layer').children.length > 0`),
    /** Where the timeline's view is: scroll in pixels, pixels per beat, and where the song's end is drawn. */
    view: async () => { const [x, ppb, end] = (await js(`document.getElementById('timeline').dataset.view ?? ''`)).split(' ').map(Number); return { x, ppb, end } },
  }
}
