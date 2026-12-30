// Menus and dialogs: project menu, track menu, settings (one page), export, plugin picker,
// open/save. One level deep, never nested (05-gui-design-brief.md).
import { audioHtml, onDevices, refreshDevices, wireAudio } from './devices'
import { has } from './commands'
import { beats, exec, exportProgress, PPQ, q, type Reply } from './engine'
import { recentRows, show as showFile, SHOW } from './files'
import { icon } from './icons'
import { sayLost } from './instruments'
import { ask, esc, fileName, imports, keep, kept, onProject, opening, projectNo, reach, run, sayMissing, state, toast, ui, unpressed } from './store'
import { refreshPalette } from './timeline'
import { stopNow, tp } from './transport'
import { applyLayout, applyLook, applySize, currentLayout, currentSize, LAYOUTS, prefs, SIZES } from './layout'

const layer = document.getElementById('layer')!, app = document.getElementById('app')!
/** A name or a number half typed on the page is taken now, as by a click elsewhere: once the page is
 *  out of reach its text box gets no more keys, and no word that it lost them. */
function takeTyped() {
  if (document.activeElement instanceof HTMLElement && app.contains(document.activeElement)) document.activeElement.blur()
}
/** Put these over the page, or take away what is there. The page behind is out of reach meanwhile,
 *  for Tab and Enter too: a button behind a question used to answer to them (2026-12-22). */
function cover(over: HTMLElement[] = [], bar = false) {
  // Who gets about with Tab is back at the button this came from, not at the start of the page.
  if (over.length && !layerOpen()) cameFrom = app.querySelector<HTMLElement>('button:focus-visible')
  if (over.length) takeTyped()
  layer.replaceChildren(...over)
  reach(over.length > 0, bar)
  if (!over.length) { cameFrom?.focus({ preventScroll: true }); cameFrom = null }
}
let cameFrom: HTMLElement | null = null
/** Close the open menu or dialog. Not while an export runs, or a save that copies: its dialog says how far
 *  it is, and is the way to stop it. */
export const closeLayer = () => { if (!exporting) cover() }
export const layerOpen = () => layer.childElementCount > 0
/** When no menu or dialog is open: for a question that comes up by itself, which must not take away
 *  what the person is busy with. What a dialog leads to as it closes (another dialog, another project)
 *  goes first: whoever waits here looks at `projectNo` again afterwards. */
export async function layerFree() {
  do {
    if (layerOpen()) await new Promise<void>((free) => new MutationObserver((_, o) => { if (!layerOpen()) { o.disconnect(); free() } }).observe(layer, { childList: true }))
    await new Promise((r) => setTimeout(r, opening() ? 50 : 0))
  } while (layerOpen() || opening())
}
/** Wait for this, but not for ever: a plugin or a driver that hangs must not keep the window open. */
export const atMost = (ms: number, work: Promise<unknown>) => Promise.race([work, new Promise((r) => setTimeout(r, ms))])
const PATIENCE = 5000

/** A menu line. `on`: the current choice (ticked). `level`: how loud it is just now, 0 to 1, shown as
 *  a small bar while the menu is open. `head`: a small heading over a group: menus stay one level
 *  deep (05-gui-design-brief.md), so a group is headed, not nested. */
export type Item = { label: string; kbd?: string; small?: string; action: () => void; disabled?: boolean; danger?: boolean; on?: boolean; title?: string; level?: () => number } | 'sep' | { head: string }

export function menu(at: { x: number; y: number }, items: Item[]) {
  closeLayer()
  const scrim = document.createElement('div')
  scrim.style.cssText = 'position:fixed;inset:0'
  scrim.onpointerdown = closeLayer
  const m = document.createElement('div')
  m.className = 'menu'
  m.setAttribute('role', 'menu')
  const bars: (() => void)[] = []
  for (const it of items) {
    if (it === 'sep') { m.appendChild(document.createElement('hr')); continue }
    if ('head' in it) { const h = document.createElement('div'); h.className = 'head'; h.textContent = it.head; m.appendChild(h); continue }
    const b = document.createElement('button')
    b.setAttribute('role', it.on === undefined ? 'menuitem' : 'menuitemradio')
    if (it.on !== undefined) b.ariaChecked = String(it.on)
    b.disabled = !!it.disabled
    if (it.danger) b.className = 'danger'
    if (it.on) b.classList.add('on')
    // A long one is cut (style.css), the name of a plugin or a sound card perhaps.
    if (it.title || it.label.length > 30) b.title = it.title ?? it.label
    b.innerHTML = `<span>${esc(it.label)}</span>${it.level ? '<i class="lvl"><i></i></i>' : ''}${it.kbd ? `<kbd>${esc(it.kbd)}</kbd>` : it.small ? `<small>${esc(it.small)}</small>` : ''}`
    const level = it.level
    if (level) bars.push(() => { b.querySelector<HTMLElement>('.lvl i')!.style.transform = `scaleX(${level()})` })
    b.onclick = () => { closeLayer(); it.action() }
    m.appendChild(b)
  }
  cover([scrim, m])
  // The arrows go through it. It has the keys itself and not its first line, so that a Space meant
  // for the song chooses nothing.
  m.tabIndex = -1
  m.focus({ preventScroll: true })
  m.onkeydown = (e) => {
    const lines = [...m.querySelectorAll<HTMLButtonElement>('button:not(:disabled)')], at = lines.indexOf(document.activeElement as HTMLButtonElement)
    const to = e.key === 'ArrowDown' ? at + 1 : e.key === 'ArrowUp' ? (at < 0 ? -1 : at - 1) : e.key === 'Home' ? 0 : e.key === 'End' ? -1 : null
    if (to === null || !lines.length) return
    e.preventDefault()
    lines.at(to % lines.length)!.focus()
  }
  if (bars.length) {
    const t = setInterval(() => { if (m.isConnected) bars.forEach((f) => f()); else clearInterval(t) }, 100)
  }
  // Its real size: it opens a little smaller than it is, and a long one ended below the window.
  m.style.left = `${Math.max(8, Math.min(at.x, innerWidth - m.offsetWidth - 8))}px`
  m.style.top = `${Math.max(8, Math.min(at.y, innerHeight - m.offsetHeight - 8))}px`
}
// In another window size its place is another one: it closes, as Windows' own menus do.
addEventListener('resize', () => { if (layer.querySelector('.menu')) closeLayer() })

export function dialog(title: string, html: string, opts: { wide?: boolean; footer?: string; tag?: string; /** The top bar stays in reach. */ bar?: boolean } = {}): HTMLElement {
  closeLayer()
  const scrim = document.createElement('div')
  scrim.className = `scrim${opts.bar ? ' below' : ''}`
  // Not the second click of a double-click: that was for the button that opened it, the gear for example.
  scrim.onmousedown = (e) => { if (e.detail < 2) closeLayer() }
  const d = document.createElement('div')
  d.className = 'dialog' + (opts.wide ? ' wide' : '')
  d.innerHTML = `<header><h2>${esc(title)}</h2>${opts.tag ?? ''}<button class="btn icon" data-close title="Close (Esc)">${icon.close}</button></header>${html}${opts.footer ? `<footer>${opts.footer}</footer>` : ''}`
  d.setAttribute('role', 'dialog')
  d.ariaModal = 'true'
  d.ariaLabel = title
  d.querySelectorAll<HTMLElement>('[data-close]').forEach((b) => (b.onclick = closeLayer))
  cover([scrim, d], opts.bar)
  return d
}
/** For a button that comes to lie, or changes its meaning, right under the pointer: the second click of a
 *  double-click was for what was there before. On "Delete" it hit the question's "Delete it", and on Save and
 *  Export the "Replace it" that nobody had read yet (until 2026-12-29). (Enter and Space count as no click.) */
const once = (f: () => unknown) => (e: MouseEvent) => { if (e.detail < 2) void f() }

