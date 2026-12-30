// The arrange timeline: one canvas, drawn only when something changed (or every frame while the
// transport moves). Plain Canvas 2D, no scene graph.
//
// Mouse model (D-027). Every gesture previews locally while the button is down and sends ONE
// engine command on release, so a drag is one undo step and nothing is half-applied:
//   click clip            select it (Shift adds, Ctrl toggles); in its body, also the playhead
//   drag the name strip   move the selection in time and across tracks (snaps; Alt = free)
//   Ctrl + drag it        copy instead of move
//   drag in the body      mark part of the track, across tracks too (D-045): right-click it to
//                         split, delete or fade it; Del deletes it, Ctrl+E splits it
//   drag a top corner     fade in (left) or out (right), audio clips (D-045)
//   drag clip edge        trim that edge (content stays put in time)
//   drag on empty space   rubber-band select (Shift adds); a plain click there moves the playhead
//   double-click empty    new 1-bar MIDI clip, on a track with an instrument
//   double-click clip     open it in the piano roll or clip editor
//   right-click           context menu
//   Escape in a drag      take it back (drag.ts)
// Of clips over each other the selected ones lie on top and muted ones at the bottom (takes.ts `stack`):
// what is seen is what is clicked.
//
// Getting around (2026-11-26, D-043):
//   wheel                 through the tracks when they do not all fit, through time when they do
//   Shift + wheel         through time
//   Ctrl + wheel          zoom, out as far as the whole song
//   Ctrl + drag on empty space, or middle-button drag anywhere: drag the view itself
//   the bar along the bottom: drag it through the song
//   the tab on the ruler at the song's end: drag it right to give the song more room
//   the band along the ruler's upper edge: the loop (Q31). Drag an end, or the middle; a click goes there
import { dragging, followPointer } from './drag'
import { bandPart, drawBand, loopLine, shortest } from './looping'
import { loopChanged, tp } from './transport'
import { clipPeaks, levelAt } from './wave'
import { atOnce, here, stack } from './takes'
import { beats, ids, PPQ, type Clip } from './engine'
import { bpb, changed, clip, created, fileName, fmtClock, focus, foresee, grid, isMissing, lastSound, redraw, rowOf, run, selectClips, soloed, songEnd, state, ui } from './store'

// Track colours: cool and muted, so the accent and the red record/clip warnings stand out.
export const COLORS = ['#5aa2ff', '#a78bfa', '#2dd4bf', '#e6b450', '#f47c96', '#7bd88f', '#94a3ff', '#c9a27e']
/** A muted clip has no colour. */
const MUTED = '#8a90a0'
export const trackColor = (id: number) => COLORS[(id - 1) % COLORS.length]
export const RULER_H = 30
const EDGE = 7 // px from a clip edge that grabs the edge instead of the body
const MIN_PPB = 3, MAX_PPB = 400
const SB = 10 // height of the scroll bar along the bottom

/** The tracks a take is being recorded on, for the red band (set by the instruments' view). */
export const recordingTracks = { ids: [] as number[] }

export const hooks = {
  openClip: (_c: Clip) => {},
  clipMenu: (_c: Clip, _at: { x: number; y: number }, _beat: number) => {},
  rangeMenu: (_at: { x: number; y: number }) => {},
  emptyMenu: (_trackId: number | null, _beat: number, _at: { x: number; y: number }) => {},
}

const cv = document.getElementById('timeline') as HTMLCanvasElement
const ctx = cv.getContext('2d', { alpha: false })!
let W = 0, H = 0, dpr = 1

const css = (n: string) => getComputedStyle(document.documentElement).getPropertyValue(n).trim()
let C = palette()
function palette() {
  return {
    bg: css('--bg'), surface: css('--surface'), line: css('--line'), lineS: css('--line-strong'), text: css('--text'), dim: css('--text-dim'),
    faint: css('--text-faint'), accent: css('--accent'), rec: css('--rec'), font: css('--font'), mono: css('--mono'), rowH: parseFloat(css('--row-h')) || 72,
  }
}
/** Re-read design tokens: after an accent or layout change. */
export function refreshPalette() { C = palette(); clampScroll(); changed() }
export const rowH = () => C.rowH

function fit() {
  dpr = window.devicePixelRatio || 1
  W = cv.clientWidth; H = cv.clientHeight
  cv.width = Math.round(W * dpr); cv.height = Math.round(H * dpr)
}
new ResizeObserver(() => { fit(); clampScroll(); draw() }).observe(cv)
// On a monitor with another scale the window keeps its size, so the line above hears nothing, and
// everything here was blurred until the window was resized (2026-12-28).
function onScale() {
  matchMedia(`(resolution: ${devicePixelRatio}dppx)`).addEventListener('change', () => { changed(); onScale() }, { once: true })
}
onScale()

const x = (beat: number) => beat * ui.pxPerBeat - ui.scrollX
/** Seconds between the ruler's labels: the first that leaves room for one. */
const RULER_STEPS = [0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600]
const beatAt = (px: number) => (px + ui.scrollX) / ui.pxPerBeat
const rowTop = (i: number) => RULER_H + i * C.rowH - ui.scrollY
const rowAt = (py: number) => Math.floor((py - RULER_H + ui.scrollY) / C.rowH)

function contentHeight() { return state.project.tracks.length * C.rowH + 64 }
/** How far the timeline reaches, in beats: a little past the song's end, room to start in, and as
 *  far as the playhead has gone (a take can run on past the end). */
const spanBeats = () => Math.max(songEnd() * 1.08 + 8, 128, tp.pos + 8, (state.loop?.end ?? 0) + 8)
const totalPx = () => Math.max(spanBeats() * ui.pxPerBeat, W)
const maxScrollX = () => Math.max(0, totalPx() - W)
/** The furthest zoom out: all of it on screen. */
const minPpb = () => Math.min(MIN_PPB, W / spanBeats())
export function clampScroll() {
  ui.scrollY = Math.max(0, Math.min(ui.scrollY, Math.max(0, contentHeight() - (H - RULER_H))))
  ui.scrollX = Math.max(0, Math.min(ui.scrollX, maxScrollX()))
}
/** The scroll bar along the bottom: where its handle is, and whether there is anything to scroll. */
function hbar() {
  const total = totalPx(), w = Math.max(36, (W * W) / total), max = maxScrollX()
  return { shown: total > W + 1, w, x0: (W - w) * (max ? Math.min(1, ui.scrollX / max) : 0) }
}
const overBar = (py: number) => hbar().shown && py >= H - SB - 2
/** The tab on the ruler at the song's end. */
const overEnd = (px: number, py: number) => py < RULER_H && songEnd() > 0 && Math.abs(px - x(songEnd())) <= 6

