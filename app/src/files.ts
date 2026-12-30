// Files of this computer: which ones can be dropped, the songs opened before, a file shown in the
// system's file manager, and MIDI files on their way into the song.
import { has } from './commands'
import { choose, closeLayer, confirmUnsaved, layerFree, listVersions, openFile, parentOf, pickProject, type Item, type Version } from './dialogs'
import { beats, PPQ, q, type Reply } from './engine'
import { icon } from './icons'
import { ask, clip, esc, fileName, onChange, opening, projectNo, run, state, toast, track } from './store'

/** The endings of the files Crucible imports, as the engine has them (formats.rs; a test compares). */
const AUDIO = 'wav wave aif aiff aifc mp3 flac m4a qta ogg oga', MIDI_FILES = 'mid midi'
const endsIn = (kinds: string) => new RegExp(`\\.(${kinds.replace(/ /g, '|')})$`, 'i')
export const AUDIO_OR_SONG = endsIn(`${AUDIO} ${MIDI_FILES} crucible`), MIDI = endsIn(MIDI_FILES)

// ------------------------------------------------------------------ a file in the system's file manager
// PLATFORM: Explorer's name; on macOS it is "Show in Finder", on Linux "Show in Files".
export const SHOW = 'Show in Explorer'
/** Its folder opens, with the file marked. If it is gone, the nearest folder that is there. */
export async function show(path: string) {
  const r = await ask(`ui.show ${q(path)}`).catch(() => undefined)
  if (!r?.ok) return toast('error', r?.title ?? 'The folder could not be shown', r?.message ?? '', r?.code)
  if (r.data?.instead) toast('info', 'The file is not there any more', samePath(r.data.shown, parentOf(path)) ? `This is the folder it was in: ${r.data.shown}.` : `Its folder is gone too. This is the nearest one that is there: ${r.data.shown}.`)
}

// ------------------------------------------------------------------ the songs opened before
interface Recent { file: string; name: string; folder: string; at: string }
let recent: Recent[] = []
const plain = (p: string) => p.replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase()
const samePath = (a: string, b: string) => plain(a) === plain(b)
/** All but the one that is open. */
const others = () => recent.filter((r) => !state.file || !samePath(r.file, state.file))

/** Held here, so that the menu opens at once. */
export async function loadRecent() {
  const r = has('project.recent') ? await ask('project.recent').catch(() => undefined) : undefined
  if (r?.ok) recent = r.data?.songs ?? []
}
// Another song is open, or this one was saved.
let was: [number, string | null, boolean] = [0, null, false]
onChange(() => {
  const [project, file, dirty] = was
  was = [projectNo, state.file ?? null, state.dirty]
  if (was[0] !== project || was[1] !== file || (dirty && !state.dirty)) void loadRecent()
})
async function forget(r: Recent) {
  const said = await ask(`project.recent_remove ${q(r.file)}`).catch(() => undefined)
  if (said?.ok) recent = said.data?.songs ?? []
}

/** For the project menu. Two of one name are told apart by their folder, and if that has one name too, by its
 *  drive, or by the folder it is in on the same one. The save box makes a folder of the song's own name: then it
 *  is the one around that, or every line said its name twice. */
export function recentItems(): Item[] {
  // As many as the menu has room for without a scroll bar. The touch layout's lines are higher.
  const list = others().slice(0, innerHeight < (document.documentElement.dataset.layout === 'touch' ? 880 : 620) ? 3 : 5)
  const last = (folder: string) => fileName(folder.replace(/[\\/]+$/, ''))
  const home = (r: Recent) => (last(r.folder).toLowerCase() === r.name.toLowerCase() ? parentOf(r.folder) : r.folder)
  const inside = (r: Recent) => last(home(r)) || home(r)
  const drive = (r: Recent) => /^([a-z]:|[\\/]{2}[^\\/]+[\\/][^\\/]+)/i.exec(r.folder)?.[0] ?? ''
  const alike = (of: (r: Recent) => string, a: Recent) => (b: Recent) => of(a).toLowerCase() === of(b).toLowerCase()
  const place = (r: Recent) => {
    const twins = list.filter((o) => o !== r && alike((s) => `${s.name}/${inside(s)}`, r)(o))
    if (!twins.length) return inside(r)
    // One lies loose beside the folder the other has to itself.
    if (twins.some((o) => samePath(home(o), home(r)))) return samePath(home(r), r.folder) ? inside(r) : `${inside(r)}\\${last(r.folder)}`
    if (twins.some(alike(drive, r))) return `${last(parentOf(home(r)))}\\${inside(r)}`
    return `${/^.:$/.test(drive(r)) ? drive(r) : `${drive(r)}:`} ${inside(r)}`
  }
  return list.length ? [{ head: 'Recent' }, ...list.map((r): Item => ({ label: r.name, small: place(r), title: r.file, action: () => void openRecent(r) }))] : []
}

