// Chaos: the REAL window in the hands of somebody who clicks, drags, types and drops things at
// random, plays and stops, imports, exports, saves, opens and undoes, one on top of the other
// (asked for 2026-12-22: "try to create chaos and see how it handles it").
//
//   node tools/gui-chaos.ts                         # a minute, with a seed of its own (printed)
//   node tools/gui-chaos.ts --seed 7 --minutes 5    # the same hand again, for longer
//   node tools/gui-chaos.ts dist/app/crucible-app.exe
//   node tools/gui-chaos.ts --slow                  # answers come late and in another order, one
//                                                   # command in 200 is refused (testing.rs)
//   node tools/gui-chaos.ts --bad-plugin            # the instrument misbehaves as well: slow, refusing,
//                                                   # another size all the time; what, the seed says
//   node tools/gui-chaos.ts --bad-plugin "storm getState:slow=300"   # or these faults (the test
//                                                   # instrument's faults.rs lists them)
//
// No single step is checked. What has to hold all the time, however it got there:
//   - the window's code throws nothing, and it answers;
//   - the window and the engine agree on the song, to the last value, and the tracks on the screen
//     are those of the song;
//   - whatever is open closes with Escape and fits the window; Play plays, Stop stops;
//   - the log has no crash; the window closes when asked, whatever it is doing.
// Each act takes its dice from the seed and its own number, so a run with the same seed chooses the
// same acts; what they find on the screen can still differ (an export that took longer, a file that
// loaded later), and from there the runs part. The log lists what was done.
//
// It works on a copy of the program, in folders of its own, and keeps the volume at -60 dB in
// Shared mode, so it can run while the computer is used. Exit code 0: nothing broke.
//
// PLATFORM: Windows, as gui-window.ts.
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { alive, attach, midiFile, repo, setUp, sleep } from './gui-window.ts'

const argv = process.argv.slice(2)
const option = (name: string) => { const i = argv.indexOf(name); return i < 0 ? null : Number(argv[i + 1]) }
const seed = option('--seed') ?? (Date.now() % 1_000_000), minutes = option('--minutes') ?? 1
const built = resolve(argv.find((a, i) => a.endsWith('.exe') && !argv[i - 1]?.startsWith('--')) ?? join(repo, 'target', 'release', 'crucible-app.exe'))
const port = process.env.CRUCIBLE_TEST_PORT ?? String(9340 + (seed % 50))

/** The seed's own dice (mulberry32). */
let dice = seed >>> 0
function roll(): number {
  dice = (dice + 0x6d2b79f5) >>> 0
  let t = Math.imul(dice ^ (dice >>> 15), 1 | dice)
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
  return ((t ^ (t >>> 14)) >>> 0) / 4_294_967_296
}
const below = (n: number) => Math.floor(roll() * n)
const between = (a: number, b: number) => a + roll() * (b - a)
const pick = <T>(list: readonly T[]): T => list[below(list.length)]
const chance = (p: number) => roll() < p

// A copy of the program, so its log is its own.
const own = join(tmpdir(), `crucible-gui-chaos-${process.pid}-exe`)
mkdirSync(own, { recursive: true })
const exe = join(own, 'crucible-app.exe')
copyFileSync(built, exe)
const { saveRoot, cdFile, env, logFile, tool, start, stop, cleanUp } = setUp(exe, port, 'gui-chaos')
const slow = argv.includes('--slow')
if (slow) env.CRUCIBLE_TEST_SLOW = String(seed)
// What the instrument does wrong: the first fault of a place counts. None that ends the program or never
// comes back; those have their own checks (crucible-engine's faults.rs, gui-exit.ts).
const WRONG = [
  ['process:slow=4', 'process:slow=15', 'process:false@300', 'process:nan@300', ''], ['getState:slow=400', 'getState:false', 'getState:false@6', ''],
  ['setState:slow=400', 'setState:false', 'setState:false@3', ''], ['active:slow=250', 'active:false@6', ''], ['attached:slow=400', 'attached:false@3', 'createView:false@4', ''],
  ['removed:slow=300', ''], ['initialize:slow=700', 'initialize:false@5', ''], ['resize', 'sizes', ''], ['storm', ''], ['latency', ''],
]
const bad = argv.indexOf('--bad-plugin'), beside = join(`${saveRoot}-plugins`, 'vst3', 'Crucible Test Tone.vst3', 'Contents', 'x86_64-win')
const faults = bad < 0 ? '' : argv[bad + 1] && !/^--|\.exe$/.test(argv[bad + 1]!) ? argv[bad + 1]! : WRONG.map(pick).filter(Boolean).join(' ')
if (faults) writeFileSync(join(beside, 'faults.txt'), faults)