/** Snap a beat position to the grid unless snapping is off or Alt is held. */
export function snap(b: number, free = false): number {
  const g = grid()
  if (free || !g) return Math.round(b * 64) / 64
  return Math.round(b / g) * g
}
/** A place in beats as a command takes it: the exact tick, not a rounded number of beats. */
const arg = (b: number) => beats(Math.round(b * PPQ))
/** How far the pointer must go before a press is a drag, in pixels: a click is never quite still. */
const SLACK = 4
const near = (e: PointerEvent, d: { x0: number; y0: number }) => Math.hypot(e.offsetX - d.x0, e.offsetY - d.y0) < SLACK

// ------------------------------------------------------------------ drag state
type Drag =
  | { kind: 'move'; ids: Set<number>; anchor: number; grab: number; x0: number; y0: number; row0: number; started: boolean; dBeats: number; dRows: number; copy: boolean; toggle: number | null; bad: boolean }
  | { kind: 'trim'; id: number; side: 'start' | 'end'; edge: number; x0: number; y0: number; started: boolean }
  | { kind: 'marquee'; x0: number; y0: number; x1: number; y1: number; additive: boolean; base: Set<number> }
  | { kind: 'scrub'; from: number }
  | { kind: 'pan'; x0: number; y0: number; sx: number; sy: number }
  | { kind: 'hbar'; grab: number }
  | { kind: 'end'; beat: number; x0: number; y0: number; started: boolean }
  | { kind: 'loop'; part: 'start' | 'end' | 'body'; start: number; end: number; grab: number; x0: number; y0: number; started: boolean }
  | { kind: 'range'; id: number; a: number; row0: number; x0: number; y0: number; started: boolean; shift: boolean; ctrl: boolean }
  | { kind: 'fade'; id: number; side: 'in' | 'out'; len: number; x0: number; y0: number; started: boolean }
let drag: Drag | null = null

// ------------------------------------------------------------------ fades (D-045)
/** The fade curve the engine uses (audio.rs `fade_curve`): a raised cosine, 0 to 1. */
const fadeCurve = (p: number) => (p <= 0 ? 0 : p >= 1 ? 1 : 0.5 - 0.5 * Math.cos(Math.PI * p))
/** A clip's fades in beats, with a fade being dragged shown where it is. */
function fadesOf(c: Clip): [number, number] {
  let fi = (c.fade_in ?? 0) / PPQ, fo = (c.fade_out ?? 0) / PPQ
  if (drag?.kind === 'fade' && drag.id === c.id) { if (drag.side === 'in') fi = drag.len; else fo = drag.len }
  return [fi, fo]
}
/** The fade gain at `pos` beats into a clip `len` beats long. */
function fadeAt(pos: number, len: number, fi: number, fo: number): number {
  return (fi > 0 && pos < fi ? fadeCurve(pos / fi) : 1) * (fo > 0 && len - pos < fo ? fadeCurve((len - pos) / fo) : 1)
}
/** How tall the name strip of a clip is: where a drag moves the clip instead of marking. */
const stripH = (h: number) => (h > 40 ? 16 : Math.round(h / 3))
/** Pixel columns marked as over the ceiling in the last drawing, for the GUI test. */
let overCount = 0
/** Clips drawn as missing their file (D-049) in the last drawing, for the GUI test. */
let missingCount = 0
/** Clips drawn muted, and those that say how many sound at once, "id:how many", for the GUI test. */
let mutedCount = 0, signs: string[] = []
/** Whether a track is soloed, in the drawing under way: then the others are not heard. */
let anySolo = false

function rr(x0: number, y0: number, w: number, h: number, r: number) {
  ctx.beginPath()
  ctx.roundRect(x0, y0, w, h, Math.max(0, Math.min(r, w / 2, h / 2)))
}

