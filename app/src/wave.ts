// Waveform levels for audio clips: real peaks from the engine (`audio.peaks`), fetched once per
// file, and again when the file changed on disk (`state.outlines`) or the project or its rate is
// another. A clip with no file behind it draws no waveform.
import { exec, q, type Clip } from './engine'
import { changed, onProject, opening, state } from './store'

/** `data[k] * scale` is the level of the k-th slice, 1 at full scale and up to 2 (+6 dBFS) for a
 *  file that goes over; `perBeat` slices per beat of content. */
export interface Peaks { data: ArrayLike<number>; perBeat: number; scale: number }

const FRAMES_PER_PEAK = 256 // as in crucible-engine/src/audio.rs
/** By file, for one project folder and one rate: a file inside the project is named from its folder,
 *  and a converted one is outlined at the project's rate. Replaced as a whole when either changes, so
 *  an answer that comes late lands in the old one. Another project starts afresh too: a file that
 *  could not be read may be there now. */
let cache = new Map<string, { /** The file's number in `state.outlines` then. */ no: number; data: Uint8Array | 'loading' | 'failed' }>()
let cacheFor = ''
onProject(() => { cache = new Map() })
/** The byte for full scale in the outlines the engine sends (`full` in its reply). */
let full = 127.5

function decode(b64: string): Uint8Array {
  const bin = atob(b64)
  const out = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i)
  return out
}

/** Levels for a clip's content, or null while a file's peaks are still loading. */
export function clipPeaks(c: Clip): Peaks | null {
  if (c.content.kind !== 'audio') return null
  const content = c.content
  if (!content.frames) return { data: [], perBeat: 1, scale: 1 }
  const p = state.project, key = `${p.sample_rate} ${state.folder}`
  if (key !== cacheFor) { cache = new Map(); cacheFor = key }
  const no = state.outlines?.[content.source] ?? 0
  const mine = cache, hit = mine.get(content.source)
  const framesPerBeat = (p.sample_rate * 60) / p.tempo_bpm
  if (hit?.no !== no) {
    // Not here yet, or the file has changed since (recorded over, or put back).
    const entry = { no, data: 'loading' as Uint8Array | 'loading' | 'failed' }
    mine.set(content.source, entry)
    // Asked for one after the other, and by then the song can be another one: twenty stems of the one
    // before were read into the memory of the next, whose own waveforms waited behind them. (If that one
    // could not be opened, this is asked again the next time it is drawn.)
    const wanted = () => (mine === cache && !opening()) || (mine.delete(content.source), false)
    exec(`audio.peaks ${q(content.source)}`, wanted)
      .then(({ replies: [reply] }) => {
        if (reply?.ok && reply.data.full) full = reply.data.full
        entry.data = reply?.ok ? decode(reply.data.peaks) : 'failed'
        changed()
      })
      .catch(() => { entry.data = 'failed' })
    return null
  }
  return hit.data instanceof Uint8Array ? { data: hit.data, perBeat: framesPerBeat / FRAMES_PER_PEAK, scale: 1 / full } : null
}

/** Loudest level in content beats [b0, b1). */
export function levelAt(pk: Peaks, b0: number, b1: number): number {
  const k0 = Math.floor(b0 * pk.perBeat), k1 = Math.max(k0 + 1, Math.floor(b1 * pk.perBeat))
  let v = 0
  for (let j = Math.max(0, k0); j < k1 && j < pk.data.length; j++) v = Math.max(v, pk.data[j])
  return v * pk.scale
}
