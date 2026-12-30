// The only way the UI changes anything: send command text, get replies and the new state back.
// In the Tauri window this calls the Rust `exec` command. In a plain browser during development
// it posts to the Vite bridge, which drives `crucible --json shell`. Same engine either way.
import { invoke } from '@tauri-apps/api/core'

/** Ticks per beat: must equal `PPQ` in crucible-project (9,600,000 since format 10, D-050, so every
 *  sample frame has ticks of its own). Positions in the state are ticks; commands take beats. */
export const PPQ = 9_600_000

/** An insert effect on a track. Settings not in `params` are at the effect's default (`fx.kinds`). */
export interface Insert { id: number; kind: string; bypass: boolean; params: Record<string, number>; file?: string; /** IR Reverb: the file's rate when chosen or agreed to; 0 or absent before format 10. */ rate?: number }
/** A track's instrument (D-044): known by class id on every machine, never by path. */
export interface Instrument { class_id: string; name: string; vendor: string; version: string; state?: string }
export interface Track {
  /** Any track holds audio and MIDI clips, an input and an instrument (D-060). */
  id: number; name: string; gain_db: number; pan: number; mute: boolean; solo: boolean; effects: Insert[]
  instrument?: Instrument
  /** Which MIDI keyboard may play the track: text its name contains. Absent: any. */
  input?: string
  /** MIDI channel 1 to 16. Absent or 0: all. */
  input_channel?: number
  /** The interface's inputs this track hears, numbered from 1, one or two (D-057). Absent: none. */
  sound_in?: number[]
}
export interface Note { pitch: number; start: number; length: number; velocity: number }
/** Audio: `frames` and `rate` are 0 for a placeholder with no file (the demo song). */
export type Content = { kind: 'audio'; source: string; source_length: number; frames: number; rate: number } | { kind: 'midi'; notes: Note[] }
export interface Clip { id: number; track: number; name: string; start: number; length: number; offset: number; gain_db: number; content: Content
  /** Fades in ticks (D-045); absent means none. */
  fade_in?: number; fade_out?: number
  /** Not heard. Absent: it is. */
  mute?: boolean }
export interface Project {
  format: number; name: string; sample_rate: number; tempo_bpm: number; time_signature: [number, number]
  master_gain_db: number; tracks: Track[]; next_track_id: number; clips: Clip[]; next_clip_id: number
  /** Where the song ends, in ticks, if it was moved past the last sound (D-043). 0 = at the last sound. */
  end?: number
}
export interface State {
  project: Project; folder: string | null; /** The project's .crucible file (D-046). */ file?: string | null; dirty: boolean; undo: string | null; redo: string | null; journal: boolean; /** Why crash recovery is off just now, if it is. */ journal_off?: string | null; revision: number
  /** Audio files the project uses that are not where it says (D-049): their clips are red and silent. */
  missing?: string[]
  /** How often each audio file was found changed on the disk: its outline is fetched again then. */
  outlines?: Record<string, number>
  /** The loop, in beats, if one was ever set in this song (Q31). Not a part of the song. */
  loop?: { start: number; end: number; on: boolean } | null
  /** The click: its loudness in dB, and whether Record counts one bar in first. */
  metronome?: { on: boolean; level: number; count_in: boolean }
}
export interface Reply { ok: boolean; command: string; text?: string; data?: any; code?: string; message?: string; title?: string; help?: string }
export interface Result { replies: Reply[]; state: State }
/** What the engine sends after a command (Engine::sync): the whole state, or only changed clips. */
interface Sync extends State { full: boolean; order: number[] }

export const inTauri = '__TAURI_INTERNALS__' in window

export const transportName = inTauri ? 'window' : 'dev bridge'

/** The state this page holds. Kept here so every reply can be merged into it. */
let held: State | null = null

/** Commands go one at a time, in the order the UI issued them. Two quick clicks must not race:
 *  the window runs commands on a thread pool and the browser may send fetches in parallel. */
let queue: Promise<unknown> = Promise.resolve()
/** The one that the engine was given last. */
export let atWork = ''
/** The same for the waveforms, which are read beside the queue. */
let outlines: Promise<unknown> = Promise.resolve()

/** Set by trail.ts: hands over the window events waiting to be logged, as command text. */
export const trailHook = { take: () => '' }

/** Run command text. The engine replies with what changed since the revision this page holds.
 *  `wanted`: whether a waveform still is when its turn comes. Another project opens before those that wait. */