// ------------------------------------------------------------------ open / save
// Like most programs (D-042): work first, choose where to save later. Nothing asks for a folder
// until Save; New, Open and closing the window ask Save, Don't save or Cancel when there are
// unsaved changes; every folder and file is chosen with the system's own picker (Browse).

let picking = false
/** Ask the system's own picker (Explorer's on Windows). Null if the person cancelled, or if one is
 *  open already: a second quick click on Browse asks for nothing. */
async function pick(what: string, title: string, start?: string | null): Promise<any> {
  if (picking) return null
  picking = true
  try {
    const [r] = await run(`ui.pick_${what} --title ${q(title)}${start ? ` --start ${q(start)}` : ''}`, { quiet: true })
    return r?.ok ? r.data : null
  } finally {
    picking = false
  }
}
export const pickFolder = async (title: string, start?: string | null): Promise<string | null> => (await pick('folder', title, start))?.folder ?? null
/** Showing project files (D-046). */
export const pickProject = async (start?: string | null): Promise<string | null> => (await pick('files --project', 'Open a project', start))?.files?.[0] ?? null
/** Showing audio and MIDI files. */
export const pickFiles = async (title: string, start?: string | null): Promise<string[]> => (await pick('files', title, start))?.files ?? []
/** Where to write a file, and under which name. Windows itself asks before a file that is there
 *  already is chosen. */
const pickSave = async (title: string, name: string, start?: string | null): Promise<string | null> => (await pick(`save --name ${q(name)}`, title, start))?.file ?? null

const PLACE = 'crucible.place'
/** The folder projects were last saved in or opened from, remembered on this computer. */
const lastPlace = () => { try { return localStorage.getItem(PLACE) ?? '' } catch { return '' } }
const rememberPlace = (p: string) => { try { localStorage.setItem(PLACE, p) } catch { /* private mode: not remembered */ } }
const trimSlash = (p: string) => (/^[A-Za-z]:[\\/]?$|^[\\/]+$/.test(p) ? p : p.replace(/[\\/]+$/, ''))
export const parentOf = (p: string) => trimSlash(trimSlash(p).replace(/[^\\/]*$/, ''))
const joinPath = (dir: string, name: string) => (/[\\/]$/.test(dir) ? dir : dir + (dir.includes('/') && !dir.includes('\\') ? '/' : '\\')) + name
const unquote = (v: string) => v.trim().replace(/^"(.*)"$/, '$1')
/** C:\..., \\server\share\... or /...: anything else would land wherever the program started. */
const isFull = (p: string) => /^([A-Za-z]:[\\/]|\\\\|\/)/.test(p)

/** What went wrong, for a line in a dialog: some messages are a path and nothing else. */
const inWords = (r: Reply) => `${r.title}. ${r.message} (${r.code})`

/** Run this command from its dialog: how far it is and a way to stop it, and everything else out of
 *  reach. `far`: that in words, for the part that is done and the whole. */
async function runShown(d: HTMLElement, line: string, far: (done: number, total: number) => string) {
  const $ = <T extends HTMLElement = HTMLElement>(s: string) => d.querySelector<T>(s)!
  let stopping = false
  const footer = $('footer'), was = [...footer.children], content = $('.content')
  footer.innerHTML = '<div class="bar"><i></i></div><span class="pct">Getting ready…</span><button class="btn solid" data-stop>Cancel</button>'
  const stop = () => { stopping = true; $('.pct').textContent = 'Stopping…' }
  $('[data-stop]').onclick = once(stop) // where Export or Save was
  d.classList.add('running')
  content.inert = true
  const over = run(line, { handles: 'all' })
  exporting = { stop, over }
  const asking = setInterval(async () => {
    const at = await exportProgress(stopping).catch(() => null)
    if (!exporting || !at?.total || stopping) return
    $('.bar i').style.transform = `scaleX(${Math.min(1, at.done / at.total)})`
    $('.pct').textContent = far(at.done, at.total)
  }, 100)
  const [r] = await over
  clearInterval(asking)
  exporting = null
  d.classList.remove('running')
  content.inert = false
  footer.replaceChildren(...was)
  return r
}

/** Save the project somewhere new: a name, and the folder to put it in. Resolves true once saved.
 *  `why`: what is wrong with the place it was in, when that brought the person here. No place is offered
 *  then: it would be that one, and one key more would make the folder again that is gone. */
export function saveAs(why = ''): Promise<boolean> {
  return new Promise((resolve) => {
    let saved = false, busy = false
    /** The project file the person has agreed to replace. */
    let agreed = ''
    const name0 = /^(Untitled|…)$/.test(state.project.name) ? 'My Song' : state.project.name
    const d = dialog('Save project as', `<div class="content">${why ? `<div class="sub bad">${esc(why)}</div>` : ''}
        <label class="row"><span>Name</span><input class="input" data-name spellcheck="false" value="${esc(name0)}"></label>
        <div class="row"><span>Save in</span><div class="pick"><input class="input" data-in spellcheck="false" placeholder="Choose a folder with Browse" value="${esc(why ? '' : state.folder ? parentOf(state.folder) : lastPlace())}"><button class="btn solid" data-browse>Browse…</button></div></div>
        <label class="row"><span></span><span class="sub"><input type="checkbox" data-copy> Copy its audio files into the project's folder</span></label>
        <div class="row"><span></span><div class="sub" data-where></div></div>
      </div>`, { footer: '<button class="btn" data-close>Cancel</button><button class="btn primary" data-go>Save</button>' })
    const name = d.querySelector<HTMLInputElement>('[data-name]')!, place = d.querySelector<HTMLInputElement>('[data-in]')!, where = d.querySelector<HTMLElement>('[data-where]')!
    const copy = d.querySelector<HTMLInputElement>('[data-copy]')!
    // Typed with its ending it is the same name: it became Song.crucible\Song.crucible.crucible.
    const called = () => name.value.trim().replace(/\.crucible$/i, '').trim()
    const target = () => (called() && place.value.trim() ? joinPath(unquote(place.value), called()) : '')
    // The file's name is the project's name (D-046): one command sets the folder and the name.
    const file = () => joinPath(target(), `${called()}.crucible`)
    const save = d.querySelector<HTMLButtonElement>('[data-go]')!
    // Audio is used where it is (D-049); copying it in is for taking the project to another PC.
    const show = (problem = '') => {
      const audio = copy.checked ? 'with copies of its audio files beside it, so the folder can go to another PC whole' : 'its audio files stay where they are'
      save.textContent = agreed && agreed === file() ? 'Replace it' : 'Save'
      where.classList.toggle('bad', !!problem)
      where.textContent = problem || (target() ? `Makes the folder ${target()} with ${called()}.crucible in it; ${audio}.` : `A project is one .crucible file; ${audio}.`)
    }
    show()
    name.oninput = place.oninput = copy.onchange = () => show()
    name.focus(); name.select()
    const browse = async () => {
      const f = await pickFolder('Save the project in', unquote(place.value) || lastPlace() || null)
      if (f) { place.value = f; show() }
    }
    d.querySelector<HTMLButtonElement>('[data-browse]')!.onclick = browse
    const go = async () => {
      if (busy) return
      busy = true
      try {
        // No folder chosen yet: Save opens the picker, as a person expects.
        if (called() && !place.value.trim()) await browse()
        const to = target()
        if (!to) return (called() ? place : name).focus()
        // The one thing the engine cannot see: "AC/DC" would be a folder AC with a project DC in it.
        if (/[\\/]/.test(name.value)) { name.focus(); return show('A name cannot contain / or \\. Choose another one.') }
        if (!isFull(to)) { place.focus(); return show('Choose the folder with Browse, or type its full path, for example C:\\Music.') }
        const line = `project.save ${q(file())}${copy.checked ? ' --copy-audio' : ''}${agreed === file() ? ' --replace' : ''}`
        // Onto a stick the copies take minutes.
        const r = copy.checked ? await runShown(d, line, (done, all) => `Copying its audio files: ${done + 1} of ${all}`) : (await run(line, { handles: 'all' }))[0]
        if (copy.checked) name.focus()
        if (r?.data?.cancelled) return show('Stopped. Nothing was saved, and no copies are left behind.')
        if (r?.code === 'E5029' || r?.code === 'E5032') {
          agreed = file()
          return show(r.code === 'E5029' ? `Another project named ${called()} is already there. Replace it, or choose another name.`
            : `${called()} was saved by another computer or program since you opened it here. Replace that version, or choose another name.`)
        }
        // What is wrong stays beside the fields until it is put right.
        if (!r?.ok) return show(r ? inWords(r) : 'The project could not be saved.')
        rememberPlace(r.data?.temporary ? '' : parentOf(to))
        saved = whole(r)
        if (d.isConnected) closeLayer()
        toast('info', r.text?.split('\n')[0] ?? 'Saved')
        // Its old folder is gone, and not every recording was found again here: that is said now.
        if (why) sayMissing()
      } finally {
        busy = false
      }
    }
    save.onclick = once(go)
    // Not a held Enter: its repeat would answer "Replace it" before the question was read.
    for (const el of [name, place]) el.onkeydown = (e) => { if (e.key === 'Enter' && !e.repeat) go(); if (e.key === 'Escape') closeLayer(); e.stopPropagation() }
    new MutationObserver((_, o) => { if (!d.isConnected) { o.disconnect(); resolve(saved) } }).observe(layer, { childList: true })
  })
}

