// The transport. Play, stop and seek are engine commands (D-034); the play position and the
// meters come from asking `transport.status` twenty times a second while playing. Between two
// answers the playhead is carried forward by the screen's clock, so it moves every frame without
// a command per frame.
import { exec } from './engine'
import { ask, changed, note, onProject, run, songEnd, state, toast } from './store'

/** What the transport shows. View state only: the engine holds the truth. */
export const tp = {
  playing: false,
  /** Play position in beats. Setting it while playing makes the engine jump there. */
  pos: 0,
  /** Meter levels by track id (0 = master), linear 0..1: now, and the held peak, left and right. */
  levels: new Map<number, { l: number; r: number; pl: number; pr: number }>(),
  /** Loudest master sample of the last moment (PEAK_HOLD_MS), in dBFS: it follows the music and
   *  falls back by itself (asked for 2026-11-29: it used to hold the loudest since Play). */
  peakDb: -Infinity,
  /** Whether the master went over full scale since the light was last clicked. Stays lit, so an
   *  over is seen even if it happened while nobody was looking. */
  clipped: false,
  dropouts: 0,
  /** A take is being recorded (D-047): where it began, in beats, the keys pressed so far, and
   *  the notes so far by track as [pitch, start beat, length in beats, velocity]. */
  recording: null as { from: number; notes: number; tracks: Map<number, number[][]> } | null,
}

type Status = {
  playing: boolean; beat: number; dropouts: number; problems: string[]; stopped_because?: string | null; ended?: boolean
  peak: [number | null, number | null]
  tracks: { id: number; peak: [number | null, number | null] }[]
  recording?: { from_beat: number; notes: number; tracks?: { id: number; notes: number[][] }[] } | null
  device: { buffer_frames: number; buffer_ms: number; device: string; sample_rate: number; format: string }; driver: string; notes: string[]
}

const POLL_MS = 50
/** The device in use while playing, for the top bar. */
export let device: (Status['device'] & { driver: string }) | null = null

let anchorBeat = 0, anchorAt = 0
/** Where this module last put the playhead. If tp.pos differs, the user moved it: seek. */
let expected = 0
let seeking = 0, polling = false
/** What playback has to do without (files gone or changed), as told since Play. */
const told = new Set<string>()
/** Peaks from the last answer, waiting to be shown: track id (0 = master) to linear left, right. */
const fresh = new Map<number, [number, number]>()

const lin = (db: number | null) => (db === null ? 0 : Math.pow(10, db / 20))
const QUIET = 0.002
/** How long the Peak readout keeps a loud moment before it falls back. */
const PEAK_HOLD_MS = 1500
/** The master's peaks as the engine reported them, oldest first: when, and how loud in dBFS. */
const peaks: { at: number; db: number }[] = []
/** Let go of the remembered peaks: Play again, or a click on the readout. */
export function resetPeak() { peaks.length = 0; tp.peakDb = -Infinity; tp.clipped = false }

/** Set by main.ts: starts the loop that moves the playhead and the meters, if it rests. */
export const loop = { start: () => {} }

/** A level from somewhere other than playback: an instrument or an input heard while the song is
 *  stopped. Until 2026-12-22 nothing was drawing then, so the meters stood still. */
export function showLevel(id: number, l: number, r: number) {
  // Below what a meter shows. An open input is never quite silent, and must not keep the page drawing.
  if (l <= QUIET && r <= QUIET) return
  const was = fresh.get(id) ?? [0, 0]
  fresh.set(id, [Math.max(was[0], l), Math.max(was[1], r)])
  loop.start()
}
const beatArg = (b: number) => +Math.max(0, b).toFixed(8)

// Another project: it stops the old one's sound, and starts at its beginning.
onProject(() => {
  tp.playing = false
  tp.recording = null
  tp.pos = expected = 0
  tp.dropouts = 0
  device = null
  jumpTo = null
  resetPeak()
})

// Play and Record answer once the device is open, which can take a moment. A press in the
// meantime waits its turn, and the same button twice takes itself back. Until 2026-12-22 Play and
// then a quick Stop sent Play twice, as nothing was playing yet, and the song went on.
const presses: ('play' | 'record')[] = []
let acting: Promise<void> | null = null
export function press(what: 'play' | 'record'): Promise<void> {
  if (presses.at(-1) === what) presses.pop()
  else presses.push(what)
  return acting ??= (async () => {
    try { while (presses.length) await act(presses.shift()!) } finally { acting = null }
  })()
}

