// The piano roll: the notes of one MIDI clip. Notes are engine data, named by their number in the clip
// (crucible-engine/src/notes.rs). A drag is shown here and becomes one command when it is let go; what
// keys, menu and buttons do reads the selection when its turn comes, as for clips.
//   click, Shift, Ctrl, drag on empty space: select · drag: move · Ctrl+drag: copy · right end: longer,
//   shorter · stems at the bottom: velocity · double-click: write or delete a note · wheel: pitch, with
//   Shift time, with Ctrl zoom. The Draw tool writes where it presses.
// The editor stands from one change to the next, as the mixer's strips do: built afresh at each, its
// canvas lost the second press of a double-click.
import { menu } from './dialogs'
import { dragging, dropDrag, followPointer } from './drag'
import { beats, PPQ, type Clip, type Note, type Reply } from './engine'
import { icon } from './icons'
import { inst } from './instruments'
import { movePlayhead, playheadIn } from './panels'
import { ask, bpb, clip, edits, foresee, keep, kept, onChange, onProject, redraw, run, state, toast, ui, wheelSteps } from './store'
import { mutedTag } from './takes'
import { trackColor, zoomFactor } from './timeline'
import { pressing, tp } from './transport'

// ------------------------------------------------------------------ sizes, in pixels
const KEYS = 52, RULER = 22, BAR = 10
/** Kept free after the clip's end, so that the end of the last note can be taken hold of. */
const AFTER = 24
/** How far the pointer goes before a press is a drag. A finger is less steady. */
const SLACK = 4
/** Nearer than this to the left or right edge a drag scrolls the view on, so much at each move. */
const NEAR = 24, SCROLL = 14
/** Within this a note's right end is taken hold of, and a stem. */
const EDGE = 6, STEM = 8
/** The most pixels a beat, and a row, may have. */
const MAX_PPB = 800, MAX_ROW = 28
/** A clip that has this many pixels a beat when all of it is shown is first shown whole; else at the other. */
const WHOLE_FROM = 20, FIRST_PPB = 40
/** Where the playhead comes to lie when the view goes to it, as a part of the width; and from where on. */
const BEFORE = 0.08, UNTIL = 0.92

// ------------------------------------------------------------------ steps, in ticks
/** Off the grid (Alt, or the grid is off) things still go in steps, too fine to be heard. */
const FINE = PPQ / 960
/** No note is made shorter than this (as notes.rs). */
const SHORTEST = PPQ / 64
/** What a phrase may ring over a beat or a bar and still count as that long (as notes.rs). */
const RINGS_OVER = PPQ / 8

const GRIDS: [string, number][] = [['1/16', 0.25], ['1/8', 0.5], ['1/4', 1], ['Off', 0]]
/** The roll's grid in beats, 0 for none. Remembered on this computer. */
let pianoGrid = kept('notegrid', 0.25)
if (!GRIDS.some(([, g]) => g === pianoGrid)) pianoGrid = 0.25
let tool: 'select' | 'draw' = 'select'

const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v))
const notesOf = (c: Clip | undefined): Note[] => (c?.content.kind === 'midi' ? c.content.notes : [])
/** Whether some of a note is heard in the clip (notes.rs has the same rule). */
const heard = (c: Clip, n: Note) => n.start + n.length > c.offset && n.start < c.offset + c.length
/** A place in the clip's content, put on the song's grid: lines count from bar 1, not from the clip's edge. */
function onGrid(c: Clip, tick: number, free: boolean, how = Math.round): number {
  if (free || !pianoGrid) return how(tick / FINE) * FINE
  const step = pianoGrid * PPQ, from = c.start - c.offset
  return how((tick + from) / step) * step - from
}

// ------------------------------------------------------------------ what is shown and selected
/** The clip in view. */
let shown: number | null = null
/** The clip in view was deleted or undone away, and the track that was selected then. None is shown until
 *  another clip or track is chosen: the next one of the track slipped under the same keys. */
let gone: { clip: number; track: number | null } | null = null
/** The selected notes, by number, from 1; `count`: how many notes the clip had then. */
let picked: ReadonlySet<number> = new Set()
let count = 0
/** The clip and the selection as they were when `settle` last went through all of them. */
let settled: { c: Clip | undefined; picked: ReadonlySet<number> } = { c: undefined, picked }
/** The note clicked last: the one that is heard on Up and Down. */
let last = 0
/** The same as `picked` in words, made when it is asked for. */
let inWords: string | null = null
/** Where the first of the copied notes lay in the song, in ticks: how far off the grid it was played. */
let copiedAt = 0

/** How each clip was looked at last, until another project opens. `left`: in beats of its content; `ppb`:
 *  pixels a beat, 0 for all of it; `hi`: the highest pitch, null for "around `mid`" until it is scrolled. */
interface Look { left: number; ppb: number; hi: number | null; mid: number }
const looks = new Map<number, Look>()
/** Row height asked for, 0 for the smallest; the smallest one (`--piano-row`). */
let rowPx = 0, minRow = 11
/** The canvas' size. */
let W = 0, H = 0

onProject(() => {
  shown = gone = null
  drag = null
  pick([])
  count = last = 0
  looks.clear()
})

// Undo takes a clip's number back with it, and the next clip gets that number: nothing of the one that was
// undone may be left. (One that was deleted keeps its number, so it is shown as before when it comes back.)
onChange(() => {
  const free = state.project.next_clip_id
  for (const id of looks.keys()) if (id >= free) looks.delete(id)
  if (shown !== null && shown >= free) pick([])
})

function pick(nums: Iterable<number>) {
  picked = new Set(nums)
  inWords = null
}

function midiClip(): Clip | undefined {
  // (An undone clip's number may be an audio clip's by now, or that of one on another track.)
  const midi = (id: number | null) => { const c = clip(id); return c?.content.kind === 'midi' ? c : undefined }
  // While something is held the roll stays with its clip, or shows none: an import that came to its end
  // selects what it made, and the notes in hand were let go in another clip.
  if (drag) {
    const c = clip(before.clip)
    if (!c && shown !== null) gone = { clip: shown, track: ui.selTrack }
    return c
  }
  const sel = clip(ui.selClip)
  if (sel?.content.kind === 'midi') { gone = null; return sel }
  const now = midi(shown)
  if (now) { gone = null; if (now.track === ui.selTrack) return now }
  else if (shown !== null) gone = { clip: shown, track: ui.selTrack }
  if (gone) {
    const from = gone.track, back = midi(gone.clip)
    if (!back && from === ui.selTrack) return
    gone = null
    if (back && back.track === from) return back
  }
  return state.project.clips.find((c) => c.track === ui.selTrack && c.content.kind === 'midi')
}

/** The clip to work on, with the selection brought up to date. Another clip, or another number of notes:
 *  the numbers mean other notes now. What is no longer heard (an edge was dragged in) leaves it too, or
 *  the next Del took it unseen. */
function settle(): Clip | undefined {
  const c = midiClip(), notes = notesOf(c)
  if ((c?.id ?? null) !== shown || notes.length !== count) pick([])
  shown = c?.id ?? null
  count = notes.length
  if (c !== settled.c || picked !== settled.picked) {
    if (c && [...picked].some((n) => !heard(c, notes[n - 1]))) pick([...picked].filter((n) => heard(c, notes[n - 1])))
    settled = { c, picked }
  }
  return c
}

