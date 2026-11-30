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
//   double-click empty    new 1-bar MIDI clip on an instrument track
//   double-click clip     open it in the piano roll or clip editor
//   right-click           context menu
//
// Getting around (2026-11-26, D-043):
//   wheel                 through the tracks when they do not all fit, through time when they do
//   Shift + wheel         through time
//   Ctrl + wheel          zoom, out as far as the whole song
//   Ctrl + drag on empty space, or middle-button drag anywhere: drag the view itself
//   the bar along the bottom: drag it through the song
//   the tab on the ruler at the song's end: drag it right to give the song more room
import { tp } from './transport'
import { clipPeaks, levelAt } from './wave'
import { beats, ids, PPQ, type Clip } from './engine'
import { bpb, changed, clip, created, fileName, fmtClock, isMissing, lastSound, redraw, run, selectClips, songEnd, state, ui } from './store'

// Track colours: cool and muted, so the accent and the red record/clip warnings stand out.
export const COLORS = ['#5aa2ff', '#a78bfa', '#2dd4bf', '#e6b450', '#f47c96', '#7bd88f', '#94a3ff', '#c9a27e']
export const trackColor = (id: number) => COLORS[(id - 1) % COLORS.length]
export const RULER_H = 30
const EDGE = 7 // px from a clip edge that grabs the edge instead of the body
const MIN_PPB = 3, MAX_PPB = 400
const SB = 10 // height of the scroll bar along the bottom
const PILL = { x: 14, w: 124, h: 26 } // the "Add audio" button on an audio track with nothing on it

/** The tracks a take is being recorded on, for the red band (set by the instruments' view). */
export const recordingTracks = { ids: [] as number[] }