// ------------------------------------------------------------------ drawing
export function draw() {
  if (dpr !== (window.devicePixelRatio || 1)) fit()
  if (!W) return
  overCount = 0
  missingCount = 0
  mutedCount = 0
  signs = []
  anySolo = soloed()
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
  const tracks = state.project.tracks
  const per = bpb()
  ctx.fillStyle = C.bg
  ctx.fillRect(0, 0, W, H)

  ctx.save()
  ctx.beginPath(); ctx.rect(0, RULER_H, W, H - RULER_H); ctx.clip()
  tracks.forEach((t, i) => {
    const y = rowTop(i)
    if (y > H || y + C.rowH < RULER_H) return
    if (t.id === ui.selTrack) { ctx.fillStyle = '#ffffff06'; ctx.fillRect(0, y, W, C.rowH) }
    ctx.fillStyle = C.line; ctx.fillRect(0, y + C.rowH - 1, W, 1)
  })

  // grid: bars (every second, fourth, ... when zoomed out, so lines and numbers never crowd),
  // beats when there is room, sixteenths when zoomed in
  const first = Math.floor(beatAt(0)), last = Math.ceil(beatAt(W))
  const showBeats = ui.pxPerBeat >= 10, show16 = ui.pxPerBeat >= 90
  const barPx = ui.pxPerBeat * per
  let lineStep = 1, labelStep = 1
  while (lineStep * barPx < 10) lineStep *= 2
  while (labelStep * barPx < 40) labelStep *= 2
  for (let bar = Math.floor(first / per / lineStep) * lineStep; bar * per <= last; bar += lineStep) {
    const b0 = bar * per
    ctx.fillStyle = C.lineS
    ctx.globalAlpha = bar % labelStep === 0 ? 0.9 : 0.45
    ctx.fillRect(Math.round(x(b0)), RULER_H, 1, H)
    if (!showBeats) continue
    for (let k = 0; k < per; k++) {
      if (k) { ctx.fillStyle = C.line; ctx.globalAlpha = 0.55; ctx.fillRect(Math.round(x(b0 + k)), RULER_H, 1, H) }
      if (show16) { ctx.fillStyle = C.line; ctx.globalAlpha = 0.22; for (let j = 1; j < 4 && k + j / 4 < per; j++) ctx.fillRect(Math.round(x(b0 + k + j / 4)), RULER_H, 1, H) }
    }
  }
  ctx.globalAlpha = 1

  // clips: real ones, with the dragged ones drawn where they would land
  const moving = drag?.kind === 'move' && drag.started ? drag : null
  for (const c of stack().order) {
    const i = rowOf(c.track)
    if (i < 0) continue
    const isMoving = moving?.ids.has(c.id) ?? false
    if (isMoving) {
      drawClip(c, i, c.start / PPQ, c.length / PPQ, c.offset / PPQ, moving!.copy ? 1 : 0.28, false)
      const j = i + moving!.dRows
      if (j >= 0 && j < tracks.length) drawClip(c, j, c.start / PPQ + moving!.dBeats, c.length / PPQ, c.offset / PPQ, moving!.bad ? 0.45 : 0.9, true, moving!.bad)
      continue
    }
    let s = c.start / PPQ, len = c.length / PPQ, off = c.offset / PPQ
    if (drag?.kind === 'trim' && drag.id === c.id) {
      if (drag.side === 'start') { const d = drag.edge - s; s += d; off += d; len -= d } else len = drag.edge - s
    }
    drawClip(c, i, s, len, off, 1, ui.selClips.has(c.id))
  }


  // A take being recorded (D-047): a red band from where it began to the playhead, with the notes
  // played so far in it as they are played (asked for 2026-11-29).
  if (tp.recording) {
    const rec = tp.recording
    const rx0 = x(rec.from), rx1 = x(Math.max(tp.pos, rec.from))
    tracks.forEach((t, i) => {
      const notes = rec.tracks.get(t.id) ?? []
      if (!recordingTracks.ids.includes(t.id) && !notes.length) return
      const y = rowTop(i) + 4, h = C.rowH - 9
      if (y > H || y + C.rowH < RULER_H) return
      rr(rx0 + 0.5, y + 0.5, Math.max(2, rx1 - rx0), h, 6)
      ctx.fillStyle = C.rec + '38'; ctx.fill()
      ctx.strokeStyle = C.rec; ctx.lineWidth = 1; ctx.stroke()
      ctx.fillStyle = C.text; ctx.font = `600 10.5px ${C.font}`; ctx.textBaseline = 'middle'
      if (rx1 - rx0 > 90) ctx.fillText(`Recording · ${notes.length} notes`, Math.max(rx0, 0) + 6, y + 9)
      if (!notes.length) return
      let lo = 127, hi = 0
      for (const n of notes) { lo = Math.min(lo, n[0]); hi = Math.max(hi, n[0]) }
      const by = y + (h > 40 ? 18 : 2), bh = h - (h > 40 ? 21 : 5)
      const span = Math.max(12, hi - lo + 1), nh = Math.max(2, Math.min(5, bh / span))
      ctx.fillStyle = C.text
      ctx.beginPath()
      for (const [pitch, start, len] of notes) {
        const nx = x(start)
        if (nx > W) continue
        ctx.rect(nx, by + bh - ((pitch - lo + 0.5) / span) * bh - nh / 2, Math.max(1.5, len * ui.pxPerBeat - 1), nh)
      }
      ctx.fill()
    })
  }

  if (cv.dataset.overs !== String(overCount)) cv.dataset.overs = String(overCount)
  if (cv.dataset.missing !== String(missingCount)) cv.dataset.missing = String(missingCount)
  if (cv.dataset.muted !== String(mutedCount)) cv.dataset.muted = String(mutedCount)
  if (cv.dataset.signs !== signs.join(' ')) cv.dataset.signs = signs.join(' ')
  // How many take notes are drawn, for the GUI test: written only when it changes.
  const takeText = tp.recording ? String([...tp.recording.tracks.values()].reduce((n, v) => n + v.length, 0)) : ''
  if (cv.dataset.take !== takeText) cv.dataset.take = takeText

  // The marked part (D-045): a lit band on each of its tracks, with edges.
  const mark = ui.range
  if (mark) {
    const mx0 = x(mark.start), mx1 = x(mark.end)
    tracks.forEach((t, i) => {
      if (!mark.tracks.includes(t.id)) return
      const y = rowTop(i) + 2
      if (y > H || y + C.rowH < RULER_H) return
      ctx.fillStyle = C.accent + '30'; ctx.fillRect(mx0, y, mx1 - mx0, C.rowH - 5)
      ctx.fillStyle = C.accent; ctx.fillRect(Math.round(mx0), y, 1.5, C.rowH - 5); ctx.fillRect(Math.round(mx1) - 1, y, 1.5, C.rowH - 5)
    })
  }
  const markText = mark ? `${mark.tracks.join(',')} ${+mark.start.toFixed(4)} ${+mark.end.toFixed(4)}` : ''
  if (cv.dataset.range !== markText) cv.dataset.range = markText

  if (drag?.kind === 'marquee') {
    const [x0, x1] = [Math.min(drag.x0, drag.x1), Math.max(drag.x0, drag.x1)]
    const [y0, y1] = [Math.min(drag.y0, drag.y1), Math.max(drag.y0, drag.y1)]
    ctx.fillStyle = C.accent + '1a'; ctx.strokeStyle = C.accent; ctx.lineWidth = 1
    ctx.fillRect(x0 - ui.scrollX, y0 - ui.scrollY, x1 - x0, y1 - y0)
    ctx.strokeRect(x0 - ui.scrollX + 0.5, y0 - ui.scrollY + 0.5, x1 - x0, y1 - y0)
  }
  ctx.restore()

  // ruler
  ctx.fillStyle = C.surface; ctx.fillRect(0, 0, W, RULER_H)
  ctx.fillStyle = C.line; ctx.fillRect(0, RULER_H - 1, W, 1)
  ctx.font = `500 10.5px ${C.mono}`; ctx.textBaseline = 'middle'
  // The ruler reads minutes and seconds at round steps (Q14, 2026-11-28: the bar numbers read as
  // minutes, "179"). The grid lines stay on bars and beats, where Snap puts things.
  const secPerBeat = 60 / state.project.tempo_bpm, pxPerSec = ui.pxPerBeat / secPerBeat
  const step = RULER_STEPS.find((s) => s * pxPerSec >= 56) ?? RULER_STEPS[RULER_STEPS.length - 1]
  const labels: string[] = []
  for (let i = Math.max(0, Math.floor(beatAt(0) * secPerBeat / step)); i * step <= beatAt(W) * secPerBeat; i++) {
    const px = Math.round(x(i * step / secPerBeat)), label = fmtClock(i * step * 10, step < 1)
    ctx.fillStyle = C.lineS; ctx.fillRect(px, 14, 1, RULER_H - 14)
    ctx.fillStyle = C.dim; ctx.fillText(label, px + 5, 20)
    labels.push(label)
  }
  // The labels, for the GUI test: written only when they change.
  const ruler = labels.join(' ')
  if (cv.dataset.ruler !== ruler) cv.dataset.ruler = ruler

  // The loop, above the labels: grey when it is off, paler while a take runs and it rests.
  const lp = state.loop, band = lp && (drag?.kind === 'loop' ? { start: drag.start, end: drag.end, on: lp.on } : lp)
  if (band) drawBand(ctx, x, W, C, band, !tp.recording)
  const bandText = band ? `${+band.start.toFixed(4)} ${+band.end.toFixed(4)} ${band.on ? 'on' : 'off'}` : ''
  if (cv.dataset.loop !== bandText) cv.dataset.loop = bandText

  // The song's end (D-043): playback stops here. Past it the timeline is dimmed; the tab on the
  // ruler drags it further out.
  const end = drag?.kind === 'end' ? drag.beat : songEnd()
  if (end > 0) {
    const ex = Math.round(x(end))
    if (ex < W) { ctx.fillStyle = '#00000042'; ctx.fillRect(Math.max(0, ex), RULER_H, W - Math.max(0, ex), H - RULER_H) }
    if (ex >= -8 && ex <= W + 8) {
      ctx.fillStyle = drag?.kind === 'end' ? C.text : C.dim
      ctx.fillRect(ex, RULER_H - 4, 1.5, H)
      ctx.beginPath(); ctx.moveTo(ex - 5, RULER_H - 14); ctx.lineTo(ex + 6.5, RULER_H - 14); ctx.lineTo(ex + 6.5, RULER_H - 6); ctx.lineTo(ex + 0.75, RULER_H); ctx.lineTo(ex - 5, RULER_H - 6); ctx.closePath(); ctx.fill()
    }
  }

  // playhead
  const ph = Math.round(x(tp.pos))
  if (ph >= -1 && ph <= W + 1) {
    ctx.fillStyle = C.accent
    ctx.fillRect(ph, 0, 1.5, H)
    ctx.beginPath(); ctx.moveTo(ph - 5, 0); ctx.lineTo(ph + 6.5, 0); ctx.lineTo(ph + 0.75, 8); ctx.closePath(); ctx.fill()
  }

  // the scroll bar through the song, when not all of it is on screen
  // Where the view is, for the GUI test (tools/gui-test.ts): written only when it changes.
  const view = `${Math.round(ui.scrollX)} ${+ui.pxPerBeat.toFixed(3)} ${Math.round(x(end) + ui.scrollX)}`
  if (cv.dataset.view !== view) cv.dataset.view = view

  const sb = hbar()
  if (sb.shown) {
    ctx.fillStyle = C.surface; ctx.fillRect(0, H - SB, W, SB)
    ctx.fillStyle = C.line; ctx.fillRect(0, H - SB, W, 1)
    rr(sb.x0 + 2, H - SB + 2.5, sb.w - 4, SB - 4, 3)
    ctx.fillStyle = drag?.kind === 'hbar' ? C.dim : C.lineS; ctx.fill()
  }
}

