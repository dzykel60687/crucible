// The real window, started with folders of its own and driven the way a hand does it. Shared by the
// checks (gui-test.ts) and by the random run (gui-chaos.ts).
//
// Mouse and keys go in through WebView2's debugging port as real input events (a press, about 90 ms,
// a release), not as script calls, so a click is lost here exactly when a person's would be. The
// machine's real projects, plugins and plugin list are left alone, and the system's own pickers are
// answered from the environment (`pick` in app/src-tauri/src/main.rs), except in gui-files.ts.
//
// All of it happens on a desktop of its own that no screen shows (`devtool hidden`), in shared mode
// and 60 dB down, so the computer can be used meanwhile (his word, 2026-12-28: "crucible keeps
// flashing in front of me"). For every tool here:
//   --show    on the screen, to watch it
//   --sound   with the drivers and the level a person has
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

// Whoever starts one of the tools starts it again, out of sight, and waits for it.
if (!process.env.CRUCIBLE_HIDDEN) {
  // The test instrument (crates/crucible-test-synth) and the dev tool, built if they are not.
  const built = spawnSync('cargo', ['build', '--release', '-p', 'crucible-test-synth', '-p', 'crucible-devtool'], { cwd: repo, encoding: 'utf8' })
  if (built.status) { console.log(`FAIL  the helpers do not build\n${built.stderr?.slice(-2000)}`); process.exit(2) }
  if (!process.argv.includes('--show')) {
    const r = spawnSync(join(repo, 'target', 'release', 'devtool.exe'), ['hidden', process.execPath, ...process.argv.slice(1)], { stdio: 'inherit', env: { ...process.env, CRUCIBLE_HIDDEN: '1' } })
    process.exit(r.status ?? 2)
  }
}

/** A MIDI file at this tempo and with so many quarters in a bar: a part for each name, with notes (key, from
 *  this beat, for so many). */
export function midiFile(bpm: number, parts: Record<string, [number, number, number][]>, bar = 4): Buffer {
  const big = (n: number, bytes: number) => Array.from({ length: bytes }, (_, i) => (n / 2 ** (8 * (bytes - 1 - i))) & 255)
  const later = (n: number) => (n < 128 ? [n] : n < 16_384 ? [n >> 7 | 128, n & 127] : [n >> 14 | 128, n >> 7 & 127 | 128, n & 127])
  const track = (bytes: number[]) => [...Buffer.from('MTrk'), ...big(bytes.length + 4, 4), ...bytes, 0, 255, 47, 0]
  const tracks = Object.entries(parts).map(([name, notes]) => {
    const all = notes.flatMap(([key, at, long]) => [[at * 480, 0x90, key, 100], [(at + long) * 480, 0x80, key, 0]]).sort((a, b) => a[0] - b[0] || a[1] - b[1])
    let now = 0
    return track([0, 255, 3, Buffer.byteLength(name), ...Buffer.from(name), ...all.flatMap(([at, ...m]) => { const wait = later(at - now); now = at; return [...wait, ...m] })])
  })
  return Buffer.from([...Buffer.from('MThd'), 0, 0, 0, 6, 0, 1, ...big(tracks.length + 1, 2), 1, 224, ...track([0, 255, 81, 3, ...big(Math.round(6e7 / bpm), 3), 0, 255, 88, 4, bar, 2, 24, 8]), ...tracks.flat()])
}

/** What a run needs: the helpers, and folders of its own named after it. Ends the program if
 *  something is missing. */