/** Note numbers as the commands take them: 1-12,15. */
function numbers(nums: Iterable<number>): string {
  const all = [...nums].sort((a, b) => a - b), out: string[] = []
  for (let i = 0, j = 0; i < all.length; i = ++j) {
    while (all[j + 1] === all[j] + 1) j++
    out.push(i === j ? `${all[i]}` : `${all[i]}-${all[j]}`)
  }
  return out.join(',')
}
/** The same, or `all` if it is every note heard: shorter, for a line that is written down each time. */
const named = (c: Clip, nums: ReadonlySet<number>) => (nums.size > 1 && notesOf(c).reduce((n, x) => n + +heard(c, x), 0) === nums.size ? 'all' : numbers(nums))

// ------------------------------------------------------------------ the editor
const editor = document.createElement('div')
editor.className = 'editor roll'
const sm = (svg: string) => svg.replace('<svg', '<svg width="16" height="16"')
editor.innerHTML = `<div class="toolbar">
    <span class="title"></span><span data-tag hidden></span>
    <div class="seg"><button data-t="select" title="Select: drag over notes, double-click empty space to write one">${sm(icon.pointer)}</button><button data-t="draw" title="Draw: press where a note should be, drag on for a longer one">${sm(icon.pencil)}</button></div>
    <div class="seg" data-grid>${GRIDS.map(([l, g]) => `<button data-g="${g}">${l}</button>`).join('')}</div>
    <button class="btn solid quant" title="Put the notes on the grid: the selected ones, or all">Quantize</button>
    <span class="muted"></span>
  </div>
  <div class="lane"><canvas tabindex="0"></canvas><i class="ph" hidden></i></div>
  <div class="empty-note">No MIDI clip selected.<br>Double-click a MIDI clip in the timeline, or double-click empty space on a track with an instrument to make one.</div>`
const part = <T extends HTMLElement>(s: string) => editor.querySelector<T>(s)!
const cv = part<HTMLCanvasElement>('canvas'), said = part('.muted'), quant = part<HTMLButtonElement>('.quant')
const k = cv.getContext('2d')!
editor.querySelectorAll<HTMLButtonElement>('[data-t]').forEach((b) => (b.onclick = () => { tool = b.dataset.t as typeof tool; piano() }))
editor.querySelectorAll<HTMLButtonElement>('[data-g]').forEach((b) => (b.onclick = () => { pianoGrid = +b.dataset.g!; keep('notegrid', pianoGrid); piano() }))
quant.onclick = () => quantize()
/** While a size is reported the bar stays as it is: a line of words more or less in it changes that size
 *  again, and the browser calls that a loop and leaves it (found by the random hand). It follows a frame later. */
let sizing = false
const sizes = new ResizeObserver(() => {
  if (editor.classList.contains('tight') !== editor.clientHeight < 190) requestAnimationFrame(() => editor.classList.toggle('tight', editor.clientHeight < 190))
  W = cv.clientWidth; H = cv.clientHeight
  sizing = true; drawRoll(); sizing = false
})
sizes.observe(editor)
sizes.observe(cv)
addEventListener('resize', () => redrawRoll()) // another screen can have another scale at the same size
let font = 'monospace'

/** Bring the roll up to date. `view`: the tab was opened, put it there. */
export function piano(view?: HTMLElement) {
  if (view) {
    view.append(editor)
    editor.classList.toggle('tight', view.clientHeight < 190)
    W = cv.clientWidth; H = cv.clientHeight
  }
  const css = getComputedStyle(document.documentElement)
  minRow = parseFloat(css.getPropertyValue('--piano-row')) || 11
  font = css.getPropertyValue('--mono').trim() || 'monospace'
  const c = settle()
  part('.lane').hidden = !c
  part('.empty-note').hidden = !!c
  const title = part('.title')
  title.textContent = title.title = c?.name ?? 'Piano roll'
  const tag = part('[data-tag]')
  tag.innerHTML = mutedTag(c)
  tag.hidden = !c?.mute
  editor.querySelectorAll<HTMLElement>('[data-t]').forEach((b) => b.classList.toggle('on', b.dataset.t === tool))
  editor.querySelectorAll<HTMLElement>('[data-g]').forEach((b) => b.classList.toggle('on', +b.dataset.g! === pianoGrid))
  quant.disabled = !c
  if (!c) { said.textContent = said.title = ''; quant.textContent = 'Quantize' }
  playheadIn(editor, () => {
    const c = clip(shown)
    if (!c || !W) return null
    const v = look(c), at = tp.pos - c.start / PPQ, x = v.x(at + v.off)
    return at >= 0 && at <= v.len && x >= KEYS && x <= W ? x : null
  })
  drawRoll()
}

/** Every size and place of the view, as it is now. */
function look(c: Clip) {
  const off = c.offset / PPQ, len = c.length / PPQ, room = Math.max(1, W - KEYS), fit = Math.max(1, room - AFTER) / len
  let l = looks.get(c.id)
  if (!l) {
    let lo = 128, hi = -1
    for (const n of notesOf(c)) if (heard(c, n)) { lo = Math.min(lo, n.pitch); hi = Math.max(hi, n.pitch) }
    const at = tp.pos - c.start / PPQ
    l = { ppb: fit >= WHOLE_FROM ? 0 : FIRST_PPB, left: off + (at >= 0 && at < len ? at - (room * BEFORE) / FIRST_PPB : 0), hi: null, mid: hi < 0 ? 60 : (lo + hi) / 2 }
    if (W) looks.set(c.id, l)
  }
  const ppb = l.ppb ? clamp(l.ppb, fit, Math.max(fit, MAX_PPB)) : fit
  const bar = ppb > fit * 1.0001 ? BAR : 0
  const free = Math.max(1, H - RULER - bar), vel = free >= 150 ? 54 : free >= 100 ? 34 : 0
  // As many rows as fit at the height asked for, or a little taller: they fill the place.
  const rows = clamp(Math.floor((free - vel) / Math.max(minRow, rowPx)), 1, 128), row = (free - vel) / rows
  const hi = clamp(l.hi ?? Math.round(l.mid + rows / 2), rows - 1, 127)
  const all = len * ppb + AFTER, left = clamp(l.left, off, Math.max(off, off + (all - room) / ppb))
  return {
    l, off, len, room, fit, ppb, bar, vel, rows, row, hi, all, left,
    /** Where the rows end and the velocities begin; where those stand. */
    foot: RULER + free - vel, base: RULER + free - 4,
    x: (b: number) => KEYS + (b - left) * ppb,
    beat: (x: number) => left + (x - KEYS) / ppb,
    /** The pitch at a height, held inside the rows in view: what lies beyond comes by scrolling. */
    pitch: (y: number) => hi - Math.floor((clamp(y, RULER, RULER + free - vel - 0.01) - RULER) / row),
  }
}
type View = ReturnType<typeof look>

/** Where a note is drawn: from the clip's edge if it begins before it, to the edge if it rings past it. */
const from = (c: Clip, n: Note) => Math.max(n.start, c.offset) / PPQ
const to = (c: Clip, n: Note) => Math.min(n.start + n.length, c.offset + c.length) / PPQ

// ------------------------------------------------------------------ drawing
let queued = false
/** Draw it with the next frame: only the roll, the rest of the window stands. */
function redrawRoll() {
  if (queued) return
  queued = true
  requestAnimationFrame(() => { queued = false; drawRoll() })
}

