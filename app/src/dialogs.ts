// Menus and dialogs: project menu, track menu, settings (one page), export, plugin picker,
// open/save. One level deep, never nested (05-gui-design-brief.md).
import { audioHtml, onDevices, refreshDevices, wireAudio } from './devices'
import { beats, exec, exportProgress, PPQ, q, type Reply } from './engine'
import { icon } from './icons'
import { ask, esc, fileName, imports, onProject, opening, projectNo, reach, run, sayMissing, state, toast, ui, unpressed } from './store'
import { refreshPalette } from './timeline'
import { stopNow, tp } from './transport'
import { applyLayout, currentLayout, LAYOUTS } from './layout'

const layer = document.getElementById('layer')!, app = document.getElementById('app')!
/** A name or a number half typed on the page is taken now, as by a click elsewhere: once the page is
 *  out of reach its text box gets no more keys, and no word that it lost them. */
function takeTyped() {
  if (document.activeElement instanceof HTMLElement && app.contains(document.activeElement)) document.activeElement.blur()
}
/** Put these over the page, or take away what is there. The page behind is out of reach meanwhile,
 *  for Tab and Enter too: a button behind a question used to answer to them (2026-12-22). */
function cover(...over: HTMLElement[]) {
  if (over.length) takeTyped()
  layer.replaceChildren(...over)
  reach(over.length > 0)
}
/** Close the open menu or dialog. Not while an export runs: its dialog says how far it is, and is
 *  the way to stop it. */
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
  const bars: (() => void)[] = []
  for (const it of items) {
    if (it === 'sep') { m.appendChild(document.createElement('hr')); continue }
    if ('head' in it) { const h = document.createElement('div'); h.className = 'head'; h.textContent = it.head; m.appendChild(h); continue }
    const b = document.createElement('button')
    b.disabled = !!it.disabled
    if (it.danger) b.className = 'danger'
    if (it.on) b.classList.add('on')
    if (it.title) b.title = it.title
    b.innerHTML = `<span>${esc(it.label)}</span>${it.level ? '<i class="lvl"><i></i></i>' : ''}${it.kbd ? `<kbd>${esc(it.kbd)}</kbd>` : it.small ? `<small>${esc(it.small)}</small>` : ''}`
    const level = it.level
    if (level) bars.push(() => { b.querySelector<HTMLElement>('.lvl i')!.style.transform = `scaleX(${level()})` })
    b.onclick = () => { closeLayer(); it.action() }
    m.appendChild(b)
  }
  cover(scrim, m)
  if (bars.length) {
    const t = setInterval(() => { if (m.isConnected) bars.forEach((f) => f()); else clearInterval(t) }, 100)
  }
  // Its real size: it opens a little smaller than it is, and a long one ended below the window.
  m.style.left = `${Math.max(8, Math.min(at.x, innerWidth - m.offsetWidth - 8))}px`
  m.style.top = `${Math.max(8, Math.min(at.y, innerHeight - m.offsetHeight - 8))}px`
}
// In another window size its place is another one: it closes, as Windows' own menus do.
addEventListener('resize', () => { if (layer.querySelector('.menu')) closeLayer() })

export function dialog(title: string, html: string, opts: { wide?: boolean; footer?: string; tag?: string } = {}): HTMLElement {
  closeLayer()
  const scrim = document.createElement('div')
  scrim.className = 'scrim'
  scrim.onpointerdown = closeLayer
  const d = document.createElement('div')
  d.className = 'dialog' + (opts.wide ? ' wide' : '')
  d.innerHTML = `<header><h2>${esc(title)}</h2>${opts.tag ?? ''}<button class="btn icon" data-close title="Close (Esc)">${icon.close}</button></header>${html}${opts.footer ? `<footer>${opts.footer}</footer>` : ''}`
  d.querySelectorAll<HTMLElement>('[data-close]').forEach((b) => (b.onclick = closeLayer))
  cover(scrim, d)
  return d
}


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
/** Showing audio files. */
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