let looking = false
/** Open a song from the list. It is looked for first: what follows ends a take and may save, and neither
 *  may happen for a song that is not there. `box`: the Open box, which has asked already; `dropped`: its answer. */
async function openRecent(r: Recent, dropped?: boolean, box?: HTMLElement): Promise<boolean> {
  if (looking) return false
  if (opening()) { toast('info', 'Not opened', 'Another project is opening. Try again once it is there.'); return false }
  looking = true
  const project = projectNo, slow = setTimeout(() => toast('info', `Looking for ${r.name}…`), 500)
  let found: Reply | undefined
  try {
    found = has('ui.there') ? await ask(`ui.there ${q(r.file)}`).catch(() => undefined) : undefined
    clearTimeout(slow)
    // Not in place of what was opened meanwhile.
    if (!box) await layerFree()
  } finally {
    clearTimeout(slow)
    looking = false
  }
  if (project !== projectNo || (box && !box.isConnected)) return false
  if (found?.ok && found.data.state !== 'there') return notThere(r, found.data.state, found.data.folder, dropped)
  return (dropped !== undefined || (await confirmUnsaved())) && openFile(r.file, dropped)
}

/** One box that says what was found, and what can be done. The open song stays as it is. */
async function notThere(r: Recent, found: 'gone' | 'silent', folder: boolean, dropped?: boolean): Promise<boolean> {
  const kept: Version[] = folder ? (await ask(`project.versions ${q(r.file)}`).catch(() => undefined))?.data?.versions ?? [] : []
  const [title, text] = found === 'silent' ? [`${r.folder} does not answer`, 'The drive or the network share did not answer within 3 seconds. The song that is open was left as it is.']
    : folder ? [`'${r.name}' is not where it was`, `It was in ${r.folder}. It may have been moved, renamed or deleted.`]
    : [`The folder of '${r.name}' is not there`, `${r.folder}. If it is on a drive that is not plugged in, plug it in and try again.`]
  const answers: [string, string][] = [...(folder ? [['look', 'Look for it…']] as [string, string][] : []), ...(kept.length ? [['kept', 'Earlier versions…']] as [string, string][] : []), ['forget', 'Remove from the list']]
  const a = await choose(title, `<p style="margin:0;color:var(--text-dim)">${esc(text)}</p>`, answers)
  if (a === 'forget') await forget(r)
  const agreed = async () => dropped !== undefined || confirmUnsaved()
  if (a === 'kept' && await agreed()) {
    listVersions(`Earlier versions of ${r.name}`, 'What the song was at earlier saves. One opened here is a copy: save it under a name of its own to keep it.', kept, r.folder, dropped ?? state.dirty, () => openRecent(r))
  }
  if (a !== 'look') return false
  const file = await pickProject(r.folder)
  if (!file || !(await agreed()) || !(await openFile(file, dropped))) return false
  // It is this one, so its old line goes.
  if (fileName(file).toLowerCase() === fileName(r.file).toLowerCase() && !samePath(file, r.file)) await forget(r)
  return true
}

/** The rows in the Open box, under its input. The little x is the one place where a line is taken off on purpose. */
export function recentRows(host: HTMLElement, dropped: boolean) {
  const list = others().slice(0, 12), box = host.querySelector<HTMLElement>('.recent')!
  box.parentElement!.hidden = !list.length
  const date = (at: string) => { const d = new Date(at.replace(' ', 'T')); return Number.isNaN(+d) ? '' : d.toLocaleDateString(undefined, { dateStyle: 'medium' }) }
  box.innerHTML = list.map((r) => `<div><button data-open title="${esc(r.file)}"><b>${esc(r.name)}</b><small><bdi>${esc(r.folder)}</bdi></small><time>${esc(date(r.at))}</time></button><button class="btn icon" data-drop title="Remove from this list. The song itself is not touched.">${icon.close}</button></div>`).join('')
  box.querySelectorAll<HTMLButtonElement>('[data-open]').forEach((b, i) => (b.onclick = async (e) => {
    if (e.detail < 2 && await openRecent(list[i], dropped, host) && host.isConnected) closeLayer()
  }))
  box.querySelectorAll<HTMLButtonElement>('[data-drop]').forEach((b, i) => (b.onclick = async () => { await forget(list[i]); if (host.isConnected) recentRows(host, dropped) }))
}