const NAMES = ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B']
const nameOf = (p: number) => `${NAMES[p % 12]}${Math.floor(p / 12) - 1}`
const some = (n: number, what: string) => `${n} ${what}${n === 1 ? '' : 's'}`
const show = (name: string, v: string) => { if (cv.dataset[name] !== v) cv.dataset[name] = v }

/** Show who has the keys: the line along the top, and the selected notes white or only outlined. */
export function lightRoll() {
  if (editor.classList.contains('has-keys') !== (ui.focus === 'piano')) redrawRoll()
}

export function drawRoll() {
  if (!editor.isConnected) return
  const mine = ui.focus === 'piano'
  editor.classList.toggle('has-keys', mine)
  const c = settle()
  if (!c || !W || !H) return
  const v = look(c), notes = notesOf(c), per = bpb(), end = v.x(v.off + v.len)
  const dpr = devicePixelRatio || 1, pw = Math.round(W * dpr), ph = Math.round(H * dpr)
  if (cv.width !== pw || cv.height !== ph) { cv.width = pw; cv.height = ph }
  k.setTransform(dpr, 0, 0, dpr, 0, 0)
  k.fillStyle = '#0e1014'; k.fillRect(0, 0, W, H)
  k.font = `10px ${font}`; k.textBaseline = 'middle'

  // Rows; grid lines where they are 8 pixels or more apart: the grid's, else beats, bars, 2, 4 ... bars.
  const black = (p: number) => [1, 3, 6, 8, 10].includes(p % 12)
  for (let r = 0; r < v.rows; r++) { k.fillStyle = black(v.hi - r) ? '#12151b' : '#161920'; k.fillRect(KEYS, RULER + r * v.row, W - KEYS, v.row) }
  k.fillStyle = '#14171d'; k.fillRect(KEYS, v.foot, W - KEYS, v.vel)
  const song = c.start / PPQ - v.off, first = v.beat(KEYS) + song, until = Math.min(v.beat(W), v.off + v.len) + song
  const lines = (step: number, colour: (n: number) => string) => {
    for (let n = Math.ceil(first / step - 1e-9); n * step <= until + 1e-9; n++) { k.fillStyle = colour(n); k.fillRect(Math.round(v.x(n * step - song)), RULER, 1, v.foot + v.vel - RULER) }
  }
  const step = [pianoGrid || 0.25, 1].find((s) => s < per && s * v.ppb >= 8)
  if (step) lines(step, (n) => (Math.abs((n * step) % 1) < 1e-9 ? '#262b36' : '#1c2029'))
  let bars = 1, label = 1
  while (bars * per * v.ppb < 8) bars *= 2
  while (label * per * v.ppb < 40) label *= 2
  lines(bars * per, () => '#343b4a')
  if (v.vel) { k.fillStyle = '#262b36'; k.fillRect(KEYS, v.foot, W - KEYS, 1) }

  // The notes, gathered into a few shapes and filled once each: eight by how hard they were played, the
  // selected ones, and while they are dragged the places they come from.
  const plain = Array.from({ length: 8 }, () => new Path2D()), lit = new Path2D(), ghost = new Path2D()
  const stems = new Path2D(), litStems = new Path2D(), ghostStems = new Path2D()
  // Zoomed far out, many lie on the same pixels: one of them is drawn, and of their stems the tallest.
  const tall = new Uint8Array(Math.ceil(W) + 1), tallLit = new Uint8Array(tall.length), at = new Int32Array(256).fill(-9)
  let drawn = 0, sounding = 0
  // `from`, `to` and `v.x` in one, for clips of 100,000 notes.
  const each = v.ppb / PPQ, zero = v.x(0), lo = c.offset, hi = c.offset + c.length
  const put = (n: Note, path: Path2D, stem: Path2D, sel: number) => {
    const start = Math.max(n.start, lo), wide = (Math.min(n.start + n.length, hi) - start) * each, x = zero + start * each
    if (x > W || x + Math.max(3, wide) < KEYS) return
    const px = Math.round(x)
    if (v.vel) {
      if (wide <= 1 && px >= 0) { const most = sel ? tallLit : tall; most[px] = Math.max(most[px], n.velocity) }
      else {
        const h = (n.velocity / 127) * (v.vel - 10)
        stem.rect(x, v.base - h, 2, h); stem.rect(x - 2, v.base - h, 6, 2)
      }
    }
    const r = v.hi - n.pitch
    if (r < 0 || r >= v.rows) return
    drawn++
    if (wide <= 1) { // each is drawn 3 pixels wide
      if (px >= at[sel + n.pitch] && px < at[sel + n.pitch] + 3) return
      at[sel + n.pitch] = px
    }
    const w = Math.max(3, wide - 1), y = RULER + r * v.row + 1, h = Math.max(2, v.row - 2)
    if (w >= 6 && h >= 6) path.roundRect(x, y, w, h, 2)
    else path.rect(x, y, w, h)
  }
  const held = drag?.kind === 'move' || drag?.kind === 'resize' || drag?.kind === 'velocity' ? (drag.started ? drag : null) : null
  const copying = held?.kind === 'move' && held.copy
  const nums = held?.nums ?? picked
  for (let i = 0; i < notes.length; i++) {
    const n = notes[i]
    if (!heard(c, n)) continue
    sounding++
    const sel = nums.has(i + 1)
    if (!sel || copying) put(n, plain[n.velocity >> 4], stems, 0)
    else if (!held) put(n, lit, litStems, 128)
    else put(n, ghost, ghostStems, 0)
    if (sel && held) put(held.to(n), lit, litStems, 128)
  }
  if (drag?.kind === 'draw') put({ pitch: drag.pitch, start: drag.start, length: drag.length, velocity: 100 }, lit, litStems, 128)
  const colour = trackColor(c.track)
  const fill = (path: Path2D, alpha: number, style: string) => { k.globalAlpha = alpha; k.fillStyle = style; k.fill(path) }
  k.save()
  k.beginPath(); k.rect(KEYS, RULER, W - KEYS, v.foot - RULER); k.clip()
  fill(ghost, 0.3, colour)
  plain.forEach((path, i) => fill(path, 0.45 + (0.55 * (i * 16 + 8)) / 127, colour))
  fill(lit, 1, mine ? '#e7e9ee' : colour)
  if (!mine) { k.strokeStyle = '#e7e9ee'; k.lineWidth = 1.5; k.stroke(lit) }
  k.restore()
  if (v.vel) {
    for (const [most, path] of [[tall, stems], [tallLit, litStems]] as const) most.forEach((vel, x) => { if (vel) { const h = (vel / 127) * (v.vel - 10); path.rect(x, v.base - h, 1, h) } })
    k.save()
    k.beginPath(); k.rect(KEYS, v.foot, W - KEYS, v.vel); k.clip()
    fill(ghostStems, 0.3, colour)
    fill(stems, 1, colour)
    fill(litStems, 1, '#e7e9ee')
    k.restore()
  }
  k.globalAlpha = 1
  if (end < W) { k.fillStyle = '#00000059'; k.fillRect(end, RULER, W - end, v.foot + v.vel - RULER) }
  if (drag?.kind === 'band' && drag.started) {
    const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim()
    const x0 = Math.max(KEYS, v.x(Math.min(drag.b0, drag.b1))), x1 = v.x(Math.max(drag.b0, drag.b1))
    const y = (p: number) => clamp(RULER + (v.hi + 1 - p) * v.row, RULER, v.foot), y0 = y(Math.max(drag.p0, drag.p1)), y1 = y(Math.min(drag.p0, drag.p1))
    k.fillStyle = accent + '1a'; k.fillRect(x0, y0, x1 - x0, y1 - y0)
    k.strokeStyle = accent; k.lineWidth = 1; k.strokeRect(x0 + 0.5, y0 + 0.5, x1 - x0, y1 - y0)
  }

  // The keys, the ruler and the scroll bar lie over what is scrolled.
  k.fillStyle = '#0e1014'; k.fillRect(0, 0, KEYS, H)
  for (let r = 0; r < v.rows; r++) {
    const p = v.hi - r, y = RULER + r * v.row
    k.fillStyle = black(p) ? '#1b1f27' : '#d9dce3'; k.fillRect(0, y, KEYS - 2, v.row - 0.5)
    if (p % 12 === 0) { k.fillStyle = '#5a6172'; k.fillText(nameOf(p), KEYS - 26, y + v.row / 2) }
  }
  k.save()
  k.beginPath(); k.rect(KEYS, 0, W - KEYS, RULER); k.clip()
  for (let n = Math.floor(first / per / label) * label; n * per <= until; n += label) {
    const x = Math.round(v.x(n * per - song))
    k.fillStyle = '#343b4a'; k.fillRect(x, 12, 1, RULER - 12)
    k.fillStyle = '#a1a8b6'; k.fillText(String(n + 1), x + 4, RULER / 2)
  }
  k.restore()
  k.fillStyle = '#262b36'; k.fillRect(0, RULER - 1, W, 1)
  if (v.bar) {
    const b = barOf(v)
    k.fillStyle = '#14171d'; k.fillRect(KEYS, H - BAR, W - KEYS, BAR)
    k.fillStyle = drag?.kind === 'bar' ? '#a1a8b6' : '#343b4a'
    k.beginPath(); k.roundRect(b.x + 2, H - BAR + 2.5, b.w - 4, BAR - 5, 2.5); k.fill()
  }

  // In words, and for the GUI test: each written only when it changes.
  const words = `${picked.size ? `${picked.size} of ${some(sounding, 'note')} selected` : `${some(sounding, 'note')} · ${some(+(v.len / per).toFixed(2), 'bar')}`}`
  const more = notes.length - sounding ? ` · ${notes.length - sounding} more outside the clip` : ''
  const text = drag && drag.said ? drag.said : words + more
  const tip = more ? `${words}${more}. The clip was trimmed here. These notes are kept, not heard, and come back when its edge is dragged out in the timeline.` : text
  const q = picked.size ? `Quantize ${picked.size}` : 'Quantize'
  if (!sizing) {
    if (said.textContent !== text) said.textContent = text
    if (said.title !== tip) said.title = tip
    if (quant.textContent !== q) quant.textContent = q
  } else if (said.textContent !== text || quant.textContent !== q) redrawRoll()
  show('clip', String(c.id))
  show('view', JSON.stringify({ left: +v.left.toFixed(6), ppb: +v.ppb.toFixed(6), hi: v.hi, row: +v.row.toFixed(4), keys: KEYS, rul: RULER, vel: v.vel, bar: v.bar }))
  show('picked', (inWords ??= numbers(picked)))
  show('drawn', String(drawn))
  movePlayhead()
}

