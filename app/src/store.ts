// UI state: the engine's state (the truth, replaced after every command) plus view-only choices
// such as which track is selected. Views redraw when either changes.
import { dropDrag, followPointer } from './drag'
import { exec, PPQ, type Clip, type Reply, type State, type Track } from './engine'
import { trail } from './trail'

export type Tab = 'mixer' | 'piano' | 'clip' | 'console'

/** What this computer remembers of the window between two starts, under one name each. The accent
 *  colour, Reduce motion, Snap and the last Export were forgotten every time until 2026-12-28. */
export function kept<T>(what: string, otherwise: T): T {
  try {
    const v = JSON.parse(localStorage.getItem(`crucible.${what}`) ?? 'null')
    return typeof v === typeof otherwise && v !== null ? v : otherwise
  } catch { return otherwise }
}
export const keep = (what: string, v: unknown) => { try { localStorage.setItem(`crucible.${what}`, JSON.stringify(v)) } catch { /* private mode: not remembered, still applied */ } }

export const ui = {
  selTrack: null as number | null,
  /** Selected clips; selClip is the one the editors show (the last clicked). */
  selClips: new Set<number>(),
  selClip: null as number | null,
  /** Grid for clip edits, in beats; 0 = off, -1 = a bar, whatever the time signature (`grid`).
   *  Hold Alt while dragging to ignore it. Remembered on this computer (`keep`). */
  snap: kept('snap', 1),
  /** Where the keyboard's Delete and arrows act: wherever was clicked last. */
  focus: 'timeline' as 'timeline' | 'piano',
  tab: 'mixer' as Tab,
  panelOpen: true,
  /** The marked part (D-045): a stretch of time on some tracks, in beats, or null. */
  range: null as { tracks: number[]; start: number; end: number } | null,
  pxPerBeat: 28,
  scrollX: 0,
  scrollY: 0,
  log: [] as { kind: 'cmd' | 'ok' | 'err' | 'help'; text: string }[],
  /** Problems put in the console since it was last looked at: the count on its tab. */
  unseen: 0,
}

/** Give the keys to the notes in the piano roll or to the clips, and show who has them. */
export function focus(to: typeof ui.focus) {
  if (ui.focus === to) return
  ui.focus = to
  changed()
}

export let state: State = {
  project: { format: 1, name: '…', sample_rate: 48000, tempo_bpm: 120, time_signature: [4, 4], master_gain_db: 0, tracks: [], next_track_id: 1, clips: [], next_clip_id: 1 },
  folder: null, dirty: false, undo: null, redo: null, journal: false, revision: 0,
}

const listeners: (() => void)[] = []
export const onChange = (f: () => void) => listeners.push(f)
let queued = false
/** Coalesce redraw requests into one per frame. */
export function changed() {
  if (queued) return
  queued = true
  requestAnimationFrame(() => { queued = false; for (const f of listeners) f() })
}

// While a mouse button is held, the page must not be rebuilt: the element under the pointer
// would be replaced, and the browser then drops the click (a button "does nothing") or the drag
// loses its target. Listeners ask `pointerHeld()` and call `owe()` instead of rebuilding; the
// rebuild happens as soon as the button is released. Found 2026-11-25: Stop did not respond
// while the page was being redrawn many times a second.
let held = false, owed = false
const waiting: (() => void)[] = []
export const pointerHeld = () => held
export const owe = () => { owed = true }
/** The same for a dialog, when an answer that comes late replaces what is in it: now, or once the
 *  button is up. A click in Settings was lost if the list of devices came in during it (2026-12-23). */
export const unpressed = (f: () => void) => { if (held) waiting.push(f); else f() }
const released = () => {
  held = false
  if (owed) { owed = false; setTimeout(changed, 0) }
  if (waiting.length) setTimeout(() => waiting.splice(0).forEach(unpressed), 0)
}
addEventListener('pointerdown', () => { held = true }, true)
addEventListener('pointerup', released, true)
addEventListener('pointercancel', released, true)
addEventListener('blur', released)
// A release this window never saw: the next move of the mouse tells.
addEventListener('pointermove', (e) => { if (held && !e.buttons) released() }, true)

/** Fader travel: position 0..1 for a level in dB, and back. One curve for every volume control,
 *  so the mixer fader and the slider in the track header agree. 0 dB sits at 0.89. */