/** How many saves left something out. */
let partly = 0
/** Say what a save left out. False if it did: closing now would lose that. */
function whole(r: Reply): boolean {
  const lost: string[] = r.data?.problems ?? [], notes: string[] = r.data?.notes ?? []
  // The project itself is saved: worth a word, no reason to stay.
  if (notes.length) toast('info', 'Saved', notes.join(' '))
  if (!lost.length) return true
  partly++
  toast('error', 'Saved, but not all of it', lost.slice(0, 3).join(' ') + (lost.length > 3 ? ` And ${lost.length - 3} more: the console names them.` : ''))
  return false
}

/** Save (Ctrl+S): straight to the project's folder, or ask where the first time. Asked for again
 *  while it is still at it, it is the same save. */
let saving: Promise<boolean> | null = null
export const save = (): Promise<boolean> => (saving ??= saveNow().finally(() => { saving = null }))
async function saveNow(): Promise<boolean> {
  // Files being imported belong to it, so it waits for them; then for whatever was opened meanwhile.
  if (imports.busy()) {
    const project = projectNo
    toast('info', 'Saving waits for the import', 'The project is saved once its files are in.')
    await imports.over()
    await layerFree()
    if (project !== projectNo) return false
  }
  if (!state.folder) return saveAs()
  const [r] = await run('project.save', { handles: ['E5009', 'E5029', 'E5032', 'E5033'] })
  // Its folder is gone: a stick pulled out, a folder renamed. Or its file cannot be written: marked
  // read-only, a full disk. The song is still here.
  if (r?.code === 'E5033') return saveAs(`${r.message} Nothing is lost: choose where to save the project now.`)
  if (r?.code === 'E5009') return saveAs(`${inWords(r)}. Nothing is lost: put that right and save again, or choose another place for it here.`)
  const theirs = r?.code === 'E5032' // saved by another computer meanwhile
  if (!theirs && r?.code !== 'E5029') return !!r?.ok && whole(r)
  // The other one: it was renamed to the name of another project in the same folder.
  const a = await choose(theirs ? `Replace the newer ${state.project.name}?` : `Replace the other ${state.project.name}?`,
    `<p style="margin:0;color:var(--text-dim)">${theirs ? `${esc(state.project.name)} was saved by another computer or program since you opened it here. Replacing it loses what was changed there; Save as keeps both.`
      : `Another project named ${esc(state.project.name)} is already in ${esc(state.folder)}. Replacing it cannot be undone.`}</p>`,
    [['other', 'Save as…'], ['replace', 'Replace it']])
  if (a === 'replace') { const [r] = await run('project.save --replace'); return !!r?.ok && whole(r) }
  return a === 'other' && saveAs()
}

/** Before the project is replaced or the window closes: with unsaved changes, ask Save, Don't
 *  save or Cancel. True when it is fine to go on. */
export async function confirmUnsaved(): Promise<boolean> {
  takeTyped()
  // A take under way becomes a clip first, so the question is about it too.
  if (tp.recording) await atMost(PATIENCE, stopNow())
  // What this window knows can be a moment old (a knob just turned in a plugin's own window), so the
  // engine is asked. One too busy to answer, and files still being imported, count as unsaved.
  const known = await Promise.race([ask('project.info').then((r) => !!r?.ok, () => false), new Promise<boolean>((r) => setTimeout(r, 1500, false))])
  if (known && !state.dirty && !imports.busy()) return true
  const a = await choose(`Save changes to ${state.project.name}?`,
    `<p style="margin:0;color:var(--text-dim)">${state.folder ? `In ${esc(state.folder)}.` : 'This project has not been saved yet.'} Changes that are not saved are lost.</p>`,
    [['save', 'Save'], ['discard', 'Don’t save']])
  if (a !== 'save') return a === 'discard'
  const before = partly, ok = await save()
  // An instrument that never gives its settings would hold the person here for ever.
  if (partly > before) toast('info', 'The project is still open', 'Not all of it was saved. To go on without that part, choose Don’t save.')
  return ok
}

export async function newProject() {
  if (await confirmUnsaved()) await run('project.new --discard')
}

/** Open a project file: chosen in the dialog, dropped on the window, or the one the program was
 *  started with. Ask `confirmUnsaved` first; `dropped`: what is unsaved after it goes, by the person's
 *  own answer. */
export async function openFile(path: string, dropped = state.dirty): Promise<boolean> {
  const [r] = await run(`project.open ${q(path)}${dropped ? ' --discard' : ''}`, { handles: ['E5006', 'E5007'] })
  // Changed since the question, in a plugin's own window: nobody was asked about that yet.
  if (r?.code === 'E5006') return (await confirmUnsaved()) && openFile(path)
  // Damaged by a power cut or a sync program, or gone: what it held at earlier saves is still here.
  if (r?.code === 'E5007') {
    const kept = await ask(`project.versions ${q(path)}`).catch(() => undefined), list: Version[] = kept?.data?.versions ?? []
    if (list.length) listVersions(`${fileName(path).replace(/\.crucible$/i, '')} could not be opened`, `${r.message}. Open one as a copy, and save it under the old name to put the song right.`, list, parentOf(path), dropped, () => openFile(path))
    else toast('error', r.title ?? 'The project could not be opened', r.message, r.code)
  }
  if (r?.ok) opened(r, state.folder)
  return !!r?.ok
}
/** What there is to say about a project that has just come up. `folder`: the project's own, whose
 *  neighbourhood is where the next one is looked for and saved. A copy of an earlier version has none,
 *  and the one it lies in is hidden: Save as would put the song in there. Nor is a temporary one a place.
 *  `what`: said instead of the reply's first line, which names that hidden file. */