/** The scroll bar's handle. */
function barOf(v: View) {
  const w = clamp((v.room * v.room) / v.all, 24, v.room)
  return { w, x: KEYS + (((v.left - v.off) * v.ppb) / Math.max(1, v.all - v.room)) * (v.room - w) }
}

// ------------------------------------------------------------------ zoom and scroll
/** Zoom in time; the beat at `x` stays where it is. */
function zoomRoll(factor: number, x = (KEYS + W) / 2) {
  const c = settle()
  if (!c) return
  const v = look(c), b = v.beat(x), ppb = clamp(v.ppb * factor, v.fit, Math.max(v.fit, MAX_PPB))
  v.l.ppb = ppb > v.fit * 1.0001 ? ppb : 0
  v.l.left = b - (x - KEYS) / ppb
  redrawRoll()
}

const steps = wheelSteps()
cv.addEventListener('wheel', (e) => {
  e.preventDefault()
  const c = settle()
  if (!c) return
  const v = look(c), [x, y] = at(e)
  if (e.ctrlKey || e.metaKey) {
    if (x >= KEYS) zoomRoll(zoomFactor(e), x)
    else {
      const p = v.hi - (y - RULER) / v.row
      rowPx = clamp(Math.max(minRow, rowPx) * zoomFactor(e), minRow, MAX_ROW)
      v.l.hi = Math.round(p + (y - RULER) / look(c).row)
    }
  } else if (e.shiftKey) v.l.left = v.left + (e.deltaY + e.deltaX) / v.ppb
  else {
    v.l.left = v.left + e.deltaX / v.ppb
    const n = steps(e)
    if (n) v.l.hi = v.hi - n * 3 // three semitones a notch
  }
  if (drag && lastMove) move(lastMove, false) // what is held stays under the pointer
  redrawRoll()
}, { passive: false })

/** Bring a note into view, if it is out of it. */
function reveal(c: Clip, n: Note | undefined) {
  if (!n) return
  const v = look(c), b = from(c, n)
  if (b < v.left || v.x(b) > W) v.l.left = b - (v.room * BEFORE) / v.ppb
  if (n.pitch > v.hi || n.pitch <= v.hi - v.rows) v.l.hi = n.pitch + Math.floor(v.rows / 2)
}

let following = true, leftAt = 0
/** Turn the page with the song, as the timeline does: whoever scrolled away is left there until the
 *  playhead comes into view again, or Play is pressed (`started`). */
export function followRoll(started = false) {
  const c = clip(shown)
  if (!c || !W || !editor.isConnected || !ui.panelOpen || dragging()) return
  const v = look(c), at = tp.pos - c.start / PPQ, x = v.x(at + v.off)
  if (started) { following = true; leftAt = v.left } // also when the song comes to this clip only later
  if (at < 0 || at > v.len) return
  if (x >= KEYS && x <= W) following = true
  else if (v.left !== leftAt) following = false
  if (following && (x < KEYS || x > KEYS + v.room * UNTIL)) {
    // Inside a loop whose part in this clip fits the page is that part, so that the view stands still from
    // lap to lap, as in the timeline.
    const l = tp.looping, start = l ? Math.max(0, l.start - c.start / PPQ) : 0, end = l ? Math.min(v.len, l.end - c.start / PPQ) : 0
    const page = at >= start && at < end && (end - start) * v.ppb <= v.room * (UNTIL - BEFORE) ? start : at
    v.l.left = page + v.off - (v.room * BEFORE) / v.ppb
    if (look(c).left !== v.left) redrawRoll()
  }
  leftAt = look(c).left
}

// ------------------------------------------------------------------ sound
/** The key pressed last, and until when it is down; the one that waits while a command is away. */
let sounds = { track: 0, pitch: 0, until: 0 }, next: { track: number; pitch: number; velocity: number; seconds: number } | null = null, asking = false
/** Let a note be heard, if its track's instrument can play. Not while a take runs, or is about to: a key
 *  pressed here is recorded like any other. One at a time, and of many only the newest. */
