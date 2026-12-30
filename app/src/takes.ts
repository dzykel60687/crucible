// Clips over each other on one track, as takes are (Q35): which lies on top, which of them sound at
// once, and muting them or keeping only one.
import type { Item } from './dialogs'
import { ids, PPQ, type Clip } from './engine'
import { changed, clip, edits, fmtClock, foresee, isMissing, rowOf, run, selectClips, soloed, state, toast, ui } from './store'

const endOf = (c: Clip) => c.start + c.length
const alike = (a: Clip, b: Clip) => a.content.kind === b.content.kind
const selected = () => [...ui.selClips].flatMap((i) => clip(i) ?? [])

/** The most clips that one is held against: a pile of thousands must not make a drawing slow. */
const MOST = 64
/** For each clip that shares time with others on its track: those. Of more than `MOST` at one place, the
 *  ones that last longest. */
function touchings(clips: Clip[]): Map<number, Clip[]> {
  const out = new Map<number, Clip[]>(), tracks = new Map<number, Clip[]>()
  const add = (c: Clip, other: Clip) => {
    const had = out.get(c.id)
    if (!had) out.set(c.id, [other])
    else if (had.length < MOST) had.push(other)
  }
  for (const c of clips) tracks.get(c.track)?.push(c) ?? tracks.set(c.track, [c])
  for (const list of tracks.values()) {
    let on: Clip[] = []
    for (const c of list.sort((a, b) => a.start - b.start)) {
      on = on.filter((o) => endOf(o) > c.start)
      for (const o of on) { add(c, o); add(o, c) }
      on.push(c)
      if (on.length > MOST) on.splice(on.reduce((m, o, i) => (endOf(o) < endOf(on[m]) ? i : m), 0), 1)
    }
  }
  return out
}

let ofClips: Clip[] | null = null, ofSelected: Set<number> | null = null
let order: Clip[] = [], place = new Map<number, number>(), touching = new Map<number, Clip[]>()
/** What lies over what, looked up afresh when the clips or the selection change. `order`: as they are drawn,
 *  the topmost last: muted, sounding, selected. `touching`: see `touchings`. */
export function stack() {
  const clips = state.project.clips, on = ui.selClips
  if (ofClips !== clips) touching = touchings(clips)
  if (ofClips !== clips || ofSelected !== on) {
    order = [...clips.filter((c) => c.mute && !on.has(c.id)), ...clips.filter((c) => !c.mute && !on.has(c.id)), ...clips.filter((c) => on.has(c.id))]
    place = new Map(order.map((c, i) => [c.id, i]))
    ofClips = clips
    ofSelected = on
  }
  return { order, touching }
}

/** Whether a clip is heard when the playhead is in it. */
function heard(c: Clip): boolean {
  const t = state.project.tracks[rowOf(c.track)]
  return !c.mute && !!t && !t.mute && (t.solo || !soloed()) && (c.content.kind === 'audio' ? !!c.content.frames && !isMissing(c) : !!t.instrument)
}
/** The other takes heard together with this one: of its kind, and sharing half of the shorter one at least.
 *  (A crossfade is no second take, and neither is a guide recording under a MIDI part.) */
function soundsWith(c: Clip): Clip[] {
  const near = stack().touching.get(c.id)
  if (!near || !heard(c)) return []
  return near.filter((o) => alike(o, c) && 2 * (Math.min(endOf(c), endOf(o)) - Math.max(c.start, o.start)) >= Math.min(c.length, o.length) && heard(o))
}
/** How many takes sound at once here, said on the one that lies over the others: 0 on every other clip. */
export function atOnce(c: Clip): number {
  const under = soundsWith(c).filter((o) => place.get(o.id)! < place.get(c.id)!).length
  return under && under + 1
}

/** What Stop adds to "Recorded" when the new takes lie over older ones, and all are heard. While a clip there is
 *  selected it lies on top, and a right-click would mean that one: "Keep only this one" took the new take away. */