// Things to drop and to import: fine ones, broken ones, and what is no audio at all.
const at = (name: string) => join(saveRoot, name)
writeFileSync(at('notes.txt'), 'not audio')
writeFileSync(at('empty.wav'), '')
writeFileSync(at('cut.wav'), cdFile ? readFileSync(cdFile).subarray(0, 60_000) : '')
writeFileSync(at('broken song.crucible'), '{"format": 11, "name": ')
mkdirSync(at('a folder'), { recursive: true })
writeFileSync(at('tune.mid'), midiFile(97, { Lead: [[60, 0, 1], [64, 1, 2]], Bass: [[36, 0, 4]] }))
writeFileSync(at('cut.mid'), midiFile(97, { Lead: [[60, 0, 1], [64, 1, 2]] }).subarray(0, 60))
copyFileSync(join(repo, 'crates', 'crucible-engine', 'src', 'testdata', 'tone.ogg'), at('tone.ogg'))
const FILES = [...(cdFile ? [cdFile, cdFile, cdFile] : []), at('cut.wav'), at('empty.wav'), at('notes.txt'), at('broken song.crucible'), at('a folder'), at('not there.wav'), at('tune.mid'), at('cut.mid'), at('tone.ogg')]
const TEXTS = ['', ' ', '0', '-1', '1e999', 'NaN', '120', '3/4', '4 4', 'Söng "x"; undo', "it's #1", '--all', '日本語 🎸', 'x'.repeat(300), 'a/b\\c', '..', 'CON', 'Lead']
const PLACES = ['', saveRoot, `${saveRoot}\\`, at('deep\\er'), at('a.wav'), at('b.mp3'), at('a folder'), at('notes.txt'), at('Song\\Song.crucible'), 'relative', `"${at('quoted.wav')}"`]
const LINES = ['help', 'nonsense', ';;;', '"unclosed', 'undo', 'redo', 'history', 'project.tempo 0', 'project.tempo 87.5', 'project.signature 7 8', 'track.gain 1 1e99', 'track.add "A;B"', 'track.remove 1', 'clip.move #1 --by -99', 'transport.play --from 1', 'transport.stop', 'transport.seek 4', 'project.demo', 'plugin.scan --retry', 'note.add #1 60 0 1', 'project.rate 44100 --convert', 'project.rate 48000 --convert', 'instrument.set 1 "Crucible Test Tone"', 'instrument.clear 1', 'track.source 1 1', 'transport.record', 'transport.record; transport.stop', 'fx.add 1 echo', 'project.end 6', 'project.end 0', 'clip.mute #1', 'clip.keep #1', 'notes.move #7 all --by 1', 'notes.remove #7 1-3', 'notes.paste #7 0',
  'transport.loop 1 3', 'transport.loop --state off', 'transport.metronome --state on', 'transport.record --count-in on']
if (faults) LINES.push(...['instrument.show Synth', 'instrument.show Synth', 'instrument.hide --all', 'instrument.hide Synth', 'instrument.retry Synth', 'instrument.note Synth 60 --seconds 0.3', 'instrument.clear Synth; undo', 'instrument.set Synth "Crucible Test Tone"', 'track.remove Synth; undo', 'project.save', 'track.live Synth on --only'])
/** The song it begins with, and gets again when every track is gone: the demo, and a track whose
 *  instrument can be recorded and played. */