export function setUp(exe: string, port: string, name: string, pickers: 'answered' | 'real' = 'answered') {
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
    // Drawn although no screen shows it: the browser rests a window that nobody can see.
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port} --disable-features=CalculateNativeWinOcclusion --disable-backgrounding-occluded-windows --disable-renderer-backgrounding --disable-background-timer-throttling`,
    // Shared mode and 60 dB down (crucible-audio-io, output.rs), unless the drivers are to be tried.
    ...(process.argv.includes('--sound') ? {} : { CRUCIBLE_TEST_QUIET: '1' }),
    // A browser profile of its own: the person's layout and last folder stay as they are, and the
    // run works beside an open Crucible, whose browser has no debugging port.
    WEBVIEW2_USER_DATA_FOLDER: `${saveRoot}-browser`,

    // The window's per-user files (projects' working files, unsaved projects' audio, D-046).
    CRUCIBLE_DATA_DIR: `${saveRoot}-data`,
    // The run's own folders are in the temporary one, where a person's project would not be saved.
    CRUCIBLE_TEMP_DIR: `${saveRoot}-temp`,
    CRUCIBLE_VST3_PATH: join(plugins, 'vst3'),
    CRUCIBLE_PLUGIN_CATALOG: join(plugins, 'plugins.json'),
    // What Show in Explorer would show is written here. Explorer itself runs on the person's own desktop,
    // wherever the window is: every tool that clicks at random would open folders there.
    CRUCIBLE_TEST_SHOW: `${saveRoot}-shown`,
    // Answers in place of the system's file windows, unless those are what is tested (gui-files.ts).
    ...(pickers === 'answered' ? { CRUCIBLE_TEST_PICK_FOLDER: saveRoot, CRUCIBLE_TEST_PICK_SAVE: join(saveRoot, 'Picked name.wav'), ...(cdFile ? { CRUCIBLE_TEST_PICK_FILES: cdFile } : {}) } : {}),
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
    /** As a double-click on a file starts it: with that file's folder as its working folder. */
    startIn: (cwd: string, ...args: string[]): ChildProcess => spawn(exe, args, { cwd, env, stdio: 'ignore' }),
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

/** One order to the browser itself, not to the page in it: to end one of its parts, say. Whether it
 *  still answers after that is another matter. */
export async function toBrowser(port: string, method: string) {
  const { webSocketDebuggerUrl } = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json() as { webSocketDebuggerUrl: string }
  const ws = new WebSocket(webSocketDebuggerUrl)
  await new Promise((r) => ws.addEventListener('open', r))
  ws.send(JSON.stringify({ id: 1, method }))
  await Promise.race([new Promise((r) => { ws.addEventListener('message', r); ws.addEventListener('close', r) }), sleep(2000)])
  ws.close()
}

/** Copy, cut and paste of text, in the page alone. The real ones use the person's clipboard: what they had just copied
 *  was gone, and what they had copied was typed into the test. (And with the computer locked Windows gives it to nobody:
 *  a paste then took seconds, long enough for the page to count as lost. Random hand, 732.) */
const OWN_CLIPBOARD = `(() => {
  if (window.__clipboard !== undefined) return
  window.__clipboard = ''
  addEventListener('keydown', (e) => {
    const k = e.key.toLowerCase(), t = e.target, field = t instanceof HTMLInputElement || t instanceof HTMLTextAreaElement, marked = String(getSelection() ?? '')
    if (!e.ctrlKey || e.altKey || !(field ? 'cxv' : marked ? 'cx' : '').includes(k)) return
    e.preventDefault()
    if (!field) { window.__clipboard = marked; return }
    // (A number field does not say what is marked in it. And text can be marked elsewhere with the cursor still in a field.)
    const from = t.selectionStart, to = t.selectionEnd, some = from !== null && from !== to
    if (k !== 'v') { if (some || marked) window.__clipboard = some ? t.value.slice(from, to) : marked }
    if (k === 'c' || (k === 'x' && !some)) return
    const text = k === 'v' ? window.__clipboard.replace(/[\\r\\n]+/g, ' ') : ''
    if (from === null) t.value = text
    else t.setRangeText(text, from, to, 'end')
    t.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: k === 'v' ? 'insertFromPaste' : 'deleteByCut' }))
  }, true)
})()`

/** The page of the window on the debugging port, once it is up and has built itself. Null: never. */
export async function attach(port: string) {
  let ws: WebSocket | null = null
  for (let i = 0; i < 60 && !ws; i++) {
    let page: any = null
    try { page = (await (await fetch(`http://127.0.0.1:${port}/json`, { signal: AbortSignal.timeout(3000) })).json()).find((t: any) => t.type === 'page') } catch { /* not up yet */ }
    // A page on its way out is still listed, and never opens.
    const s = page && new WebSocket(page.webSocketDebuggerUrl)
    if (s && await Promise.race([new Promise((r) => { s.addEventListener('open', () => r(true)); s.addEventListener('error', () => r(false)) }), sleep(3000)])) ws = s
    else { s?.close(); await sleep(250) }
  }
  if (!ws) return null
  let id = 0
  const waits = new Map<number, (d: any) => void>()
  const pageErrors: string[] = []
  ws.addEventListener('message', (m) => {
    const d = JSON.parse(String(m.data))
    if (d.id && waits.has(d.id)) { waits.get(d.id)!(d); waits.delete(d.id) }
    // The page there is now, and each one after it: a page loaded again would have the person's clipboard.
    if (d.method === 'Runtime.executionContextCreated' && d.params.context.auxData?.isDefault) void send('Runtime.evaluate', { expression: OWN_CLIPBOARD, contextId: d.params.context.id })
    if (d.method === 'Runtime.exceptionThrown') pageErrors.push(d.params.exceptionDetails.exception?.description ?? d.params.exceptionDetails.text)
  })
  // The window gone: nothing is waited for any more.
  ws.addEventListener('close', () => { for (const w of waits.values()) w({}); waits.clear() })
  const send = (method: string, params = {}): Promise<any> => new Promise((r) => {
    if (ws!.readyState !== WebSocket.OPEN) return r({})
    const i = ++id
    waits.set(i, r)
    ws!.send(JSON.stringify({ id: i, method, params }))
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
    let r = await rectOf(sel, nth)
    // On a busy computer the page draws late: up to a second was seen with five windows starting at once.
    for (let i = 0; i < 60 && !r && nth >= 0; i++) { await sleep(50); r = await rectOf(sel, nth) }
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
  /** A finger: put down, moved in ten steps, lifted. */
  async function finger(x0: number, y0: number, x1: number, y1: number) {
    const at = (type: string, points: object[]) => send('Input.dispatchTouchEvent', { type, touchPoints: points })
    await at('touchStart', [{ x: x0, y: y0 }])
    await sleep(60)
    for (let i = 1; i <= 10; i++) { await at('touchMove', [{ x: x0 + (x1 - x0) * i / 10, y: y0 + (y1 - y0) * i / 10 }]); await sleep(16) }
    await at('touchEnd', [])
    await sleep(250)
  }
  /** A swipe with two fingers on a touchpad: `n` small turns of the wheel, a screen's frame apart. */
  async function swipe(x: number, y: number, dx: number, dy: number, n = 60, modifiers = 0) {
    for (let i = 0; i < n; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseWheel', x, y, deltaX: dx / n, deltaY: dy / n, modifiers }); await sleep(8) }
  }
  const wheel = async (x: number, y: number, deltaY: number, modifiers = 0) => { await send('Input.dispatchMouseEvent', { type: 'mouseWheel', x, y, deltaX: 0, deltaY, modifiers }); await sleep(120) }
  /** Files dropped on the window, as Windows hands them over: a real drag from Explorer cannot be
   *  made here, so the event Tauri would send is sent. `x`, `y` in the page. */
  const drop = (paths: string[], x: number, y: number) => js(`window.__TAURI_INTERNALS__.invoke('plugin:event|emit_to', { target: { kind: 'Webview', label: 'main' }, event: 'tauri://drag-drop', payload: { paths: ${JSON.stringify(paths)}, position: { x: ${x} * devicePixelRatio, y: ${y} * devicePixelRatio } } })`)

  /** The piano roll as it is drawn (piano.ts, `data-view`): its place, pixels a beat, highest pitch, row
   *  height, its clip, and the numbers of the selected notes. */
  const rollNow = async () => {
    const r: { x: number; y: number; w: number; h: number; cx: number; cy: number } = await rectOf('#panel-body .roll canvas'), d = await js(`({ ...document.querySelector('#panel-body .roll canvas').dataset })`)
    const v = JSON.parse(d.view) as { left: number; ppb: number; hi: number; row: number; keys: number; rul: number; vel: number; bar: number }
    const foot = r.h - v.vel - v.bar
    return {
      ...r, ...v, clip: Number(d.clip), picked: d.picked as string, drawn: Number(d.drawn), rows: Math.round((foot - v.rul) / v.row), foot: r.y + foot,
      /** Where a pitch at a beat of the clip's content is on the screen; and the beat at a place. */
      at: (pitch: number, beat: number): [number, number] => [r.x + v.keys + (beat - v.left) * v.ppb, r.y + v.rul + (v.hi - pitch + 0.5) * v.row],
      beat: (x: number) => v.left + (x - r.x - v.keys) / v.ppb,
    }
  }

  /** Everything a popup must be: on screen, a real size, nothing with text squashed flat, and no text that
   *  runs out of its place (a message's neither). */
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
        if (c.tagName === 'BUTTON' && c.scrollHeight > c.clientHeight + 4) out.push('more lines than the button has room for: "' + c.textContent.trim().slice(0, 30) + '"')
      }
    }
    for (const el of document.querySelectorAll('#layer .dialog, #layer .menu, #toasts .toast')) {
      const right = el.getBoundingClientRect().right, texts = document.createTreeWalker(el, NodeFilter.SHOW_TEXT), range = document.createRange()
      while (texts.nextNode()) {
        const p = texts.currentNode.parentElement
        range.selectNode(texts.currentNode)
        const t = range.getBoundingClientRect()
        // (What is cut off with "..." is meant to be.)
        if (t.width && getComputedStyle(p).overflowX === 'visible' && t.right > Math.min(right, p.getBoundingClientRect().right) + 2) out.push('runs out of its place: "' + p.textContent.trim().slice(0, 30) + '"')
      }
    }
    return out
  })()`)
  return {
    exec, status, project, rectOf, mouse, clickAt, click, rightClick, menuLines, menuPick, trackOptions, drag, dragWith, finger, swipe, key, wheel, drop, rollNow, popupProblems,
    escape: () => key('Escape', 'Escape', 27),
    layerOpen: () => js(`document.getElementById('layer').children.length > 0`),
    /** Where the timeline's view is: scroll in pixels, pixels per beat, and where the song's end is drawn. */
    view: async () => { const [x, ppb, end] = (await js(`document.getElementById('timeline').dataset.view ?? ''`)).split(' ').map(Number); return { x, ppb, end } },
  }
}