/** One clip at a position in beats, with `offset` = how far into its content it starts. */
function drawClip(c: Clip, row: number, start: number, len: number, offset: number, alpha: number, sel: boolean, bad = false) {
  const t = state.project.tracks[row]
  const cx = x(start), cw = len * ui.pxPerBeat
  const y = rowTop(row) + 4, h = C.rowH - 9
  if (cx > W || cx + cw < 0 || y > H || y + h < RULER_H || cw <= 0) return
  const col = c.mute ? MUTED : trackColor(t.id)
  if (c.mute) mutedCount++
  // Its file is not where the project says (D-049): red, no waveform, and what to do.
  const lost = isMissing(c)
  // Not heard, because it is muted or another track is soloed: paler.
  const quiet = t.mute || (anySolo && !t.solo)
  ctx.globalAlpha = alpha * (quiet ? 0.4 : 1)
  rr(cx + 0.5, y + 0.5, cw - 1, h, 6)
  ctx.fillStyle = col + (sel ? '40' : '2e'); ctx.fill()
  ctx.lineWidth = sel ? 2 : 1
  ctx.strokeStyle = bad || lost ? C.rec : sel ? C.text : col + '99'
  if (c.mute) ctx.setLineDash([4, 3])
  ctx.stroke()
  if (c.mute) ctx.setLineDash([])
  ctx.save(); rr(cx + 0.5, y + 0.5, cw - 1, h, 6); ctx.clip()
  const titleH = h > 40 ? 16 : 0
  if (titleH) {
    // Over another clip the strip is solid, also on a pale track: two names over each other are none.
    if (stack().touching.has(c.id) || (sel && drag?.kind === 'move')) { ctx.globalAlpha = alpha; ctx.fillStyle = C.surface; ctx.fillRect(cx, y, cw, titleH); ctx.globalAlpha = alpha * (quiet ? 0.4 : 1) }
    ctx.fillStyle = col + '55'; ctx.fillRect(cx, y, cw, titleH)
    ctx.fillStyle = C.text; ctx.font = `600 10.5px ${C.font}`; ctx.textBaseline = 'middle'
    // Clear of the fade handles in an audio clip's corners, which covered the first letter.
    const pad = c.content.kind === 'audio' ? 12 : 6
    if (cw > 30) {
      // What the ear has to know about it, if there is room beside the name.
      const n = c.mute ? 0 : atOnce(c), more = c.mute ? ' · muted' : n > 2 ? ` · all ${n} sound` : n ? ' · both sound' : ''
      const fits = !!more && ctx.measureText(c.name + more).width <= cw - 2 * pad
      ctx.fillText(fits ? c.name + more : c.name, cx + pad, y + 8.5, cw - 2 * pad)
      if (fits && n) signs.push(`${c.id}:${n}`)
    }
  }
  const by = y + titleH + 2, bh = h - titleH - 5
  const [fi, fo] = c.content.kind === 'audio' ? fadesOf(c) : [0, 0]
  ctx.fillStyle = col
  ctx.beginPath() // one path, one fill: far cheaper than a fillRect per pixel or note
  const overs: number[] = []
  if (c.content.kind === 'audio') {
    const pk = lost ? null : clipPeaks(c) // null while an imported file's peaks load: the clip draws empty for a moment
    const mid = by + bh / 2, gain = Math.pow(10, c.gain_db / 20)
    // Where this track alone goes over the ceiling at its volume and the master's (asked for
    // 2026-11-29): marked in red. Tracks adding up, and effects, can still go over elsewhere;
    // the Peak readout catches those.
    const out = quiet || c.mute ? 0 : gain * Math.pow(10, (t.gain_db + state.project.master_gain_db) / 20)
    for (let px = Math.max(cx, 0); pk && px < Math.min(cx + cw, W); px++) {
      const pos = (px - cx) / ui.pxPerBeat, b0 = pos + offset
      const lv = levelAt(pk, b0, b0 + 1 / ui.pxPerBeat) * fadeAt(pos, len, fi, fo)
      const a = Math.min(1, lv * gain) * bh * 0.48
      ctx.rect(px, mid - a, 1, a * 2 || 1)
      if (lv * out > 1.0001) overs.push(px)
    }
  } else if (c.content.notes.length) {
    let lo = 127, hi = 0
    for (const n of c.content.notes) { lo = Math.min(lo, n.pitch); hi = Math.max(hi, n.pitch) }
    const span = Math.max(12, hi - lo + 1), nh = Math.max(2, Math.min(5, bh / span))
    const off = offset * PPQ, end = off + len * PPQ
    for (const n of c.content.notes) {
      if (n.start + n.length <= off || n.start >= end) continue
      const s = Math.max(n.start, off), e = Math.min(n.start + n.length, end)
      const nx = cx + ((s - off) / PPQ) * ui.pxPerBeat
      if (nx > W) continue
      const ny = by + bh - ((n.pitch - lo + 0.5) / span) * bh - nh / 2
      ctx.rect(nx, ny, Math.max(1.5, ((e - s) / PPQ) * ui.pxPerBeat - 1), nh)
    }
  }
  ctx.fill()
  if (lost && c.content.kind === 'audio') {
    missingCount++
    ctx.fillStyle = C.rec; ctx.font = `600 10.5px ${C.font}`; ctx.textBaseline = 'middle'
    if (cw > 40) ctx.fillText(`File missing: ${fileName(c.content.source)}. Double-click to find it.`, cx + 6, by + bh / 2, cw - 12)
  }
  if (overs.length) {
    ctx.fillStyle = C.rec
    ctx.beginPath()
    for (const px of overs) ctx.rect(px, by, 1, bh)
    ctx.globalAlpha = alpha * 0.85
    ctx.fill()
    ctx.globalAlpha = alpha * (quiet ? 0.4 : 1)
    overCount += overs.length
  }
  // Fades (D-045): the curve over the clip, the faded part shaded, and a handle in each top corner.
  if (c.content.kind === 'audio') {
    const curve = (from: number, to: number, rising: boolean) => {
      const w = (to - from) * ui.pxPerBeat
      if (w < 1) return
      const x0 = x(start + from), n = Math.max(2, Math.min(64, Math.round(w / 3)))
      const yAt = (k: number) => by + bh - fadeCurve(rising ? k / n : 1 - k / n) * bh
      ctx.beginPath(); ctx.moveTo(x0, by)
      for (let k = 0; k <= n; k++) ctx.lineTo(x0 + (w * k) / n, yAt(k))
      ctx.lineTo(x0 + w, by); ctx.closePath()
      ctx.fillStyle = '#00000059'; ctx.fill()
      ctx.beginPath()
      for (let k = 0; k <= n; k++) ctx[k ? 'lineTo' : 'moveTo'](x0 + (w * k) / n, yAt(k))
      ctx.strokeStyle = C.text + 'cc'; ctx.lineWidth = 1.25; ctx.stroke()
    }
    curve(0, fi, true)
    curve(len - fo, len, false)
    if (cw > 24) {
      for (const hx of [x(start + fi), x(start + len - fo)]) {
        ctx.fillStyle = C.text; ctx.globalAlpha = alpha * 0.9
        ctx.fillRect(Math.round(Math.min(Math.max(hx - 3.5, cx + 1), cx + cw - 8)), y + 1, 7, 7)
      }
      ctx.globalAlpha = alpha
    }
  }
  ctx.restore()
  ctx.globalAlpha = 1
}