const FADER_EXP = 1.6
export const dbToPos = (db: number) => (db <= -100 ? 0 : Math.pow(Math.min(1, Math.max(0, (db + 60) / 72)), 1 / FADER_EXP))
export const posToDb = (p: number) => (p <= 0.01 ? -144 : Math.round((72 * Math.pow(p, FADER_EXP) - 60) * 10) / 10)

/** Render now, without waiting for a frame. Dev and test use only: a hidden page gets no frames. */
export function flush() {
  queued = false
  for (const f of listeners) f()
}

/** Cheap path for scroll, zoom and drags: move and repaint the canvas only, no DOM rebuild. */
let redrawQueued = false
export const view = { redraw: () => {} }
export function redraw() {
  if (redrawQueued) return
  redrawQueued = true
  requestAnimationFrame(() => { redrawQueued = false; view.redraw() })
}

const openers: (() => void)[] = []
/** Called when another project is there (New, Open, from wherever), for what a view keeps of the
 *  one before: its waveforms, its playhead. */
export const onProject = (f: () => void) => openers.push(f)
/** Goes up when another project is asked for. Work that spans several commands (an import of many
 *  files, a fader in hand) stops there: what it still had to do would land in the next one. */
export let projectNo = 0

const page = document.getElementById('app')!, below = [document.getElementById('arrange')!, document.getElementById('panel')!]
let covered = false, barFree = false, coming = 0
/** Another project was asked for and is not here yet. */
export const opening = () => coming > 0
/** The page is out of reach for the mouse, Tab and Enter behind a dialog or a menu (`over`), and while
 *  another project is on its way. What was done then was done to that one: Delete on a clip still in
 *  view took a clip of the next song (2026-12-23). `bar`: the top bar stays in reach (an effect's
 *  settings, which one wants to hear). */
export function reach(over = covered, bar = barFree) {
  covered = over
  barFree = bar
  page.inert = (covered && !barFree) || opening()
  for (const e of below) e.inert = covered && barFree
}

function anotherProject() {
  selectClips([])
  ui.selTrack = state.project.tracks[0]?.id ?? null
  ui.range = null
  ui.scrollX = ui.scrollY = 0
  for (const f of openers) f()
}

function logLine(kind: 'cmd' | 'ok' | 'err' | 'help', text: string) {
  // Thousands of note numbers are not for reading. The session log has them.
  if (text.length > 400 && kind === 'cmd') text = `${text.slice(0, 400)}… (${text.length.toLocaleString('en')} characters)`
  ui.log.push({ kind, text })
  if (ui.log.length > 500) ui.log.splice(0, ui.log.length - 500)
}

/** A problem found behind the scenes (an input or an instrument that cannot be heard): a red line in
 *  the console and a count on its tab until it is looked at, never a message over the window (his
 *  word, 2026-12-05: "These errors should go into the Console"). What a click of his own runs still
 *  answers with a message. */
export function note(title: string, text: string) {
  trail('saw', `console error: ${title} | ${text}`)
  logLine('err', `${title}: ${text}`)
  if (!(ui.tab === 'console' && ui.panelOpen)) ui.unseen++
  changed()
}

/** Run command text through the engine. Every GUI action ends up here, and appears in the console.
 *  `handles`: error codes the caller deals with itself (with a question, say): no error message.
 *  `all` of them: the caller says what went wrong. */
export async function run(line: string, opts: { quiet?: boolean; handles?: string[] | 'all' } = {}): Promise<Reply[]> {
  logLine('cmd', line)
  const other = /(^|;)\s*project\.(new|open|recover)\b/.test(line), typing = document.activeElement
  if (other) { projectNo++; coming++; reach(); dropDrag() }
  let replies: Reply[]
  try {
    const r = await exec(line)
    state = r.state
    replies = r.replies
  } catch (e) {
    toast('error', 'Engine unreachable', String(e), 'E9099')
    logLine('err', String(e))
    changed()
    return []
  } finally {
    if (other) {
      coming--
      reach()
      // Typed in the console, it is not the last command there.
      if (typing instanceof HTMLInputElement && document.activeElement === document.body) typing.focus()
    }
  }
  for (const r of replies) {
    if (r.ok) {
      if (r.text && !opts.quiet) logLine('ok', r.text)
      if (/^project\.(new|open|recover)\b/.test(r.command)) anotherProject()
      if (r.data?.fade_cut) toast('info', 'The cut went through a fade', 'The fade now ends, or begins, at the cut.')
    } else {
      logLine('err', `${r.code}: ${r.message}`)
      if (r.help) logLine('help', r.help)
      if (opts.handles !== 'all' && !opts.handles?.includes(r.code ?? '')) toast('error', r.title ?? 'Command failed', r.message ?? '', r.code)
    }
  }
  changed()
  return replies
}