const SONG = 'project.demo; master.gain -60; track.add Synth; instrument.set Synth "Crucible Test Tone"; instrument.hide Synth'

const app = start()
const win = await attach(port)
if (!win) { console.log('FAIL  the window did not open its debugging port'); await stop(app); await cleanUp(); process.exit(2) }
const { ws, send, js, exec, pageErrors, mouse, drop, popupProblems } = win

const began = Date.now(), done: string[] = [], broken: string[] = []
const say = (what: string) => { done.push(`${((Date.now() - began) / 1000).toFixed(1).padStart(6)} s  ${what}`) }
/** Anything that has to answer, does so within half a minute. */
async function answers<T>(what: string, work: Promise<T>, seconds = slow ? 60 : 30): Promise<T> {
  let late: NodeJS.Timeout
  const tooLate = new Promise<never>((_, no) => { late = setTimeout(() => no(new Error(`no answer after ${seconds} s: ${what}`)), seconds * 1000) })
  return Promise.race([work, tooLate]).finally(() => clearTimeout(late))
}
const inPage = (code: string, what = 'the window') => answers(what, js(code))
const command = (line: string) => inPage(`window.__crucible.run(${JSON.stringify(line)}, { quiet: true }).then((r) => r.map((x) => ({ ok: x.ok, code: x.code, message: x.message })))`, line)

// ------------------------------------------------------------------ the hand
const VK: Record<string, number> = { ' ': 32, Escape: 27, Enter: 13, Tab: 9, Delete: 46, Backspace: 8, Home: 36, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, F2: 113, F9: 120, '+': 187, '-': 189, ',': 188, '`': 192 }
/** `mods`: 1 Alt, 2 Ctrl, 8 Shift, added up. */
async function press(k: string, mods = 0, times = 1) {
  const p = { key: k, code: k.length === 1 && /[a-z]/i.test(k) ? `Key${k.toUpperCase()}` : k, windowsVirtualKeyCode: VK[k] ?? k.toUpperCase().charCodeAt(0), modifiers: mods, ...(k === 'Enter' ? { text: '\r' } : k.length === 1 && !(mods & 3) ? { text: k } : {}) }
  for (let i = 0; i < times; i++) await send('Input.dispatchKeyEvent', { type: 'keyDown', ...p, ...(i ? { autoRepeat: true } : {}) })
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...p })
}
const KEYS: [string, number][] = [
  [' ', 0], [' ', 0], [' ', 0], ['r', 0], ['Home', 0], ['z', 2], ['z', 2], ['z', 10], ['y', 2], ['d', 2], ['e', 2], ['c', 2], ['x', 2], ['v', 2], ['v', 2], ['a', 2],
  ['Delete', 0], ['Delete', 2], ['ArrowLeft', 0], ['ArrowRight', 0], ['ArrowRight', 8], ['ArrowUp', 0], ['ArrowDown', 0], ['t', 2], ['t', 10], ['F2', 0], ['m', 0], ['s', 0], ['+', 0], ['-', 0],
  ['1', 0], ['2', 0], ['3', 0], ['`', 0], ['b', 0], ['l', 10], ['F9', 0], ['Escape', 0], ['Enter', 0], ['Tab', 0], ['s', 2], ['s', 10], ['o', 2], ['n', 2], ['i', 2], ['e', 10], [',', 2], ['m', 8],
  ['l', 0], ['c', 0],
]
const nameOf = ([k, m]: [string, number]) => `${m & 2 ? 'Ctrl+' : ''}${m & 8 ? 'Shift+' : ''}${m & 1 ? 'Alt+' : ''}${k === ' ' ? 'Space' : k}`
/** In a field that names a place, a stray letter would name another one. */
const inPlace = () => inPage(`!!document.activeElement?.matches('[data-in], [data-file], .pick input')`)
async function anyKey() {
  const k = await inPlace() ? pick<[string, number]>([['Enter', 0], ['Escape', 0], ['Tab', 0]]) : pick(KEYS)
  say(`key ${nameOf(k)}`)
  await press(k[0], k[1], chance(0.1) ? 2 + below(12) : 1)
}