// ------------------------------------------------------------------ MIDI files
/** What `midi.place` answered, for the message at the end. */
export interface Placed { name: string; created: number[]; tracks: number[]; notes: number; silent: number; tempo: Taken<number>; signature: Taken<[number, number]>; bends: number; unended: number }
interface Taken<T> { file: T | null; taken: boolean; changes: number }

/** Put one MIDI file into the song, or say why not. `step`: runs a command as part of the same undo
 *  step. A file with one part goes onto `target`, if it is free there; `after`: behind its last clip. One
 *  with several parts then goes to the start of the song, on tracks of its own. `null`: another project is there. */
export async function importMidi(path: string, target: number | null, at: number, after: boolean, step: (line: string, handles?: 'all') => Promise<Reply | undefined>, gone: () => boolean): Promise<{ placed?: Placed; damaged?: string; refused?: string } | null> {
  const why = (r: Reply | undefined) => ({ refused: r ? `${r.title}. ${r.message} (${r.code})` : 'no answer' })
  const [m] = await run(`midi.import ${q(path)}`, { handles: 'all' })
  if (gone()) return null
  if (!m?.ok) return why(m)
  const onto = m.data.parts.length === 1 && track(target) ? target : null
  if (after) at = onto === null ? 0 : Math.max(0, ...state.project.clips.filter((c) => c.track === onto).map((c) => (c.start + c.length) / PPQ))
  const r = await step(`midi.place ${q(m.data.source)} --at ${beats(Math.round(at * PPQ))}${onto === null ? '' : ` --track #${onto}`}`, 'all')
  if (gone()) return null
  return r?.ok ? { placed: { ...r.data, name: fileName(path) }, damaged: m.data.damaged ?? undefined } : why(r)
}

const num = (n: number) => n.toLocaleString('en-US')
const many = (n: number, one: string) => `${num(n)} ${one}${n === 1 ? '' : 's'}`
/** One message for all the MIDI files of a lot: what came in, and what the person needs next. */
export function sayMidi(all: Placed[]) {
  if (!all.length) return
  const sum = (of: (p: Placed) => number) => all.reduce((n, p) => n + of(p), 0)
  const added = sum((p) => p.tracks.length), notes = many(sum((p) => p.notes), 'note')
  const silent = !sum((p) => p.silent) ? '' : added > 1 ? 'The new tracks have no instrument yet, so they are silent: choose one in a track\'s wrench menu.'
    : `${added ? 'The new track' : 'It'} has no instrument yet, so it is silent: choose one in its wrench menu.`
  const left = (p: Placed) => [
    p.tempo.file !== null && !p.tempo.taken && p.tempo.file !== state.project.tempo_bpm ? `The file is at ${p.tempo.file} BPM; this song stays at ${state.project.tempo_bpm} BPM.` : '',
    p.signature.file && !p.signature.taken && p.signature.file.join('/') !== state.project.time_signature.join('/') ? `The file is in ${p.signature.file.join('/')}; this song stays in ${state.project.time_signature.join('/')}.` : '',
    p.tempo.changes ? `Its tempo changes ${p.tempo.changes === 1 ? 'once' : many(p.tempo.changes, 'time')}; the song keeps one tempo.` : '',
    p.signature.changes ? 'Its time signature changes; the song keeps one.' : '',
    p.bends ? 'Pitch bends were left out.' : '',
    p.unended ? `${many(p.unended, 'note')} had no end and last${p.unended === 1 ? 's' : ''} to the end of ${p.unended === 1 ? 'its' : 'their'} track.` : '',
  ].filter(Boolean)
  const on = new Set(all.flatMap((p) => p.created.map((id) => clip(id)?.track)))
  if (all.length > 1) return toast('info', `Imported ${all.length} MIDI files`, [`${many(on.size, 'track')}, ${notes}.`, silent, all.some((p) => left(p).length) ? 'The console says what was left out.' : ''].filter(Boolean).join(' '))
  // They are taken by an untouched song only: 120 BPM and 4/4 are what it had.
  const [p] = all, bpm = p.tempo.taken && p.tempo.file !== 120, meter = p.signature.taken ? p.signature.file!.join('/') : '4/4'
  const taken = [bpm ? `${p.tempo.file} BPM` : '', meter === '4/4' ? '' : meter].filter(Boolean).join(' and ')
  toast('info', `Imported ${p.name}`, [
    added ? `${many(added, 'track')}, ${notes}.` : `${notes} on '${track([...on][0] ?? null)?.name}'.`,
    taken ? `${bpm ? 'Tempo ' : ''}${taken} taken from the file.` : '', silent, ...left(p),
  ].filter(Boolean).join(' '))
}