/** What of the state can change with no command from this window: a knob turned in a plugin's own
 *  window, a take ended by the device going away, a file changed on the disk. */
const byItself = (s: State) => JSON.stringify([s.dirty, s.undo, s.redo, s.file, s.missing, s.outlines, s.journal_off, s.project.clips.length])

/** Ask the engine something: no console line and no message. What changed there by itself comes with
 *  the answer and is shown. Until 2026-12-22 these answers were read for their own part only, and a
 *  sound chosen in a plugin's window did not count as a change until the next click. */
export async function ask(line: string): Promise<Reply | undefined> {
  const r = await exec(line)
  if (byItself(r.state) !== byItself(state)) { state = r.state; changed() }
  return r.replies[0]
}

/** Pieces of work done one after another, each finding things as the one before left them: a second
 *  drop of files waits for the first, and Ctrl+D pressed twice copies the copy. A piece that fails
 *  does not keep the next from its turn. One whose turn comes when another project was asked for is
 *  left out: it was meant for the one before. */
function inTurn() {
  let last: Promise<unknown> = Promise.resolve(), waiting = 0
  return {
    busy: () => waiting > 0,
    /** When all that was asked for so far is done. */
    over: () => last,
    do<T>(work: () => Promise<T>): Promise<T | undefined> {
      waiting++
      const project = projectNo
      const mine = last.then(() => (project === projectNo ? work() : undefined)).finally(() => { waiting-- })
      last = mine.catch(() => {})
      return mine
    },
  }
}
/** What keys and buttons do to clips and tracks; imports of files. */
export const edits = inTurn(), imports = inTurn()

/** Show an edit of clips at once, as the engine is about to make it. Its answer takes this one's
 *  place, or puts things back if it refuses. Without it a dropped clip was drawn at its old place
 *  until the answer came: a flicker, or a while when the engine is busy (2026-12-22). */
export function foresee(which: Iterable<number>, change: (c: Clip) => Clip) {
  const set = new Set(which)
  state = { ...state, project: { ...state.project, clips: state.project.clips.map((c) => (set.has(c.id) ? change(c) : c)) } }
}

/** Tenths of a second as m:ss.t, or h:mm:ss.t past an hour: no part ever passes 59. */
export function fmtClock(tenths: number, withTenths = true): string {
  const t = Math.max(0, Math.round(tenths))
  const s = Math.floor(t / 10) % 60, m = Math.floor(t / 600) % 60, h = Math.floor(t / 36000)
  const rest = `${String(s).padStart(2, '0')}${withTenths ? `.${t % 10}` : ''}`
  return h ? `${h}:${String(m).padStart(2, '0')}:${rest}` : `${m}:${rest}`
}

export function bpb(): number {
  const [n, d] = state.project.time_signature
  return n * 4 / d
}
/** The grid in beats, 0 for none. */
export const grid = () => (ui.snap < 0 ? bpb() : ui.snap)

/** Where the last clip ends, in beats. */
export function lastSound(): number {
  let end = 0
  for (const c of state.project.clips) end = Math.max(end, c.start + c.length)
  return end / PPQ
}
/** Where the song ends, in beats (D-043): the last clip's end, or further out if the end was
 *  moved there. Playback stops here, plus whatever the effects still ring out. */
export const songEnd = () => Math.max(lastSound(), (state.project.end ?? 0) / PPQ)

export function track(id: number | null) {
  return state.project.tracks.find((t) => t.id === id)
}

let rowsOf: Track[] | null = null
let rows = new Map<number, number>()
/** Which row a track is, from the top, or -1. Looked up afresh when the tracks change: a search for
 *  every clip of every frame took a third of the frame with 5,000 clips on 300 tracks (2026-12-28). */
