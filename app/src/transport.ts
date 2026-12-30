// The transport. Play, stop and seek are engine commands (D-034); the play position and the
// meters come from asking `transport.status` twenty times a second while playing. Between two
// answers the playhead is carried forward by the screen's clock, so it moves every frame without
// a command per frame.
import { devices, lostOutput, refreshDevices } from './devices'
import { exportRuns, useDefaultOutput } from './dialogs'
import { atWork, exec } from './engine'
import { apart, wrapped, type Stretch } from './looping'
import { ask, changed, note, onProject, projectNo, run, songEnd, state, toast } from './store'
import { overlapWords } from './takes'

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
  /** Where the song that plays turns back, in beats: the loop, if it is on and the song is not beyond it. */
  looping: null as Stretch | null,
  /** The bar before a take (Q31): how many beats it has, and when it is over, by `performance.now`. */
  counting: null as { beats: number; ends: number } | null,
}

type Status = {
  playing: boolean; beat: number; dropouts: number; problems: string[]; stopped_because?: string | null; asked?: boolean; ended?: boolean
  peak: [number | null, number | null]
  tracks: { id: number; peak: [number | null, number | null] }[]
  recording?: { from_beat: number; notes: number; tracks?: { id: number; notes: number[][] }[] } | null
  loop?: Stretch | null; count_in?: CountIn | null
  device: { buffer_frames: number; buffer_ms: number; device: string; sample_rate: number; format: string }; driver: string; notes: string[]
}

type CountIn = { beats: number; beats_left: number; seconds_left: number }
const counted = (c?: CountIn | null) => (c ? { beats: c.beats, ends: performance.now() + c.seconds_left * 1000 } : null)

const POLL_MS = 50
/** The device in use while playing, for the top bar. */
export let device: (Status['device'] & { driver: string }) | null = null

let anchorBeat = 0, anchorAt = 0
/** Where this module last put the playhead. If tp.pos differs, the user moved it: seek. */
let expected = 0
/** Goes up with every jump and with every other loop: an answer asked for before that is old news. */
let seeking = 0
let polling = false
/** Where the playhead is by the screen's clock: it stands while a bar is counted in, and turns back at
 *  the loop's end. From beyond the loop it goes on. */
function shownAt(now: number): number {
  const from = tp.counting ? Math.max(anchorAt, tp.counting.ends) : anchorAt
  const beat = anchorBeat + Math.max(0, now - from) / 1000 * state.project.tempo_bpm / 60
  return tp.looping && anchorBeat < tp.looping.end ? wrapped(beat, tp.looping) : beat
}
/** The song turns by this loop from now on, or not at all. The playhead goes on from where the old one has it: reckoned
 *  from a place before the last turn, it would be shown on the wrong side of that. */
function turnBy(l: Stretch | null) {
  const now = performance.now()
  anchorBeat = shownAt(now)
  anchorAt = now
  tp.looping = l
}
/** The person has set or switched the loop, or Record rests it; `place`: where the engine says the song is, and the loop
 *  it will turn back in. Until 2026-12-29 the playhead heard of it with the next answer only: switched off just before
 *  its end, the loop flashed it back to the start. */
export function loopChanged(place?: { beat?: number; loop?: Stretch | null }) {
  if (!tp.playing) return
  seeking++
  turnBy(place?.loop ?? null)
  // The engine is ahead of the screen by a few milliseconds: it may have turned back already, or gone past the end.
  if (typeof place?.beat === 'number' && Math.abs(place.beat - anchorBeat) > 0.25) anchorBeat = place.beat
}
/** Nothing plays any more. */
function still() {
  tp.playing = false
  tp.recording = tp.looping = tp.counting = null
  device = null
}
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
  still()
  tp.pos = expected = 0
  tp.dropouts = 0
  jumpTo = null
  resetPeak()
})

// Play and Record answer once the device is open, which can take a moment. A press in the
// meantime waits its turn, and the same button twice takes itself back. Until 2026-12-22 Play and
// then a quick Stop sent Play twice, as nothing was playing yet, and the song went on.
const presses: ('play' | 'record')[] = []
let acting: Promise<void> | null = null
/** Whether a press of Play, Stop or Record is still on its way. */
export const pressing = () => acting !== null
export async function press(what: 'play' | 'record'): Promise<void> {
  // Space in a plugin's window. It would wait for the export, and the song would start by itself after it.
  if (exportRuns()) return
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
  still()
  changed()
  // An instrument that loads has the engine and the window's own thread, so no Stop gets through before it
  // is there, and the song plays on. Until 2026-12-29 nothing said so, and a second press started it again.
  let waited = false
  const late = setTimeout(() => {
    if (atWork === 'transport.stop') return // it is through: the device takes its time
    waited = true
    toast('info', 'The song stops in a moment', 'Crucible is still busy, with an instrument that loads for example. The song stops as soon as that is done.')
  }, 500)
  const r = await run('transport.stop', { quiet: !was })
  clearTimeout(late)
  if (waited) presses.length = 0
  // Refused, or a bug on the way: the song may play on. Until 2026-12-28 Space then meant Play, which
  // is refused during a take, and nothing in the window could end it.
  if (!r.at(-1)?.ok) return pickUp()
  const kept = r.at(-1)?.data?.recorded
  // (Nothing is said of a take that was still being counted in: the engine leaves `recorded` out.)
  if (!was || !kept) return
  const said = (r.at(-1)!.text ?? '').split('\n').filter((l) => !l.startsWith('Stopped at')).join(' ')
  const over = overlapWords((kept.clips ?? []).map((k: { clip: number }) => k.clip))
  toast('info', kept.clips?.length ? 'Recorded' : 'Nothing recorded', over ? `${said.replace(/\.$/, '')}. ${over}` : said)
}