type Spot = { x: number; y: number; what: string; kind: string }
/** Everything that can be clicked just now and is not covered. Left out: the report, which goes to
 *  the Desktop, and the choice of the sound device, which is the computer's. */
const spots = (): Promise<Spot[]> => inPage(`(() => {
  const layer = document.getElementById('layer'), out = []
  for (const e of (layer.childElementCount ? layer : document.getElementById('app')).querySelectorAll('button, input, select, .hfader, .fader, .knob, .knob-num, .field, .tname, .clip-light, .device, .tab')) {
    if (e.disabled || e.closest('[inert], [data-act="report"], .pane[data-s="Audio"], .strip.master')) continue
    const r = e.getBoundingClientRect()
    if (r.width < 3 || r.height < 3) continue
    const x = r.x + r.width / 2, y = r.y + r.height / 2, top = document.elementFromPoint(x, y)
    if (!top || !(e.contains(top) || top.contains(e))) continue
    const what = (e.dataset.k ?? e.dataset.v ?? e.dataset.cmd ?? e.title?.split(':')[0]) || e.textContent.trim() || e.placeholder || e.className
    out.push({ x, y, what: String(what).slice(0, 40), kind: e.matches('[data-in], [data-file], .pick input') ? 'place' : e.matches('.console input') ? 'console' : e.matches('select') ? 'select' : e.matches('input:not([type=checkbox])') ? 'text' : 'button' })
  }
  return out
})()`)
async function clickAt(x: number, y: number, button = 'left', count = 1, modifiers = 0) {
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, modifiers })
  for (let i = 1; i <= count; i++) {
    await mouse('mousePressed', x, y, { button, clickCount: i, modifiers })
    if (chance(0.7)) await sleep(between(10, 110))
    await mouse('mouseReleased', x, y, { button, clickCount: i, modifiers })
  }
}
async function anyClick() {
  const list = await spots()
  if (!list.length) return
  const s = pick(list), count = chance(0.12) ? 2 : 1, button = chance(0.08) ? 'right' : 'left'
  say(`${count > 1 ? 'double-' : button === 'right' ? 'right-' : ''}click "${s.what}"`)
  await clickAt(s.x, s.y, button, count)
  if (button === 'right') return
  if (s.kind === 'select') {
    await press('Escape')
    await inPage(`(() => { const e = document.elementFromPoint(${s.x}, ${s.y}); if (e?.matches('select')) { e.selectedIndex = Math.floor(${roll()} * e.options.length); e.dispatchEvent(new Event('change', { bubbles: true })) } })()`)
  } else if (s.kind !== 'button' && chance(0.8)) await fill(s.kind)
}
/** Type into the field that has the cursor. */
async function fill(kind: string) {
  const text = kind === 'place' ? pick(PLACES) : kind === 'console' ? pick(LINES) : pick(TEXTS)
  say(`type ${JSON.stringify(text.length > 60 ? `${text.slice(0, 20)}… (${text.length})` : text)}`)
  await press('a', 2)
  await press('Delete')
  if (text) await send('Input.insertText', { text })
  const end = pick(['Enter', 'Enter', 'Escape', 'Tab', ''])
  if (end) await press(end)
}