/** Save the project somewhere new: a name, and the folder to put it in. Resolves true once saved. */
export function saveAs(): Promise<boolean> {
  return new Promise((resolve) => {
    let saved = false, busy = false
    /** The project file the person has agreed to replace. */
    let agreed = ''
    const name0 = /^(Untitled|…)$/.test(state.project.name) ? 'My Song' : state.project.name
    const d = dialog('Save project as', `<div class="content">
        <label class="row"><span>Name</span><input class="input" data-name spellcheck="false" value="${esc(name0)}"></label>
        <div class="row"><span>Save in</span><div class="pick"><input class="input" data-in spellcheck="false" placeholder="Choose a folder with Browse" value="${esc(state.folder ? parentOf(state.folder) : lastPlace())}"><button class="btn solid" data-browse>Browse…</button></div></div>
        <label class="row"><span></span><span class="sub"><input type="checkbox" data-copy> Copy its audio files into the project's folder</span></label>
        <div class="row"><span></span><div class="sub" data-where></div></div>
      </div>`, { footer: '<button class="btn" data-close>Cancel</button><button class="btn primary" data-go>Save</button>' })
    const name = d.querySelector<HTMLInputElement>('[data-name]')!, place = d.querySelector<HTMLInputElement>('[data-in]')!, where = d.querySelector<HTMLElement>('[data-where]')!
    const copy = d.querySelector<HTMLInputElement>('[data-copy]')!
    const target = () => (name.value.trim() && place.value.trim() ? joinPath(unquote(place.value), name.value.trim()) : '')
    // The file's name is the project's name (D-046): one command sets the folder and the name.
    const file = () => joinPath(target(), `${name.value.trim()}.crucible`)
    const save = d.querySelector<HTMLButtonElement>('[data-go]')!
    // Audio is used where it is (D-049); copying it in is for taking the project to another PC.
    const show = (problem = '') => {
      const audio = copy.checked ? 'with copies of its audio files beside it, so the folder can go to another PC whole' : 'its audio files stay where they are'
      save.textContent = agreed && agreed === file() ? 'Replace it' : 'Save'
      where.classList.toggle('bad', !!problem)
      where.textContent = problem || (target() ? `Makes the folder ${target()} with ${name.value.trim()}.crucible in it; ${audio}.` : `A project is one .crucible file; ${audio}.`)
    }
    show()
    name.oninput = place.oninput = copy.onchange = () => show()
    name.focus(); name.select()
    const browse = async () => {
      const f = await pickFolder('Save the project in', unquote(place.value) || null)
      if (f) { place.value = f; show() }
    }
    d.querySelector<HTMLButtonElement>('[data-browse]')!.onclick = browse
    const go = async () => {
      if (busy) return
      busy = true
      try {
        // No folder chosen yet: Save opens the picker, as a person expects.
        if (name.value.trim() && !place.value.trim()) await browse()
        const to = target()
        if (!to) return (name.value.trim() ? place : name).focus()
        // The one thing the engine cannot see: "AC/DC" would be a folder AC with a project DC in it.
        if (/[\\/]/.test(name.value)) { name.focus(); return show('A name cannot contain / or \\. Choose another one.') }
        if (!isFull(to)) { place.focus(); return show('Choose the folder with Browse, or type its full path, for example C:\\Music.') }
        const [r] = await run(`project.save ${q(file())}${copy.checked ? ' --copy-audio' : ''}${agreed === file() ? ' --replace' : ''}`, { handles: 'all' })
        if (r?.code === 'E5029' || r?.code === 'E5032') {
          agreed = file()
          return show(r.code === 'E5029' ? `Another project named ${name.value.trim()} is already there. Replace it, or choose another name.`
            : `${name.value.trim()} was saved by another computer or program since you opened it here. Replace that version, or choose another name.`)
        }
        // What is wrong stays beside the fields until it is put right.
        if (!r?.ok) return show(r ? `${r.message} (${r.code})` : 'The project could not be saved.')
        rememberPlace(parentOf(to))
        saved = whole(r)
        if (d.isConnected) closeLayer()
        toast('info', r.text?.split('\n')[0] ?? 'Saved')
      } finally {
        busy = false
      }
    }
    save.onclick = go
    // Not a held Enter: its repeat would answer "Replace it" before the question was read.
    for (const el of [name, place]) el.onkeydown = (e) => { if (e.key === 'Enter' && !e.repeat) go(); if (e.key === 'Escape') closeLayer(); e.stopPropagation() }
    new MutationObserver((_, o) => { if (!d.isConnected) { o.disconnect(); resolve(saved) } }).observe(layer, { childList: true })
  })
}

