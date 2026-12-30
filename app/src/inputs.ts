// Hearing the interface's inputs through a track (D-057, D-060): the track's input button. A
// track with an input chosen is heard live; there is no separate switch (his word, 2026-12-05:
// "I shouldn't have to click a headphone button ... DAW should just detect input if you select
// it"). Everything here is a command (`track.source`, `track.add --input`, `input.status`).
import { type Item } from './dialogs'
import { type Track } from './engine'
import { ask, changed, note, run, state, track } from './store'
import { showLevel, tp } from './transport'

/** What the engine last said. View state only. */
export const ins = {
  /** The inputs, when open: "<device> [driver, channels, format, buffer]". */
  device: null as string | null,
  /** Why the inputs cannot be heard, or null. */
  trouble: null as string | null,
  /** Why one track's input cannot be heard although the others can. */
  byTrack: new Map<number, string>(),
  /** How many inputs the device has, once it is open (2 until then: most interfaces). */
  channels: 2,
  /** What the driver calls each input, and how loud each is just now in dB (null: silent). */
  names: [] as string[],
  levels: [] as (number | null)[],
}

const lin = (db: number | null | undefined) => (db == null ? 0 : Math.pow(10, db / 20))
let told = ''

/** The inputs a track hears, numbered from 1, as [left, right] (the same one twice for one
 *  input), or null for none. */
export function inputsOf(t: Track): [number, number] | null {
  const s = t.sound_in ?? []
  return s.length === 0 ? null : s.length === 1 ? [s[0], s[0]] : [s[0], s[1]]
}

/** "In 1", "In 1-2". */
export function inputLabel(t: Track): string {
  const i = inputsOf(t)
  return !i ? '' : i[0] === i[1] ? `In ${i[0]}` : `In ${i[0]}-${i[1]}`
}

const hasInput = () => state.project.tracks.some((t) => (t.sound_in?.length ?? 0) > 0)

/** Ask the engine about the inputs ten times a second while a track has one: the levels move the
 *  meters while the song is stopped, and trouble is said once. */
export function watchInputs() {
  let busy = false
  setInterval(async () => {
    if (busy || document.hidden || !hasInput()) {
      if (!hasInput() && told) { told = ''; ins.trouble = null; ins.device = null; ins.names = []; ins.levels = []; ins.byTrack.clear() }
      return
    }
    busy = true
    try {
      const d = (await ask('input.status'))?.data
      // The track with the input can be gone by now, with its project: no trouble to tell of then.
      if (!d || !hasInput()) return
      ins.device = d.device
      ins.trouble = d.open ? null : d.trouble
      if (d.channels) ins.channels = d.channels
      ins.names = d.names ?? []
      ins.levels = d.levels ?? []
      if (!tp.playing) {
        for (const l of d.listening as { track: number; peak: [number | null, number | null] | null }[]) if (l.peak) showLevel(l.track, lin(l.peak[0]), lin(l.peak[1]))
        if (d.master) showLevel(0, lin(d.master[0]), lin(d.master[1]))
      }
      // One track's own trouble: it asks for an input that this device does not have.
      const own = (d.listening as { track: number; trouble?: string | null }[]).filter((l) => l.trouble).map((l) => [l.track, l.trouble!] as [number, string])
      ins.byTrack = new Map(own)
      const seen = JSON.stringify([d.device, ins.trouble, own])
      if (seen !== told) {
        // Into the console, not a message over the window (his word, 2026-12-05); the track's input
        // button turns red and says why.
        if (ins.trouble) note('The input cannot be heard', ins.trouble)
        else for (const [id, why] of own) if (!told.includes(JSON.stringify([id, why]))) note(`The input of ${track(id)?.name ?? 'a track'} cannot be heard`, why)
        told = seen
        changed()
      }
    } catch {
      // The bridge is restarting; the next look tries again.
    } finally {
      busy = false
    }
  }, 100)
}

/** The driver's name for input `n`, when it says more than the number ("Loopback 1", not "In 1"). */
function nameOf(n: number): string {
  const name = ins.names[n - 1]?.trim() ?? ''
  return name.toLowerCase().replace(/\d+/g, ' ').replace(/\b(in|input|record|channel)\b/g, '').replace(/[^\p{L}]/gu, '') ? name : ''
}
const called = (n: number) => (nameOf(n) ? ` (${nameOf(n)})` : '')
/** How loud input `n` is, 0 to 1 over the top 60 dB: the bar beside it in the menu. */
const loud = (n: number) => { const db = ins.levels[n - 1]; return db == null ? 0 : Math.max(0, Math.min(1, (db + 60) / 60)) }

/** Why this track's input cannot be heard, or null. */
export const troubleOf = (t: Track): string | null => ins.trouble ?? ins.byTrack.get(t.id) ?? null

/** The input button's tooltip: what it hears, or why it cannot be heard. */
export function inputTitle(t: Track): string {
  const i = inputsOf(t)
  if (!i) return ''
  const what = i[0] === i[1] ? `Input ${i[0]}${called(i[0])}, in both ears` : `Inputs ${i[0]}${called(i[0])} left and ${i[1]}${called(i[1])} right`
  const trouble = troubleOf(t)
  if (trouble) return `${what}: cannot be heard. ${trouble} Click to choose another input; the console has the details.`
  const dev = ins.device ? ` From ${ins.device}.` : ''
  return `${what}, heard live through this track's effects, fader and pan. Turn the interface's Direct Monitor off, or you hear it twice. Click to choose another input; Mute silences it.${dev}`
}

/** The inputs a track can hear: its input button's menu and its options. One input is a guitar or a
 *  microphone, heard in both ears; a pair is a stereo source, left and right. No "No input" here
 *  (his word, 2026-12-05: "No input should not be option. Can mute"); the options menu has
 *  "Remove input" for a track that should stop being one. */
export function inputItems(t: Track): Item[] {
  const i = inputsOf(t)
  const n = Math.max(2, Math.min(ins.channels, 16))
  const items: Item[] = []
  for (let k = 1; k <= n; k++) items.push({ label: `Input ${k}`, small: nameOf(k) || 'mono: both ears', level: () => loud(k), on: !!i && i[0] === k && i[1] === k, action: () => run(`track.source #${t.id} ${k}`) })
  for (let k = 1; k < n; k += 2) items.push({ label: `Inputs ${k}-${k + 1}`, small: `stereo: ${k} left, ${k + 1} right`, level: () => Math.max(loud(k), loud(k + 1)), on: !!i && i[0] === k && i[1] === k + 1, action: () => run(`track.source #${t.id} ${k}-${k + 1}`) })
  return items
}