function hear(pitch: number, velocity: number, seconds: number) {
  const track = clip(shown)?.track
  if (track === undefined || tp.recording || pressing() || inst.byTrack.get(track)?.state !== 'loaded') return
  next = { track, pitch, velocity, seconds }
  if (!asking) void sound()
}
async function sound() {
  asking = true
  while (next) {
    const n = next
    next = null
    if (tp.recording || pressing()) break
    const before = performance.now() < sounds.until ? `instrument.note #${sounds.track} ${sounds.pitch} --off; ` : ''
    sounds = { track: n.track, pitch: n.pitch, until: performance.now() + n.seconds * 1000 }
    await ask(`${before}instrument.note #${n.track} ${n.pitch} --velocity ${n.velocity} --seconds ${n.seconds}`).catch(() => {}) // silent then, no message
  }
  asking = false
}
/** As long as it is, within reason. */
const hearNote = (n: Note) => hear(n.pitch, n.velocity, +clamp(((n.length / PPQ) * 60) / state.project.tempo_bpm, 0.15, 1).toFixed(3))

// ------------------------------------------------------------------ one edit
const NONE: [string, string] = ['No note is selected', 'Click a note, or drag over some, first. To delete the clip, click it in the timeline.']

/** Do something to the selected notes, as they are when its turn comes: Ctrl+D twice copies the copy, and
 *  Del right after it takes the copy away again. `quiet`: with none selected, say nothing. */
const onNotes = (work: (c: Clip, list: string, nums: number[]) => Promise<unknown>, quiet = false) => edits.do(async () => {
  const c = settle()
  if (c && picked.size) await work(c, named(c, picked), [...picked])
  else if (!quiet) toast('info', ...NONE)
})

/** Select the notes a command made; `into`: and bring the first of them into view. */
function took(id: number, r: Reply | undefined, into = true) {
  const c = clip(id), first: number | undefined = r?.ok ? r.data?.first ?? r.data?.note : undefined
  if (!c || !first || id !== shown) return
  pick(Array.from({ length: r!.data.count ?? 1 }, (_, i) => first + i))
  count = notesOf(c).length
  last = first
  if (into) reveal(c, notesOf(c)[first - 1])
  redrawRoll()
}

/** The notes a drag took hold of: their numbers, and what they were then. */
interface Hold { id: number; nums: ReadonlySet<number>; was: Note[]; many: number }
const same = (h: Hold) => {
  const now = notesOf(clip(h.id)), nums = [...h.nums]
  return now.length === h.many && nums.every((n, i) => { const a = now[n - 1], b = h.was[i]; return a === b || (a.pitch === b.pitch && a.start === b.start && a.length === b.length && a.velocity === b.velocity) })
}
/** Shown at once (`change`), then done by the engine, after whatever came before it. If something came
 *  between (Undo in a plugin's window, a line in the console) and these are other notes now, nothing is done. */
function act(h: Hold, line: string, change?: (notes: Note[]) => Note[]) {
  const other = () => { toast('info', 'The notes changed meanwhile', 'Nothing was done. Try again.'); redrawRoll() }
  if (!same(h)) return other()
  const ahead = () => {
    if (change) foresee([h.id], (c) => ({ ...c, content: { kind: 'midi', notes: change(notesOf(c)) } }))
    redraw(); redrawRoll()
  }
  ahead()
  const seen = clip(h.id)
  void edits.do(async () => {
    if (clip(h.id) !== seen) {
      if (!same(h)) return other()
      ahead() // the answer before this one took it away
    }
    took(h.id, (await run(line)).at(-1), false)
  })
}

const copyNotes = (cut = false) => onNotes(async (c, list, nums) => {
  const first = nums.reduce((m, n) => Math.min(m, notesOf(c)[n - 1].start), Infinity) + c.start - c.offset
  if ((await run(`edit.${cut ? 'cut' : 'copy'} #${c.id} --notes ${list}`)).at(-1)?.ok) copiedAt = first
})
const deleteNotes = () => onNotes((c, list) => run(`notes.remove #${c.id} ${list}`))
/** The selected notes, or with none selected the whole clip. */
const quantize = () => edits.do(async () => {
  const c = settle()
  if (c) await run(`clip.quantize #${c.id} --grid ${pianoGrid || 0.25}${picked.size ? ` --notes ${named(c, picked)}` : ''}`)
})
const selectAll = () => {
  const c = settle()
  if (c) pick(notesOf(c).flatMap((n, i) => (heard(c, n) ? [i + 1] : [])))
  redrawRoll()
}
/** A copy right behind the selection: on the grid, on whole beats or on whole bars, as long as it is. */
const duplicateNotes = () => onNotes(async (c, list, nums) => {
  // (As long as it is seen: a note can ring far past the clip's end, and nobody hears that.)
  const notes = nums.map((n) => notesOf(c)[n - 1]), bar = bpb() * PPQ
  const long = Math.round((notes.reduce((m, n) => Math.max(m, to(c, n)), 0) - notes.reduce((m, n) => Math.min(m, from(c, n)), Infinity)) * PPQ)
  const unit = long < PPQ ? pianoGrid * PPQ : long <= bar ? PPQ : bar
  const by = !pianoGrid ? long : Math.max(1, Math.ceil((long - RINGS_OVER) / unit)) * unit
  took(c.id, (await run(`notes.move #${c.id} ${list} --by ${beats(long <= bar ? Math.min(by, bar) : by)} --copy on`)).at(-1))
})
/** Paste at the playhead, or into the cell at `there` (in ticks of the clip's content). On the grid, but as
 *  far off it as the first note was where it was copied. */
const pasteNotes = (there?: number) => edits.do(async () => {
  const c = settle()
  if (!c) return toast('info', 'No MIDI clip is open', 'Double-click one in the timeline, then paste.')
  const pos = there ?? Math.round(tp.pos * PPQ) - c.start + c.offset, end = c.offset + c.length
  if (pos < c.offset || pos >= end) return toast('info', 'The playhead is not in this clip', 'Click where the notes should go, then paste. Or right-click there.')
  let line = pos
  if (pianoGrid) {
    const step = pianoGrid * PPQ
    line = onGrid(c, pos, false, there === undefined ? Math.round : Math.floor)
    if (line >= end) line -= step
    line += copiedAt - Math.ceil(copiedAt / step - 0.5) * step
  }
  took(c.id, (await run(`notes.paste #${c.id} ${beats(Math.max(0, line - c.offset))}`)).at(-1))
})

/** How far these notes may go in time and in pitch, all together, and stay in the clip and on the keys. A
 *  note of which only the tail is heard goes no further left: nothing of it would be. */
function limits(c: Clip, notes: Note[]) {
  let lo = -Infinity, start = -Infinity, low = 127, high = 0
  for (const n of notes) {
    lo = Math.max(lo, Math.min(n.start, c.offset) - n.start)
    start = Math.max(start, n.start)
    low = Math.min(low, n.pitch); high = Math.max(high, n.pitch)
  }
  return { lo, hi: c.offset + c.length - 1 - start, down: -low, up: 127 - high }
}

/** An arrow: a whole step or none. */
const nudge = (time: number, pitch: number) => onNotes(async (c, list, nums) => {
  const m = limits(c, nums.map((n) => notesOf(c)[n - 1]))
  if (time < m.lo || time > m.hi || pitch < m.down || pitch > m.up) return
  if (!(await run(`notes.move #${c.id} ${list}${time ? ` --by ${beats(time)}` : ` --pitch ${pitch}`}`)).at(-1)?.ok) return
  const now = clip(c.id), n = notesOf(now)[(picked.has(last) ? last : nums.reduce((a, b) => Math.min(a, b))) - 1]
  if (!now || !n) return
  reveal(now, n)
  if (pitch) hearNote(n)
}, true)