function opened(r: Reply, folder: string | null, what?: string) {
  if (folder && !r.data?.temporary) rememberPlace(parentOf(folder))
  const lines = (r.text ?? 'Opened').split('\n'), { recovered = 0, pending = 0, take = null } = r.data ?? {}
  toast('info', what ?? lines[0])
  // The rest used to be in the console only (2026-12-22).
  const say: Record<string, string> = { E4007: 'An instrument starts with its default settings', W4006: 'An instrument did not take its saved settings', W5010: 'Changes from an earlier crash were left out', W5035: 'Some audio is only online' }
  if (take) toast('info', 'A take came back', `${take} Save to keep it.`)
  if (r.data?.temporary) toast('error', 'This project is in a temporary folder', folder ? 'Windows clears that folder away. Save it in another one with Save as to keep it.' : 'It was opened out of a ZIP file or a mail, and Windows clears that folder away. Save asks where to keep it.')
  const partly = pending > recovered
  for (const l of lines) if (say[l.slice(0, 5)] && !(partly && l.startsWith('W5010'))) toast('error', say[l.slice(0, 5)], l.slice(7), l.slice(0, 5))
  sayMissing()
  // Found by the file's version, not by its place: they can be those of the project this is a copy of.
  const whose = r.data?.recovered_from ? ` They were made in ${r.data.recovered_from}, which is not there now.` : ''
  // One that was never saved: the first line has said it, and all of it are such changes.
  if (pending && !partly && r.data?.file) toast('info', `${pending} unsaved change${pending === 1 ? '' : 's'} came back`, `Crucible ended without saving the last time.${whose} Save to keep them, or undo them.`)
  else if (partly) {
    const why = lines.find((l) => l.startsWith('W5010'))?.slice(7) ?? ''
    const d = dialog('Not every unsaved change came back', `<div class="content"><p style="margin:0">Crucible ended without saving the last time. Of the ${pending} changes made after the last save, the first ${recovered} came back. The next one could not be made again, so it and what followed are missing.${esc(whose)}</p>
      <p style="margin:0;color:var(--text-dim)">Save to keep what came back, or undo it. The full list of changes is kept.</p>
      <p style="margin:0;color:var(--text-dim)">${esc(why)} (W5010)</p></div>`, { footer: '<button class="btn primary" data-close>OK</button>' })
    d.querySelector<HTMLButtonElement>('footer [data-close]')!.focus()
  }
}

/** When it was, in the person's own way of writing it. */
const when = (unix: number) => new Date(unix * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'medium' })
/** Rows with buttons, in a dialog. `act` gets the row's number and the button's `data-do`. One at a time:
 *  a song with big instruments takes its seconds to come, and a click on another row meanwhile dropped it
 *  again for good, a second one on the same row asked for it twice (until 2026-12-29). */
function listDialog(title: string, about: string, rows: [string, string][], buttons: [string, string][], act: (row: number, what: string) => unknown): HTMLElement {
  const d = dialog(title, `<div class="content"><div class="sub">${esc(about)}</div><div class="list">${rows.map(([name, small], i) =>
    `<div><span class="grow">${esc(name)}<br><small>${esc(small)}</small></span>${buttons.map(([k, label]) => `<button class="btn ${k === 'drop' ? 'danger' : 'solid'}" data-row="${i}" data-do="${k}">${esc(label)}</button>`).join('')}</div>`).join('')}</div></div>`,
    { footer: '<button class="btn" data-close>Close</button>' })
  const all = d.querySelectorAll<HTMLButtonElement>('[data-do]')
  all.forEach((b) => (b.onclick = once(async () => {
    all.forEach((x) => (x.disabled = true))
    try { await act(+b.dataset.row!, b.dataset.do!) } finally {
      all.forEach((x) => (x.disabled = false))
      if (d.isConnected) b.focus()
    }
  })))
  return d
}

export interface Version { file: string; saved_unix: number; size: number }
/** The copies of this project that earlier saves left. One opens as a project not saved yet, so
 *  looking at it changes neither the project nor the copy. Unsaved changes are asked about before the list
 *  is read: a save keeps one version more, and with that the last one in the list can go. */
export async function openVersions() {
  if (!(await confirmUnsaved())) return
  // Unsaved still: the answer was "Don't save".
  const folder = state.folder, dropped = state.dirty
  const r = await ask('project.versions'), list: Version[] = r?.ok ? r.data?.versions ?? [] : []
  if (!r?.ok) return toast('error', r?.title ?? 'The earlier versions could not be listed', r?.message ?? '', r?.code)
  if (!list.length) return toast('info', 'No earlier versions yet', 'Each save keeps the version before it.')
  listVersions(`Earlier versions of ${state.project.name}`, 'What the project was at earlier saves. One opened here is a copy: save it under a name of its own to keep it.', list, folder, dropped, openVersions)
}
/** `folder`: that of the project they are of. `again`: something was changed while the list was up, in a
 *  plugin's own window, and nobody was asked about that yet. */
export function listVersions(title: string, about: string, list: Version[], folder: string | null, dropped: boolean, again: () => unknown) {
  listDialog(title, about, list.map((v) => [when(v.saved_unix), `${Math.max(1, Math.round(v.size / 1024))} KB`]), [['open', 'Open a copy']],
    async (i) => {
      const [o] = await run(`project.open ${q(list[i].file)} --as-copy${dropped ? ' --discard' : ''}`, { handles: ['E5006'] })
      if (o?.code === 'E5006') return again()
      if (o?.ok) { closeLayer(); opened(o, folder, `Opened a copy of ${o.data?.name ?? 'the project'} as it was on ${when(list[i].saved_unix)}. Save it under a name of its own to keep it.`) }
    })
}

/** Songs that were never saved when Crucible last ended, by a crash or a power cut. */
interface Leftover { folder: string; name: string; changed_unix: number; changes: number }
export async function leftovers(): Promise<Leftover[]> {
  const r = has('project.unsaved') ? await ask('project.unsaved').catch(() => undefined) : undefined
  return r?.ok ? r.data?.unsaved ?? [] : []
}
export async function openLeftovers(quietly = false) {
  const list = await leftovers()
  if (!list.length) return quietly ? undefined : toast('info', 'Nothing to bring back', 'Every song from before was saved or closed.')
  const bring = async (u: Leftover): Promise<void> => {
    if (!(await confirmUnsaved())) return
    const [o] = await run(`project.recover ${q(u.folder)}${state.dirty ? ' --discard' : ''}`, { handles: ['E5006'] })
    // Changed since the question: nobody was asked about that yet.
    if (o?.code === 'E5006') return bring(u)
    if (o?.ok) { closeLayer(); opened(o, null) }
  }
  listDialog(list.length === 1 ? 'A song was never saved' : `${list.length} songs were never saved`, 'Crucible ended before these were saved. Bring one back, and save it to keep it.',
    list.map((u) => [u.name, `last changed ${when(u.changed_unix)}, ${u.changes} change${u.changes === 1 ? '' : 's'}`]), [['open', 'Bring it back'], ['drop', 'Delete']],
    async (i, what) => {
      const u = list[i]
      if (what === 'open') await bring(u)
      else if (await choose(`Delete ${u.name}?`, '<p style="margin:0;color:var(--text-dim)">It was never saved, so this cannot be undone.</p>', [['drop', 'Delete it']]) === 'drop') {
        await run(`project.forget ${q(u.folder)}`)
        await openLeftovers(true)
      }
    })
}

/** Play was refused: the output chosen in Settings is not connected. True: the system's default is
 *  the choice now. */
export async function useDefaultOutput(lost: string): Promise<boolean> {
  const a = await choose('The chosen output is not connected', `<p style="margin:0;color:var(--text-dim)">${esc(lost)} is chosen in Settings, Audio. Plug it in and press Play again, or use the system's default output from now on.</p>`, [['default', 'Use the system default']])
  if (a !== 'default') return false
  const [r] = await run('audio.output --device default', { quiet: true })
  await refreshDevices()
  return !!r?.ok
}