/** Record while the song plays (D-047): take what the keyboards play from here on. Pressed again,
 *  or Stop: the take becomes a clip. */
async function record() {
  const r = await run('transport.record')
  if (r.at(-1)?.ok) sayNotRecorded()
  if (r.at(-1)?.ok && tp.playing) { tp.recording = { from: r.at(-1)!.data?.from_beat ?? tp.pos, notes: 0, tracks: new Map() }; loopChanged({ beat: r.at(-1)!.data?.from_beat }); changed() }
}

/** Record is lit and somebody plays the guitar: until 2026-12-28 nothing said that it is not kept. Said
 *  once for the same tracks: who records one take of the keyboard after the other knows it by then. */
let toldOf = ''
function sayNotRecorded() {
  const heard = state.project.tracks.filter((t) => t.sound_in?.length), these = `${projectNo}: ${heard.map((t) => t.id)}`
  if (these === toldOf) return
  toldOf = these
  if (heard.length) toast('error', 'The input is heard, but not recorded', `Recording a guitar or a microphone is not built yet (${heard.map((t) => t.name).join(', ')}). Record keeps what the MIDI keyboards play.`)
}

/** Play from the playhead; `record`: and take what the keyboards play (D-047). */
async function start(record: boolean) {
  // At the end of the song (where playback last stopped by itself), Play starts over. Record
  // starts where the playhead is: past the end is where a new part goes.
  // (It stops on a whole sample, which can be a hair before the end.)
  const end = songEnd(), sample = state.project.tempo_bpm / (60 * state.project.sample_rate)
  // In a loop that is on, past the end is a place like any other.
  const at = tp.pos, l = state.loop, looped = !!l?.on && at >= l.start && at < l.end
  const from = !record && !looped && end > 0 && at >= end - 2 * sample ? 0 : at
  const lost = lostOutput(), line = `transport.${record ? 'record' : 'play'} --from ${beatArg(from)}`
  let reply = (await run(line, { handles: lost ? ['E2002'] : [] })).at(-1)
  if (lost && reply?.code === 'E2002') {
    if (!(await useDefaultOutput(lost))) return
    reply = (await run(line)).at(-1)
  }
  if (!reply?.ok) return pickUp() // it may be playing after all
  if (record) sayNotRecorded()
  tp.playing = true
  tp.recording = record ? { from, notes: 0, tracks: new Map() } : null
  tp.counting = counted(reply.data?.count_in)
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
  // Windows may have the output muted since the list was made: the top bar says so.
  if (devices?.outputs.some((o) => 'muted' in o)) void refreshDevices(devices.probed)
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
  tp.looping = d.loop ?? null
  tp.counting = counted(d.count_in)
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
        still()
        if (d?.ended && typeof d.beat === 'number') tp.pos = expected = d.beat
        else if (d?.stopped_because) {
          // Told once by the engine: in the console too, for who comes back to a stopped song.
          note('Playback stopped', d.stopped_because)
          toast(d.asked ? 'info' : 'error', 'Playback stopped', d.stopped_because)
        }
        changed()
        break
      }
      if (asked === seeking && !jumping) {
        // The loop first: by one that is gone since, the playhead would turn back once more.
        turnBy(d.loop ?? null)
        // Follow the audio clock gently: a hard jump only when far off (a seek, a stall).
        // Around a loop's turn "far" is the shorter way, over its end.
        const now = performance.now(), l = tp.looping
        const shown = shownAt(now), off = apart(d.beat, shown, l)
        anchorBeat = Math.abs(off) > 0.25 ? d.beat : shown + off * 0.15
        if (l && anchorBeat !== d.beat && shown >= l.start && shown < l.end) anchorBeat = Math.max(l.start, wrapped(anchorBeat, l))
        anchorAt = now
      }
      tp.counting = counted(d.count_in)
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
      // (Asked before Record was pressed, it would put its light out for a moment.)
      if ((rec === null) !== (tp.recording === null)) { if (asked === seeking) { tp.recording = rec; changed() } } else if (rec && tp.recording) { tp.recording.notes = rec.notes; tp.recording.tracks = rec.tracks }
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
      tp.pos = shownAt(performance.now())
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