/** Keep the playhead in view while playing, page by page (no constant scrolling). The person's own
 *  scrolling wins: once they have moved the view away from the playhead it stays where they put it,
 *  until the playhead comes into it again or `showPlayhead` asks. Until 2026-12-22 every look ahead
 *  while the song played was snapped back at once, and so was the view under a drag. */
let following = true, leftAt = 0
export function follow() {
  if (dragging()) return
  const px = x(tp.pos)
  if (px >= 0 && px <= W) following = true
  else if (ui.scrollX !== leftAt) following = false
  // Inside a loop that fits the page is the loop, so that the view stands still from lap to lap.
  const l = tp.looping, page = l && tp.pos >= l.start && tp.pos < l.end && (l.end - l.start) * ui.pxPerBeat <= W * 0.84 ? l.start : tp.pos
  if (following && (px > W * 0.92 || px < 0)) { ui.scrollX = page * ui.pxPerBeat - W * 0.08; clampScroll() }
  leftAt = ui.scrollX
}
/** Bring the playhead into view, and follow it from here: Play, and a jump to the start. */
export function showPlayhead() {
  following = true
  leftAt = ui.scrollX
  follow()
}

export function zoom(factor: number, anchorPx = W / 2) {
  const beat = beatAt(anchorPx)
  ui.pxPerBeat = Math.min(MAX_PPB, Math.max(minPpb(), ui.pxPerBeat * factor))
  ui.scrollX = beat * ui.pxPerBeat - anchorPx
  clampScroll()
  redraw()
}

/** Whether moving these clips by `dRows` tracks keeps every one on a track. Any track takes any
 *  clip (D-060). The engine refuses a bad drop anyway; this shows it before the button is released. */
function dropFits(list: Set<number>, dRows: number): boolean {
  const n = state.project.tracks.length
  for (const id of list) {
    const row = rowOf(clip(id)?.track ?? -1), to = row + dRows
    if (row < 0 || to < 0 || to >= n) return false
  }
  return true
}

// ------------------------------------------------------------------ hit testing
type Hit = { clip?: Clip; edge?: 'start' | 'end'; fade?: 'in' | 'out'; strip?: boolean; row: number }
function hit(px: number, py: number): Hit {
  const row = rowAt(py)
  const t = state.project.tracks[row]
  if (!t || py < RULER_H) return { row: -1 }
  // Topmost first: later clips draw over earlier ones.
  const { order } = stack()
  for (let k = order.length - 1; k >= 0; k--) {
    const c = order[k]
    if (c.track !== t.id) continue
    const x0 = x(c.start / PPQ), x1 = x((c.start + c.length) / PPQ)
    if (px < x0 || px > x1) continue
    const room = x1 - x0 > EDGE * 3
    const y = rowTop(row) + 4, strip = py - y <= stripH(C.rowH - 9)
    // A fade handle sits in each top corner of an audio clip, at the end of its fade (D-045).
    if (strip && c.content.kind === 'audio' && x1 - x0 > 24) {
      const fi = (c.fade_in ?? 0) / PPQ, fo = (c.fade_out ?? 0) / PPQ
      const hin = Math.max(x0 + 4, x((c.start / PPQ) + fi)), hout = Math.min(x1 - 4, x((c.start + c.length) / PPQ - fo))
      if (Math.abs(px - hin) <= 6) return { clip: c, row, fade: 'in', strip }
      if (Math.abs(px - hout) <= 6) return { clip: c, row, fade: 'out', strip }
    }
    return { clip: c, row, strip, edge: room && px - x0 <= EDGE ? 'start' : room && x1 - px <= EDGE ? 'end' : undefined }
  }
  return { row }
}

// ------------------------------------------------------------------ input
/** Whether the Ctrl key is really down. Two fingers spread on a touchpad come as a wheel with Ctrl too. */
let ctrlDown = false
for (const type of ['keydown', 'keyup'] as const) addEventListener(type, (e) => { ctrlDown = e.ctrlKey || e.metaKey }, true)
addEventListener('blur', () => { ctrlDown = false })
/** How much the wheel with Ctrl zooms. Fingers are followed: spread to twice the distance, all is
 *  twice as wide. It took a mouse's measure for them until 2026-12-28, and hardly moved. */
export const zoomFactor = (e: WheelEvent) => Math.exp(-e.deltaY * (!ctrlDown && Math.abs(e.deltaY) < 50 ? 0.01 : 0.0022))
export const zoomWheel = (e: WheelEvent, px?: number) => zoom(zoomFactor(e), px)

cv.addEventListener('wheel', (e) => {
  e.preventDefault()
  if (e.ctrlKey || e.metaKey) return zoomWheel(e, e.offsetX)
  // The wheel moves through the tracks when they do not all fit, and through time when they do:
  // with two tracks it used to do nothing, and a long song could not be reached (2026-11-26).
  const tall = contentHeight() > H - RULER_H
  if (e.shiftKey || !tall) ui.scrollX += e.deltaY + e.deltaX
  else { ui.scrollY += e.deltaY; ui.scrollX += e.deltaX }
  clampScroll(); redraw()
}, { passive: false })

