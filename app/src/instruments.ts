// Instruments (D-044, D-060): choosing a plugin for a track, its menu, which keyboard plays
// it, and what the engine says about each loaded plugin. Everything here is a command
// (`plugin.*`, `instrument.*`, `track.live`, `track.input`); the window decides nothing itself.
import { closeLayer, dialog, pickFolder, type Item } from './dialogs'
import { has } from './commands'
import { exec, q, type Reply, type Track } from './engine'
import { icon } from './icons'
import { ask, changed, esc, note, onProject, projectNo, run, state, toast, track, unpressed } from './store'
import { showLevel, tp } from './transport'

/** A track with an instrument, as `instrument.status` reports it. */
export interface InstStatus {
  track: number; state: 'loaded' | 'missing' | 'failed' | 'none'; why: string | null; live: boolean
  /** Not loaded because it took Crucible down the last time, or may have (E4020). */
  left_out?: boolean
  editor?: boolean; peak?: [number | null, number | null] | null
  plugin?: { name: string; vendor: string; has_editor: boolean }
  busy_blocks?: number; failed_blocks?: number
  /** The sound it has chosen, when the plugin tells its host; many do not. */
  sound?: string | null
  /** Something the person should know of it: "started with its default sound; the saved one is kept". */
  note?: string | null
}
interface Keyboard { name: string; messages: number }
interface Plugin { name: string; vendor: string; version: string; category: string; class_id: string; instrument: boolean; path: string; /** Where other copies of it are. */ also?: string[] }
interface Listing { plugins: Plugin[]; others: number; failed: { path: string; why: string }[]; folders: { folder: string; exists: boolean }[]; scanned: number | null }

/** What the engine last said. View state only. */
export const inst = {
  byTrack: new Map<number, InstStatus>(),
  keyboards: [] as Keyboard[],
  refused: [] as { name: string; why: string }[],
  /** Why the instruments cannot be heard (the audio device would not open), or null. */
  silent: null as string | null,
  /** A keyboard sent something since the look before last: for the light on the keyboard button. */
  hit: false,
}

const lin = (db: number | null | undefined) => (db == null ? 0 : Math.pow(10, db / 20))
let messages = 0, told = ''
/** What was said of which track's instrument: each once, in the console. */
const saidOf = new Set<string>()
onProject(() => saidOf.clear())

/** Ask the engine about the instruments, ten times a second while a track has one. Their levels
 *  move the meters while the song is stopped; a change anyone can see redraws the track list. */