export function exec(line: string, wanted = () => true): Promise<Result> {
  // What the person did goes into the log before the command it caused, in its own call, so a
  // click reads before its effect and can never get in the way of the command.
  const did = trailHook.take()
  if (did) queue = queue.then(() => execNow(did)).catch(() => {})
  // Beside the queue goes what waits for a person or for other programs and not for the engine: the
  // system's pickers, a look at the installed plugins, what every device takes, a file being imported, one
  // looked for or shown in Explorer, a report. Stop, the playhead and the meters go on meanwhile (2026-12-22). And F9's mark, whose moment counts.
  // (What is in quotes is no part of the command: with a ; in a name it went into the queue.)
  const bare = line.replace(/"(?:[^"]|"")*"/g, '""')
  if (inTauri && /^(ui\.pick_\w+|plugin\.scan|plugin\.folder|audio\.devices --probe|audio\.import|midi\.import|ui\.show|ui\.there|report|mark)\b[^;]*$/.test(bare)) return ask(line)
  // Waveforms too, one after the other: a file that is only online takes as long as it takes.
  if (inTauri && /^audio\.peaks\b[^;]*$/.test(bare)) {
    const next = outlines.then(() => { if (!wanted()) throw new Error('its project is closed'); return ask(line) })
    outlines = next.catch(() => {})
    return next
  }
  const next = queue.then(() => execNow(line))
  queue = next.catch(() => {})
  return next
}

async function ask(line: string): Promise<Result> {
  const r = await invoke<{ replies: Reply[] }>('ask', { line })
  return { replies: r.replies, state: held ?? (await exec('project.info')).state }
}

/** How far the export under way is, in frames, or the save that copies, in files; asked beside the queue,
 *  which it holds. `stop`: give it up. Null in a plain browser, which has no such way in. */
export async function exportProgress(stop: boolean): Promise<{ done: number; total: number } | null> {
  return inTauri ? invoke('progress', { stop }) : null
}

async function execNow(line: string): Promise<Result> {
  const since = held?.revision
  atWork = line
  let r: { replies: Reply[]; state: Sync }
  // A command that takes a while (a big instrument loading) shows on the pointer: what is clicked
  // meanwhile waits behind it, and until 2026-12-22 nothing said so.
  const slow = setTimeout(() => document.documentElement.classList.add('busy'), 400)
  try {
    if (inTauri) r = await invoke('exec', { line, since: since ?? null })
    else {
      const res = await fetch('/__crucible', { method: 'POST', body: line, headers: since === undefined ? {} : { 'x-crucible-since': String(since) } })
      if (!res.ok) throw new Error(await res.text())
      r = await res.json()
    }
  } finally {
    clearTimeout(slow)
    document.documentElement.classList.remove('busy')
  }
  if (!r?.state?.project) throw new Error(`the engine sent no state for: ${line}`)
  const merged = merge(held, r.state)
  if (merged) {
    held = merged
    return { replies: r.replies, state: merged }
  }
  // Out of step (should not happen): fetch the whole state with a read-only command, and keep
  // this command's replies, because it has already run.
  held = null
  const again = await execNow('project.info')
  return { replies: r.replies, state: again.state }
}

/** Apply a change list to the held state. Null if the list does not fit what is held. */
function merge(prev: State | null, s: Sync): State | null {
  const { full, order, ...state } = s
  if (full) return state
  if (!prev) return null
  const byId = new Map(prev.project.clips.map((c) => [c.id, c]))
  for (const c of s.project.clips) byId.set(c.id, c)
  const clips: Clip[] = []
  for (const id of order) {
    const c = byId.get(id)
    if (!c) return null
    clips.push(c)
  }
  return { ...state, project: { ...state.project, clips } }
}

/** Quote a value for the command line, so names with spaces or quotes survive, and one that starts
 *  with "--" is not taken for an option. */
export function q(v: string | number): string {
  const s = String(v)
  return /^(?!--)[^\s;"'#]+$/.test(s) ? s : `"${s.replace(/"/g, '""')}"`
}

/** Ticks to a beats argument. Eight decimals round-trip every tick exactly. */
export const beats = (ticks: number) => +(ticks / PPQ).toFixed(8)

/** Clip ids as a command argument: #3,#7. */
export const ids = (list: Iterable<number>) => [...list].map((i) => `#${i}`).join(',')