// The middle button drags the view; it must not start the browser's own scroll-anywhere mode.
cv.addEventListener('mousedown', (e) => { if (e.button === 1) e.preventDefault() })

/** Put the scroll bar's handle where the pointer is. */
function barTo(px: number, grab: number) {
  const w = hbar().w
  ui.scrollX = maxScrollX() * Math.min(1, Math.max(0, (px - grab) / Math.max(1, W - w)))
}

cv.addEventListener('pointerdown', (e) => {
  focus('timeline')
  if (e.button !== 0 && e.button !== 1) return
  followPointer(e, { move, end: (kept, ev) => (kept ? finish(ev as PointerEvent) : takeBack()) })
  begin(e)
})

/** What was selected, marked and in view before the press, for `takeBack`. */
let before = { clips: new Set<number>(), clip: null as number | null, track: null as number | null, range: ui.range, x: 0, y: 0 }

/** What this press takes hold of. */
function begin(e: PointerEvent) {
  before = { clips: new Set(ui.selClips), clip: ui.selClip, track: ui.selTrack, range: ui.range, x: ui.scrollX, y: ui.scrollY }
  const from = { x0: e.offsetX, y0: e.offsetY, started: false }
  const pan = (): Drag => ({ kind: 'pan', x0: e.clientX, y0: e.clientY, sx: ui.scrollX, sy: ui.scrollY })
  if (e.button === 1) { e.preventDefault(); drag = pan(); cv.style.cursor = 'grabbing'; return }
  if (overBar(e.offsetY)) {
    const b = hbar(), inside = e.offsetX >= b.x0 && e.offsetX <= b.x0 + b.w
    drag = { kind: 'hbar', grab: inside ? e.offsetX - b.x0 : b.w / 2 }
    barTo(e.offsetX, drag.grab)
    redraw()
    return
  }
  if (e.offsetY < RULER_H) {
    // Before the song's end, which is often where the loop ends too: its tab is below the band.
    const part = bandPart(e.offsetX, e.offsetY, x, e.pointerType === 'touch')
    if (part) { drag = { kind: 'loop', part, start: state.loop!.start, end: state.loop!.end, grab: beatAt(e.offsetX), ...from }; return }
    if (overEnd(e.offsetX, e.offsetY)) { drag = { kind: 'end', beat: songEnd(), ...from }; redraw(); return }
    drag = { kind: 'scrub', from: tp.pos }
    tp.pos = Math.max(0, snap(beatAt(e.offsetX), e.altKey))
    redraw()
    return
  }
  const h = hit(e.offsetX, e.offsetY)
  if (h.row >= 0) ui.selTrack = state.project.tracks[h.row].id
  const c = h.clip
  ui.range = null // any press on the tracks lets go of the marked part; a drag in a clip makes a new one
  if (c && h.fade) {
    if (!ui.selClips.has(c.id)) selectClips([c.id])
    drag = { kind: 'fade', id: c.id, side: h.fade, len: ((h.fade === 'in' ? c.fade_in : c.fade_out) ?? 0) / PPQ, ...from }
    changed()
    return
  }
  if (c && !h.edge && !h.strip) {
    drag = { kind: 'range', id: c.id, a: snap(beatAt(e.offsetX), e.altKey), row0: h.row, ...from, shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey }
    changed()
    return
  }
  if (!c) {
    // Ctrl + drag on empty space drags the view, and so does a finger: it has no wheel to reach the
    // tracks further down. (On a clip, Ctrl + drag copies the clip.)
    if (e.ctrlKey || e.metaKey || e.pointerType === 'touch') { drag = pan(); cv.style.cursor = 'grabbing'; return }
    const additive = e.shiftKey
    const px = e.offsetX + ui.scrollX, py = e.offsetY + ui.scrollY
    drag = { kind: 'marquee', x0: px, y0: py, x1: px, y1: py, additive, base: additive ? new Set(ui.selClips) : new Set() }
    if (!additive) selectClips([])
    changed()
    return
  }
  if (h.edge) {
    if (!ui.selClips.has(c.id)) selectClips([c.id])
    drag = { kind: 'trim', id: c.id, side: h.edge, edge: (h.edge === 'start' ? c.start : c.start + c.length) / PPQ, ...from }
    changed()
    return
  }
  // Selection rules: plain click selects just this (on release, if it was already selected);
  // Shift adds; Ctrl toggles (on release, so Ctrl+drag can copy instead).
  let toggle: number | null = null
  if (e.ctrlKey || e.metaKey) { if (ui.selClips.has(c.id)) toggle = c.id; else selectClips([...ui.selClips, c.id]) }
  else if (e.shiftKey) selectClips([...ui.selClips, c.id])
  else if (!ui.selClips.has(c.id)) selectClips([c.id])
  else { ui.selClip = c.id; toggle = -c.id } // already selected: collapse to it on a plain click
  drag = { kind: 'move', ids: new Set(ui.selClips), anchor: c.start / PPQ, grab: beatAt(e.offsetX), row0: h.row, ...from, dBeats: 0, dRows: 0, copy: false, toggle, bad: false }
  changed()
}

// With nothing held: what is under the pointer, by its shape and in words.
cv.addEventListener('pointermove', (e) => {
  if (dragging() || e.buttons) return
  const part = bandPart(e.offsetX, e.offsetY, x, false), atEnd = !part && overEnd(e.offsetX, e.offsetY)
  const h = e.offsetY < RULER_H ? null : hit(e.offsetX, e.offsetY)
  cv.style.cursor = overBar(e.offsetY) ? 'default' : part === 'body' ? 'grab' : part || atEnd ? 'var(--cur-x)' : e.offsetY < RULER_H ? 'text' : h?.fade ? 'var(--cur-x)' : h?.edge ? 'var(--cur-x)' : h?.clip ? (h.strip ? 'grab' : 'text') : 'default'
  // (Of several selected clips a right-click means all, and offers none below.)
  const several = h?.clip && ui.selClips.size > 1 && ui.selClips.has(h.clip.id)
  const other = h?.clip && h.strip && !h.edge && !h.fade && !several ? here(h.clip, beatAt(e.offsetX))[0] : undefined
  const tip = part ? 'The loop. Drag an end or the middle; click to go there.'
    : atEnd ? 'The end of the song: playback stops here. Drag it right to give the song more room.'
    : h?.fade ? `Drag to fade ${h.fade}`
    : other ? `Also here: ${other.name}. Right-click to pick it${other.content.kind === h!.clip!.content.kind ? ', or to keep only one' : ''}.`
    : h?.clip && !h.edge ? (h.strip ? 'Drag to move the clip (Ctrl: copy). Double-click to open it.' : 'Drag to mark part of it, then right-click the marked part. Drag the name strip to move the clip.') : ''
  if (cv.title !== tip) cv.title = tip
})