export function rowOf(id: number): number {
  if (rowsOf !== state.project.tracks) {
    rowsOf = state.project.tracks
    rows = new Map(rowsOf.map((t, i) => [t.id, i]))
  }
  return rows.get(id) ?? -1
}
/** Any solo silences every track without one (the engine's rule). */
export const soloed = () => state.project.tracks.some((t) => t.solo)

// By id, looked up afresh when the clips change: selecting and dragging ask for every selected clip
// at every move of the mouse, and a search each time was slow with thousands (2026-12-22).
let listed: Clip[] | null = null
let byId = new Map<number, Clip>()
export function clip(id: number | null): Clip | undefined {
  if (listed !== state.project.clips) {
    listed = state.project.clips
    byId = new Map(listed.map((c) => [c.id, c]))
  }
  return id === null ? undefined : byId.get(id)
}

/** Replace the clip selection. The last id becomes the one the editors show. */
export function selectClips(ids: Iterable<number>) {
  ui.selClips = new Set(ids)
  const last = [...ui.selClips].at(-1)
  ui.selClip = last ?? null
  // Clips or a marked part, never both: Delete acts on what is lit.
  if (ui.selClips.size) ui.range = null
  // The selected track is the topmost one in the selection, because paste puts the clipboard's
  // top row there: box-select Pad and Vox, copy, paste, and they land on Pad and Vox again.
  const order = new Map(state.project.tracks.map((t, i) => [t.id, i]))
  const top = [...ui.selClips].map((i) => clip(i)?.track).filter((t) => t !== undefined).sort((a, b) => order.get(a)! - order.get(b)!)[0]
  if (top !== undefined) ui.selTrack = top
}

/** Mute and solo buttons toggle. The commands set a state (`--state on|off`, default on), so
 *  send the opposite of what the engine holds now. Sending the bare command only ever turned
 *  them on: a muted track could not be unmuted from the window (found 2026-11-22). In turn: two
 *  quick clicks put it back, where both used to say the same. */
export const toggleMute = (id: number) => edits.do(async () => {
  const t = track(id)
  if (t) await run(`track.mute #${id} --state ${t.mute ? 'off' : 'on'}`)
})
export const toggleSolo = (id: number) => edits.do(async () => {
  const t = track(id)
  if (t) await run(`track.solo #${id} --state ${t.solo ? 'off' : 'on'}`)
})

/** Ids a command reported creating (copy, paste, split), so they can be selected. */
export function created(replies: { data?: any }[]): number[] {
  return replies.flatMap((r) => (Array.isArray(r.data?.created) ? r.data.created : []))
}

// ------------------------------------------------------------------ toasts
export function toast(kind: 'error' | 'info', title: string, text = '', code?: string, button?: [label: string, run: () => void]) {
  trail('saw', `${kind === 'error' ? 'error message' : 'message'}: ${code ? code + ' ' : ''}${title}${text ? ' | ' + text : ''}`)
  const host = document.getElementById('toasts')!
  const el = document.createElement('div')
  el.className = `toast ${kind}`
  el.innerHTML = `<b>${code ? `<span class="code">${esc(code)}</span>` : ''}${esc(title)}</b>${text ? `<p>${esc(text)}</p>` : ''}${button ? `<button>${esc(button[0])}</button>` : ''}`
  if (button) el.querySelector('button')!.onclick = button[1]
  host.appendChild(el)
  while (host.children.length > 4) host.firstElementChild!.remove()
  // An error can always be read again in the console, also one pushed out by four others.
  if (kind === 'error' && !ui.log.slice(-8).some((l) => l.text.includes(text || title))) logLine('err', `${title}: ${text}`)
  // It goes once it has been there to be read: not while the window is out of sight, an error not
  // while another program is in front, and neither while the pointer is on it. "Playback stopped"
  // was gone before the person came back to a stopped song (until 2026-12-28).
  // One with a button stays until it can have been clicked, a long one until it can have been read.
  let left = button ? 10_000 : kind === 'error' || text.length > 100 ? 6000 : 3000
  const reading = setInterval(() => {
    if (document.hidden || (kind === 'error' && !document.hasFocus()) || el.matches(':hover')) return
    if ((left -= 250) > 0 && el.isConnected) return
    clearInterval(reading)
    el.classList.add('out')
    setTimeout(() => el.remove(), 150)
  }, 250)
}

