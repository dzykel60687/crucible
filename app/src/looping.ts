// The loop and the metronome (Q31): what their buttons and keys do, where the playhead is when the song
// turns back, and the band on the ruler. The loop has a place of its own, in the engine: the marked part
// only sets it, so clips can be edited while it runs. (`loop` in transport.ts is the drawing loop.)
import { menu } from './dialogs'
import { beats, PPQ } from './engine'
import { bpb, changed, clip, edits, fmtClock, run, songEnd, state, ui } from './store'
import { loopChanged, pressing, tp } from './transport'

/** A stretch of the song, in beats. */
export interface Stretch { start: number; end: number }

/** The shortest loop there is, in beats: 50 ms. The engine makes a shorter one as long as that. */
export const shortest = () => 0.05 * state.project.tempo_bpm / 60
const same = (a: Stretch, b: Stretch) => Math.abs(a.start - b.start) < 1e-6 && Math.abs(a.end - b.end) < 1e-6
/** The marked part, as long as a loop is at least. */
const marked = () => ui.range && { start: ui.range.start, end: Math.max(ui.range.end, ui.range.start + shortest()) }
/** Whether the marked part is looped now: "Loop it" has a tick then, and ends it. */
export function markLoops() { const m = marked(); return !!m && !!state.loop?.on && same(state.loop, m) }
/** The command that puts the loop there. */
export const loopLine = (p: Stretch, on = true) => `transport.loop ${beats(Math.round(p.start * PPQ))} ${beats(Math.round(p.end * PPQ))}${on ? '' : ' --state off'}`

/** The loop's button, and L. A marked part that is not the loop yet becomes it. Otherwise it goes off, or on
 *  where it was; the first time in a song, over the selected clips, or all of it. */
export const toggleLoop = () => edits.do(async () => {
  const is = state.loop, mark = marked()
  const line = mark && !(is && same(is, mark)) ? loopLine(mark) : is ? `transport.loop --state ${is.on ? 'off' : 'on'}` : loopLine(firstLoop())
  loopChanged((await run(line)).at(-1)?.data)
  const now = state.loop
  if (now?.on && !tp.playing && !pressing() && !(tp.pos >= now.start && tp.pos < now.end)) { tp.pos = now.start; changed() }
})
function firstLoop(): Stretch {
  const picked = [...ui.selClips].flatMap((i) => clip(i) ?? [])
  if (picked.length) return { start: Math.min(...picked.map((c) => c.start)) / PPQ, end: Math.max(...picked.map((c) => c.start + c.length)) / PPQ }
  return { start: 0, end: songEnd() || 4 * bpb() }
}
/** What the loop's button says. */
export function loopTitle(): string {
  const l = state.loop, bpm = state.project.tempo_bpm
  // Under two seconds the tenths too: "0:04 to 0:04" says nothing.
  const at = (b: number) => fmtClock(b * 600 / bpm, (l!.end - l!.start) * 60 / bpm < 2)
  return tp.recording ? 'The loop rests while you record' : l?.on ? `Looping ${at(l.start)} to ${at(l.end)}. Click to turn it off (L)` : 'Loop the marked part (L)'
}

export const toggleMetro = () => edits.do(() => run(`transport.metronome --state ${state.metronome?.on ? 'off' : 'on'}`))
export function metroMenu(at: { x: number; y: number }) {
  const m = state.metronome
  const loud = (label: string, db: number) => ({ label, on: m?.level === db, action: () => run(`transport.metronome --level ${db}`) })
  menu(at, [
    { head: 'Click' }, loud('Quiet', -18), loud('Normal', -12), loud('Loud', -6),
    'sep',
    { label: 'One bar before recording', on: !!m?.count_in, action: () => run(`transport.metronome --count-in ${m?.count_in ? 'off' : 'on'}`) },
  ])
}

// ------------------------------------------------------------------ the playhead
/** Where a song that plays on to `beat` really is, when it turns back at the loop's end. */
export const wrapped = (beat: number, l: Stretch) => (beat >= l.end ? l.start + (beat - l.end) % (l.end - l.start) : beat)
/** How far `a` is ahead of `b`: inside the loop the shorter way round, which can be over its end. */
export function apart(a: number, b: number, l: Stretch | null): number {
  const d = a - b, inside = (x: number) => !!l && x >= l.start && x <= l.end
  return l && inside(a) && inside(b) && Math.abs(d) > (l.end - l.start) / 2 ? d - Math.sign(d) * (l.end - l.start) : d
}

// ------------------------------------------------------------------ the band on the ruler
/** How tall the band is, from the ruler's upper edge: the labels and ticks are below it. */
export const BAND_H = 12
/** What of the loop's band is at this place of the ruler. A band of a few pixels has no ends to take hold of,
 *  and leaves most of itself to the ruler. */
export function bandPart(px: number, py: number, x: (beat: number) => number, finger: boolean): 'start' | 'end' | 'body' | null {
  const l = state.loop
  if (!l || py < 0 || py >= BAND_H) return null
  const a = x(l.start), z = x(l.end), grip = finger ? 12 : 6, third = (z - a) / 3
  if (z - a < 18) return Math.abs(px - (a + z) / 2) <= third / 2 ? 'body' : null
  if (px < a - grip || px > z + grip) return null
  return px <= a + Math.min(grip, third) ? 'start' : px >= z - Math.min(grip, third) ? 'end' : 'body'
}
/** `live`: a take is not running, during which the loop rests. */
export function drawBand(ctx: CanvasRenderingContext2D, x: (beat: number) => number, W: number, C: { accent: string; faint: string }, band: Stretch & { on: boolean }, live: boolean) {
  const a = Math.round(Math.max(-4, x(band.start))), z = Math.round(Math.min(W + 4, x(band.end)))
  if (z < 0 || a > W) return
  const w = Math.max(2, z - a), all = live ? 1 : 0.4
  ctx.fillStyle = band.on ? C.accent : C.faint
  ctx.globalAlpha = 0.45 * all; ctx.fillRect(a, 0, w, BAND_H)
  ctx.globalAlpha = all; ctx.fillRect(a, 0, 2, BAND_H); ctx.fillRect(a + w - 2, 0, 2, BAND_H)
  ctx.globalAlpha = 1
}