function move(e: PointerEvent) {
  if (!drag) return
  if (drag.kind === 'pan') {
    ui.scrollX = drag.sx - (e.clientX - drag.x0); ui.scrollY = drag.sy - (e.clientY - drag.y0)
    clampScroll(); redraw()
    return
  }
  if (drag.kind === 'hbar') { barTo(e.offsetX, drag.grab); redraw(); return }
  // Until it has gone a few pixels it is still a click: that moved a clip's edge to the grid.
  if ('started' in drag && !drag.started && near(e, drag)) return
  autoScroll(e.offsetX)
  if (drag.kind === 'end' || drag.kind === 'trim' || drag.kind === 'fade') drag.started = true
  if (drag.kind === 'end') { drag.beat = Math.max(lastSound(), snap(beatAt(e.offsetX), e.altKey)); cv.style.cursor = 'var(--cur-x)'; redraw(); return }
  if (drag.kind === 'loop') { moveLoop(drag, beatAt(e.offsetX), e.altKey); redraw(); return }
  if (drag.kind === 'scrub') { tp.pos = Math.max(0, snap(beatAt(e.offsetX), e.altKey)); redraw(); return }
  if (drag.kind === 'marquee') { drag.x1 = e.offsetX + ui.scrollX; drag.y1 = e.offsetY + ui.scrollY; marqueeSelect(drag); redraw(); return }
  if (drag.kind === 'range') {
    if (!drag.started) { drag.started = true; selectClips([]) }
    const b = Math.max(0, snap(beatAt(e.offsetX), e.altKey))
    const ts = state.project.tracks, r1 = Math.max(0, Math.min(ts.length - 1, rowAt(e.offsetY)))
    const [lo, hi] = [Math.min(drag.row0, r1), Math.max(drag.row0, r1)]
    ui.range = b === drag.a ? null : { tracks: ts.slice(lo, hi + 1).map((t) => t.id), start: Math.min(drag.a, b), end: Math.max(drag.a, b) }
    cv.style.cursor = 'text'
    changed()
    return
  }
  if (drag.kind === 'fade') {
    const c = clip(drag.id)
    if (c) {
      const [fi, fo] = [(c.fade_in ?? 0) / PPQ, (c.fade_out ?? 0) / PPQ], len = c.length / PPQ
      const b = snap(beatAt(e.offsetX), e.altKey)
      drag.len = drag.side === 'in' ? Math.min(Math.max(0, b - c.start / PPQ), len - fo) : Math.min(Math.max(0, (c.start + c.length) / PPQ - b), len - fi)
    }
    cv.style.cursor = 'var(--cur-x)'
    redraw()
    return
  }
  if (drag.kind === 'trim') {
    const c = clip(drag.id)
    if (c) drag.edge = clampTrim(c, drag.side, snap(beatAt(e.offsetX), e.altKey))
    cv.style.cursor = 'var(--cur-x)'
    redraw()
    return
  }
  // move
  drag.started = true
  const raw = beatAt(e.offsetX) - drag.grab
  drag.dBeats = Math.max(snap(drag.anchor + raw, e.altKey) - drag.anchor, -earliest(drag.ids))
  drag.dRows = rowAt(e.offsetY) - drag.row0
  drag.copy = e.ctrlKey || e.metaKey
  drag.bad = !dropFits(drag.ids, drag.dRows)
  cv.style.cursor = drag.bad ? 'not-allowed' : drag.copy ? 'copy' : 'grabbing'
  redraw()
}

/** The loop dragged to `b`: an end stops 50 ms before the other one, or a line of the grid, and the whole
 *  of it at the start of the song. So no drag ends in a refusal. */
function moveLoop(d: Extract<Drag, { kind: 'loop' }>, b: number, free: boolean) {
  const was = state.loop!, g = free ? 0 : grid()
  d.started = true
  if (d.part === 'body') {
    d.start = Math.max(0, snap(was.start + b - d.grab, free))
    d.end = d.start + was.end - was.start
  } else if (d.part === 'start') {
    const last = was.end - shortest(), at = snap(b, free)
    d.start = Math.max(0, at <= last ? at : g ? Math.floor(last / g) * g : last)
  } else {
    const first = was.start + shortest(), at = snap(b, free)
    d.end = at >= first ? at : g ? Math.ceil(first / g) * g : first
  }
  cv.style.cursor = d.part === 'body' ? 'grabbing' : 'var(--cur-x)'
}

/** Taken back with Escape. No clip was changed yet: what was selected, marked and in view before the
 *  press is there again, and a song that plays goes on from where it was then. */
function takeBack() {
  const d = drag
  drag = null
  if (d?.kind === 'scrub') tp.pos = d.from
  else if (d?.kind === 'pan' || d?.kind === 'hbar') [ui.scrollX, ui.scrollY] = [before.x, before.y]
  else if (d) {
    selectClips(before.clips);
    [ui.selClip, ui.selTrack, ui.range] = [before.clip, before.track, before.range]
  }
  cv.style.cursor = 'default'
  changed()
}