/** How many saves left something out. */
let partly = 0
/** Say what a save left out. False if it did: closing now would lose that. */
function whole(r: Reply): boolean {
  const lost: string[] = r.data?.problems ?? []
  if (r.data?.journal_off) toast('error', 'Crash recovery is off until the next save', r.data.journal_off, 'W5024')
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
  const [r] = await run('project.save', { handles: ['E5029', 'E5032'] })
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
 *  started with. What is open now is dropped: ask `confirmUnsaved` first. */
export async function openFile(path: string): Promise<boolean> {
  const [r] = await run(`project.open ${q(path)} --discard`)
  if (!r?.ok) return false
  rememberPlace(parentOf(state.folder ?? path))
  const lines = (r.text ?? 'Opened').split('\n'), { recovered, pending } = r.data
  toast('info', lines[0])
  // The rest used to be in the console only (2026-12-22).
  const say: Record<string, string> = { E4007: 'An instrument starts with its default settings', W5010: 'Changes from an earlier crash were left out', W5024: 'Crash recovery is off until the next save' }
  const partly = pending > recovered
  for (const l of lines) if (say[l.slice(0, 5)] && !(partly && l.startsWith('W5010'))) toast('error', say[l.slice(0, 5)], l.slice(7), l.slice(0, 5))
  sayMissing()
  if (pending && !partly) toast('info', `${pending} unsaved change${pending === 1 ? '' : 's'} came back`, 'Crucible ended without saving the last time. Save to keep them, or undo them.')
  else if (partly) {
    const why = lines.find((l) => l.startsWith('W5010'))?.slice(7) ?? ''
    const d = dialog('Not every unsaved change came back', `<div class="content"><p style="margin:0">Crucible ended without saving the last time. Of the ${pending} changes made after the last save, the first ${recovered} came back. The next one could not be made again, so it and what followed are missing.</p>
      <p style="margin:0;color:var(--text-dim)">Save to keep what came back, or undo it. The full list of changes is kept.</p>
      <p style="margin:0;color:var(--text-dim);overflow-wrap:anywhere">${esc(why)} (W5010)</p></div>`, { footer: '<button class="btn primary" data-close>OK</button>' })
    d.querySelector<HTMLButtonElement>('footer [data-close]')!.focus()
  }
  return true
}

export async function openProject() {
  if (!(await confirmUnsaved())) return
  const d = dialog('Open project', `<div class="content">
      <div class="row"><span>Project</span><div class="pick"><input class="input" spellcheck="false" placeholder="Choose a .crucible file with Browse" value=""><button class="btn solid" data-browse>Browse…</button></div></div>
      <div class="row"><span></span><div class="sub">A project is one .crucible file; its audio files are used where they are. A project folder from before 0.0.6 opens too.</div></div>
    </div>`, { footer: '<button class="btn" data-close>Cancel</button><button class="btn primary" data-go>Open</button>' })
  const input = d.querySelector('input')!
  input.focus()
  let busy = false
  const go = async () => {
    const v = unquote(input.value)
    if (busy) return
    if (!v) return browse()
    busy = true
    if (await openFile(v) && d.isConnected) closeLayer()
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
    d.querySelectorAll<HTMLButtonElement>('[data-k]').forEach((b) => (b.onclick = () => { closeLayer(); finish(b.dataset.k!) }))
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
export async function stopExport() {
  if (!exporting) return
  exporting.stop()
  await atMost(PATIENCE, exporting.over)
  exporting = null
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
  const rates = RATES.filter((r) => r === p.sample_rate || ![88200, 176400].includes(r))
  const d = dialog('Export', `<div class="content">
      <div class="row"><span>Format</span><div class="seg" data-g="fmt"><button data-v="wav" class="on">WAV</button><button data-v="mp3" title="320 kbps, LAME at its best quality. Smaller, for listening; not lossless">MP3</button></div></div>
      <div class="row" data-bitsrow><span>Bit depth</span><div class="seg" data-g="bits"><button data-v="16">16-bit</button><button data-v="24" class="on">24-bit</button><button data-v="32f" title="For files that will be worked on further: nothing above full scale is clipped">32-bit float</button></div></div>
      <div class="row"><span>Sample rate</span><div class="seg" data-g="rate">${rates.map((r) => `<button data-v="${r}" class="${r === p.sample_rate ? 'on' : ''}" title="${r === p.sample_rate ? 'The project rate: no conversion' : 'Converted from the project rate'}">${kHz(r)}</button>`).join('')}</div></div>
      <div class="row"><span>Range</span><div class="seg" data-g="range"><button data-v="song" class="${first === 'song' ? 'on' : ''}">Whole song</button><button data-v="selection" ${ranges.selection ? '' : 'disabled title="No clips selected"'}>Selected clips</button><button data-v="marked" class="${first === 'marked' ? 'on' : ''}" ${ranges.marked ? '' : 'disabled title="Nothing marked: drag in a clip to mark part of it"'}>Marked part</button></div></div>
      <div class="row"><span>Dither</span><label style="color:var(--text-dim)" data-dither>Off: 24-bit needs none</label></div>
      <div class="row"><span>File</span><div class="pick"><input class="input" data-file value="${esc(folder ? joinPath(folder, `${p.name}.wav`) : '')}" placeholder="Choose where with Browse" spellcheck="false"><button class="btn solid" data-browse>Browse…</button></div></div>
      <div class="row"><span></span><div class="sub" data-say></div></div>
    </div>`, { footer: `<span class="note">Lossless and untouched by default.</span><button class="btn" data-close>Cancel</button><button class="btn primary" data-go></button>` })
  const $ = <T extends HTMLElement = HTMLElement>(s: string) => d.querySelector<T>(s)!
  const chosen = (g: string) => $(`[data-g="${g}"] .on`).dataset.v!
  const set = (g: string, v: string) => d.querySelectorAll<HTMLElement>(`[data-g="${g}"] button`).forEach((b) => b.classList.toggle('on', b.dataset.v === v))
  let dither = true, busy = false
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
  d.querySelectorAll<HTMLElement>('.seg').forEach((seg) => seg.querySelectorAll('button').forEach((b) => (b.onclick = () => {
    set(seg.dataset.g!, b.dataset.v!)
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

  /** While it runs: how far it is and a way to stop it, and everything else out of reach. */
  const runShown = async (line: string) => {
    let stopping = false
    const footer = $('footer'), was = [...footer.children], content = $('.content')
    footer.innerHTML = '<div class="bar"><i></i></div><span class="pct">Getting ready…</span><button class="btn solid" data-stop>Cancel</button>'
    const stop = () => { stopping = true; $('.pct').textContent = 'Stopping…' }
    $('[data-stop]').onclick = stop
    d.classList.add('running')
    content.inert = true
    const over = run(line, { handles: 'all' })
    exporting = { stop, over }
    const asking = setInterval(async () => {
      const at = await exportProgress(stopping).catch(() => null)
      if (!exporting || !at?.total || stopping) return
      const part = Math.min(1, at.done / at.total)
      $('.bar i').style.transform = `scaleX(${part})`
      $('.pct').textContent = part < 1 ? `${Math.floor(part * 100)} %` : 'The last notes ring out…'
    }, 100)
    const [r] = await over
    clearInterval(asking)
    exporting = null
    d.classList.remove('running')
    content.inert = false
    footer.replaceChildren(...was)
    input.focus()
    return r
  }
  go.onclick = async () => {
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
      const rep = await runShown(line)
      if (rep?.code === 'E5029') { agreed = input.value; return show('That file is already there. Replace it, or choose another name.') }
      if (!rep?.ok) return show(rep ? `${rep.message} (${rep.code})` : 'The export did not finish.')
      if (rep.data?.cancelled) return show('Stopped. No file was written.')
      exportedTo = parentOf(input.value)
      closeLayer()
      const warn = rep.data.clipped ? 'W5020' : rep.data.ring_cut ? 'W5025' : undefined
      toast(warn ? 'error' : 'info', rep.data.clipped ? 'Exported, with clipping' : rep.data.ring_cut ? 'Exported, cut while an instrument still sounded' : 'Exported', rep.text ?? '', warn)
    } finally {
      busy = false
    }
  }
  input.onkeydown = (e) => { if (e.key === 'Enter' && !e.repeat) go.click() }
}

// ------------------------------------------------------------------ settings: one page
const SECTIONS = ['Audio', 'Project', 'Appearance', 'Keyboard', 'Diagnostics']
const ACCENTS = ['#21a366', '#5aa2ff', '#2dd4bf', '#a78bfa', '#e6b450', '#f47c96']
const prefs = { accent: '#21a366', reduceMotion: false }

export const SHORTCUTS: [string, string][] = [
  ['Play / stop', 'Space'], ['Record what the keyboards play', 'R'], ['Keyboard on a track: its keyboard button · this track only: Ctrl+click', 'mouse'], ['Return to start', 'Home'],
  ['Undo', 'Ctrl+Z'], ['Redo', 'Ctrl+Shift+Z'], ['Save', 'Ctrl+S'], ['Export', 'Ctrl+Shift+E'], ['Settings', 'Ctrl+,'],
  ['Copy / cut / paste clips', 'Ctrl+C / X / V'], ['Duplicate clips', 'Ctrl+D'], ['Split at playhead', 'Ctrl+E'],
  ['Delete clips (or note)', 'Del'], ['Select all clips', 'Ctrl+A'], ['Nudge clips by grid / bar', '← → / Shift'],
  ['Move clips: drag the name strip · copy: Ctrl+drag', 'mouse'], ['Trim: drag a clip edge · no snap: Alt', 'mouse'],
  ['Mark part of a track: drag in a clip (right-click it for more)', 'mouse'], ['Fade in / out: drag a clip\'s top corner', 'mouse'],
  ['Split or delete the marked part', 'Ctrl+E / Del'],
  ['Import audio (or drop files on the window)', 'Ctrl+I'], ['Add track', 'Ctrl+T'], ['Rename track', 'F2'], ['Mute / solo track', 'M / S'], ['Remove track', 'Ctrl+Del'],
  ['Select track above / below', '↑ / ↓'], ['Zoom in / out', '+ / − or Ctrl+wheel'], ['Move through time', 'wheel · Shift+wheel'], ['Drag the view', 'Ctrl+drag empty space · middle button'], ['Mixer / piano roll / clip / console', '1 / 2 / 3 / `'],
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
      <div class="row"><span>Crash journal</span><span style="color:var(--text-dim)">${state.journal ? 'On. Edits since the last save survive a crash.' : 'Starts after the first save.'}</span></div>
      <div class="row"><span></span><div class="sub" style="color:var(--ok)">These settings are live: each change runs an engine command.</div></div>`
    case 'Appearance': return `<h3>Layout</h3>
      <div class="layout-cards">${LAYOUTS.map((l) => `<button data-layout="${l.id}" class="${l.id === currentLayout() ? 'on' : ''}">${l.sketch}<b>${esc(l.name)}</b><small>${esc(l.note)}</small></button>`).join('')}</div>
      <div class="row"><span></span><div class="sub">Remembered on this computer. Ctrl+Shift+L switches to the next one.</div></div>
      <h3>Look</h3>
      <div class="row"><span>Theme</span><div class="seg"><button class="on">Dark</button><button disabled title="Later, through the same design tokens">Light</button></div></div>
      <div class="row"><span>Accent</span><div class="swatches">${ACCENTS.map((c) => `<button style="--c:${c}" class="${c === prefs.accent ? 'on' : ''}" data-accent="${c}"></button>`).join('')}</div></div>
      <div class="row"><span>Reduce motion</span><span><button class="switch ${prefs.reduceMotion ? 'on' : ''}" data-x="reduceMotion"></button></span></div>
      <div class="row"><span></span><div class="sub">Turns off the few 120 ms transitions. Nothing in Crucible animates while idle either way.</div></div>`
    case 'Keyboard': return `<h3>Shortcuts</h3><div class="keys">${SHORTCUTS.map(([a, k]) => `<span>${esc(a)}</span><kbd>${esc(k)}</kbd>`).join('')}</div>`
    case 'Diagnostics': return `<h3>When something goes wrong</h3>
      <div class="row"><span>1. Mark it</span><span>Press <kbd>F9</kbd> the moment it happens, then type what you noticed. The log gets the time and the play position.</span></div>
      <div class="row"><span>2. Report</span><span><button class="btn solid" data-act="report">Create report file</button></span></div>
      <div class="row"><span></span><div class="sub" data-report>One text file on the Desktop: this machine's audio check and the recent logs, with everything done in this window. Send that file. It holds no audio.</div></div>
      <h3>The log</h3>
      <div class="row"><span>File</span><span data-logpath style="color:var(--text-dim);user-select:text;font-family:var(--mono);font-size:12px;overflow-wrap:anywhere">…</span></div>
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
    prefs.reduceMotion = !prefs.reduceMotion
    b.classList.toggle('on', prefs.reduceMotion)
    document.documentElement.style.setProperty('--t', prefs.reduceMotion ? '0ms' : '120ms')
  }))
  pane.querySelectorAll<HTMLButtonElement>('[data-layout]').forEach((b) => (b.onclick = () => { applyLayout(b.dataset.layout!); refresh(s, pane) }))
  pane.querySelectorAll<HTMLButtonElement>('[data-accent]').forEach((b) => (b.onclick = () => {
    prefs.accent = b.dataset.accent!
    document.documentElement.style.setProperty('--accent', prefs.accent)
    document.documentElement.style.setProperty('--accent-soft', prefs.accent + '1f')
    document.documentElement.style.setProperty('--accent-hover', prefs.accent)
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
  if (!others.size) return run(`project.rate ${hz}`)
  const answer = await askConvert([...others.values()], hz, 'rate')
  if (answer === 'convert') return run(`project.rate ${hz} --convert`)
}

/** Show a page of the settings. An answer that comes once another page is up changes nothing. */
function refresh(s: string, pane: HTMLElement) {
  unpressed(() => {
    if (pane.dataset.s !== s) return
    pane.innerHTML = sectionHtml(s)
    wire(s, pane)
  })
}