// ------------------------------------------------------------------ keys
/** A key while the roll has them. Whether it was one of its own; the others do what they do everywhere. */
export function rollKey(e: KeyboardEvent, key: string, ctrl: boolean, steady: (e: KeyboardEvent, f: () => Promise<unknown>) => void): boolean {
  const mine = (f: () => unknown) => { e.preventDefault(); void f(); return true }
  if (ctrl) switch (key) {
    case 'a': return mine(selectAll)
    case 'c': return mine(copyNotes)
    case 'x': return mine(() => copyNotes(true))
    case 'v': return mine(pasteNotes)
    case 'd': return mine(duplicateNotes)
    case 'e': return mine(() => toast('info', 'That works on clips, not on notes', 'Click a clip in the timeline first.'))
    case 'delete': case 'backspace': return settle() && picked.size ? mine(() => toast('info', 'Ctrl+Del removes the track', 'Del on its own deletes the selected notes.')) : false
    default: return false
  }
  switch (key) {
    case 'delete': case 'backspace': return mine(deleteNotes)
    case 'escape': if (!settle() || !picked.size) return false; return mine(() => { pick([]); redrawRoll() })
    case 'arrowleft': case 'arrowright': steady(e, () => nudge((key === 'arrowleft' ? -1 : 1) * (e.shiftKey ? bpb() : pianoGrid || 0.25) * PPQ, 0)); return true
    case 'arrowup': case 'arrowdown': steady(e, () => nudge(0, (key === 'arrowup' ? 1 : -1) * (e.shiftKey ? 12 : 1))); return true
    case '+': case '=': return mine(() => zoomRoll(1.25))
    case '-': case '_': return mine(() => zoomRoll(0.8))
    default: return false
  }
}

// ------------------------------------------------------------------ presses
type Drag = { x0: number; y0: number; started: boolean; said: string } & (
  /** `b`, `p`: beat and pitch under the pointer at the press. Not pixels: the view may scroll meanwhile.
   *  `on`, `note`: the one under it. `toggle`: let go without a drag, it is taken out (or, below 0, left alone). */
  | ({ kind: 'move'; b: number; p: number; on: number; note: Note; by: number; pitch: number; copy: boolean; toggle: number; kill: boolean; to: (n: Note) => Note } & Hold & ReturnType<typeof limits>)
  | ({ kind: 'resize'; b: number; on: number; note: Note; by: number; toggle: number; kill: boolean; to: (n: Note) => Note } & Hold)
  | ({ kind: 'velocity'; note: Note; by: number; to: (n: Note) => Note } & Hold)
  | { kind: 'band'; b0: number; b1: number; p0: number; p1: number; base: ReadonlySet<number> }
  | ({ kind: 'draw'; pitch: number; start: number; least: number; length: number } & Hold)
  | { kind: 'pan'; left: number; hi: number }
  | { kind: 'bar'; grab: number }
  | { kind: 'keys'; pitch: number }
  | { kind: 'scrub' }
  | { kind: 'nothing' })
let drag: Drag | null = null
let before = { clip: null as number | null, picked, last, look: null as Look | null, pos: 0 }
let pressed: PointerEvent | null = null, lastMove: PointerEvent | null = null
/** This press wrote a note, and so did the one before it: the second click of a double-click there is no
 *  gesture of its own. It deleted the note just written, or wrote another beside it. */
let wrote = false, wroteBefore = false

/** Where the pointer is on the canvas. */
function at(e: MouseEvent): [number, number] {
  const r = cv.getBoundingClientRect()
  return [e.clientX - r.left, e.clientY - r.top]
}

/** The number of the note at a place, the upper one if several lie there, or 0; and if it is its right end. */
function noteAt(c: Clip, v: View, x: number, y: number): { on: number; edge: boolean } {
  const notes = notesOf(c), pitch = v.pitch(y)
  if (x >= KEYS && y >= RULER && y < v.foot) for (let i = notes.length - 1; i >= 0; i--) {
    const n = notes[i]
    if (n.pitch !== pitch || !heard(c, n)) continue
    const x0 = v.x(from(c, n)), x1 = v.x(to(c, n))
    if (x >= x0 && x < Math.max(x1, x0 + 3)) return { on: i + 1, edge: x1 - x <= EDGE && x1 - x0 > 12 }
  }
  return { on: 0, edge: false }
}
/** The stem at a place: a selected note's first, then the nearest, then the one that ends nearest. */
function stemAt(c: Clip, v: View, x: number, y: number): number {
  let best = 0, least = [Infinity, 0, 0]
  notesOf(c).forEach((n, i) => {
    const far = Math.abs(v.x(from(c, n)) - x)
    if (far > STEM || !heard(c, n)) return
    const rank = [picked.has(i + 1) ? 0 : 1, Math.round(far), Math.abs(v.base - (n.velocity / 127) * (v.vel - 10) - y)]
    const d = rank.map((r, j) => r - least[j]).find((r) => r)
    if (d === undefined || d < 0) { best = i + 1; least = rank }
  })
  return best
}

cv.addEventListener('pointerdown', (e) => {
  if (e.button !== 0 && e.button !== 1) return
  const c = settle()
  if (!c) return
  hold(e)
  begin(e, c)
  redrawRoll()
})
function hold(e: PointerEvent) {
  followPointer(e, { move, end: (kept, ev) => (kept ? finish(ev as PointerEvent) : takeBack()) })
  const l = shown === null ? undefined : looks.get(shown)
  before = { clip: shown, picked, last, look: l ? { ...l } : null, pos: tp.pos }
  pressed = e
  lastMove = null
  wroteBefore = wrote
  wrote = false
}

/** What this press takes hold of. */
function begin(e: PointerEvent, c: Clip) {
  const v = look(c), [x, y] = at(e), ctrl = e.ctrlKey || e.metaKey, notes = notesOf(c)
  const base = { x0: e.clientX, y0: e.clientY, started: false, said: '' }
  const pan = () => { drag = { kind: 'pan', left: v.left, hi: v.hi, ...base }; cv.style.cursor = 'grabbing' }
  const holds = (): Hold => ({ id: c.id, nums: picked, was: [...picked].map((n) => notes[n - 1]), many: notes.length })
  drag = { kind: 'nothing', ...base }
  if (e.button === 1) return pan()
  if (v.bar && y >= H - BAR) {
    const b = barOf(v)
    drag = { kind: 'bar', grab: x >= b.x && x <= b.x + b.w ? x - b.x : b.w / 2, ...base }
    return move(e)
  }
  if (y < RULER) {
    if (x < KEYS) return
    drag = { kind: 'scrub', ...base }
    return move(e)
  }
  if (x < KEYS) {
    if (y >= v.foot) return
    drag = { kind: 'keys', pitch: -1, ...base }
    return move(e)
  }
  if (y >= v.foot) {
    const on = stemAt(c, v, x, y)
    if (!on) return
    if (!picked.has(on)) pick([on])
    last = on
    drag = { kind: 'velocity', note: notes[on - 1], by: 0, to: (n) => n, ...holds(), ...base }
    return
  }
  const { on, edge } = noteAt(c, v, x, y)
  if (!on) {
    // Ctrl and a drag on empty space drags the view, and so does a finger, which has no wheel; one that
    // draws has chosen to.
    if (ctrl || (e.pointerType === 'touch' && tool === 'select')) return pan()
    if (tool === 'draw') return write(e, c)
    const p = v.hi + 1 - (y - RULER) / v.row, b = v.beat(x)
    drag = { kind: 'band', b0: b, b1: b, p0: p, p1: p, base: e.shiftKey ? picked : new Set(), ...base }
    if (!e.shiftKey) pick([])
    return
  }
  // As for clips: a click selects this one alone, when it is let go if it was one of several; Shift adds;
  // Ctrl adds, or takes out when it is let go, so that Ctrl and a drag can copy.
  let toggle = 0
  if (ctrl) { if (picked.has(on)) toggle = on; else pick([...picked, on]) }
  else if (e.shiftKey) pick([...picked, on])
  else if (!picked.has(on)) pick([on])
  else toggle = -on
  last = on
  const note = notes[on - 1], h = holds(), b = v.beat(x)
  if (!ctrl) hearNote(note)
  drag = edge && !ctrl
    ? { kind: 'resize', b, on, note, by: 0, toggle, kill: false, to: (n) => n, ...h, ...base }
    : { kind: 'move', b, p: v.pitch(y), on, note, by: 0, pitch: 0, copy: false, toggle, kill: false, to: (n) => n, ...h, ...limits(c, h.was), ...base }
}