/** Whether a clip's audio file is not where the project says (D-049): drawn red, silent. */
export function isMissing(c: Clip): boolean {
  return c.content.kind === 'audio' && !!c.content.frames && !!state.missing?.includes(c.content.source)
}

/** After a project opens: name its missing audio files (D-049), and what to do about them. A
 *  reverb's impulse response is on no clip: say where that one is. */
export function sayMissing() {
  const lost = new Set(state.missing)
  const reverbs = state.project.tracks.filter((t) => t.effects.some((f) => f.file && lost.has(f.file)))
  if (reverbs.length) toast('error', 'An impulse response is missing', `The IR Reverb on ${reverbs.map((t) => t.name).join(', ')} does nothing without it. Open that effect and choose the file with Browse.`, 'E5018')
  const n = new Set(state.project.clips.flatMap((c) => (c.content.kind === 'audio' && lost.has(c.content.source) ? [c.content.source] : []))).size
  if (n) toast('error', `${n} audio file${n === 1 ? ' is' : 's are'} missing`, 'Their clips are red and play as silence. Double-click one and show where the file is now; others missing from that folder are found with it.', 'E5018')
}

/** The last part of a path: the file's own name. */
export const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path

export function esc(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!)
}

/** Keep `box` holding one element for each of `list`, in its order, and make anew only those that
 *  changed. With 300 tracks every click built 12,000 parts of the page again and took a quarter of a
 *  second (2026-12-28). `look` is the whole look of one, as text: what differs is made again by
 *  `make`. One that was pressed or turned is made again too: it may show a value that the engine then
 *  refused. Whatever else is in the box stays behind them. */
export function eachOf<T>(box: HTMLElement, list: T[], id: (t: T) => number, look: (t: T) => string, make: (t: T, was?: HTMLElement) => HTMLElement) {
  const had = (madeIn.get(box) ?? madeIn.set(box, new Map()).get(box))!, gone = new Set(had.keys())
  list.forEach((t, i) => {
    const k = id(t), l = look(t)
    let m = had.get(k)
    if (!m || m.look !== l) {
      const el = make(t, m?.el), mine = { look: l, el }
      const touched = () => { mine.look = '' }
      el.addEventListener('pointerdown', touched, true)
      el.addEventListener('wheel', touched, { capture: true, passive: true })
      m?.el.replaceWith(el)
      had.set(k, m = mine)
    }
    gone.delete(k)
    if (box.children[i] !== m.el) box.insertBefore(m.el, box.children[i] ?? null)
  })
  for (const k of gone) { had.get(k)!.el.remove(); had.delete(k) }
}
const madeIn = new WeakMap<HTMLElement, Map<number, { look: string; el: HTMLElement }>>()

export const fmtDb = (db: number) => (db <= -144 ? '-inf' : `${db > 0 ? '+' : ''}${db.toFixed(1)}`)
export const fmtPan = (p: number) => (Math.abs(p) < 0.005 ? 'C' : `${p < 0 ? 'L' : 'R'}${Math.round(Math.abs(p) * 100)}`)

let typing = 0
/** Whether a text box is open in the page itself (`inlineEdit`), or a fader is being turned with the
 *  wheel. As with a held mouse button, the page is not rebuilt then: a rebuild took the box away
 *  with what was typed so far, or the turns not sent yet. */
export const typingInPlace = () => typing > 0

/** Replace an element's text with a text box until Enter, Escape or a click elsewhere. `wide`: as
 *  wide as the element, for names. */
export function inlineEdit(target: HTMLElement, value: string, done: (v: string) => void, wide = false) {
  if (target.querySelector('input')) return // already open: this click was for the text in it
  const input = document.createElement('input')
  input.className = 'input'
  input.value = value
  input.style.cssText = `height:24px;width:${wide ? '100%' : '90px'};padding:0 6px;font:inherit`
  const prev = target.innerHTML
  target.replaceChildren(input)
  typing++
  input.focus({ preventScroll: true }); input.select()
  let finished = false
  const finish = (ok: boolean) => {
    if (finished) return
    finished = true
    typing--
    target.innerHTML = prev
    if (ok && input.value.trim() && input.value.trim() !== value) done(input.value.trim())
    else changed()
  }
  input.onkeydown = (e) => { e.stopPropagation(); if (e.key === 'Enter') finish(true); if (e.key === 'Escape') finish(false) }
  input.onblur = () => finish(true)
  input.onpointerdown = (e) => e.stopPropagation()
  // A dialog that came up between the press and the release has the keys: a box without them would
  // never close, and the page waits for it (`typingInPlace`).
  if (document.activeElement !== input) finish(false)
}