export async function openProject() {
  if (!(await confirmUnsaved())) return
  const dropped = state.dirty
  const d = dialog('Open project', `<div class="content">
      <div class="row"><span>Project</span><div class="pick"><input class="input" spellcheck="false" placeholder="Choose a .crucible file with Browse" value=""><button class="btn solid" data-browse>Browse…</button></div></div>
      <div class="row"><span></span><div class="sub">A project is one .crucible file; its audio files are used where they are. A project folder from before 0.0.6 opens too.</div></div>
      <div class="row" hidden><span>Recent</span><div class="recent"></div></div>
    </div>`, { footer: '<button class="btn" data-close>Cancel</button><button class="btn primary" data-go>Open</button>' })
  const input = d.querySelector('input')!
  input.focus()
  recentRows(d, dropped)
  let busy = false
  const go = async () => {
    const v = unquote(input.value)
    if (busy) return
    if (!v) return browse()
    busy = true
    if (await openFile(v, dropped) && d.isConnected) closeLayer()
    busy = false
  }
  const browse = async () => {
    const f = await pickProject((state.folder ? parentOf(state.folder) : lastPlace()) || null)
    if (f) { input.value = f; await go() }
  }
  d.querySelector<HTMLButtonElement>('[data-browse]')!.onclick = browse
  d.querySelector<HTMLButtonElement>('[data-go]')!.onclick = go
  input.onkeydown = (e) => { if (e.key === 'Enter') go(); if (e.key === 'Escape') closeLayer(); e.stopPropagation() }
}

/** Ask a question with a few answers. Resolves to the chosen answer's key, or null for Cancel,
 *  Escape or a click outside. */
export function choose(title: string, html: string, answers: [string, string][]): Promise<string | null> {
  return new Promise((resolve) => {
    let done = false
    const finish = (v: string | null) => { if (!done) { done = true; resolve(v) } }
    const d = dialog(title, `<div class="content">${html}</div>`, {
      footer: '<button class="btn" data-close>Cancel</button>' + answers.map(([k, label], i) => `<button class="btn ${i === 0 ? 'primary' : ''}" data-k="${esc(k)}">${esc(label)}</button>`).join(''),
    })
    d.querySelectorAll<HTMLButtonElement>('[data-k]').forEach((b) => (b.onclick = once(() => { closeLayer(); finish(b.dataset.k!) })))
    // Enter gives the first answer; a key held since before the question came does not.
    d.onkeydown = (e) => { if (e.repeat) e.preventDefault() }
    d.querySelector<HTMLButtonElement>('[data-k]')!.focus()
    // Closed any other way (Cancel, the X, Escape, a click outside): no answer.
    new MutationObserver((_, o) => { if (!d.isConnected) { o.disconnect(); finish(null) } }).observe(layer, { childList: true })
  })
}

/** The rate and the length in the message of an E5017, which has no other data. In its fixed last
 *  part: a file's name can hold "is 440 Hz" as well. */
export function rateIn(r: Reply): { rate: number; seconds: number } {
  const m = /^.* is (\d+) Hz, ([\d.]+) s long; the project is /s.exec(r.message ?? '')
  return { rate: +(m?.[1] ?? 0), seconds: +(m?.[2] ?? 0) }
}

/** A file or project at another rate: convert, or not. `files` are [name, rate, seconds]. */
export async function askConvert(files: [string, number, number][], to: number, why: 'import' | 'rate', projectEmpty = false): Promise<'convert' | 'project' | null> {
  const mb = Math.round(files.reduce((m, f) => m + f[2] * to * 2 * 4, 0) / 1_048_576)
  const list = files.slice(0, 4).map(([n, r]) => `<li>${esc(n)}: ${r / 1000} kHz</li>`).join('') + (files.length > 4 ? `<li>and ${files.length - 4} more</li>` : '')
  const up = files.some((f) => f[1] < to)
  const html = `<p style="margin:0">${why === 'import' ? 'This audio is at another sample rate than the project' : 'This project has audio at other sample rates'} (${to / 1000} kHz${why === 'rate' ? ', the new rate' : ''}):</p>
    <ul style="margin:8px 0;padding-left:20px">${list}</ul>
    <p style="margin:0;color:var(--text-dim)">Converting keeps the files exactly as they are and converts the sound while it plays, with a high-quality converter. It needs about ${mb} MB of memory while the project is open.${up ? ` Converting up to a higher rate adds no detail that the file does not have.` : ''}</p>`
  const answers: [string, string][] = [['convert', `Convert to ${to / 1000} kHz`]]
  if (why === 'import' && projectEmpty && files.length === 1 && RATES.includes(files[0][1])) answers.push(['project', `Set the project to ${files[0][1] / 1000} kHz`])
  return (await choose(why === 'import' ? 'Convert the sample rate?' : 'Convert audio to the new rate?', html, answers)) as 'convert' | 'project' | null
}

/** One text field, OK and Cancel. Calls done with the trimmed value if it changed. */
export function textPrompt(title: string, value: string, done: (v: string) => void) {
  const d = dialog(title, `<div class="content"><input class="input" value="${esc(value)}" spellcheck="false"></div>`, { footer: '<button class="btn" data-close>Cancel</button><button class="btn primary" data-go>OK</button>' })
  const input = d.querySelector('input')!
  input.focus(); input.select()
  const go = () => { const v = input.value.trim(); closeLayer(); if (v && v !== value) done(v) }
  d.querySelector<HTMLButtonElement>('[data-go]')!.onclick = go
  input.onkeydown = (e) => { e.stopPropagation(); if (e.key === 'Enter') go(); if (e.key === 'Escape') closeLayer() }
}

/** F9. The moment is logged at once, before any typing; words typed afterwards go in as a second
 *  line that says how long ago the moment was. Closing without typing keeps the first line. */
export function markPrompt() {
  const pressed = performance.now()
  run('mark', { quiet: true })
  // Not in place of a dialog that is open, with what was typed in it.
  if (layerOpen()) return toast('info', 'Marked in the log', 'Press F9 with no dialog open to add a note.')
  const d = dialog('Marked in the log', `<div class="content"><input class="input" placeholder="What did you notice? Enter adds it to the mark" spellcheck="false">
    <div class="sub" style="margin-top:8px">The time and the play position are already recorded. Send the log with Settings, Diagnostics, Create report file.</div></div>`,
    { footer: '<button class="btn" data-close>Close</button><button class="btn primary" data-go>Add note</button>' })
  const input = d.querySelector('input')!
  input.focus()
  const go = () => {
    const v = input.value.trim()
    closeLayer()
    if (v) run(`mark ${q(v)} --ago ${((performance.now() - pressed) / 1000).toFixed(1)}`, { quiet: true })
  }
  d.querySelector<HTMLButtonElement>('[data-go]')!.onclick = go
  input.onkeydown = (e) => { e.stopPropagation(); if (e.key === 'Enter') go(); if (e.key === 'Escape') closeLayer() }
}

// ------------------------------------------------------------------ export
/** Sample rates Export offers (the engine's EXPORT_RATES, D-045). */
const RATES = [44100, 48000, 88200, 96000, 176400, 192000]
const kHz = (r: number) => `${+(r / 1000).toFixed(1)} kHz`

/** Where this project was last exported to; another one starts from its own folder. */
let exportedTo = ''
onProject(() => { exportedTo = '' })
/** The export under way. It is stopped before the window closes. */
let exporting: { stop: () => void; over: Promise<unknown> } | null = null
export const exportRuns = () => exporting !== null
export async function stopExport() {
  if (!exporting) return
  exporting.stop()
  await atMost(PATIENCE, exporting.over)
  exporting = null
}

/** "Not in it: Bass and Keys (muted), Vox (not soloed)." or nothing. */
function leftOut(data: { left_out?: { track: number; name: string; why: string }[] } | undefined): string {
  const by = new Map<string, string[]>()
  for (const t of data?.left_out ?? []) by.set(t.why, [...(by.get(t.why) ?? []), t.name])
  return by.size ? `Not in it: ${[...by].map(([why, names]) => `${names.slice(0, 6).join(', ')}${names.length > 6 ? ` and ${names.length - 6} more` : ''} (${why})`).join('; ')}.` : ''
}