/** Write a note into the cell under the pointer: the cell, not the nearest line, or a press in its right
 *  half would write into the next one. It is there when the button is let go. */
function write(e: MouseEvent, c: Clip) {
  const v = look(c), [x, y] = at(e), end = c.offset + c.length, tick = v.beat(x) * PPQ, pitch = v.pitch(y)
  wrote = true
  if (tick >= end) return
  const free = e.altKey || !pianoGrid, start = Math.max(c.offset, onGrid(c, tick, free, Math.floor))
  const notes = notesOf(c), there = notes.findIndex((n) => n.pitch === pitch && n.start === start)
  if (there >= 0) { // one starts right there: that is the one
    pick([last = there + 1])
    return hearNote(notes[there])
  }
  const length = Math.min((pianoGrid || 0.25) * PPQ, end - start)
  pick([])
  drag = { kind: 'draw', pitch, start, least: length, length, id: c.id, nums: picked, was: [], many: notes.length, x0: e.clientX, y0: e.clientY, started: false, said: '' }
  hearNote({ pitch, start, length, velocity: 100 })
}

// The second press of a double-click comes right after its pointerdown. On a note it deletes that one, if
// it is let go without a drag; on empty space it writes one, and a drag from there makes it longer.
cv.addEventListener('mousedown', (e) => {
  if (e.button === 1) e.preventDefault() // the browser's own scroll-anywhere mode
  if (e.button !== 0 || e.detail !== 2) return
  const c = settle(), d = drag
  if (wroteBefore) { if (d?.kind === 'draw') dropDrag(); return }
  if (!c || e.ctrlKey || e.metaKey || e.shiftKey) return // two clicks that select: in and out again
  if (d?.kind === 'move' || d?.kind === 'resize') { d.kill = true; return }
  if (d?.kind === 'band' && pressed) { hold(pressed); drag = { kind: 'nothing', x0: e.clientX, y0: e.clientY, started: false, said: '' }; write(e, c); redrawRoll(); return }
  // A finger was lifted by now.
  const v = look(c), [x, y] = at(e)
  if (d || x < KEYS || y < RULER || y >= v.foot) return
  const { on } = noteAt(c, v, x, y)
  if (on) return remove(c, on)
  write(e, c)
  finish()
})
const remove = (c: Clip, n: number) => act({ id: c.id, nums: new Set([n]), was: [notesOf(c)[n - 1]], many: notesOf(c).length }, `notes.remove #${c.id} ${n}`, (notes) => notes.filter((_, i) => i !== n - 1))

const signed = (n: number) => `${n > 0 ? '+' : ''}${n}`
/** 1.25 beats later. */
const far = (ticks: number, on: string, back: string) => `${some(+(Math.abs(ticks) / PPQ).toFixed(3), 'beat')} ${ticks < 0 ? back : on}`

function move(e: PointerEvent, scroll = true) {
  const d = drag, c = clip(shown)
  if (!d || !c) return
  lastMove = e
  let v = look(c)
  const [x, y] = at(e), notes = notesOf(c)
  redrawRoll()
  if (d.kind === 'nothing') return
  if (d.kind === 'bar') { const b = barOf(v); v.l.left = v.off + (((x - d.grab - KEYS) / Math.max(1, v.room - b.w)) * (v.all - v.room)) / v.ppb; return }
  if (d.kind === 'scrub') { tp.pos = Math.max(0, (onGrid(c, v.beat(x) * PPQ, e.altKey) + c.start - c.offset) / PPQ); redraw(); return }
  if (d.kind === 'keys') { const p = v.pitch(y); if (p !== d.pitch) hear(d.pitch = p, 100, 0.5); return }
  if (!d.started && Math.hypot(e.clientX - d.x0, e.clientY - d.y0) < (e.pointerType === 'touch' ? 2 * SLACK : SLACK)) return
  d.started = true
  if (d.kind === 'pan') { v.l.left = d.left - (e.clientX - d.x0) / v.ppb; v.l.hi = clamp(d.hi + Math.round((e.clientY - d.y0) / v.row), v.rows - 1, 127); return }
  if (scroll && (d.kind === 'move' || d.kind === 'resize' || d.kind === 'band')) {
    // Only if it was pulled that way: a note that lies at the edge is dragged up without going earlier.
    if (x > W - NEAR && e.clientX > d.x0 + SLACK) v.l.left = v.left + SCROLL / v.ppb
    else if (x < KEYS + NEAR && e.clientX < d.x0 - SLACK) v.l.left = v.left - SCROLL / v.ppb
    if (d.kind !== 'resize' && (y < RULER || y > v.foot)) v.l.hi = v.hi + (y < RULER ? 1 : -1)
    v = look(c)
  }
  const free = e.altKey || !pianoGrid
  if (d.kind === 'band') {
    d.b1 = v.beat(x)
    d.p1 = v.hi + 1 - (clamp(y, RULER, v.foot) - RULER) / v.row
    const [b0, b1] = [Math.min(d.b0, d.b1), Math.max(d.b0, d.b1)], [p0, p1] = [Math.min(d.p0, d.p1), Math.max(d.p0, d.p1)]
    const least = 3 / v.ppb // as wide as it is drawn
    pick([...d.base, ...notes.flatMap((n, i) => (n.pitch < p1 && n.pitch + 1 > p0 && heard(c, n) && from(c, n) < b1 && Math.max(to(c, n), from(c, n) + least) > b0 ? [i + 1] : []))])
    return
  }
  if (d.kind === 'draw') {
    const end = clamp(onGrid(c, v.beat(x) * PPQ, free), d.start + (free ? Math.min(SHORTEST, d.least) : d.least), c.offset + c.length)
    d.length = end - d.start
    d.said = `${nameOf(d.pitch)} · ${some(+(d.length / PPQ).toFixed(3), 'beat')}`
    return
  }
  const on = d.note
  if (d.kind === 'resize') {
    // Its end as it is drawn goes to the grid. One that rings past the clip's edge is taken hold of there:
    // to the left it ends at the pointer, to the right nothing changes.
    const drawn = to(c, on) * PPQ, real = on.start + on.length, edge = c.offset + c.length
    const least = (n: Note) => Math.min(n.length, Math.max(0, c.offset - n.start) + SHORTEST) // (as notes.rs)
    const end = clamp(onGrid(c, (v.beat(x) - d.b) * PPQ + drawn, free), on.start + least(on), edge)
    const by = d.by = real > edge && end >= edge ? 0 : end - real
    d.to = (n) => ({ ...n, length: Math.max(n.length + by, least(n)) })
    d.said = by ? far(by, 'longer', 'shorter') : 'as long as it was'
    cv.style.cursor = 'var(--cur-x)'
    return
  }
  if (d.kind === 'velocity') {
    const to = clamp(Math.round(((v.base - y) / (v.vel - 10)) * 127), 1, 127), by = d.by = to - on.velocity
    d.to = (n) => ({ ...n, velocity: clamp(n.velocity + by, 1, 127) })
    d.said = `velocity ${to} (${signed(by)})`
    cv.style.cursor = 'var(--cur-y)'
    return
  }
  // In whole steps from where the notes were: a note played a little late stays so, also when it is only
  // dragged up. All of them stop when the first reaches an edge.
  let by = (v.beat(x) - d.b) * PPQ, pitch = v.pitch(y) - d.p
  if (e.shiftKey) { if (Math.abs((by / PPQ) * v.ppb) > Math.abs(pitch * v.row)) pitch = 0; else by = 0 }
  const step = free ? FINE : pianoGrid * PPQ
  by = clamp(Math.round(by / step), Math.ceil(d.lo / step), Math.floor(d.hi / step)) * step + 0 // (+ 0: no minus zero)
  pitch = clamp(pitch, d.down, d.up)
  if (pitch !== d.pitch) hear(on.pitch + pitch, on.velocity, 0.3)
  d.by = by; d.pitch = pitch
  d.copy = e.ctrlKey || e.metaKey
  d.to = (n) => ({ ...n, start: n.start + by, pitch: n.pitch + pitch })
  const what = [pitch ? `${nameOf(on.pitch + pitch)} (${signed(pitch)})` : '', by ? far(by, 'later', 'earlier') : ''].filter(Boolean).join(' · ')
  d.said = d.copy ? `Copy: ${what || 'not here'}` : what || 'where it was'
  cv.style.cursor = d.copy ? 'copy' : 'grabbing'
}