export const hooks = {
  openClip: (_c: Clip) => {},
  clipMenu: (_c: Clip, _at: { x: number; y: number }) => {},
  rangeMenu: (_at: { x: number; y: number }) => {},
  emptyMenu: (_trackId: number | null, _beat: number, _at: { x: number; y: number }) => {},
  addAudio: (_trackId: number) => {},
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

new ResizeObserver(() => {
  dpr = window.devicePixelRatio || 1
  W = cv.clientWidth; H = cv.clientHeight
  cv.width = Math.round(W * dpr); cv.height = Math.round(H * dpr)
  clampScroll()
  draw()
}).observe(cv)

const x = (beat: number) => beat * ui.pxPerBeat - ui.scrollX
/** Seconds between the ruler's labels: the first that leaves room for one. */
const RULER_STEPS = [0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600]
const beatAt = (px: number) => (px + ui.scrollX) / ui.pxPerBeat
const rowTop = (i: number) => RULER_H + i * C.rowH - ui.scrollY
const rowAt = (py: number) => Math.floor((py - RULER_H + ui.scrollY) / C.rowH)

function contentHeight() { return state.project.tracks.length * C.rowH + 64 }
/** How far the timeline reaches, in beats: a little past the song's end, and room to start in. */
const spanBeats = () => Math.max(songEnd() * 1.08 + 8, 128)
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
/** The audio track whose "Add audio" button is under this point, if any. */
function pillAt(px: number, py: number): number | null {
  const row = rowAt(py), t = state.project.tracks[row]
  if (!t || t.kind !== 'audio' || py < RULER_H || px < PILL.x || px > PILL.x + PILL.w) return null
  const y = rowTop(row) + (C.rowH - PILL.h) / 2
  if (py < y || py > y + PILL.h || state.project.clips.some((c) => c.track === t.id)) return null
  return t.id
}

/** Snap a beat position to the grid unless snapping is off or Alt is held. */
export function snap(b: number, free = false): number {
  if (free || ui.snap === 0) return Math.round(b * 64) / 64
  return Math.round(b / ui.snap) * ui.snap
}

// ------------------------------------------------------------------ drag state
type Drag =
  | { kind: 'move'; ids: number[]; anchor: number; grab: number; x0: number; y0: number; row0: number; started: boolean; dBeats: number; dRows: number; copy: boolean; toggle: number | null; bad: boolean }
  | { kind: 'trim'; id: number; side: 'start' | 'end'; edge: number }
  | { kind: 'marquee'; x0: number; y0: number; x1: number; y1: number; additive: boolean; base: Set<number> }
  | { kind: 'scrub' }
  | { kind: 'pan'; x0: number; y0: number; sx: number; sy: number }
  | { kind: 'hbar'; grab: number }
  | { kind: 'end'; beat: number }
  | { kind: 'pill'; track: number }
  | { kind: 'range'; id: number; a: number; row0: number; x0: number; y0: number; started: boolean; shift: boolean; ctrl: boolean }
  | { kind: 'fade'; id: number; side: 'in' | 'out'; len: number }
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

function rr(x0: number, y0: number, w: number, h: number, r: number) {
  ctx.beginPath()
  ctx.roundRect(x0, y0, w, h, Math.max(0, Math.min(r, w / 2, h / 2)))
}

// ------------------------------------------------------------------ drawing
export function draw() {
  if (!W) return
  overCount = 0
  missingCount = 0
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
  for (const c of state.project.clips) {
    const i = tracks.findIndex((t) => t.id === c.track)
    if (i < 0) continue
    const isMoving = moving?.ids.includes(c.id) ?? false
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

  // An audio track with nothing on it says how to fill it (asked for 2026-11-26).
  const used = new Set(state.project.clips.map((c) => c.track))
  tracks.forEach((t, i) => {
    if (t.kind !== 'audio' || used.has(t.id)) return
    const y = rowTop(i) + (C.rowH - PILL.h) / 2
    if (y > H || y + PILL.h < RULER_H) return
    rr(PILL.x + 0.5, y + 0.5, PILL.w, PILL.h, 6)
    ctx.fillStyle = C.surface; ctx.fill()
    ctx.strokeStyle = C.lineS; ctx.lineWidth = 1; ctx.stroke()
    ctx.fillStyle = C.dim; ctx.font = `500 11.5px ${C.font}`; ctx.textBaseline = 'middle'; ctx.textAlign = 'center'
    ctx.fillText('+  Add audio…', PILL.x + PILL.w / 2, y + PILL.h / 2 + 0.5)
    ctx.textAlign = 'left'
  })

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
  const col = trackColor(t.id)
  // Its file is not where the project says (D-049): red, no waveform, and what to do.
  const lost = isMissing(c)
  ctx.globalAlpha = alpha * (t.mute ? 0.4 : 1)
  rr(cx + 0.5, y + 0.5, cw - 1, h, 6)
  ctx.fillStyle = col + (sel ? '40' : '2e'); ctx.fill()
  ctx.lineWidth = sel ? 2 : 1
  ctx.strokeStyle = bad || lost ? C.rec : sel ? C.text : col + '99'; ctx.stroke()
  ctx.save(); rr(cx + 0.5, y + 0.5, cw - 1, h, 6); ctx.clip()
  const titleH = h > 40 ? 16 : 0
  if (titleH) {
    ctx.fillStyle = col + '55'; ctx.fillRect(cx, y, cw, titleH)
    ctx.fillStyle = C.text; ctx.font = `600 10.5px ${C.font}`; ctx.textBaseline = 'middle'
    if (cw > 30) ctx.fillText(c.name, cx + 6, y + 8.5, cw - 12)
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
    const out = t.mute ? 0 : gain * Math.pow(10, (t.gain_db + state.project.master_gain_db) / 20)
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
    ctx.globalAlpha = alpha * (t.mute ? 0.4 : 1)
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

/** Keep the playhead in view while playing, page by page (no constant scrolling). */
export function follow() {
  const px = x(tp.pos)
  if (px > W * 0.92 || px < 0) ui.scrollX = Math.max(0, tp.pos * ui.pxPerBeat - W * 0.08)
}

export function zoom(factor: number, anchorPx = W / 2) {
  const beat = beatAt(anchorPx)
  ui.pxPerBeat = Math.min(MAX_PPB, Math.max(minPpb(), ui.pxPerBeat * factor))
  ui.scrollX = beat * ui.pxPerBeat - anchorPx
  clampScroll()
  redraw()
}

/** Whether moving these clips by `dRows` tracks keeps every one on a track of its kind. The engine
 *  refuses a bad drop anyway; this lets the drag show it before the button is released. */
function dropFits(idList: number[], dRows: number): boolean {
  const tracks = state.project.tracks
  return idList.every((id) => {
    const c = clip(id)
    const t = c && tracks[tracks.findIndex((x) => x.id === c.track) + dRows]
    return !!c && !!t && (t.kind === 'audio') === (c.content.kind === 'audio')
  })
}

// ------------------------------------------------------------------ hit testing
type Hit = { clip?: Clip; edge?: 'start' | 'end'; fade?: 'in' | 'out'; strip?: boolean; row: number }
function hit(px: number, py: number): Hit {
  const row = rowAt(py)
  const t = state.project.tracks[row]
  if (!t || py < RULER_H) return { row: -1 }
  // Topmost first: later clips draw over earlier ones.
  for (let k = state.project.clips.length - 1; k >= 0; k--) {
    const c = state.project.clips[k]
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
cv.addEventListener('wheel', (e) => {
  e.preventDefault()
  if (e.ctrlKey || e.metaKey) return zoom(Math.exp(-e.deltaY * 0.0022), e.offsetX)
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
  ui.focus = 'timeline'
  if (e.button !== 0 && e.button !== 1) return
  try { cv.setPointerCapture(e.pointerId) } catch { /* pointer already gone: the drag still works inside the canvas */ }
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
    if (overEnd(e.offsetX, e.offsetY)) { drag = { kind: 'end', beat: songEnd() }; redraw(); return }
    drag = { kind: 'scrub' }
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
    drag = { kind: 'fade', id: c.id, side: h.fade, len: ((h.fade === 'in' ? c.fade_in : c.fade_out) ?? 0) / PPQ }
    changed()
    return
  }
  if (c && !h.edge && !h.strip) {
    drag = { kind: 'range', id: c.id, a: snap(beatAt(e.offsetX), e.altKey), row0: h.row, x0: e.offsetX, y0: e.offsetY, started: false, shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey }
    changed()
    return
  }
  if (!c) {
    const pill = pillAt(e.offsetX, e.offsetY)
    if (pill !== null) { drag = { kind: 'pill', track: pill }; changed(); return }
    // Ctrl + drag on empty space drags the view. (On a clip, Ctrl + drag copies the clip.)
    if (e.ctrlKey || e.metaKey) { drag = pan(); cv.style.cursor = 'grabbing'; return }
    const additive = e.shiftKey
    const px = e.offsetX + ui.scrollX, py = e.offsetY + ui.scrollY
    drag = { kind: 'marquee', x0: px, y0: py, x1: px, y1: py, additive, base: additive ? new Set(ui.selClips) : new Set() }
    if (!additive) selectClips([])
    changed()
    return
  }
  if (h.edge) {
    if (!ui.selClips.has(c.id)) selectClips([c.id])
    drag = { kind: 'trim', id: c.id, side: h.edge, edge: (h.edge === 'start' ? c.start : c.start + c.length) / PPQ }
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
  drag = { kind: 'move', ids: [...ui.selClips], anchor: c.start / PPQ, grab: beatAt(e.offsetX), x0: e.offsetX, y0: e.offsetY, row0: h.row, started: false, dBeats: 0, dRows: 0, copy: false, toggle, bad: false }
  changed()
})

cv.addEventListener('pointermove', (e) => {
  if (!drag) {
    if (e.buttons) return
    const atEnd = overEnd(e.offsetX, e.offsetY)
    const h = e.offsetY < RULER_H ? null : hit(e.offsetX, e.offsetY)
    cv.style.cursor = overBar(e.offsetY) ? 'default' : atEnd ? 'var(--cur-x)' : e.offsetY < RULER_H ? 'text' : h?.fade ? 'var(--cur-x)' : h?.edge ? 'var(--cur-x)' : h?.clip ? (h.strip ? 'grab' : 'text') : pillAt(e.offsetX, e.offsetY) !== null ? 'pointer' : 'default'
    const tip = atEnd ? 'The end of the song: playback stops here. Drag it right to give the song more room.'
      : h?.fade ? `Drag to fade ${h.fade}`
      : h?.clip && !h.edge ? (h.strip ? 'Drag to move the clip (Ctrl: copy). Double-click to open it.' : 'Drag to mark part of it, then right-click the marked part. Drag the name strip to move the clip.') : ''
    if (cv.title !== tip) cv.title = tip
    return
  }
  if (drag.kind === 'pill') return
  if (drag.kind === 'pan') {
    ui.scrollX = drag.sx - (e.clientX - drag.x0); ui.scrollY = drag.sy - (e.clientY - drag.y0)
    clampScroll(); redraw()
    return
  }
  if (drag.kind === 'hbar') { barTo(e.offsetX, drag.grab); redraw(); return }
  autoScroll(e.offsetX)
  if (drag.kind === 'end') { drag.beat = Math.max(lastSound(), snap(beatAt(e.offsetX), e.altKey)); cv.style.cursor = 'var(--cur-x)'; redraw(); return }
  if (drag.kind === 'scrub') { tp.pos = Math.max(0, snap(beatAt(e.offsetX), e.altKey)); redraw(); return }
  if (drag.kind === 'marquee') { drag.x1 = e.offsetX + ui.scrollX; drag.y1 = e.offsetY + ui.scrollY; marqueeSelect(drag); redraw(); return }
  if (drag.kind === 'range') {
    if (!drag.started && Math.hypot(e.offsetX - drag.x0, e.offsetY - drag.y0) < 4) return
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
  if (!drag.started && Math.hypot(e.offsetX - drag.x0, e.offsetY - drag.y0) < 4) return
  drag.started = true
  const raw = beatAt(e.offsetX) - drag.grab
  drag.dBeats = Math.max(snap(drag.anchor + raw, e.altKey) - drag.anchor, -earliest(drag.ids))
  drag.dRows = rowAt(e.offsetY) - drag.row0
  drag.copy = e.ctrlKey || e.metaKey
  drag.bad = !dropFits(drag.ids, drag.dRows)
  cv.style.cursor = drag.bad ? 'not-allowed' : drag.copy ? 'copy' : 'grabbing'
  redraw()
})

const finish = async (e: PointerEvent) => {
  const d = drag
  drag = null
  if (!d) return
  if (d.kind === 'scrub') return
  if (d.kind === 'pan' || d.kind === 'hbar') { cv.style.cursor = 'default'; changed(); return }
  if (d.kind === 'pill') { if (pillAt(e.offsetX, e.offsetY) === d.track) hooks.addAudio(d.track); changed(); return }
  if (d.kind === 'end') {
    // Nearer than the last clip means "at the last sound": the engine puts it back there.
    if (Math.abs(d.beat - songEnd()) > 1e-9) await run(`project.end ${+d.beat.toFixed(6)}`)
    changed()
    return
  }
  if (d.kind === 'marquee') {
    if (Math.hypot(d.x1 - d.x0, d.y1 - d.y0) < 4) {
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
    if (c && Math.abs(was - d.len) > 1e-9) await run(`clip.fade #${c.id} --${d.side} ${+d.len.toFixed(6)}`)
    changed()
    return
  }
  if (d.kind === 'trim') {
    const c = clip(d.id)
    const old = c ? (d.side === 'start' ? c.start : c.start + c.length) / PPQ : d.edge
    if (c && Math.abs(old - d.edge) > 1e-9) await run(`clip.trim #${c.id} --${d.side} ${+d.edge.toFixed(6)}`)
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
  if (Math.abs(d.dBeats) < 1e-9 && d.dRows === 0 && !d.copy) { changed(); return }
  const by = `--by ${+d.dBeats.toFixed(6)}`, rows = d.dRows ? ` --tracks ${d.dRows}` : ''
  if (d.copy) {
    const r = await run(`clip.copy ${ids(d.ids)} ${by}${rows}`)
    const made = created(r)
    if (made.length) selectClips(made)
  } else await run(`clip.move ${ids(d.ids)} ${by}${rows}`)
  changed()
}
cv.addEventListener('pointerup', finish)
cv.addEventListener('pointercancel', () => { drag = null; changed() })

cv.addEventListener('dblclick', async (e) => {
  const h = hit(e.offsetX, e.offsetY)
  if (h.clip) return hooks.openClip(h.clip)
  const t = state.project.tracks[h.row]
  if (!t) return
  if (t.kind === 'instrument') {
    const per = bpb()
    const at = Math.floor(beatAt(e.offsetX) / per) * per
    const r = await run(`clip.add #${t.id} ${at} ${per}`)
    const id = r[0]?.data?.id
    if (id) { selectClips([id]); changed() }
  }
})

cv.addEventListener('contextmenu', (e) => {
  e.preventDefault()
  const h = hit(e.offsetX, e.offsetY)
  const m = ui.range, under = state.project.tracks[h.row]
  if (m && under && m.tracks.includes(under.id) && beatAt(e.offsetX) >= m.start && beatAt(e.offsetX) <= m.end) {
    hooks.rangeMenu({ x: e.clientX, y: e.clientY })
    return
  }
  if (h.clip) {
    if (!ui.selClips.has(h.clip.id)) selectClips([h.clip.id])
    changed()
    hooks.clipMenu(h.clip, { x: e.clientX, y: e.clientY })
  } else {
    const t = state.project.tracks[h.row]
    if (t) ui.selTrack = t.id
    hooks.emptyMenu(t?.id ?? null, snap(beatAt(e.offsetX)), { x: e.clientX, y: e.clientY })
  }
})

function earliest(list: number[]) {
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
    const row = state.project.tracks.findIndex((t) => t.id === c.track)
    return row >= r0 && row <= r1 && c.start / PPQ < b1 && (c.start + c.length) / PPQ > b0
  })
  selectClips([...d.base, ...inside.map((c) => c.id)])
}

function autoScroll(px: number) {
  if (px > W - 24) ui.scrollX += 14
  else if (px < 24 && ui.scrollX > 0) ui.scrollX = Math.max(0, ui.scrollX - 14)
}

/** Where pasted clips go: the playhead, on the selected track (or the first). */
/** The track and snapped beat under a point in page coordinates, for file drops. */
export function dropTarget(clientX: number, clientY: number): { track: number | null; at: number } {
  const r = cv.getBoundingClientRect()
  const row = rowAt(clientY - r.top)
  return { track: state.project.tracks[row]?.id ?? null, at: Math.max(0, snap(beatAt(clientX - r.left))) }
}

export function pasteTarget(): { track: number | null; at: number } {
  return { track: ui.selTrack ?? state.project.tracks[0]?.id ?? null, at: beats(Math.round(tp.pos * PPQ)) }
}
