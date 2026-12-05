// Hearing the interface's inputs through an audio track (D-057): the track's input button. A
// track with an input chosen is heard live; there is no separate switch (his word, 2026-12-05:
// "I shouldn't have to click a headphone button ... DAW should just detect input if you select
// it"). Everything here is a command (`track.source`, `track.add --input`, `input.status`).
import { type Item } from './dialogs'
import { exec, type Track } from './engine'
import { changed, run, state, toast } from './store'
import { showLevel, tp } from './transport'

/** What the engine last said. View state only. */
export const ins = {
  /** The inputs, when open: "<device> [driver, channels, format, buffer]". */
  device: null as string | null,
  /** Why the inputs cannot be heard, or null. */
  trouble: null as string | null,
  /** How many inputs the device has, once it is open (2 until then: most interfaces). */
  channels: 2,
}

const lin = (db: number | null | undefined) => (db == null ? 0 : Math.pow(10, db / 20))
let told = ''

/** The inputs a track hears, numbered from 1, as [left, right] (the same one twice for one
 *  input), or null for none. */
export function inputsOf(t: Track): [number, number] | null {
  const s = t.sound_in ?? []
  return s.length === 0 ? null : s.length === 1 ? [s[0], s[0]] : [s[0], s[1]]
}

/** "No input", "In 1", "In 1-2". */
export function inputLabel(t: Track): string {
  const i = inputsOf(t)
  return !i ? 'No input' : i[0] === i[1] ? `In ${i[0]}` : `In ${i[0]}-${i[1]}`
}

const hasInput = () => state.project.tracks.some((t) => t.kind === 'audio' && (t.sound_in?.length ?? 0) > 0)

/** Ask the engine about the inputs ten times a second while a track has one: the levels move the
 *  meters while the song is stopped, and trouble is said once. */
export function watchInputs() {
  let busy = false
  setInterval(async () => {
    if (busy || document.hidden || !hasInput()) {
      if (!hasInput() && told) { told = ''; ins.trouble = null; ins.device = null }
      return
    }
    busy = true
    try {
      const d = (await exec('input.status')).replies[0]?.data
      if (!d) return
      ins.device = d.device
      ins.trouble = d.open ? null : d.trouble
      if (d.channels) ins.channels = d.channels
      if (!tp.playing) {
        for (const l of d.listening as { track: number; peak: [number | null, number | null] | null }[]) if (l.peak) showLevel(l.track, lin(l.peak[0]), lin(l.peak[1]))
        if (d.master) showLevel(0, lin(d.master[0]), lin(d.master[1]))
      }
      const seen = JSON.stringify([d.device, ins.trouble])
      if (seen !== told) {
        if (ins.trouble) toast('error', 'The input cannot be heard', ins.trouble)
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

/** The input button's tooltip. */
export function inputTitle(t: Track): string {
  const i = inputsOf(t)
  if (!i) return 'Choose an input of the interface to hear it live through this track (a guitar, a microphone)'
  const what = i[0] === i[1] ? `Input ${i[0]}, in both ears` : `Inputs ${i[0]} (left) and ${i[1]} (right)`
  const dev = ins.device ? ` From ${ins.device}.` : ''
  return `${what}, heard live through this track's effects, fader and pan. Turn the interface's Direct Monitor off, or you hear it twice.${dev}`
}

/** The input lines of an audio track: its input button's menu and its right-click menu. One input
 *  is a guitar or a microphone, heard in both ears; a pair is a stereo source, left and right. */
export function inputItems(t: Track): Item[] {
  const i = inputsOf(t)
  const n = Math.max(2, Math.min(ins.channels, 16))
  const items: Item[] = [{ label: 'No input', small: 'plays its clips only', action: () => run(`track.source #${t.id} none`), disabled: !i }]
  for (let k = 1; k <= n; k++) items.push({ label: `Input ${k}`, small: 'mono: both ears', action: () => run(`track.source #${t.id} ${k}`), disabled: !!i && i[0] === k && i[1] === k })
  for (let k = 1; k < n; k += 2) items.push({ label: `Inputs ${k}-${k + 1}`, small: `stereo: ${k} left, ${k + 1} right`, action: () => run(`track.source #${t.id} ${k}-${k + 1}`), disabled: !!i && i[0] === k && i[1] === k + 1 })
  return items
}