/** Taken back with Escape: the selection and the view are what they were before the press. */
function takeBack() {
  const d = drag
  drag = null
  pick(before.picked)
  last = before.last
  if (shown !== null && before.look) looks.set(shown, before.look)
  if (d?.kind === 'scrub') { tp.pos = before.pos; redraw() }
  cv.style.cursor = 'default'
  redrawRoll()
}

function finish(e?: PointerEvent) {
  const d = drag
  drag = null
  cv.style.cursor = 'default'
  redrawRoll()
  const c = clip(shown)
  if (!d || !c) return
  if (d.kind === 'draw') {
    act(d, `note.add #${c.id} ${d.pitch} ${beats(d.start - c.offset)} ${beats(d.length)}`, (notes) => [...notes, { pitch: d.pitch, start: d.start, length: d.length, velocity: 100 }])
    if (notesOf(clip(c.id)).length === d.many + 1) { count = d.many + 1; pick([last = count]) }
    return
  }
  if (!d.started && (d.kind === 'band' || (d.kind === 'pan' && e?.pointerType === 'touch'))) {
    // A plain click on empty space: the playhead goes there, on the grid, and Ctrl+V pastes at it. A song
    // that plays goes on.
    if (d.kind === 'pan') pick([])
    if (tp.playing || tp.recording || !e) return
    // Always inside the clip: from the right half of its last cell it went to the clip's end, which is
    // not in it, and Ctrl+V was refused.
    const end = c.offset + c.length, near = onGrid(c, look(c).beat(at(e)[0]) * PPQ, e.altKey)
    tp.pos = (Math.max(c.offset, near < end ? near : onGrid(c, end - 1, e.altKey, Math.floor)) - c.offset + c.start) / PPQ
    redraw()
    return
  }
  if (!('nums' in d)) return
  if (!d.started) {
    if (d.kind === 'velocity') return
    if (d.kill) remove(c, d.on)
    else if (d.toggle > 0) pick([...picked].filter((n) => n !== d.toggle))
    else if (d.toggle) pick([d.on])
    return
  }
  const list = named(c, d.nums), change = (notes: Note[]) => notes.map((n, i) => (d.nums.has(i + 1) ? d.to(n) : n))
  if (d.kind === 'velocity') { if (d.by) act(d, `notes.velocity #${c.id} ${list} ${d.by}`, change); return }
  if (d.kind === 'resize') { if (d.by) act(d, `notes.resize #${c.id} ${list} ${beats(d.by)}`, change); return }
  if (!d.by && !d.pitch) return
  const copy = d.copy || !!e?.ctrlKey || !!e?.metaKey // Ctrl pressed late still means copy
  act(d, `notes.move #${c.id} ${list}${d.by ? ` --by ${beats(d.by)}` : ''}${d.pitch ? ` --pitch ${d.pitch}` : ''}${copy ? ' --copy on' : ''}`, copy ? undefined : change)
}

// With nothing held: what is under the pointer, by its shape.
cv.addEventListener('pointermove', (e) => {
  const c = clip(shown)
  if (dragging() || e.buttons || !c) return
  const v = look(c), [x, y] = at(e), { on, edge } = noteAt(c, v, x, y), inRows = x >= KEYS && y >= RULER && y < v.foot
  cv.style.cursor = edge && !(e.ctrlKey || e.metaKey) ? 'var(--cur-x)' : on ? 'grab' : inRows && tool === 'draw' ? 'crosshair'
    : x >= KEYS && y < RULER ? 'text' : x < KEYS && y >= RULER && y < v.foot ? 'pointer'
    : x >= KEYS && y >= v.foot && y < v.foot + v.vel && stemAt(c, v, x, y) ? 'var(--cur-y)' : 'default'
})

cv.addEventListener('contextmenu', (e) => {
  e.preventDefault()
  const c = settle()
  if (dragging() || !c) return
  const v = look(c), [x, y] = at(e)
  if (x < KEYS || y < RULER || y >= v.foot + v.vel) return
  const { on } = noteAt(c, v, x, y)
  if (on && !picked.has(on)) { pick([last = on]); redrawRoll() }
  const n = picked.size, what = n === 1 ? 'note' : `${n} notes`, tick = clamp(v.beat(x) * PPQ, c.offset, c.offset + c.length - 1)
  const paste = { label: 'Paste here', action: () => pasteNotes(tick) }
  const rest = [
    { label: 'Select all notes', kbd: 'Ctrl+A', action: selectAll },
    { label: 'Show the whole clip', disabled: !v.bar, action: () => { v.l.ppb = 0; redrawRoll() } },
  ]
  menu({ x: e.clientX, y: e.clientY }, on ? [
    { label: `Cut ${what}`, kbd: 'Ctrl+X', action: () => copyNotes(true) },
    { label: `Copy ${what}`, kbd: 'Ctrl+C', action: () => copyNotes() },
    paste,
    { label: `Duplicate ${what}`, kbd: 'Ctrl+D', action: duplicateNotes },
    { label: `Quantize ${what} to ${GRIDS.find(([, g]) => g === (pianoGrid || 0.25))![0]}`, action: quantize },
    'sep', ...rest, 'sep',
    { label: `Delete ${what}`, kbd: 'Del', danger: true, action: deleteNotes },
  ] : [paste, ...rest])
})