async function finish(e: PointerEvent) {
  const d = drag
  drag = null
  if (!d) return
  if (d.kind === 'scrub') return
  if (d.kind === 'pan' || d.kind === 'hbar') {
    cv.style.cursor = 'default'
    // A finger that only touched: a plain click, which puts the playhead there.
    if (d.kind === 'pan' && e.pointerType === 'touch' && Math.hypot(e.clientX - d.x0, e.clientY - d.y0) < 2 * SLACK) { selectClips([]); tp.pos = Math.max(0, snap(beatAt(e.offsetX))) }
    changed()
    return
  }
  if (d.kind === 'end') {
    // Nearer than the last clip means "at the last sound": the engine puts it back there.
    if (d.started && Math.abs(d.beat - songEnd()) > 1e-9) await run(`project.end ${arg(d.beat)}`)
    changed()
    return
  }
  if (d.kind === 'loop') {
    const l = state.loop
    if (!d.started) tp.pos = Math.max(0, snap(beatAt(e.offsetX), e.altKey))
    else if (l && Math.abs(l.start - d.start) + Math.abs(l.end - d.end) > 1e-9) {
      Object.assign(l, { start: d.start, end: d.end }) // shown at once, as `foresee` does for a clip
      loopChanged((await run(loopLine(d, l.on))).at(-1)?.data)
    }
    changed()
    return
  }
  if (d.kind === 'marquee') {
    if (Math.hypot(d.x1 - d.x0, d.y1 - d.y0) < SLACK) {
      // A plain click on empty space: put the playhead there.
      tp.pos = Math.max(0, snap(beatAt(d.x0 - ui.scrollX), e.altKey))
    }
    changed()
    return
  }
  if (d.kind === 'range') {
    if (d.started) {
      // Marked: the playhead goes to its start, so Play plays it.
      if (ui.range && !tp.playing) tp.pos = ui.range.start
      changed()
      return
    }
    // A plain click in a clip's body selects it (Shift adds, Ctrl toggles) and puts the playhead there.
    if (d.ctrl) selectClips(ui.selClips.has(d.id) ? [...ui.selClips].filter((i) => i !== d.id) : [...ui.selClips, d.id])
    else if (d.shift) selectClips([...ui.selClips, d.id])
    else selectClips([d.id])
    if (!tp.playing) tp.pos = d.a
    changed()
    return
  }
  if (d.kind === 'fade') {
    const c = clip(d.id)
    const was = c ? ((d.side === 'in' ? c.fade_in : c.fade_out) ?? 0) / PPQ : d.len
    if (c && d.started && Math.abs(was - d.len) > 1e-9) {
      foresee([c.id], (c) => ({ ...c, [d.side === 'in' ? 'fade_in' : 'fade_out']: d.len * PPQ }))
      await run(`clip.fade #${c.id} --${d.side} ${arg(d.len)}`)
    }
    changed()
    return
  }
  if (d.kind === 'trim') {
    const c = clip(d.id)
    const old = c ? (d.side === 'start' ? c.start : c.start + c.length) / PPQ : d.edge
    if (c && d.started && Math.abs(old - d.edge) > 1e-9) {
      const by = Math.round((d.edge - old) * PPQ)
      foresee([c.id], (c) => (d.side === 'start' ? { ...c, start: c.start + by, offset: c.offset + by, length: c.length - by } : { ...c, length: c.length + by }))
      await run(`clip.trim #${c.id} --${d.side} ${arg(d.edge)}`)
    }
    changed()
    return
  }
  if (!d.started) {
    if (d.toggle !== null && d.toggle > 0) selectClips([...ui.selClips].filter((i) => i !== d.toggle))
    else if (d.toggle !== null) selectClips([-d.toggle])
    changed()
    return
  }
  if (e.ctrlKey || e.metaKey) d.copy = true // Ctrl pressed late still means copy
  // Let go where the pointer said "not here", or where it began: nothing happens. (A copy exactly on
  // top of its original is not seen, and plays twice as loud.)
  if (d.bad || (Math.abs(d.dBeats) < 1e-9 && d.dRows === 0)) { changed(); return }
  const by = `--by ${arg(d.dBeats)}`, rows = d.dRows ? ` --tracks ${d.dRows}` : ''
  if (d.copy) {
    const r = await run(`clip.copy ${ids(d.ids)} ${by}${rows}`)
    const made = created(r)
    if (made.length) selectClips(made)
  } else {
    const ts = state.project.tracks
    foresee(d.ids, (c) => ({ ...c, start: c.start + Math.round(d.dBeats * PPQ), track: ts[rowOf(c.track) + d.dRows]?.id ?? c.track }))
    changed()
    await run(`clip.move ${ids(d.ids)} ${by}${rows}`)
  }
  changed()
}

cv.addEventListener('dblclick', async (e) => {
  if (overBar(e.offsetY)) return
  const h = hit(e.offsetX, e.offsetY)
  if (h.clip) return hooks.openClip(h.clip)
  const t = state.project.tracks[h.row]
  if (!t) return
  // A double-click on an empty lane starts a MIDI clip on a track with an instrument (D-060).
  if (t.instrument) {
    const per = bpb()
    const at = Math.floor(beatAt(e.offsetX) / per) * per
    const r = await run(`clip.add #${t.id} ${at} ${per}`)
    const id = r[0]?.data?.id
    if (id) { selectClips([id]); changed() }
  }
})

cv.addEventListener('contextmenu', (e) => {
  e.preventDefault()
  if (dragging() || overBar(e.offsetY)) return
  const h = hit(e.offsetX, e.offsetY)
  const m = ui.range, under = state.project.tracks[h.row]
  if (m && under && m.tracks.includes(under.id) && beatAt(e.offsetX) >= m.start && beatAt(e.offsetX) <= m.end) {
    hooks.rangeMenu({ x: e.clientX, y: e.clientY })
    return
  }
  if (h.clip) {
    if (!ui.selClips.has(h.clip.id)) selectClips([h.clip.id])
    changed()
    hooks.clipMenu(h.clip, { x: e.clientX, y: e.clientY }, beatAt(e.offsetX))
  } else {
    const t = state.project.tracks[h.row]
    if (t) ui.selTrack = t.id
    hooks.emptyMenu(t?.id ?? null, snap(beatAt(e.offsetX)), { x: e.clientX, y: e.clientY })
  }
})

function earliest(list: Iterable<number>) {
  let m = Infinity
  for (const id of list) { const c = clip(id); if (c) m = Math.min(m, c.start / PPQ) }
  return Number.isFinite(m) ? m : 0
}

/** Keep a trim inside what the content allows: not before bar 1, not past the source, not empty. */
function clampTrim(c: Clip, side: 'start' | 'end', b: number): number {
  const minLen = 1 / 16
  if (side === 'start') {
    const lo = Math.max(0, (c.start - c.offset) / PPQ)
    return Math.min(Math.max(b, lo), (c.start + c.length) / PPQ - minLen)
  }
  const hi = c.content.kind === 'audio' ? (c.start - c.offset + c.content.source_length) / PPQ : Infinity
  return Math.max(Math.min(b, hi), c.start / PPQ + minLen)
}

function marqueeSelect(d: Extract<Drag, { kind: 'marquee' }>) {
  const [b0, b1] = [Math.min(d.x0, d.x1) / ui.pxPerBeat, Math.max(d.x0, d.x1) / ui.pxPerBeat]
  const r0 = Math.floor((Math.min(d.y0, d.y1) - RULER_H) / C.rowH), r1 = Math.floor((Math.max(d.y0, d.y1) - RULER_H) / C.rowH)
  const inside = state.project.clips.filter((c) => {
    const row = rowOf(c.track)
    return row >= r0 && row <= r1 && c.start / PPQ < b1 && (c.start + c.length) / PPQ > b0
  })
  selectClips([...d.base, ...inside.map((c) => c.id)])
}

function autoScroll(px: number) {
  if (px > W - 24) ui.scrollX += 14
  else if (px < 24 && ui.scrollX > 0) ui.scrollX = Math.max(0, ui.scrollX - 14)
}

/** Where a file dropped at a point of the page goes: in the timeline, to that track and place; on
 *  the track list, to that track at the playhead; anywhere else, to a new track there. */
export function dropTarget(clientX: number, clientY: number): { track: number | null; at: number } {
  const r = cv.getBoundingClientRect(), under = document.elementFromPoint(clientX, clientY)
  const inside = under === cv, row = inside || under?.closest('#headers') ? rowAt(clientY - r.top) : -1
  return { track: state.project.tracks[row]?.id ?? null, at: inside ? Math.max(0, snap(beatAt(clientX - r.left))) : pasteTarget().at }
}

/** Where pasted clips go: the playhead, on the selected track (or the first). */
export function pasteTarget(): { track: number | null; at: number } {
  return { track: ui.selTrack ?? state.project.tracks[0]?.id ?? null, at: beats(Math.round(tp.pos * PPQ)) }
}