const size = { w: 1440, h: 870 }
/** Somewhere in the window, more often than not in the timeline, or in the piano roll while it is open. */
async function somewhere(): Promise<[number, number]> {
  const t = await inPage(`(() => { const r = (${chance(0.3)} && document.querySelector('.roll canvas') || document.getElementById('timeline')).getBoundingClientRect(); return [r.x, r.y, r.width, r.height] })()`)
  if (!t[2]) return [size.w / 2, size.h / 2]
  return chance(0.6) ? [t[0] + roll() * t[2], t[1] + roll() * t[3]] : [roll() * (size.w - 2) + 1, roll() * (size.h - 2) + 1]
}
const onMaster = (x: number, y: number) => inPage(`!!document.elementFromPoint(${x}, ${y})?.closest('.strip.master, .pane[data-s="Audio"]')`)
/** Take hold of whatever is there and pull, with keys pressed on the way. */
async function anyDrag() {
  let [x, y] = await somewhere()
  if (await onMaster(x, y)) return
  const button = pick(['left', 'left', 'left', 'left', 'left', 'middle', 'right']), modifiers = pick([0, 0, 0, 0, 1, 2, 2, 8, 10])
  const buttons = button === 'left' ? 1 : button === 'middle' ? 4 : 2, steps = 1 + below(14), near = chance(0.25)
  say(`drag (${button}${modifiers ? `, keys ${modifiers}` : ''}) from ${Math.round(x)},${Math.round(y)}, ${steps} moves${near ? ', a few pixels' : ''}`)
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, modifiers })
  await mouse('mousePressed', x, y, { button, buttons, modifiers })
  for (let i = 0; i < steps; i++) {
    if (near) { x += between(-3, 3); y += between(-3, 3) }
    else { x = Math.min(size.w + 60, Math.max(-60, x + between(-220, 260))); y = Math.min(size.h + 60, Math.max(-60, y + between(-120, 120))) }
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, button, buttons, modifiers })
    if (chance(0.5)) await sleep(between(0, 30))
    if (chance(0.12)) await anyKey()
    if (chance(0.04)) await clickAt(x, y, button === 'left' ? 'right' : 'left')
    if (chance(0.05)) await anyWheel()
  }
  // Once in a while the button is let go where the window does not see it.
  if (chance(0.07)) { say('...let go outside the window'); await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 5, y: 5, buttons: 0 }) }
  await mouse('mouseReleased', x, y, { button, buttons: 0, modifiers })
}
async function anyWheel() {
  const [x, y] = await somewhere()
  if (await onMaster(x, y)) return
  await send('Input.dispatchMouseEvent', { type: 'mouseWheel', x, y, deltaX: 0, deltaY: pick([-600, -120, 120, 600]), modifiers: pick([0, 0, 2, 2, 8, 1]) })
}
async function playStop() {
  const n = 1 + below(7)
  say(`play/stop ${n} times`)
  for (let i = 0; i < n; i++) {
    if (chance(0.7)) await press(' ')
    else await inPage(`window.__crucible.press(${JSON.stringify(pick(['play', 'play', 'record']))})`)
    await sleep(between(0, 90))
  }
}
async function anyDrop() {
  const files = Array.from({ length: 1 + below(4) }, () => pick(FILES)), [x, y] = await somewhere()
  say(`drop ${files.map((f) => f.split(/[\\/]/).at(-1)).join(', ')}`)
  await drop(files, x, y)
}
const title = () => inPage(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)
/** Export through its dialog, with something else going on meanwhile, given up now and then. */
async function anyExport() {
  await closeAll()
  say('export')
  await press('e', 10)
  await sleep(120)
  if (await title() !== 'Export') return
  await inPage(`document.querySelector('#layer [data-file]')?.focus()`)
  await press('a', 2)
  await send('Input.insertText', { text: at(pick(['mix.wav', 'mix.mp3', 'mix', 'other mix.wav', 'no such folder\\mix.wav', 'notes.txt'])) })
  // A song dropped just before can have put its question in the place of the dialog.
  await inPage(`document.querySelector('#layer [data-go]')?.click()`)
  const cancel = chance(0.4) ? between(0, 1500) : 12_000, t0 = Date.now()
  while (await inPage(`!!document.querySelector('#layer .dialog.running')`)) {
    if (Date.now() - t0 > cancel) { await inPage(`document.querySelector('#layer [data-stop]')?.click()`); await sleep(100) }
    else if (chance(0.5)) await pick([anyKey, playStop, anyDrag, anyWheel, anyDrop])()
    await sleep(40)
    if (Date.now() - t0 > 45_000) throw new Error('an export did not end within 45 s, 33 s after it was stopped')
  }
  say('...export over')
}
async function anySave() {
  await closeAll()
  say('save')
  await press('s', pick([2, 2, 10]))
  await sleep(150)
  if (!/^Save project/.test(await title())) return
  await inPage(`document.querySelector('#layer [data-name]').focus()`)
  await press('a', 2)
  await send('Input.insertText', { text: pick(['Song', 'Song', 'Other song', ...TEXTS]) })
  await inPage(`(() => { const p = document.querySelector('#layer [data-in]'); p.value = ${JSON.stringify(saveRoot)}; p.dispatchEvent(new Event('input')) })()`)
  for (let i = 0; i < 1 + below(3); i++) { await inPage(`document.querySelector('#layer [data-go]')?.click()`); await sleep(between(0, 300)) }
}
async function anyOpen() {
  await closeAll()
  const file = at(pick(['Song\\Song.crucible', 'Other song\\Other song.crucible', 'broken song.crucible', 'not there.crucible']))
  say(`open ${file.split(/[\\/]/).at(-1)}`)
  await drop([file], 700, 300)
}
async function answerDialog() {
  const n = await inPage(`document.querySelectorAll('#layer footer button').length`)
  if (!n) return
  const i = below(n)
  say(`answer "${await inPage(`document.querySelectorAll('#layer footer button')[${i}]?.textContent ?? ''`)}" to "${await title()}"`)
  if (await inPage(`!!document.querySelector('#layer .dialog.running')`)) return
  await inPage(`document.querySelectorAll('#layer footer button')[${i}]?.click()`)
}
async function anySize() {
  ;[size.w, size.h] = pick([[1440, 870], [800, 520], [1024, 610], [1280, 690], [1900, 1000]])
  say(`the window ${size.w} x ${size.h}`)
  await send('Emulation.setDeviceMetricsOverride', { width: size.w, height: size.h, deviceScaleFactor: 0, mobile: false })
}
const ACTS: [number, () => Promise<void>][] = [
  [30, anyClick], [22, anyDrag], [16, anyKey], [8, anyWheel], [8, playStop], [5, anyDrop], [3, anyExport], [3, anySave], [2, anyOpen], [8, answerDialog], [1, anySize],
]
const total = ACTS.reduce((s, a) => s + a[0], 0)
function anyAct() {
  let n = roll() * total
  return ACTS.find((a) => (n -= a[0]) < 0)![1]
}

