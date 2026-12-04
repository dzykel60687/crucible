// Hearing the interface's inputs through an audio track (D-057): the track's input button (which
// input it hears) and its listen button (hear it now). Everything here is a command
// (`track.source`, `track.listen`, `input.status`); the window decides nothing itself.
import { type Item } from './dialogs'
import { exec, type Track } from './engine'
import { changed, run, toast } from './store'
import { showLevel, tp } from './transport'

/** What the engine last said. View state only. */
export const ins = {
  /** The audio tracks that hear their input now: a state of this session, like the keyboard button. */
  listening: new Set<number>(),
  /** The inputs, when open: "<device> [driver, channels, format, buffer]". */
  device: null as string | null,
  /** Why the inputs cannot be heard, or null. */
  trouble: null as string | null,
  /** Each input's level since the last look, in dBFS (null: silent). */
  levels: [] as (number | null)[],
}

const lin = (db: number | null | undefined) => (db == null ? 0 : Math.pow(10, db / 20))
let told = ''

/** The inputs a track hears, numbered from 1, as [left, right]: the same one twice for one input. */
export function inputsOf(t: Track): [number, number] {
  const s = t.sound_in ?? []
  return s.length === 0 ? [1, 1] : s.length === 1 ? [s[0], s[0]] : [s[0], s[1]]
}

/** "In 1", "In 1-2". */
export function inputLabel(t: Track): string {
  const [l, r] = inputsOf(t)
  return l === r ? `In ${l}` : `In ${l}-${r}`
}

/** Ask the engine about the inputs ten times a second while a track listens: the levels move the
 *  meters while the song is stopped, and a change anyone can see redraws the track list. */
export function watchInputs() {
  let busy = false
  setInterval(async () => {
    if (busy || document.hidden || !ins.listening.size) return
    busy = true
    try {
      const d = (await exec('input.status')).replies[0]?.data
      if (!d) return
      ins.listening = new Set((d.listening as { track: number }[]).map((l) => l.track))
      ins.device = d.device
      ins.trouble = d.trouble
      ins.levels = d.levels
      if (!tp.playing) {
        for (const l of d.listening as { track: number; peak: [number | null, number | null] | null }[]) if (l.peak) showLevel(l.track, lin(l.peak[0]), lin(l.peak[1]))
        if (d.master) showLevel(0, lin(d.master[0]), lin(d.master[1]))
      }
      const seen = JSON.stringify([[...ins.listening], d.device, d.trouble])
      if (seen !== told) {
        if (d.trouble && !told.includes(d.trouble)) toast('error', 'The input cannot be heard', d.trouble)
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

/** The listen button on an audio track: whether its input is heard now. */
export function listenButton(t: Track): { on: boolean; title: string } {
  const on = ins.listening.has(t.id)
  const [l, r] = inputsOf(t)
  const from = l === r ? `input ${l}` : `inputs ${l} and ${r}`
  const dev = ins.device ? ` Inputs: ${ins.device}.` : ''
  return { on, title: `${on ? `Hearing ${from} through this track, in both ears` : `Hear ${from} through this track`}. Turn off the interface's Direct Monitor while this is on, or you hear the input twice.${dev}` }
}

/** The listen button: hear the track's input, or stop hearing it. */
export async function toggleListen(t: Track) {
  const on = !ins.listening.has(t.id)
  const r = await run(`track.listen #${t.id} ${on ? 'on' : 'off'}`)
  const d = r[0]?.data
  if (d?.listen) { ins.listening = new Set(d.listen as number[]); changed() }
  if (on && r[0]?.ok && r[0].text?.includes('Not heard yet')) toast('error', 'The input cannot be heard yet', r[0].text.split('Not heard yet: ')[1] ?? '')
}

/** The input lines in an audio track's right-click menu, and the input button's menu. */
export function inputItems(t: Track): Item[] {
  const [l, r] = inputsOf(t)
  const one = (n: number): Item => ({ label: `Input ${n}`, small: n === 1 ? 'guitar or microphone' : '', action: () => run(`track.source #${t.id} ${n}`), disabled: l === r && l === n })
  const pair = (a: number): Item => ({ label: `Inputs ${a}-${a + 1}`, small: 'stereo', action: () => run(`track.source #${t.id} ${a}-${a + 1}`), disabled: l === a && r === a + 1 })
  return [one(1), one(2), pair(1)]
}