export function watchInstruments() {
  let busy = false
  setInterval(async () => {
    if (busy || document.hidden) return
    if (!state.project.tracks.some((t) => t.instrument)) {
      if (inst.byTrack.size) { inst.byTrack.clear(); inst.keyboards = []; inst.silent = null; told = ''; changed() }
      return
    }
    busy = true
    try {
      const d = (await ask('instrument.status'))?.data
      if (!d) return
      const seen = JSON.stringify([d.instruments.map((i: InstStatus) => [i.track, i.state, i.live, i.editor, i.why, i.sound, i.note]), d.keyboards.map((k: Keyboard) => k.name), d.refused, d.silent])
      inst.byTrack = new Map(d.instruments.map((i: InstStatus) => [i.track, i]))
      inst.keyboards = d.keyboards
      inst.refused = d.refused
      inst.silent = d.silent
      const total = (d.keyboards as Keyboard[]).reduce((n, k) => n + k.messages, 0)
      const hit = total !== messages
      messages = total
      if (!tp.playing) {
        for (const i of d.instruments as InstStatus[]) if (i.peak) showLevel(i.track, lin(i.peak[0]), lin(i.peak[1]))
        if (d.peak) showLevel(0, lin(d.peak[0]), lin(d.peak[1]))
      }
      // The light is set on the buttons themselves: a redraw ten times a second would swallow clicks.
      if (hit !== inst.hit) {
        inst.hit = hit
        document.querySelectorAll('.tbtn.k.on').forEach((b) => b.classList.toggle('hit', hit))
      }
      if (seen !== told) {
        if (d.silent && !told.includes(d.silent)) note('The instruments cannot be heard', d.silent)
        for (const i of d.instruments as InstStatus[]) {
          const what = i.state === 'failed' ? i.why : i.note, name = track(i.track)?.instrument?.name
          if (!what || !name || saidOf.has(`${i.track} ${what}`)) continue
          saidOf.add(`${i.track} ${what}`)
          note(`${name} on ${track(i.track)!.name}`, what)
        }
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

/** What is being loaded, by track. A big sampled instrument can take a while, and until it is there
 *  the project does not name it, so without this a choice from the menu looked like nothing. */
const loading = new Map<number, string>()

/** The instrument button on a track: its words, its look and its tooltip. Null: it has none. */
export function instButton(t: Track): { label: string; cls: string; title: string; sound?: string } | null {
  const coming = loading.get(t.id)
  if (coming) return { label: `Loading ${coming}…`, cls: 'none', title: 'A big sampled instrument can take a while.' }
  if (!t.instrument) return null
  const s = inst.byTrack.get(t.id)
  if (s?.state === 'missing') return { label: `${t.instrument.name} (not installed)`, cls: 'bad', title: s.why ?? '' }
  if (s?.state === 'failed') return { label: `${t.instrument.name} (did not load)`, cls: 'bad', title: s.why ?? '' }
  return { label: t.instrument.name, sound: s?.sound ?? undefined, cls: s?.editor ? 'open' : '', title: `${s?.note ? `${s.note[0].toUpperCase()}${s.note.slice(1)}. ` : ''}${s?.sound ? `Sound: ${s.sound}. ` : ''}${t.instrument.name} by ${t.instrument.vendor}. Click: open its window. Right-click: its keyboard, a test note, change or remove it.` }
}

/** The keyboard button on a track: whether the MIDI keyboards play it, and what is connected. */
export function keyButton(t: Track): { on: boolean; title: string } {
  const on = inst.byTrack.get(t.id)?.live ?? false
  const from = t.input ? `the keyboard named "${t.input}"` : 'every keyboard'
  const ch = t.input_channel ? `, channel ${t.input_channel}` : ''
  const there = inst.keyboards.length ? inst.keyboards.map((k) => k.name).join(', ') : 'none'
  const no = inst.refused.length ? ` Could not open: ${inst.refused.map((r) => `${r.name} (${r.why})`).join('; ')}.` : ''
  return { on, title: `${on ? `Played by ${from}${ch}` : 'Not played by the keyboards'}. Click: play this track too, or stop playing it. Ctrl+click: play this track only. Connected: ${there}.${no}` }
}

/** The keyboard button. A click puts this track on or takes it off the keyboards, leaving the
 *  others as they are, so several instruments can play from one keyboard (Dzyan, 2026-11-29:
 *  "it should still send those notes to both tracks"). Ctrl+click: this track only. */
export function toggleLive(t: Track, only: boolean) {
  const s = inst.byTrack.get(t.id)
  if (only) return run(`track.live #${t.id} on --only`)
  return run(`track.live #${t.id} ${s?.live ? 'off' : 'on'}`)
}

/** Left-click on a track's instrument (Dzyan, 2026-11-28): open the plugin's window, nothing else.
 *  Everything else about it is in the track's right-click menu (`instItems`). */
export function instClick(t: Track) {
  if (loading.has(t.id) || !t.instrument) return
  const s = inst.byTrack.get(t.id)
  if (s?.state === 'loaded') return void run(`instrument.show #${t.id}`)
  if (s && s.state !== 'none') toast('error', `${t.instrument.name} ${s.state === 'missing' ? 'is not installed on this PC' : 'did not load'}`, `${s.why ?? ''} Right-click the track to ${s.state === 'failed' && has('instrument.retry') ? 'try again, or to ' : ''}change or remove it.`)
}

// The instruments this PC has, as the engine's plugin list last said (it keeps the list between
// runs and adds what each scan finds, D-044), so a track's options can offer them at once (his
// word, 2026-12-05: "cache and remember VST options and add them to dropdown as they are
// discovered"). The ones used last come first.
let known: Plugin[] = []
let looked = false
const RECENT = 'crucible.recentInstruments'
const recent = (): string[] => { try { return JSON.parse(localStorage.getItem(RECENT) ?? '[]') } catch { return [] } }
const SHOWN = 8

/** Take the plugin list from a `plugin.list` or `plugin.scan` reply. */
function remember(l: Listing | null | undefined) {
  if (l?.plugins) known = l.plugins.filter((p) => p.instrument)
}

/** The remembered list, at start. No scan, so nothing waits. */
export async function loadInstruments() {
  try { remember((await exec('plugin.list')).replies[0]?.data) } catch { /* the next look tries again */ }
}

/** Once per run, when a track's options are first opened: a look for instruments installed since
 *  (only new files are asked what they are, so it is quick unless something new is there). Never
 *  the first scan of a PC, which can take minutes: "More instruments…" does that, saying so. */
export async function lookForInstruments() {
  if (looked) return
  looked = true
  try {
    const first = (await exec('plugin.list')).replies[0]
    if (!first?.ok || first.data.scanned === null) return
    remember(first.data)
    const before = known.map((p) => p.class_id).join()
    remember((await exec('plugin.scan')).replies[0]?.data)
    if (known.map((p) => p.class_id).join() !== before) changed()
  } catch {
    looked = false
  }
}

/** An instrument that was taken off its track, or taken down and up again for another sample rate, could not
 *  give its settings first (E4022: more than can be kept): what was changed in it is gone, also for Undo, and
 *  that is worth more than a line in the console. */
export function sayLost(all: Reply[]): Reply[] {
  for (const r of all) for (const l of r.text?.split('\n') ?? []) if (/^E40(07|22): /.test(l)) toast('error', "An instrument's last changes are lost", l.slice(7), l.slice(0, 5))
  return all
}

/** Put a plugin on a track: load it, then open its window, as other programs do. */
export async function chooseInstrument(t: Track, p: Plugin): Promise<boolean> {
  if (loading.has(t.id)) return false // the one before it is still loading
  const project = projectNo
  loading.set(t.id, p.name)
  changed()
  let r
  try { [r] = sayLost(await run(`instrument.set #${t.id} ${p.class_id}`)) } finally { loading.delete(t.id); changed() }
  if (!r?.ok) return false
  localStorage.setItem(RECENT, JSON.stringify([p.class_id, ...recent().filter((c) => c !== p.class_id)].slice(0, 20)))
  if (project === projectNo && track(t.id) && r.data?.plugin?.has_editor) await run(`instrument.show #${t.id}`, { quiet: true })
  return true
}

/** The instrument lines of a track's options (its wrench and its right-click menu, D-060): the
 *  instruments on this PC, the track's own ticked (a click on it opens its window), "More
 *  instruments…" for the rest and for a search or scan; then the loaded one's test note, keyboard
 *  and removal. */
export function instrumentItems(t: Track): Item[] {
  const mine = t.instrument?.class_id.toLowerCase()
  const order = recent()
  const rank = (p: Plugin) => { const i = order.indexOf(p.class_id); return i < 0 ? 1e9 : i }
  const list = [...known].sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name)).slice(0, SHOWN)
  // The track's own instrument is always shown, even when it is not installed here.
  if (t.instrument && !list.some((p) => p.class_id.toLowerCase() === mine)) list.unshift({ ...t.instrument, category: '', instrument: true, path: '' })
  const s = inst.byTrack.get(t.id)
  const items: Item[] = [{ head: 'Instrument' }]
  for (const p of list) {
    const on = p.class_id.toLowerCase() === mine
    items.push(on
      ? { label: p.name, small: s?.state === 'missing' ? 'not installed' : s?.state === 'failed' ? 'did not load' : 'open its window', on: true, danger: s?.state === 'missing' || s?.state === 'failed', action: () => instClick(t) }
      : { label: p.name, small: p.vendor, action: () => void chooseInstrument(t, p) })
  }
  items.push({ label: 'More instruments…', small: known.length > SHOWN ? `all ${known.length}, search, scan` : 'search, scan', action: () => openInstrumentPicker(t) })
  if (t.instrument) {
    const loaded = s?.state === 'loaded'
    if (s?.state === 'failed' && has('instrument.retry')) items.push({ label: 'Try to load it again', action: () => run(`instrument.retry #${t.id}`) })
    items.push(
      { label: 'Play a test note', small: 'middle C', action: () => testNote(t.id), disabled: !loaded },
      { label: 'Keyboard and channel…', small: t.input || t.input_channel ? `${t.input ?? 'all'}${t.input_channel ? `, ch ${t.input_channel}` : ''}` : 'all', action: () => openInput(t) },
      { label: 'Remove instrument', danger: true, action: () => run(`instrument.clear #${t.id}`).then(sayLost) },
    )
  }
  return items
}

/** Middle C for half a second, as if a key were pressed: hears the plugin without a keyboard. */
const testNote = (id: number) => run(`instrument.note #${id} 60 --seconds 0.5`, { quiet: true })

function openInput(t: Track) {
  const names = inst.keyboards.map((k) => k.name)
  const saved = t.input && !names.some((n) => n.toLowerCase().includes(t.input!.toLowerCase())) ? t.input : null
  const picked = t.input ? names.find((n) => n.toLowerCase().includes(t.input!.toLowerCase())) : null
  const d = dialog(`Keyboard for ${t.name}`, `<div class="content">
      <div class="row"><label>Keyboard</label><select class="input" id="kb-name">
        <option value="all">All keyboards</option>
        ${names.map((n) => `<option value="${esc(n)}" ${n === picked ? 'selected' : ''}>${esc(n)}</option>`).join('')}
        ${saved ? `<option value="${esc(saved)}" selected>${esc(saved)} (not connected)</option>` : ''}
      </select></div>
      <div class="row"><label>Channel</label><select class="input" id="kb-ch">
        <option value="0">All channels</option>
        ${Array.from({ length: 16 }, (_, i) => `<option value="${i + 1}" ${t.input_channel === i + 1 ? 'selected' : ''}>${i + 1}</option>`).join('')}
      </select></div>
      <div class="sub">${names.length ? `Connected now: ${esc(names.join(', '))}.` : 'No keyboard is connected. Plug one in: it is found within two seconds while an instrument is loaded.'}${inst.refused.map((r) => ` Could not open ${esc(r.name)}: ${esc(r.why)}`).join('')}</div>
    </div>`, { footer: '<button class="btn" data-close>Cancel</button><button class="btn solid" id="kb-ok">Apply</button>' })
  d.querySelector<HTMLButtonElement>('#kb-ok')!.onclick = () => {
    const name = d.querySelector<HTMLSelectElement>('#kb-name')!.value, ch = d.querySelector<HTMLSelectElement>('#kb-ch')!.value
    closeLayer()
    run(`track.input #${t.id} ${q(name)} --channel ${ch}`)
  }
}

/** Choose a plugin for a track from the ones found on this machine. Scans first if this machine
 *  never has; "Scan again" finds what was installed since; "Add a folder" looks somewhere else too. */
export async function openInstrumentPicker(t: Track) {
  let all = false, filter = ''
  const d = dialog(`Instrument for ${t.name}`, `<div class="content inst-pick">
      <input class="input" id="pl-find" placeholder="Search by name or maker" spellcheck="false">
      <div class="plugin-list" id="pl-list"><div class="sub">Looking…</div></div>
      <div class="sub" id="pl-note"></div>
    </div>`, { footer: '<button class="btn" id="pl-folder">Add a folder…</button><button class="btn" id="pl-scan">Scan again</button><span style="flex:1"></span><button class="btn" data-close>Cancel</button>' })
  const list = d.querySelector<HTMLElement>('#pl-list')!, note = d.querySelector<HTMLElement>('#pl-note')!
  const find = d.querySelector<HTMLInputElement>('#pl-find')!
  let listing: Listing | null = null
  const still = () => d.isConnected

  const draw = () => {
    if (!listing) return
    const f = filter.toLowerCase()
    const rows = listing.plugins.filter((p) => !f || p.name.toLowerCase().includes(f) || p.vendor.toLowerCase().includes(f))
    list.innerHTML = rows.length
      ? rows.map((p) => `<button data-id="${esc(p.class_id)}" title="${esc(p.path + (p.also?.length ? `\nAlso found at ${p.also.join(', ')}` : ''))}"><span class="pi">${p.instrument ? icon.keys : icon.plug}</span><span><b>${esc(p.name)}</b><small>${esc(p.vendor)}${p.version ? ` · ${esc(p.version)}` : ''}${p.instrument ? '' : ` · ${esc(p.category || 'not an instrument')}`}</small></span></button>`).join('')
      : `<div class="sub">${listing.plugins.length ? 'Nothing matches.' : 'No instrument plugins were found on this PC.'}</div>`
    const looked = listing.folders.map((x) => `${x.folder}${x.exists ? '' : ' (not there)'}`).join('; ')
    note.innerHTML = `Looked in: ${esc(looked || 'nowhere yet')}.`
      + (listing.failed.length ? ` <span title="${esc(listing.failed.map((x) => `${x.path}: ${x.why}`).join('\n'))}">${listing.failed.length} could not be read (hover for which).</span>` : '')
      + (!all && listing.others ? ` <a href="#" id="pl-all">Show the ${listing.others} that are not instruments too</a>` : '')
    list.querySelectorAll<HTMLButtonElement>('[data-id]').forEach((b) => (b.onclick = () => choose(listing!.plugins.find((p) => p.class_id === b.dataset.id)!)))
    const more = note.querySelector<HTMLElement>('#pl-all')
    if (more) more.onclick = (e) => { e.preventDefault(); all = true; void load() }
  }
  const working = (text: string) => { list.innerHTML = `<div class="sub">${esc(text)}</div>` }
  const load = async (line = `plugin.list${all ? ' --all' : ''}`) => {
    // A first scan of many plugins takes minutes: say how far it is, or it looks as if it hangs.
    const progress = /^plugin\.(scan|folder)/.test(line) ? window.setInterval(async () => {
      const at = (await ask('plugin.list').catch(() => undefined))?.data?.asking
      if (at && still() && !listing) working(`Asking each plugin what it is: ${at.n} of ${at.of}, ${at.name}`)
    }, 700) : 0
    const [r] = await run(line, { quiet: true }).finally(() => clearInterval(progress))
    if (!still()) return
    if (!r?.ok) return working(r?.message ?? 'The plugins could not be listed.')
    // A scan answers with instruments only; ask again when everything is wanted.
    if (all && !line.startsWith('plugin.list')) return load()
    listing = r.data
    remember(listing)
    unpressed(draw)
  }
  /** What was missing or broken may be there now: load it on the tracks that wait for it, unless
   *  another project was asked for while the first one loaded. Not one that was left out for taking
   *  Crucible down: that takes "Try to load it again" (until 2026-12-28 this did, and down it went). */
  const again = async () => {
    const project = projectNo
    for (const x of state.project.tracks) {
      if (project !== projectNo) return
      const s = inst.byTrack.get(x.id), id = x.instrument?.class_id
      if (id && s && (s.state === 'missing' || s.state === 'failed') && !s.left_out && known.some((p) => p.class_id.toLowerCase() === id.toLowerCase())) await run(`instrument.set #${x.id} ${id}`, { quiet: true })
    }
  }
  const choose = async (p: Plugin) => {
    working(`Loading ${p.name}… A big sampled instrument can take a while.`)
    d.querySelectorAll<HTMLButtonElement>('footer .btn').forEach((b) => (b.disabled = true))
    const ok = await chooseInstrument(t, p)
    if (!ok) { if (still()) { d.querySelectorAll<HTMLButtonElement>('footer .btn').forEach((b) => (b.disabled = false)); draw() } return }
    if (still()) closeLayer()
  }
  find.oninput = () => { filter = find.value; draw() }
  find.onkeydown = (e) => {
    if (e.key === 'Escape') closeLayer()
    if (e.key === 'Enter') list.querySelector<HTMLButtonElement>('[data-id]')?.click()
  }
  d.querySelector<HTMLButtonElement>('#pl-scan')!.onclick = () => { working('Looking for plugins… Each new one is asked what it is; a big one takes a few seconds.'); void load('plugin.scan --retry').then(again) }
  d.querySelector<HTMLButtonElement>('#pl-folder')!.onclick = async () => {
    const folder = await pickFolder('A folder that holds VST3 plugins')
    if (!folder || !still()) return
    working(`Looking in ${folder}…`)
    void load(`plugin.folder ${q(folder)}`).then(again)
  }
  find.focus()
  const [first] = await run('plugin.list', { quiet: true })
  if (!still()) return
  if (first?.ok && first.data.scanned === null) {
    working('Looking for plugins for the first time… Each one is asked what it is; a big one takes a few seconds.')
    await load('plugin.scan')
  } else if (first?.ok) {
    listing = first.data
    remember(listing)
    draw()
    // Plugins installed since the last look are found by themselves: only new and changed files
    // are asked what they are, so this is quick unless something new is there.
    const ids = (l: Listing | null) => (l?.plugins ?? []).map((p) => p.class_id).join()
    const before = ids(listing)
    note.insertAdjacentHTML('beforeend', ' <span id="pl-check">Checking for new plugins…</span>')
    const [r] = await run('plugin.scan', { quiet: true })
    if (!still()) return
    note.querySelector('#pl-check')?.remove()
    if (r?.ok) remember(r.data)
    if (r?.ok && !all && ids(r.data) !== before) { listing = r.data; unpressed(draw); toast('info', 'New plugins found', 'The list now holds what was installed since the last look.') }
  } else working(first?.message ?? 'The plugins could not be listed.')
}