export function openExport(start: 'song' | 'marked' = 'song') {
  const p = state.project
  // Ranges in beats. Selection is the selected clips' span; marked is the marked part (D-045).
  const sel = state.project.clips.filter((c) => ui.selClips.has(c.id))
  const ranges: Record<string, [number, number] | null> = {
    song: null,
    selection: sel.length ? [Math.min(...sel.map((c) => c.start)) / PPQ, Math.max(...sel.map((c) => c.start + c.length)) / PPQ] : null,
    marked: ui.range ? [ui.range.start, ui.range.end] : null,
  }
  const first = start === 'marked' && ranges.marked ? 'marked' : 'song'
  const folder = exportedTo || state.folder || lastPlace()
  // The bit depth as the last time on this computer; the rate is the project's own. The format is not
  // remembered: one MP3 for a friend, and the next master would be an MP3 as well.
  const last = kept('export', { bits: '24', dither: true })
  if (!['16', '24', '32f'].includes(last.bits)) last.bits = '24'
  const rates = RATES.filter((r) => r === p.sample_rate || ![88200, 176400].includes(r))
  const d = dialog('Export', `<div class="content">
      <div class="row"><span>Format</span><div class="seg" data-g="fmt"><button data-v="wav" class="on">WAV</button><button data-v="mp3" title="320 kbps, LAME at its best quality. Smaller, for listening; not lossless">MP3</button></div></div>
      <div class="row" data-bitsrow><span>Bit depth</span><div class="seg" data-g="bits"><button data-v="16" class="${last.bits === '16' ? 'on' : ''}">16-bit</button><button data-v="24" class="${last.bits === '24' ? 'on' : ''}">24-bit</button><button data-v="32f" class="${last.bits === '32f' ? 'on' : ''}" title="For files that will be worked on further: nothing above full scale is clipped">32-bit float</button></div></div>
      <div class="row"><span>Sample rate</span><div class="seg" data-g="rate">${rates.map((r) => `<button data-v="${r}" class="${r === p.sample_rate ? 'on' : ''}" title="${r === p.sample_rate ? 'The project rate: no conversion' : 'Converted from the project rate'}">${kHz(r)}</button>`).join('')}</div></div>
      <div class="row"><span>Range</span><div class="seg" data-g="range"><button data-v="song" class="${first === 'song' ? 'on' : ''}">Whole song</button><button data-v="selection" title="${ranges.selection ? 'From the start of the first selected clip to the end of the last: everything that is heard then, not these clips alone' : 'No clips selected'}" ${ranges.selection ? '' : 'disabled'}>Time of the clips</button><button data-v="marked" class="${first === 'marked' ? 'on' : ''}" title="${ranges.marked ? 'Everything that is heard then, on every track' : 'Nothing marked: drag in a clip to mark part of it'}" ${ranges.marked ? '' : 'disabled'}>Marked part</button></div></div>
      <div class="row" data-left hidden><span></span><div class="sub bad"></div></div>
      <div class="row"><span>Dither</span><label style="color:var(--text-dim)" data-dither>Off: 24-bit needs none</label></div>
      <div class="row"><span>File</span><div class="pick"><input class="input" data-file value="${esc(folder ? joinPath(folder, `${p.name}.wav`) : '')}" placeholder="Choose where with Browse" spellcheck="false"><button class="btn solid" data-browse>Browse…</button></div></div>
      <div class="row"><span></span><div class="sub" data-say></div></div>
    </div>`, { footer: `<span class="note">Lossless and untouched by default.</span><button class="btn" data-close>Cancel</button><button class="btn primary" data-go></button>` })
  const $ = <T extends HTMLElement = HTMLElement>(s: string) => d.querySelector<T>(s)!
  const chosen = (g: string) => $(`[data-g="${g}"] .on`).dataset.v!
  const set = (g: string, v: string) => d.querySelectorAll<HTMLElement>(`[data-g="${g}"] button`).forEach((b) => b.classList.toggle('on', b.dataset.v === v))
  let dither = last.dither, busy = false
  /** The file the person has agreed to replace: here, or in Windows' own window. */
  let agreed = ''
  /** The rate that was too high for MP3: WAV gets it back. */
  let higher = ''
  const input = $<HTMLInputElement>('[data-file]'), go = $<HTMLButtonElement>('[data-go]')
  const ending = () => (chosen('fmt') === 'mp3' ? '.mp3' : '.wav')
  const target = () => { const v = unquote(input.value); return v && v.replace(/\.(wave?|mp3)$/i, '') + ending() }
  const show = (problem = '') => {
    const mp3 = chosen('fmt') === 'mp3', el = $('[data-dither]')
    // MP3 has no bit depth and holds 48 kHz at most; the file name follows the format.
    $('[data-bitsrow]').style.opacity = mp3 ? '0.4' : ''
    d.querySelectorAll<HTMLButtonElement>('[data-g="bits"] button').forEach((b) => (b.disabled = mp3))
    d.querySelectorAll<HTMLButtonElement>('[data-g="rate"] button').forEach((b) => (b.disabled = mp3 && +b.dataset.v! > 48000))
    if (mp3 && +chosen('rate') > 48000) { higher = chosen('rate'); set('rate', +higher % 44100 ? '48000' : '44100') }
    else if (!mp3 && higher) { set('rate', higher); higher = '' }
    if (chosen('bits') === '16' && !mp3) {
      el.innerHTML = `<input type="checkbox" ${dither ? 'checked' : ''}> TPDF dither, applied once at the end`
      el.querySelector('input')!.onchange = (e) => { dither = (e.target as HTMLInputElement).checked }
    } else el.textContent = `Off: ${mp3 ? 'MP3' : chosen('bits') === '24' ? '24-bit' : 'float'} needs none`
    go.innerHTML = `${icon.export} ${agreed && agreed === target() ? 'Replace it' : 'Export'}`
    const say = $('[data-say]')
    say.classList.toggle('bad', !!problem)
    say.textContent = problem || `The project runs at ${kHz(p.sample_rate)}; another rate is converted, offline, at top quality. Audio clips, and notes on tracks whose instrument is loaded. Nothing is normalised or limited.`
  }
  show()
  /** The tracks that will not be in the file, by name and why, before it is written: a Solo left on
   *  far down the list made an export of one track, and nothing said so (until 2026-12-28). */
  const whatIsLeftOut = async () => {
    if (!has('project.export_check')) return
    const range = chosen('range'), r = ranges[range]
    const said = await ask(`project.export_check${r ? ` --start ${beats(Math.round(r[0] * PPQ))} --end ${beats(Math.round(r[1] * PPQ))}` : ''}`).catch(() => undefined)
    if (!d.isConnected || chosen('range') !== range) return
    const line = leftOut(said?.data)
    $('[data-left]').hidden = !line
    $('[data-left] .sub').textContent = line
  }
  void whatIsLeftOut()
  d.querySelectorAll<HTMLElement>('.seg').forEach((seg) => seg.querySelectorAll('button').forEach((b) => (b.onclick = () => {
    set(seg.dataset.g!, b.dataset.v!)
    if (seg.dataset.g === 'range') void whatIsLeftOut()
    if (seg.dataset.g === 'rate') higher = ''
    if (seg.dataset.g === 'fmt') input.value = target()
    show()
  })))
  // The ending typed, or chosen in Windows' window, says the format.
  const follow = () => {
    const m = /\.(wave?|mp3)$/i.exec(unquote(input.value))
    if (m) set('fmt', m[1].toLowerCase() === 'mp3' ? 'mp3' : 'wav')
    show()
  }
  input.oninput = follow
  const browse = async (): Promise<boolean> => {
    const now = target()
    const f = await pickSave('Export to', now ? fileName(now) : p.name + ending(), now && isFull(now) ? parentOf(now) : folder || null)
    if (!f || !d.isConnected) return false
    input.value = f
    follow()
    input.value = target()
    // Windows asked about this very name, if it was taken; with another ending put on it, it did not.
    agreed = input.value === f ? f : ''
    show()
    return true
  }
  $('[data-browse]').onclick = () => { if (!busy) void browse() }
  go.onclick = once(async () => {
    if (busy) return
    busy = true
    try {
      if (!input.value.trim() && !(await browse())) return
      if (/[\\/]$/.test(unquote(input.value))) { input.focus(); return show('That is a folder. Type a name for the file after it, or use Browse.') }
      input.value = target()
      if (!isFull(input.value)) { input.focus(); return show('Choose where with Browse, or type the full path, for example C:\\Music\\Song.wav.') }
      const mp3 = chosen('fmt') === 'mp3', bits = chosen('bits'), r = ranges[chosen('range')], rate = +chosen('rate')
      const line = `project.export ${q(input.value)}${mp3 ? '' : ` --bits ${bits}${bits === '16' && !dither ? ' --dither off' : ''}`}${rate !== p.sample_rate ? ` --rate ${rate}` : ''}${r ? ` --start ${beats(Math.round(r[0] * PPQ))} --end ${beats(Math.round(r[1] * PPQ))}` : ''}${agreed === input.value ? ' --replace' : ''}`
      // The export takes the instruments, so what plays now would go on without them.
      await stopNow()
      if (!d.isConnected) return // closed while the song was stopping
      const rep = await runShown(d, line, (done, all) => (done < all ? `${Math.floor((done / all) * 100)} %` : 'The last notes ring out…'))
      input.focus()
      if (rep?.code === 'E5029') { agreed = input.value; return show('That file is already there. Replace it, or choose another name.') }
      if (!rep?.ok) return show(rep ? inWords(rep) : 'The export did not finish.')
      if (rep.data?.cancelled) return show(['Stopped. No file was written.', ...(rep.data.failed ?? [])].join(' '))
      exportedTo = parentOf(input.value)
      keep('export', { bits, dither })
      closeLayer()
      const failed: string[] = rep.data.failed ?? []
      if (failed.length) toast('error', 'Exported, but an instrument failed', `${failed.map((f) => f.replace(/\.?$/, '.')).join(' ')} Listen to the file before you use it.`)
      // Another program held the file: the export has another name than the one typed here.
      const elsewhere = /^W5034: /m.test(rep.text ?? '')
      const warn = rep.data.clipped ? 'W5020' : rep.data.ring_cut ? 'W5025' : elsewhere ? 'W5034' : undefined
      const text = (rep.text ?? '').split('\n').filter((l) => !/^(W5040: |E4013: |Not in the file)/.test(l)) // said in other words here
      toast(warn ? 'error' : 'info', rep.data.clipped ? 'Exported, with clipping' : rep.data.ring_cut ? 'Exported, cut while an instrument still sounded' : elsewhere ? 'Exported under another name' : 'Exported', [...text, leftOut(rep.data)].filter(Boolean).join(' '), warn,
        has('ui.show') ? [SHOW, () => void showFile(rep.data.file)] : undefined)
    } finally {
      busy = false
    }
  })
  input.onkeydown = (e) => { if (e.key === 'Enter' && !e.repeat) go.click() }
}