// ------------------------------------------------------------------ what has to hold
/** Escape until nothing is open. An export under way does not close: it is stopped. */
async function closeAll() {
  for (let i = 0; i < 60; i++) {
    const open = await inPage(`document.getElementById('layer').childElementCount ? (document.querySelector('#layer .dialog.running') ? 'running' : 'open') : ''`)
    if (!open) return
    if (open === 'running') await inPage(`document.querySelector('#layer [data-stop]')?.click()`)
    else await press('Escape')
    await sleep(open === 'running' ? 300 : 60)
  }
  throw new Error(`this does not close: ${await title() || 'a menu'}`)
}
/** Everything asked for is done, and nothing is open: also not the question of an import that came
 *  up when the way was free. */
async function settle() {
  await mouse('mouseReleased', 5, 5)
  // A name or a number being typed on the page: Enter, as a person would.
  if (await inPage(`!!document.activeElement?.matches('#header-rows input, #topbar input, .strip input')`)) await press('Enter')
  await inPage(`document.activeElement?.blur()`)
  // Twice in a row: "New project" saves first, and then there is a moment before it goes on.
  for (let i = 0, rest = 0; i < 40; i++) {
    await closeAll()
    const busy = await inPage(`(async () => {
      const c = window.__crucible
      await c.run('project.info', { quiet: true })
      await new Promise((r) => requestAnimationFrame(() => setTimeout(r, 30)))
      document.activeElement?.blur() // the console takes the cursor a moment after its key
      return c.edits.busy() || c.imports.busy() || c.pressing() || document.getElementById('layer').childElementCount > 0
    })()`, 'the commands still waiting')
    rest = busy ? 0 : rest + 1
    if (rest === 2) return
    await sleep(150)
  }
  throw new Error('the window never comes to rest: an edit or an import does not end')
}
/** The window's song against the engine's, and the tracks on the screen against both. */
const difference = () => inPage(`(async () => {
  const c = window.__crucible, mine = c.state()
  const its = (await window.__TAURI_INTERNALS__.invoke('exec', { line: 'project.info', since: null })).state
  const diff = (a, b, at) => {
    if (Object.is(a, b) || (a == null && b == null)) return ''
    if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return at + ': the window has ' + JSON.stringify(a)?.slice(0, 80) + ', the engine ' + JSON.stringify(b)?.slice(0, 80)
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) { const d = diff(a[k], b[k], at + '.' + k); if (d) return d }
    return ''
  }
  for (const k of ['project', 'folder', 'file', 'dirty', 'undo', 'redo', 'loop', 'metronome']) { const d = diff(mine[k], its[k], k); if (d) return d }
  const rows = [...document.querySelectorAll('#header-rows .track')].map((r) => [r.querySelector('.tname').textContent, r.querySelector('.m').classList.contains('on'), r.querySelector('.s').classList.contains('on')])
  const real = its.project.tracks.map((t) => [t.name, !!t.mute, !!t.solo])
  const n = Math.max(rows.length, real.length)
  for (let i = 0; i < n; i++) if (JSON.stringify(rows[i]) !== JSON.stringify(real[i])) return 'track ' + (i + 1) + ' (name, mute, solo) is ' + JSON.stringify(rows[i]) + ' on the screen, ' + JSON.stringify(real[i]) + ' in the song'
  return ''
})()`)
async function holds() {
  await settle()
  const d = await difference()
  if (d) throw new Error(`the window and the engine disagree: ${d}`)
  // Play plays and Stop stops, whatever was done before.
  const playing = async () => (await exec('transport.status'))[0].data.playing
  for (const want of [true, false]) {
    // With --slow one command in 200 is refused, this one too: then a person presses again.
    for (let go = 0; go < (slow ? 3 : 1) && await playing() !== want; go++) {
      await press('Home')
      await press(' ')
      await inPage(`(async () => { while (window.__crucible.pressing()) await new Promise((r) => setTimeout(r, 30)) })()`, 'Space')
      for (let i = 0; i < 60 && await playing() !== want; i++) await sleep(100)
    }
    if (await playing() !== want) throw new Error(want ? 'Space does not start the song' : 'Space does not stop the song')
  }
}
/** Nothing thrown, and what is open fits. */
async function fine() {
  if (pageErrors.length) throw new Error(`in the window's code: ${pageErrors[0].slice(0, 600)}`)
  let p = await popupProblems()
  // A window that has just been made smaller has its menu until the page hears of it, one picture later.
  if (p.length) { await sleep(500); p = await popupProblems() }
  if (p.length) throw new Error(`"${await title() || 'a menu'}": ${p.join('; ')} (the window ${size.w} x ${size.h})`)
}