/** A dragged control heard while it moves (review D10). `line(v)` is the command that sets it.
 *  While dragging, the value goes to the engine with `--drag`: at once, at most one command on
 *  its way, always the newest value, nothing in the console and no redraw. `end` sends the plain
 *  command, which closes the drag: the whole of it is one undo step and one console line. */
export function liveDrag(line: (v: number) => string) {
  // A drag cut short by another project opening has nothing to say to that one.
  const project = projectNo, here = () => project === projectNo
  let busy = false, next: number | null = null, sent: number | null = null
  let idle: Promise<void> = Promise.resolve()
  const pump = async () => {
    while (next !== null && here()) {
      const v = next
      next = null; sent = v
      try { state = (await exec(`${line(v)} --drag`)).state } catch { /* the command that ends the drag reports it */ }
    }
    busy = false
  }
  return {
    move(v: number) {
      if (v === (next ?? sent) || !here()) return
      next = v
      if (!busy) { busy = true; idle = pump() }
    },
    moved: () => here() && (sent !== null || next !== null),
    async end(v: number) { next = null; await idle; return run(line(v)) },
  }
}

/** The wheel in whole steps, however it comes: a mouse sends one event a notch, a touchpad a long row
 *  of a few pixels each, and each of those counted as a notch until 2026-12-28: a swipe was tens of dB.
 *  100 px of a touchpad are a step. Mostly sideways is none. */
export function wheelSteps() {
  let sum = 0, at = 0
  return (e: WheelEvent): number => {
    const across = Math.abs(e.deltaX) > Math.abs(e.deltaY)
    if (across && !e.shiftKey) return 0 // (Shift turns the wheel sideways in Chromium.)
    // A notch is 120 here, and down is minus. In pixels it is whatever Windows is set to scroll for it:
    // 100, or 33 for one line, or a 1 that means a screen. The screen's scale changes neither; the
    // interface size divides both, by up to 1.25. (Fewer pixels are never a notch, whatever they say.)
    const { wheelDeltaX, wheelDeltaY } = e as unknown as { wheelDeltaX: number; wheelDeltaY: number }
    const px = across ? e.deltaX : e.deltaY, notches = (across ? wheelDeltaX : wheelDeltaY) / -120
    if (e.timeStamp - at > 500 || sum * px < 0) sum = 0
    at = e.timeStamp
    if ((e.deltaMode || Math.abs(px) >= 26) && Math.abs(notches) >= 0.6) { sum = 0; return Math.round(notches) || Math.sign(notches) }
    sum += px
    const n = Math.trunc(sum / 100)
    sum -= n * 100
    return n
  }
}
/** Whether the turn of the wheel under way began on a fader. One that scrolls the track list goes on
 *  scrolling when a slider comes under the pointer: until 2026-12-28 the list stopped and the level
 *  changed instead. */
let onFader = false, turnedAt = -Infinity
addEventListener('wheel', (e) => {
  if (e.timeStamp - turnedAt > 400) onFader = e.target instanceof Element && !!e.target.closest('.hfader, .fader')
  turnedAt = e.timeStamp
}, { capture: true, passive: true })

/** A volume fader or slider (Dzyan, 2026-11-29: "way too sensitive, way too easy to drag too
 *  far, and hard to get back to exact value"). The drag moves it relative to where it was and
 *  slowly: the whole travel takes 600 pixels of mouse movement whatever the control's size
 *  (Shift: ten times finer). Values land on tenths of a dB, and 0.0 dB holds within half a dB of
 *  it. The wheel steps half a dB (Shift: a tenth) and sends one command once it stops turning.
 *  Double-click: 0 dB. `line(db)` is the command that sets the level; a drag is heard as it moves
 *  (`liveDrag`). */