function act(what: 'play' | 'record') {
  if (what === 'play') return tp.playing ? stop() : start(false)
  return tp.recording ? stop() : tp.playing ? record() : start(true)
}

/** Stop, if anything plays, and wait until it has. A take becomes a clip. */
export async function stopNow() {
  presses.length = 0
  await acting
  if (tp.playing) await stop()
}

/** Stop. A take being recorded becomes a clip, and the person is told what was kept. */
async function stop() {
  const was = tp.recording
  tp.playing = false
  tp.recording = null
  device = null
  changed()
  const r = await run('transport.stop', { quiet: !was })
  const kept = r.at(-1)?.data?.recorded
  if (was && r.at(-1)?.ok) toast('info', kept?.clips?.length ? 'Recorded' : 'Nothing recorded', (r.at(-1)?.text ?? '').split('\n').filter((l) => !l.startsWith('Stopped at')).join(' '))
}

/** Record while the song plays (D-047): take what the keyboards play from here on. Pressed again,
 *  or Stop: the take becomes a clip. */
async function record() {
  const r = await run('transport.record')
  if (r.at(-1)?.ok && tp.playing) { tp.recording = { from: r.at(-1)!.data?.from_beat ?? tp.pos, notes: 0, tracks: new Map() }; changed() }
}

/** Play from the playhead; `record`: and take what the keyboards play (D-047). */
async function start(record: boolean) {
  // At the end of the song (where playback last stopped by itself), Play starts over. Record
  // starts where the playhead is: past the end is where a new part goes.
  // (It stops on a whole sample, which can be a hair before the end.)
  const end = songEnd(), sample = state.project.tempo_bpm / (60 * state.project.sample_rate)
  const at = tp.pos, from = !record && end > 0 && at >= end - 2 * sample ? 0 : at
  const r = await run(`transport.${record ? 'record' : 'play'} --from ${beatArg(from)}`)
  const reply = r.at(-1)
  if (!reply?.ok) return
  tp.playing = true
  tp.recording = record ? { from, notes: 0, tracks: new Map() } : null
  resetPeak()
  tp.dropouts = 0
  told.clear()
  anchorBeat = expected = from
  // Moved while the device was opening: left there, and `advance` sends the song after it.
  if (tp.pos === at || record) tp.pos = from
  anchorAt = performance.now()
  // The engine says when it could not use the driver that was asked for (taken by another
  // program, format refused) and what it used instead. The person should see that.
  const notes = (reply.text ?? '').split('\n').filter((l) => l.startsWith('Note: ')).map((l) => l.slice(6))
  if (notes.length) toast('info', 'Audio output', notes.join(' '))
  changed()
  loop.start()
  void poll()
}

/** Jump there: one command on its way at a time, and the newest place wins, however fast the
 *  playhead is dragged. */
let jumpTo: number | null = null, jumping = false
async function jump(to: number) {
  jumpTo = to
  if (jumping) return
  jumping = true
  while (jumpTo !== null) {
    const b = jumpTo
    jumpTo = null
    try { await exec(`transport.seek ${beatArg(b)}`) } catch { /* the bridge is restarting */ }
  }
  jumping = false
}

/** What the engine is doing already: at start (a window loaded afresh while the song plays would
 *  otherwise show it stopped), and after a line typed in the console, which can start it too. */
export async function pickUp() {
  const d = (await ask('transport.status'))?.data as Status | undefined
  if (!d?.playing || tp.playing) return
  tp.playing = true
  tp.recording = d.recording ? { from: d.recording.from_beat, notes: d.recording.notes, tracks: new Map() } : null
  anchorBeat = expected = tp.pos = d.beat
  anchorAt = performance.now()
  changed()
  loop.start()
  void poll()
}