// ------------------------------------------------------------------ the run
console.log(`seed ${seed}, ${minutes} minute(s)${slow ? ', slow answers' : ''}${faults ? `, an instrument with: ${faults}` : ''}`)
let acts = 0, looks = 0
try {
  await send('Page.bringToFront')
  await sleep(1200)
  await command('audio.output --driver shared; master.gain -60; plugin.scan')
  await command(SONG)
  const until = began + minutes * 60_000
  let next = 25
  while (Date.now() < until) {
    if (!alive(app.pid)) throw new Error('the program is gone')
    dice = (Math.imul(seed >>> 0, 0x9e3779b1) ^ Math.imul(acts + 1, 0x85ebca6b)) >>> 0
    await anyAct()()
    acts++
    if (chance(0.4)) await sleep(between(0, 160))
    await answers('is a dialog sound', fine())
    if (await inPage(`window.__crucible.state().project.master_gain_db > -50`)) void command('master.gain -60')
    if (acts >= next) { await holds(); looks++; next = acts + 15 + below(30); if (await inPage(`window.__crucible.state().project.tracks.length === 0`)) await command(SONG) }
  }
  await holds()
  looks++

  // The end: the window is closed in the middle of something, and "Don't save" means it.
  await command('project.demo; master.gain -60; track.add "Not saved"')
  const doing = pick(['playing', 'exporting', 'importing', 'nothing'])
  say(`close the window while ${doing}`)
  if (doing === 'playing') await press(' ')
  if (doing === 'importing') await drop(FILES.filter((f) => /\.wav$/.test(f)), 700, 300)
  if (doing === 'exporting') { await press('e', 10); await sleep(200); await inPage(`(() => { const f = document.querySelector('#layer [data-file]'); f.value = ${JSON.stringify(at('last.wav'))}; f.dispatchEvent(new Event('input')); document.querySelector('#layer [data-go]').click() })()`) }
  void tool('close-window', '--pid', String(app.pid))
  const t0 = Date.now()
  while (alive(app.pid) && Date.now() - t0 < 20_000) {
    await sleep(150)
    await Promise.race([js(`[...document.querySelectorAll('#layer footer button')].find((b) => /^Don/.test(b.textContent))?.click()`).catch(() => {}), sleep(1000)])
  }
  if (alive(app.pid)) throw new Error(`asked to close while ${doing}, the window was still there 20 s later`)
  if (app.exitCode) throw new Error(`closed while ${doing}, the program ended with code ${app.exitCode}`)
} catch (e) {
  broken.push((e as Error).message)
}
ws.close()
await stop(app)