export function faderDrag(el: HTMLElement, axis: 'x' | 'y', get: () => number, preview: (db: number) => void, line: (db: number) => string) {
  const TRAVEL = 600
  // A level typed higher than the fader reaches: its travel goes on past the top, as steep as it is
  // there, so a small drag from +20 dB is a small change and no jump to +12.
  const STEEP = 72 * FADER_EXP
  const placeOf = (db: number) => (db > 12 ? 1 + (db - 12) / STEEP : dbToPos(db))
  const levelAt = (p: number) => (p > 1 ? 12 + (p - 1) * STEEP : posToDb(p))
  const commit = (db: number) => run(line(db))
  const settle = (db: number, fine: boolean) => { const v = Math.round(db * 10) / 10; return !fine && Math.abs(v) <= 0.5 ? 0 : v }
  let turning: number | null = null, timer = 0, turned = 0
  /** What the wheel was turned to, sent once it rests, or when the fader is taken in hand. */
  const rest = () => {
    if (turning === null) return
    const v = turning
    clearTimeout(timer)
    turning = null
    typing--
    if (v !== get() && turned === projectNo) commit(v)
    else changed()
  }
  el.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return
    e.preventDefault(); e.stopPropagation()
    const was = turning ?? get(), start = placeOf(was), at0 = axis === 'x' ? e.clientX : -e.clientY
    rest()
    let db = was
    const live = liveDrag(line)
    followPointer(e, {
      move: (m) => {
        const d = (axis === 'x' ? m.clientX : -m.clientY) - at0
        db = settle(Math.min(Math.max(12, was), levelAt(Math.max(0, start + d / (TRAVEL * (m.shiftKey ? 10 : 1))))), m.shiftKey)
        preview(db)
        live.move(db)
      },
      end: (kept) => {
        if (!kept) preview(db = was)
        if (db !== was || live.moved()) void live.end(db)
      },
    })
  })
  const steps = wheelSteps()
  el.addEventListener('wheel', (e) => {
    if (!onFader) return
    e.preventDefault(); e.stopPropagation()
    if (turning !== null) { clearTimeout(timer); timer = window.setTimeout(rest, 400) } // still at it
    const n = -steps(e)
    if (!n) return
    const dir = Math.sign(n)
    if (turning === null) { typing++; turned = projectNo }
    // It moves between the ends of the scale, or from where the level is if that is past one: a notch
    // down from silence used to make it louder. The first notch up from there is the scale's bottom.
    const now = turning ?? get()
    const to = now < -60 && dir > 0 ? -60 : now + n * (e.shiftKey ? 0.1 : 0.5)
    turning = Math.min(Math.max(12, now), Math.max(Math.min(-60, now), Math.round(to * 10) / 10))
    preview(turning)
    clearTimeout(timer)
    timer = window.setTimeout(rest, 400)
  }, { passive: false })
  el.addEventListener('dblclick', (e) => { e.stopPropagation(); commit(0) })
}

/** Vertical drag on an element changes a number; the command runs once, on release. A click without
 *  movement calls `click` instead (e.g. to type a value). */
export function dragNumber(el: HTMLElement, get: () => number, opts: { min: number; max: number; perPx: number; step: number; preview: (v: number) => void; commit: (v: number) => void; reset?: number; click?: () => void; /** The command that sets it, for a value heard while it is dragged (`liveDrag`). */ live?: (v: number) => string }) {
  el.addEventListener('pointerdown', (e) => {
    if (e.button !== 0 || el.querySelector('input')) return
    e.preventDefault()
    e.stopPropagation()
    const start = get(), y0 = e.clientY
    let v = start, moved = false
    const live = opts.live ? liveDrag(opts.live) : null
    followPointer(e, {
      move: (m) => {
        if (Math.abs(y0 - m.clientY) > 2) moved = true
        const fine = m.shiftKey ? 0.1 : 1
        v = Math.round(Math.min(opts.max, Math.max(opts.min, start + (y0 - m.clientY) * opts.perPx * fine)) / opts.step) * opts.step
        opts.preview(v)
        if (moved) live?.move(+v.toFixed(6))
      },
      end: (kept) => {
        if (!kept) opts.preview(v = start)
        if (!moved) { if (kept) opts.click?.() }
        else if (live?.moved()) void live.end(+v.toFixed(6))
        else if (Math.abs(v - start) > 1e-9) opts.commit(v)
      },
    })
  })
  if (opts.reset !== undefined) el.addEventListener('dblclick', (e) => { e.stopPropagation(); opts.commit(opts.reset!) })
}