async function poll() {
  if (polling) return
  polling = true
  while (tp.playing) {
    const asked = seeking
    try {
      const d = (await ask('transport.status'))?.data as Status | undefined
      // Stopped while the answer was on its way: it is old news. It used to light Record again
      // (found by the GUI test, 2026-11-29).
      if (!tp.playing) break
      if (!d?.playing) {
        // The engine stopped by itself: the song ended (D-043, no message for that), another
        // project was opened, or the device went away.
        tp.playing = false
        tp.recording = null
        device = null
        if (d?.ended && typeof d.beat === 'number') tp.pos = expected = d.beat
        else if (d?.stopped_because) toast('info', 'Playback stopped', d.stopped_because)
        changed()
        break
      }
      if (asked === seeking && !jumping) {
        // Follow the audio clock gently: a hard jump only when far off (a seek, a stall).
        const now = performance.now()
        const shown = anchorBeat + ((now - anchorAt) / 1000) * state.project.tempo_bpm / 60
        const off = d.beat - shown
        anchorBeat = Math.abs(off) > 0.25 ? d.beat : shown + off * 0.15
        anchorAt = now
      }
      fresh.set(0, [lin(d.peak[0]), lin(d.peak[1])])
      const db = Math.max(d.peak[0] ?? -Infinity, d.peak[1] ?? -Infinity)
      if (Number.isFinite(db)) {
        peaks.push({ at: performance.now(), db })
        if (db >= 0) tp.clipped = true
      }
      for (const t of d.tracks) fresh.set(t.id, [lin(t.peak[0]), lin(t.peak[1])])
      // Numbers only. The top bar reads them every frame; nothing here rebuilds the page. A
      // rebuild on every dropout made the faders jump and swallowed clicks (found 2026-11-25).
      tp.dropouts = d.dropouts
      const rec = d.recording ? { from: d.recording.from_beat, notes: d.recording.notes, tracks: new Map((d.recording.tracks ?? []).map((t) => [t.id, t.notes] as [number, number[][]])) } : null
      if ((rec === null) !== (tp.recording === null)) { tp.recording = rec; changed() } else if (rec && tp.recording) { tp.recording.notes = rec.notes; tp.recording.tracks = rec.tracks }
      if (!device) {
        device = { ...d.device, driver: d.driver }
        changed()
      }
      // Every one in the console, and one message. Until 2026-12-23 only the first was ever told.
      const news = d.problems.filter((p) => !told.has(p))
      for (const p of news) { told.add(p); note('Playback problem', p) }
      if (news.length) toast('error', 'Playback problem', news.slice(0, 3).join(' ') + (news.length > 3 ? ' The console names the rest.' : ''))
    } catch {
      // The bridge is restarting; the next poll tries again.
    }
    await new Promise((r) => setTimeout(r, POLL_MS))
  }
  polling = false
}

/** Once per drawn frame: move the playhead and let the meters follow the real levels. */
export function advance(dt: number) {
  if (tp.playing) {
    // A take is timed by the song's position, so the playhead stays put during one (E5030).
    if (tp.pos !== expected && !tp.recording) {
      // The user clicked or dragged the playhead.
      const to = tp.pos
      seeking++
      anchorBeat = to
      anchorAt = performance.now()
      void jump(to)
    } else {
      tp.pos = anchorBeat + ((performance.now() - anchorAt) / 1000) * state.project.tempo_bpm / 60
    }
    expected = tp.pos
  }
  const fall = Math.exp(-dt * 9), hold = Math.exp(-dt * 1.5)
  const idsSeen = new Set<number>([0, ...state.project.tracks.map((t) => t.id)])
  for (const id of idsSeen) {
    const [l, r] = fresh.get(id) ?? [0, 0]
    const lv = tp.levels.get(id) ?? { l: 0, r: 0, pl: 0, pr: 0 }
    lv.l = Math.max(l, lv.l * fall); lv.r = Math.max(r, lv.r * fall)
    lv.pl = Math.max(lv.l, lv.pl * hold); lv.pr = Math.max(lv.r, lv.pr * hold)
    tp.levels.set(id, lv)
  }
  // A removed track's meter falls no more, and would keep the page drawing for ever.
  for (const id of tp.levels.keys()) if (!idsSeen.has(id)) tp.levels.delete(id)
  fresh.clear()
  // Peak: the loudest of the last moment, so it comes back down when the music does.
  const old = performance.now() - PEAK_HOLD_MS
  while (peaks.length && peaks[0].at < old) peaks.shift()
  tp.peakDb = peaks.reduce((m, p) => Math.max(m, p.db), -Infinity)
}

/** True while something on screen still moves (meters falling back). Lets the draw loop stop. */
export function settling(): boolean {
  if (tp.playing) return true
  for (const v of tp.levels.values()) if (Math.max(v.l, v.r, v.pl, v.pr) > QUIET) return true
  return false
}