// The log: crashes, errors of the window's own, and which failures the person was shown.
let log = ''
try { log = readFileSync(logFile, 'utf8') } catch { broken.push('there is no log') }
for (const l of log.split('\n').filter((l) => /ERROR E9003 | PANIC | CRASH |E9010|E9011|E9099/.test(l)).slice(0, 5)) broken.push(`in the log: ${l.slice(0, 300)}`)
// The instrument notes there what no host may do to a plugin.
const seen = join(beside, 'violations.txt')
if (existsSync(seen)) broken.push(`against the rules of VST3: ${readFileSync(seen, 'utf8').replaceAll('\n', '; ')}`)
const codes = new Map<string, number>()
for (const m of log.matchAll(/ (?:ERROR|WARN) +([EW]\d{4}) /g)) codes.set(m[1], (codes.get(m[1]) ?? 0) + 1)
console.log(`${acts} things done, ${looks} times compared; commands refused or warned about: ${[...codes].sort((a, b) => b[1] - a[1]).map(([c, n]) => `${c} x${n}`).join(', ') || 'none'}`)
for (const l of log.split('\n').filter((l) => / W1005 /.test(l))) console.log(`slow: ${l.slice(0, 300)}`)
if (broken.length) {
  const kept = join(repo, 'target', `gui-chaos-${seed}.log`)
  writeFileSync(kept, `${log}\n\nWhat was done:\n${done.join('\n')}\n\n${broken.join('\n')}\n`)
  console.log(`\nThe last things done:\n${done.slice(-30).join('\n')}\n`)
  for (const b of broken) console.log(`FAIL  ${b}`)
  console.log(`the log and everything done: ${kept}`)
} else console.log('PASS  nothing broke')
await cleanUp()
process.exit(broken.length ? 1 : 0)