export function overlapWords(made: number[]): string {
  const over = made.flatMap((i) => clip(i) ?? []).map((c) => ({ c, under: soundsWith(c).filter((o) => !made.includes(o.id)) })).filter((x) => x.under.length)
  if (!over.length) return ''
  const covered = over.some(({ c }) => stack().touching.get(c.id)?.some((o) => ui.selClips.has(o.id)))
  const click = covered ? 'Click an empty place first, then right-click' : 'Right-click'
  if (over.length > 1) return `The takes lie over older clips, and all of them sound. ${click} one to keep only that one.`
  const [{ c, under }] = over
  return `${c.name} lies over ${under.length === 1 ? `${under[0].name}, and both sound` : `${under.length} other clips, and all of them sound`}. ${click} it to keep only that one.`
}

/** Shift+M: mute the selected clips, or unmute them if all of them are muted. M on its own is the track's. */
export const muteClips = () => edits.do(async () => {
  const s = selected(), on = s.some((c) => !c.mute)
  if (!s.length) return ui.range ? toast('info', 'Mute works on whole clips', 'Press Ctrl+E first: the marked part becomes a clip of its own. Then Shift+M.') : toast('info', 'No clip is selected', 'Click a clip, then press Shift+M. M on its own mutes the track.')
  foresee(s.map((c) => c.id), (c) => ({ ...c, mute: on }))
  changed()
  await run(`clip.mute ${ids(s.map((c) => c.id))} --state ${on ? 'on' : 'off'}`)
})
const keepOnly = () => edits.do(async () => { const s = selected(); if (s.length) await run(`clip.keep ${ids(s.map((c) => c.id))}`) })

/** The other clips under the pointer on this one's track, the topmost first. */
export const here = (c: Clip, beat: number): Clip[] =>
  stack().order.filter((o) => o.track === c.track && o.id !== c.id && o.start <= beat * PPQ && endOf(o) > beat * PPQ).reverse()

const short = (name: string, most: number) => (name.length > most ? `${name.slice(0, most - 1)}…` : name)

/** The lines of a clip's menu for the selected clips: mute, and keep only these. */
export function takeItems(): Item[] {
  const s = selected(), n = s.length
  const goes = state.project.clips.filter((o) => !ui.selClips.has(o.id) && s.some((c) => o.track === c.track && alike(o, c) && o.start < endOf(c) && endOf(o) > c.start))
  const lost = s.some(isMissing)
  return [
    { label: `${s.some((c) => !c.mute) ? 'Mute' : 'Unmute'}${n > 1 ? ` ${n} clips` : ''}`, kbd: 'Shift+M', action: muteClips },
    ...(goes.length ? [{
      label: n > 1 ? `Keep only these ${n}` : 'Keep only this one', action: keepOnly, disabled: lost,
      small: lost ? 'its file is missing' : `removes ${goes.length > 1 ? `${goes.length} clips` : short(goes[0].name, 14)} here`,
    }] : []),
  ]
}
/** And at its end: the other clips under the pointer, to pick one that this one hides. */
export function hereItems(c: Clip, beat: number): Item[] {
  const others = ui.selClips.size > 1 ? [] : here(c, beat)
  if (!others.length) return []
  const at = (o: Clip) => fmtClock((o.start / PPQ) * (600 / state.project.tempo_bpm))
  return ['sep', { head: 'Also here' }, ...others.map((o) => ({ label: short(o.name, 40), small: `${at(o)}${o.mute ? ' · muted' : ''}`, action: () => { selectClips([o.id]); changed() } }))]
}

/** Beside a clip's name in the editors, for one that is muted. */
export const mutedTag = (c?: Clip) => (c?.mute ? `<button class="tag" data-unmute="${c.id}" title="This clip is muted: it is not heard and not in an export. Click to unmute it.">Muted</button>` : '')
document.getElementById('panel')!.addEventListener('click', (e) => {
  const tag = (e.target as HTMLElement).closest<HTMLElement>('[data-unmute]')
  if (tag) void edits.do(() => run(`clip.mute #${tag.dataset.unmute} --state off`))
})