// ------------------------------------------------------------------ settings: one page
const SECTIONS = ['Audio', 'Project', 'Appearance', 'Keyboard', 'Diagnostics']
const ACCENTS: [string, string][] = [['#21a366', 'Green'], ['#5aa2ff', 'Blue'], ['#2dd4bf', 'Teal'], ['#a78bfa', 'Violet'], ['#e6b450', 'Yellow'], ['#f47c96', 'Pink']]

export const SHORTCUTS: [string, string][] = [
  ['Play / stop', 'Space'], ['Record what the keyboards play', 'R'], ['Keyboard on a track: its keyboard button · this track only: Ctrl+click', 'mouse'], ['Return to start', 'Home'],
  ['Loop the marked part', 'L'], ['Metronome', 'C'],
  ['Undo', 'Ctrl+Z'], ['Redo', 'Ctrl+Shift+Z'], ['Save', 'Ctrl+S'], ['Export', 'Ctrl+Shift+E'], ['Settings', 'Ctrl+,'],
  ['Copy / cut / paste clips', 'Ctrl+C / X / V'], ['Duplicate clips', 'Ctrl+D'], ['Split at playhead', 'Ctrl+E'],
  ['Delete clips, or notes in the piano roll', 'Del'], ['Select all clips', 'Ctrl+A'], ['Nudge clips by grid / bar', '← → / Shift'],
  ['Move clips: drag the name strip · copy: Ctrl+drag', 'mouse'], ['Trim: drag a clip edge · no snap: Alt', 'mouse'],
  ['Mark part of a track: drag in a clip (right-click it for more)', 'mouse'], ['Fade in / out: drag a clip\'s top corner', 'mouse'],
  ['Split or delete the marked part', 'Ctrl+E / Del'],
  ['Piano roll: select notes', 'drag empty space'], ['Piano roll: add or delete a note', 'double-click'], ['Piano roll: move notes by grid / bar, semitone / octave', 'arrows / Shift'],
  ['Import audio or MIDI (or drop files on the window)', 'Ctrl+I'], ['Add track', 'Ctrl+T'], ['Rename track', 'F2'], ['Mute / solo track', 'M / S'], ['Mute clips', 'Shift+M'], ['Remove track', 'Ctrl+Del'],
  ['Select track above / below', '↑ / ↓'], ['Zoom in / out', '+ / − or Ctrl+wheel'], ['Move through time', 'wheel · Shift+wheel'], ['Drag the view', 'Ctrl+drag empty space · middle button'], ['Mixer / piano roll / clip / console', '1 / 2 / 3 / `'],
  ['End notes that hang: nothing selected, the song stopped', 'Esc'], ['Stop an import', 'Esc'],
  ['Show / hide panel', 'B'], ['Next layout', 'Ctrl+Shift+L'], ['Mark this moment in the log', 'F9'],
]

export function openSettings(section = 'Audio') {
  const d = dialog('Settings', `<div class="settings"><nav>${SECTIONS.map((s) => `<button data-s="${s}">${s}</button>`).join('')}</nav><div class="pane"></div></div>`, { wide: true })
  const pane = d.querySelector<HTMLElement>('.pane')!
  const show = (s: string) => {
    pane.dataset.s = s
    d.querySelectorAll<HTMLButtonElement>('nav button').forEach((b) => b.classList.toggle('on', b.dataset.s === s))
    refresh(s, pane)
    pane.scrollTop = 0
  }
  d.querySelectorAll<HTMLButtonElement>('nav button').forEach((b) => (b.onclick = () => show(b.dataset.s!)))
  show(section)
  // The device list is asked for in full now, and the Audio page follows it for as long as the
  // dialog is open: plug something in and it appears.
  void refreshDevices(true)
  onDevices(() => {
    if (!d.isConnected) return false
    if (pane.dataset.s === 'Audio' && !pane.matches(':focus-within')) { const y = pane.scrollTop; refresh('Audio', pane); pane.scrollTop = y }
    return true
  })
}

/** What the fields of the Project page show, by the command that sets each. */
const PROJECT: Record<string, () => string> = {
  'project.rename': () => state.project.name,
  'project.rate': () => String(state.project.sample_rate),
  'project.tempo': () => String(state.project.tempo_bpm),
  'project.signature': () => state.project.time_signature.join(' '),
}

function sectionHtml(s: string): string {
  const field = (cmd: string) => `data-cmd="${cmd}" value="${esc(PROJECT[cmd]())}"`
  switch (s) {
    case 'Audio': return audioHtml()
    case 'Project': return `<h3>This project</h3>
      <label class="row"><span>Name</span><input class="input" ${field('project.rename')}></label>
      <label class="row"><span>Sample rate</span><select class="input" data-cmd="project.rate">${RATES.map((r) => `<option ${r === state.project.sample_rate ? 'selected' : ''}>${r}</option>`).join('')}</select></label>
      <label class="row"><span>Tempo</span><input class="input" ${field('project.tempo')}></label>
      <label class="row"><span>Time signature</span><input class="input" ${field('project.signature')}></label>
      <div class="row"><span>Folder</span><span style="color:var(--text-dim);user-select:text">${esc(state.folder ?? 'Not saved yet')}</span></div>
      <div class="row"><span>Crash journal</span><span style="color:var(--text-dim)">${state.journal_off ? `Off for now: ${esc(state.journal_off)} It is tried again at every change.` : 'On. What you do survives a crash, also before the first save.'}</span></div>
      <div class="row"><span></span><div class="sub" style="color:var(--ok)">These settings are live: each change runs an engine command.</div></div>`
    case 'Appearance': return `<h3>Layout</h3>
      <div class="layout-cards">${LAYOUTS.map((l) => `<button data-layout="${l.id}" class="${l.id === currentLayout() ? 'on' : ''}">${l.sketch}<b>${esc(l.name)}</b><small>${esc(l.note)}</small></button>`).join('')}</div>
      <div class="row"><span></span><div class="sub">Remembered on this computer. Ctrl+Shift+L switches to the next one.</div></div>
      <h3>Look</h3>
      <div class="row"><span>Interface size</span><div class="seg">${SIZES.map((n) => `<button data-size="${n}" class="${n === currentSize() ? 'on' : ''}">${n}%</button>`).join('')}</div></div>
      <div class="row"><span></span><div class="sub">On top of Windows' own display scale. Remembered on this computer.</div></div>
      <div class="row"><span>Theme</span><div class="seg"><button class="on">Dark</button><button disabled title="Later, through the same design tokens">Light</button></div></div>
      <div class="row"><span>Accent</span><div class="swatches">${ACCENTS.map(([c, name]) => `<button style="--c:${c}" class="${c === prefs.accent ? 'on' : ''}" data-accent="${c}" title="${name}" aria-pressed="${c === prefs.accent}"></button>`).join('')}</div></div>
      <div class="row"><span>Reduce motion</span><span><button class="switch ${prefs.reduceMotion ? 'on' : ''}" data-x="reduceMotion" role="switch" aria-checked="${prefs.reduceMotion}" aria-label="Reduce motion"></button></span></div>
      <div class="row"><span></span><div class="sub">Turns off the few 120 ms transitions. Nothing in Crucible animates while idle either way. The colour and this are remembered on this computer too.</div></div>`
    case 'Keyboard': return `<h3>Shortcuts</h3><div class="keys">${SHORTCUTS.map(([a, k]) => `<span>${esc(a)}</span><kbd>${esc(k)}</kbd>`).join('')}</div>`
    case 'Diagnostics': return `<h3>When something goes wrong</h3>
      <div class="row"><span>1. Mark it</span><span>Press <kbd>F9</kbd> the moment it happens, then type what you noticed. The log gets the time and the play position.</span></div>
      <div class="row"><span>2. Report</span><span><button class="btn solid" data-act="report">Create report file</button></span></div>
      <div class="row"><span></span><div class="sub" data-report>One text file on the Desktop: this machine's audio check and the recent logs, with everything done in this window. Send that file. It holds no audio.</div></div>
      <h3>The log</h3>
      <div class="row"><span>File</span><span data-logpath style="color:var(--text-dim);user-select:text;font-family:var(--mono);font-size:12px">…</span></div>
      <div class="row"><span></span><div class="sub">One file, in the <code>logs</code> folder where Crucible is installed, written as things happen and started afresh every time Crucible starts. The run before is kept once, as <code>.previous.log</code>, so a crash can still be read after a restart. It holds every command and its result, clicks and keys in this window (never what you type into a field), playback health and every dropout, errors and crashes. Nothing is sent anywhere by itself.</div></div>
      <div class="row"><span>Error codes</span><span style="color:var(--text-dim)">Every failure shows a code like E2004 with what to try.</span></div>`
  }
  return ''
}

function wire(s: string, pane: HTMLElement) {
  if (s === 'Audio') return wireAudio(pane, () => refresh(s, pane))
  const where = pane.querySelector<HTMLElement>('[data-logpath]')
  if (where) exec('log.path').then((r) => { where.textContent = r.replies[0]?.text ?? 'unknown' }).catch(() => { where.textContent = 'unknown' })
  pane.querySelectorAll<HTMLButtonElement>('[data-x]').forEach((b) => (b.onclick = () => {
    applyLook({ reduceMotion: !prefs.reduceMotion })
    refresh(s, pane)
  }))
  pane.querySelectorAll<HTMLButtonElement>('[data-layout]').forEach((b) => (b.onclick = () => { applyLayout(b.dataset.layout!); refresh(s, pane) }))
  pane.querySelectorAll<HTMLButtonElement>('[data-size]').forEach((b) => (b.onclick = async () => { await applySize(+b.dataset.size!); refresh(s, pane) }))
  pane.querySelectorAll<HTMLButtonElement>('[data-accent]').forEach((b) => (b.onclick = () => {
    applyLook({ accent: b.dataset.accent! })
    refreshPalette(); refresh(s, pane)
  }))
  pane.querySelectorAll<HTMLButtonElement>('[data-act]').forEach((b) => (b.onclick = async () => {
    const note = pane.querySelector<HTMLElement>('[data-report]')!
    b.disabled = true
    note.textContent = 'Gathering the machine check and the logs. This takes about 15 seconds.'
    const reply = (await run('report --no-plugins', { quiet: true })).at(-1)
    b.disabled = false
    note.style.userSelect = 'text'
    note.textContent = reply?.ok ? `Written to ${reply.data?.report ?? 'the folder shown in the Console tab'}. Send that one file.` : 'The report could not be made. The Console tab says why.'
  }))
  const fields = [...pane.querySelectorAll<HTMLInputElement | HTMLSelectElement>('[data-cmd]')]
  fields.forEach((el) => {
    const send = async () => {
      const v = el.value.trim()
      const arg = el.dataset.cmd === 'project.signature' ? v.split(/[\s/]+/).join(' ') : q(v)
      if (el.dataset.cmd === 'project.rate') await setRate(+v)
      else await run(`${el.dataset.cmd} ${arg}`)
      // What the engine has now, in place. The page was built anew here until 2026-12-23, and took
      // away the field entered next: Tab, and what was typed after it went nowhere.
      for (const f of fields) {
        if (f === document.activeElement && f instanceof HTMLInputElement) continue
        f.value = PROJECT[f.dataset.cmd!]()
        if (f instanceof HTMLInputElement) f.defaultValue = f.value
      }
    }
    el.onchange = send
    el.onkeydown = (e) => {
      if (e.key === 'Enter') el.blur()
      if (e.key === 'Escape') { if (el instanceof HTMLInputElement) el.value = el.defaultValue; closeLayer() }
      e.stopPropagation()
    }
  })
}

/** Change the project's rate. Audio at other rates is converted, if the person agrees. */
async function setRate(hz: number) {
  const others = new Map<string, [string, number, number]>()
  for (const c of state.project.clips) if (c.content.kind === 'audio' && c.content.frames && c.content.rate !== hz) others.set(c.content.source, [c.content.source, c.content.rate, c.content.frames / c.content.rate])
  // Impulse responses too (review D2). One chosen before format 10 records no rate: it was at the
  // project's then. Their length is not in the state; a few seconds is all the estimate needs.
  for (const t of state.project.tracks) for (const f of t.effects) {
    const r = f.rate || state.project.sample_rate
    if (f.file && r !== hz && !others.has(f.file)) others.set(f.file, [f.file, r, 3])
  }
  if (!others.size) return sayLost(await run(`project.rate ${hz}`))
  const answer = await askConvert([...others.values()], hz, 'rate')
  if (answer === 'convert') return sayLost(await run(`project.rate ${hz} --convert`))
}

/** Show a page of the settings. An answer that comes once another page is up changes nothing. */
function refresh(s: string, pane: HTMLElement) {
  unpressed(() => {
    if (pane.dataset.s !== s) return
    pane.innerHTML = sectionHtml(s)
    wire(s, pane)
  })
}
