// Crucible's window: top bar, track headers, timeline, bottom panel. Views draw from `state`
// (the engine's truth) and change it only through `run(command)`.
import { askConvert, atMost, closeLayer, confirmUnsaved, layerFree, layerOpen, markPrompt, menu, newProject, openExport, openFile, openProject, openSettings, parentOf, pickFiles, rateIn, save, saveAs, stopExport, textPrompt, type Item } from './dialogs'
import { chosenOutput, watchDevices } from './devices'
import { dragging } from './drag'
import { beats, ids, inTauri, PPQ, q, transportName, type Clip, type Track } from './engine'
import { icon } from './icons'
import { fxLabel, loadKinds, openEffectEditor, openEffectPicker } from './effects'
import { inst, instButton, instClick, instrumentItems, keyButton, loadInstruments, lookForInstruments, openInstrumentPicker, toggleLive, watchInstruments } from './instruments'
import { inputItems, inputLabel, inputsOf, inputTitle, ins, watchInputs } from './inputs'
import { setUpFrames } from './frames'
import { cycleLayout, loadLayout } from './layout'
import { deleteSelectedNote, drawMeters, renderPanel, renderTabs, selectTab, setCommandNames } from './panels'
import { bpb, changed, clip, created, dbToPos, dragNumber, edits, esc, faderDrag, fileName, flush, fmtClock, fmtDb, grid, imports, inlineEdit, isMissing, note, onChange, opening, owe, pointerHeld, projectNo, redraw, run, selectClips, state, toast, toggleMute, toggleSolo, track, typingInPlace, ui, view } from './store'
import { advance, device, loop, pickUp, press, resetPeak, settling, tp } from './transport'
import { clampScroll, draw, dropTarget, follow, hooks, pasteTarget, recordingTracks, rowH, showPlayhead, trackColor, zoom } from './timeline'
import { frameDrawn, startTrail, trail } from './trail'

// First, so that anything that goes wrong while the window builds itself is on record.
startTrail()

loadLayout()

const $ = <T extends HTMLElement = HTMLElement>(sel: string, root: ParentNode = document) => root.querySelector<T>(sel)!

// ------------------------------------------------------------------ top bar (built once, updated in place)
const top = $('#topbar')
top.innerHTML = `
  <span class="logo" title="Crucible">${icon.logo}</span>
  <button class="btn project-btn" id="proj" title="Project: new, open, save, export"><span class="name"></span><span class="dirty"></span>${icon.chevron}</button>
  <span class="sep"></span>
  <div class="group transport">
    <button class="btn" id="t-start" title="Return to start (Home)">${icon.start}</button>
    <button class="btn play" id="t-play" title="Play / stop (Space)">${icon.play}</button>
    <button class="btn rec" id="t-rec" title="Record what the keyboards play on the tracks with an instrument (R). Stop, or Record again, ends the take and puts it on the timeline.">${icon.rec}</button>
  </div>
  <span class="sep"></span>
  <div class="field edit" id="f-tempo" title="Tempo: drag, or click to type"><span class="k">Tempo</span><span class="v"></span></div>
  <div class="field edit" id="f-sig" title="Time signature: click to change"><span class="k">Time sig</span><span class="v"></span></div>
  <div class="field position" title="Position: minutes and seconds"><span class="k">Position</span><span class="v"></span></div>
  <span class="spacer"></span>
  <div class="safety">
    <div class="field headroom" title="The loudest moment of the last second and a half, in dB below the ceiling: 0 is the ceiling, a minus number is room to spare, a plus number is too loud and clips. The red light stays on after any over until you click it."><span class="k">Peak</span><span class="v" style="display:flex;align-items:center;gap:8px"><span id="peak"></span><span class="clip-light" id="clip"></span></span></div>
  </div>
  <span class="sep"></span>
  <div class="device" id="device"><span class="dot"></span><span id="dev-text"></span><span class="xruns" id="xruns"></span></div>
  <button class="btn icon" id="gear" title="Settings (Ctrl+,)">${icon.gear}</button>`

const el = {
  projName: $('#proj .name'), proj: $('#proj'), play: $('#t-play'), rec: $('#t-rec'),
  tempo: $('#f-tempo .v'), sig: $('#f-sig .v'), pos: $('.position .v'), peak: $('#peak'), clip: $('#clip'),
  devBox: $('#device'), dev: $('#dev-text'), xruns: $('#xruns'),
}
/** Which icon the play button shows. Its contents are replaced only when this changes: replacing
 *  them on every update put a new element under the pointer mid-click, and the click was lost. */
let playIcon: boolean | null = null

function updateTop() {
  const p = state.project
  el.projName.textContent = p.name
  el.proj.classList.toggle('is-dirty', state.dirty)
  el.proj.title = state.dirty ? 'Unsaved changes' : state.folder ?? 'Not saved yet'
  el.tempo.textContent = p.tempo_bpm.toFixed(p.tempo_bpm % 1 ? 2 : 0)
  el.sig.textContent = `${p.time_signature[0]}/${p.time_signature[1]}`
  if (playIcon !== tp.playing) { playIcon = tp.playing; el.play.innerHTML = tp.playing ? icon.stop : icon.play }
  el.play.classList.toggle('on', tp.playing)
  el.rec.classList.toggle('on', !!tp.recording)
  // While playing: what the driver really gave. Otherwise: the output that will be used and the
  // rate Windows runs it at.
  const out = chosenOutput()
  el.dev.textContent = device
    ? `${device.sample_rate / 1000} kHz · ${device.driver} · ${device.buffer_frames} · ${device.buffer_ms.toFixed(1)} ms`
    : out ? `${out.name}${out.rate ? ` · ${out.rate / 1000} kHz` : ''}` : 'No audio output'
  el.devBox.title = (device ? `Playing through ${device.device}, ${device.format}. ` : out ? `${out.name}. Opens when you press play. ` : 'No audio output is connected. ') + 'Click for audio settings.'
  el.devBox.classList.toggle('none', !device && !out)
  updateReadouts()
}

/** The parts of the top bar that move while playing. */
function updateReadouts() {
  // Minutes, seconds and tenths, nothing else (asked for 2026-11-26; it showed bar.beat.sixteenth
  // first, which means little for a song that was not made to a click).
  const tenths = Math.floor(tp.pos * 600 / state.project.tempo_bpm + 1e-6)
  const pos = fmtClock(tenths)
  if (el.pos.textContent !== pos) el.pos.textContent = pos
  // Over the ceiling shows a plus: "1.6" read as safe when it was 1.6 dB too loud (2026-11-28).
  el.peak.textContent = Number.isFinite(tp.peakDb) ? `${tp.peakDb > 0.05 ? '+' : ''}${tp.peakDb.toFixed(1)}` : '—'
  el.clip.classList.toggle('hot', tp.clipped)
  const drops = tp.dropouts ? `${tp.dropouts} dropout${tp.dropouts === 1 ? '' : 's'}` : ''
  if (el.xruns.textContent !== drops) el.xruns.textContent = drops
}

// top bar actions
el.proj.onclick = () => {
  const r = el.proj.getBoundingClientRect()
  projectMenu({ x: r.left, y: r.bottom + 4 })
}
function projectMenu(at: { x: number; y: number }) {
  const items: Item[] = [
    { label: 'New project', kbd: 'Ctrl+N', action: newProject },
    { label: 'Open…', kbd: 'Ctrl+O', action: openProject },
    'sep',
    { label: 'Save', kbd: 'Ctrl+S', action: save, disabled: !state.dirty && !!state.folder },
    { label: 'Save as…', kbd: 'Ctrl+Shift+S', action: saveAs },
    { label: 'Browse for audio…', kbd: 'Ctrl+I', action: browseSelected },
    { label: 'Export…', kbd: 'Ctrl+Shift+E', action: () => openExport() },
    'sep',
    { label: 'Undo', small: state.undo ?? 'nothing', action: undo, disabled: !state.undo },
    { label: 'Redo', small: state.redo ?? 'nothing', action: redo, disabled: !state.redo },
    { label: 'History', action: () => { run('history'); selectTab('console') } },
    'sep',
    { label: 'Layout…', kbd: 'Ctrl+Shift+L', action: () => openSettings('Appearance') },
    { label: 'Settings…', kbd: 'Ctrl+,', action: () => openSettings() },
  ]
  menu(at, items)
}

// Closing the window with unsaved changes asks first (D-042). Before 2026-11-26 it just closed.
if (inTauri) {
  import('@tauri-apps/api/window').then(({ getCurrentWindow }) => {
    const w = getCurrentWindow()
    let asking = false
    w.onCloseRequested(async (ev) => {
      ev.preventDefault()
      // The question is there already. If it is not, what it led to hangs, and it is asked again.
      if (asking && layerOpen()) return
      asking = true
      try {
        await stopExport()
        if (!(await confirmUnsaved())) return
        if (state.dirty || imports.busy()) {
          // "Don't save" means it: without this the next start brought the changes back, as after a
          // crash. An engine that does not answer does not keep the window open: then they come back.
          trail('did', 'closing without saving')
          await atMost(5000, run('project.new --discard', { quiet: true }))
        }
        await w.destroy()
      } finally {
        asking = false
      }
    })
  })
}

/** To the start of the song, and show it. During a take the position is the take's clock. */
function toStart() {
  if (tp.recording) return
  tp.pos = 0
  showPlayhead()
  changed()
}
$('#t-start').onclick = toStart
el.play.onclick = () => press('play')
el.rec.onclick = () => press('record')
$('.headroom').onclick = () => { resetPeak(); changed() }
$('#device').onclick = () => openSettings('Audio')
$('#gear').onclick = () => openSettings()

dragNumber($('#f-tempo'), () => state.project.tempo_bpm, {
  min: 20, max: 999, perPx: 0.5, step: 1,
  preview: (v) => (el.tempo.textContent = String(v)),
  commit: (v) => run(`project.tempo ${v}`),
  click: () => inlineEdit($('#f-tempo .v'), String(state.project.tempo_bpm), (v) => run(`project.tempo ${q(v)}`)),
})
$('#f-sig').onclick = (e) => {
  const sigs = ['2/4', '3/4', '4/4', '5/4', '6/8', '7/8', '12/8']
  const r = (e.currentTarget as HTMLElement).getBoundingClientRect()
  menu({ x: r.left, y: r.bottom + 4 }, sigs.map((s) => ({ label: s, action: () => run(`project.signature ${s.replace('/', ' ')}`) })))
}


// ------------------------------------------------------------------ track headers
const rows = $('#header-rows')
$('#headers').insertAdjacentHTML('afterbegin', `<div class="ruler-label"><span>Tracks <span id="track-count"></span></span><button class="snap-btn" id="snap" title="Grid for moving and trimming clips. Hold Alt while dragging to ignore it."></button></div>`)
const SNAPS: [string, number][] = [['Bar', -1], ['Beat', 1], ['1/8', 0.5], ['1/16', 0.25], ['Off', 0]]
const snapLabel = () => SNAPS.find(([, v]) => v === ui.snap)?.[0] ?? `${ui.snap}`
$('#snap').onclick = (e) => {
  const r = (e.currentTarget as HTMLElement).getBoundingClientRect()
  menu({ x: r.left, y: r.bottom + 4 }, SNAPS.map(([label, v]) => ({ label: `Snap: ${label}`, on: v === ui.snap, action: () => { ui.snap = v; changed() } })))
}

function renderHeaders() {
  const tracks = state.project.tracks
  $('#track-count').textContent = String(tracks.length)
  $('#snap').textContent = `Snap ${snapLabel()}`
  rows.innerHTML = tracks.map((t) => `
    <div class="track ${t.id === ui.selTrack ? 'sel' : ''}" data-id="${t.id}" style="--c:${trackColor(t.id)}">
      <div class="color"></div>
      <div class="body">
        <div class="row1"><span class="kind" title="${t.instrument ? 'A track with an instrument' : inputsOf(t) ? 'A track hearing an input' : 'A track'}">${t.instrument ? icon.keys : inputsOf(t) ? icon.mic : icon.wave}</span><span class="tname">${esc(t.name)}</span>${inputHtml(t)}${instHtml(t)}<button class="tbtn opt" title="Options: browse for audio, an input, an instrument">${icon.wrench}</button></div>
        <div class="row2">
          <button class="tbtn m ${t.mute ? 'on' : ''}" title="Mute (M)">M</button>
          <button class="tbtn s ${t.solo ? 'on' : ''}" title="Solo (S)">S</button>
          <div class="hfader" title="Volume: drag, Shift for fine, double-click for 0 dB" style="--p:${dbToPos(t.gain_db)}"><div class="rail"></div><div class="fill"></div><div class="thumb"></div></div>
          <span class="knob-num gain" title="Volume: drag, Shift for fine, double-click for 0 dB">${fmtDb(t.gain_db)} dB</span>
          <button class="tbtn fx ${t.effects.length ? 'on' : ''}" title="${t.effects.length ? `Effects: ${t.effects.map(fxLabel).join(', ')}` : 'Add an effect'}">FX</button>
        </div>
      </div>
    </div>`).join('') + `<div class="add-track"><button class="btn" data-add="audio">${icon.plus} Audio</button><button class="btn" data-add="input" title="A track that hears input 1 of the interface live: a guitar or a microphone">${icon.plus} Input</button><button class="btn" data-add="instrument">${icon.plus} Instrument</button></div>`

  rows.querySelectorAll<HTMLElement>('.track').forEach((row) => {
    const id = +row.dataset.id!
    const t = track(id)!
    row.onpointerdown = () => { if (ui.selTrack !== id) { ui.selTrack = id; changed() } }
    row.oncontextmenu = (e) => {
      if (e.target instanceof Element && e.target.closest('input')) return // its own menu: copy and paste
      e.preventDefault(); ui.selTrack = id; changed(); trackMenu(t, { x: e.clientX, y: e.clientY })
    }
    $('.tname', row).ondblclick = () => rename(t)
    $('.m', row).onclick = (e) => { e.stopPropagation(); toggleMute(id) }
    $('.s', row).onclick = (e) => { e.stopPropagation(); toggleSolo(id) }
    // The instrument, if it has one: a click opens its window; and whether the keyboards play it (D-044).
    const ib = row.querySelector<HTMLElement>('.tinst.inst'), kb = row.querySelector<HTMLElement>('.tbtn.k')
    if (ib) ib.onclick = (e) => { e.stopPropagation(); instClick(t) }
    if (kb) kb.onclick = (e) => { e.stopPropagation(); toggleLive(t, e.ctrlKey || e.shiftKey) }
    // The input it hears live, if any (D-057): a click chooses another.
    const inb = row.querySelector<HTMLElement>('.tinst.in')
    if (inb) inb.onclick = (e) => { e.stopPropagation(); const r = inb.getBoundingClientRect(); menu({ x: r.left, y: r.bottom + 4 }, inputItems(t)) }
    // Its options (D-060, his word 2026-12-05: "an 'Options' dropdown that every track should have").
    $('.opt', row).onclick = (e) => { e.stopPropagation(); const r = (e.currentTarget as HTMLElement).getBoundingClientRect(); menu({ x: r.left, y: r.bottom + 4 }, trackOptions(t)) }
    // Effects from the track itself (asked for 2026-11-26); pan is on the mixer strip.
    $('.fx', row).onclick = (e) => { e.stopPropagation(); const r = (e.currentTarget as HTMLElement).getBoundingClientRect(); fxMenu(id, { x: r.left, y: r.bottom + 4 }) }
    const g = $('.gain', row), hf = $('.hfader', row)
    // The slider is the mixer's fader lying down: the same law, the same command, calm to drag.
    faderDrag(hf, 'x', () => t.gain_db, (db) => { hf.style.setProperty('--p', String(dbToPos(db))); g.textContent = `${fmtDb(db)} dB` }, (db) => `track.gain #${id} ${db}`)
    // The number: drag it up or down, or click it and type the exact value.
    dragNumber(g, () => t.gain_db, { min: -60, max: 24, perPx: 0.1, step: 0.1, reset: 0, preview: (v) => (g.textContent = `${fmtDb(v)} dB`), commit: (v) => run(`track.gain #${id} ${+v.toFixed(6)}`), live: (v) => `track.gain #${id} ${v}`,
      click: () => inlineEdit(g, fmtDb(t.gain_db), (v) => run(`track.gain #${id} ${q(v.replace(/\s*db$/i, ''))}`)) })
  })
  rows.querySelectorAll<HTMLButtonElement>('[data-add]').forEach((b) => (b.onclick = () => addTrack(b.dataset.add as 'audio' | 'input' | 'instrument')))
}

/** The input button of a track that hears one (D-057); nothing otherwise, as Browse, inputs and
 *  instruments are in the track's options (D-060). Red when the input cannot be heard. */
function inputHtml(t: Track): string {
  if (!inputsOf(t)) return ''
  return `<button class="tinst in on ${ins.trouble ? 'bad' : ''}" title="${esc(inputTitle(t))}">${esc(inputLabel(t))}</button>`
}

/** The instrument and keyboard buttons of a track with an instrument, or with one on its way
 *  (D-044); nothing otherwise. */
function instHtml(t: Track): string {
  const b = instButton(t)
  if (!b) return ''
  const k = keyButton(t)
  return `<button class="tinst inst ${b.cls}" title="${esc(b.title)}"><span>${esc(b.label)}</span>${b.sound ? `<em>${esc(b.sound)}</em>` : ''}</button>` + (!t.instrument ? '' :
    `<button class="tbtn k ${k.on ? 'on' : ''} ${k.on && inst.hit ? 'hit' : ''}" title="${esc(k.title)}">${icon.keys}</button>`)
}

/** A track's options: its wrench, and the lower half of its right-click menu (D-060, his word
 *  2026-12-05: "A track is a track, adjustable"). Any track takes audio files, an input and an
 *  instrument, and can have all three. */
function trackOptions(t: Track): Item[] {
  void lookForInstruments()
  return [
    { label: 'Browse for audio…', small: 'after its last clip', action: () => void importPick(t.id, trackEnd(t.id), true) },
    { head: 'Input' },
    ...inputItems(t),
    ...(inputsOf(t) ? [{ label: 'Remove input', small: 'stop hearing it', action: () => run(`track.source #${t.id} none`) }] : []),
    ...instrumentItems(t),
  ]
}

function trackMenu(t: Track, at: { x: number; y: number }) {
  const i = state.project.tracks.findIndex((x) => x.id === t.id), n = state.project.tracks.length
  menu(at, [
    { label: 'Rename', kbd: 'F2', action: () => rename(t) },
    { label: 'Move up', action: () => run(`track.move #${t.id} ${i}`), disabled: i === 0 },
    { label: 'Move down', action: () => run(`track.move #${t.id} ${i + 2}`), disabled: i === n - 1 },
    { label: 'Effects…', action: () => fxMenu(t.id, at) },
    'sep',
    ...trackOptions(t),
    'sep',
    { label: 'Remove track', kbd: 'Ctrl+Del', danger: true, action: () => removeTrack(t.id) },
  ])
}

const removeTrack = (id: number | null) => edits.do(async () => { if (track(id)) await run(`track.remove #${id}`) })

function rename(t: { id: number; name: string }) {
  ensureVisible(t.id)
  view.redraw()
  const nameEl = rows.querySelector<HTMLElement>(`.track[data-id="${t.id}"] .tname`)
  if (nameEl) inlineEdit(nameEl, t.name, (v) => run(`track.rename #${t.id} ${q(v)}`), true)
}

let adding = false
async function addTrack(kind: 'audio' | 'input' | 'instrument') {
  if (adding) return // a double click is one track
  adding = true
  try { await addOne(kind) } finally { adding = false }
}
async function addOne(kind: 'audio' | 'input' | 'instrument') {
  const base = kind === 'audio' ? 'Audio' : kind === 'input' ? 'Input' : 'Instrument'
  let k = state.project.tracks.length + 1
  while (state.project.tracks.some((t) => t.name === `${base} ${k}`)) k++
  // Every track is the same kind of thing (D-060); the three buttons are shortcuts that start one
  // with a file, with input 1 (D-057) or with an instrument.
  const r = await run(`track.add ${q(`${base} ${k}`)}${kind === 'input' ? ' --input 1' : ''}`)
  if (r[0]?.ok) {
    const t = state.project.tracks.at(-1)
    if (t) { ui.selTrack = t.id; ensureVisible(t.id); changed() }
    // The instrument, straight away; but not in place of something opened in the meantime.
    if (t && kind === 'instrument' && !layerOpen()) void openInstrumentPicker(t)
    // A file, straight away (his word, 2026-12-05).
    if (t && kind === 'audio') void importPick(t.id, 0, true)
  }
}

function ensureVisible(id: number) {
  const i = state.project.tracks.findIndex((t) => t.id === id)
  const viewH = $('#timeline-wrap').clientHeight - 30
  const h = rowH()
  if (i * h < ui.scrollY) ui.scrollY = i * h
  else if ((i + 1) * h > ui.scrollY + viewH) ui.scrollY = (i + 1) * h - viewH
  clampScroll()
}

$('#headers').addEventListener('wheel', (e) => { e.preventDefault(); ui.scrollY += e.deltaY; clampScroll(); redraw() }, { passive: false })
// The browser moves this list by itself, to show the button that Tab has come to: the lanes go along.
// Until 2026-12-23 every track then stood beside another one's lane.
$('#headers').addEventListener('scroll', () => {
  const box = $('#headers')
  if (!box.scrollTop) return
  ui.scrollY += box.scrollTop
  box.scrollTop = 0
  clampScroll(); redraw()
})
view.redraw = () => { rows.style.transform = `translateY(${-ui.scrollY}px)`; draw(); updateReadouts() }

// ------------------------------------------------------------------ clip editing (all real engine commands)
// One after another (`edits`), each on what is selected by then: Ctrl+D twice copies the copy, and
// Delete right after it takes the copy away again. Until 2026-12-22 a quick second key worked on
// what the first had found.
const selIds = () => [...ui.selClips].filter((i) => clip(i))
async function runSelecting(line: string, handles?: string[]) {
  const r = await run(line, { handles })
  const made = created(r)
  if (made.length) { selectClips(made); changed() }
  return r.at(-1)
}
const onClips = (work: (list: string, all: number[]) => Promise<unknown>) => edits.do(async () => { const s = selIds(); if (s.length) await work(ids(s), s) })
const undo = () => edits.do(() => run('undo'))
const redo = () => edits.do(() => run('redo'))
const copyClips = () => onClips((s) => run(`edit.copy ${s}`))
// What is gone leaves the selection by itself (`onChange` below); what was clicked meanwhile stays in it.
const cutClips = () => onClips((s) => run(`edit.cut ${s}`))
const deleteClips = () => onClips((s) => run(`clip.remove ${s}`))
const duplicateClips = () => onClips((s) => runSelecting(`clip.copy ${s}`))
const pasteClips = (trackId?: number | null, at?: number) => edits.do(async () => {
  const t = pasteTarget()
  const tr = trackId ?? t.track
  if (tr == null) return toast('info', 'Add a track first')
  const line = `edit.paste #${tr} ${at ?? t.at}`, r = await runSelecting(line, ['E5017'])
  if (r?.code !== 'E5017') return
  // Copied in a project at another rate: the same question as for a file.
  const { rate, seconds } = rateIn(r), project = projectNo
  await layerFree()
  if (project === projectNo && await askConvert([['The copied audio', rate, seconds]], state.project.sample_rate, 'import') === 'convert' && project === projectNo) await runSelecting(`${line} --convert`)
})
const splitClips = () => edits.do(async () => {
  if (ui.range) return splitRange()
  const at = Math.round(tp.pos * PPQ)
  let s = selIds()
  if (!s.length) s = state.project.clips.filter((c) => c.track === ui.selTrack && c.start < at && c.start + c.length > at).map((c) => c.id)
  if (!s.length) return toast('info', 'Nothing to split', 'Put the playhead over a clip, select it, then Ctrl+E.')
  await runSelecting(`clip.split ${ids(s)} ${beats(at)}`)
})
const nudge = (dir: number, bar: boolean) => onClips(async (s, all) => {
  const first = all.reduce((m, i) => Math.min(m, clip(i)!.start), Infinity)
  const by = Math.max(Math.round(dir * (bar ? bpb() : grid() || 0.25) * PPQ), -first)
  if (by) await run(`clip.move ${s} --by ${beats(by)}`)
})
function renameClip(c: Clip) {
  textPrompt('Rename clip', c.name, (name) => run(`clip.rename #${c.id} ${q(name)}`))
}

// ------------------------------------------------------------------ the marked part (D-045)
const rangeLine = (cmd: string, extra = '') => {
  const r = ui.range!, at = (b: number) => beats(Math.round(b * PPQ))
  return `${cmd} ${r.tracks.map((t) => `#${t}`).join(',')} ${at(r.start)} ${at(r.end)}${extra}`
}
async function splitRange() {
  if (!ui.range) return
  const last = (await run(rangeLine('range.split'))).at(-1)
  if (last?.ok) { ui.range = null; selectClips(last.data.inside ?? []); changed() }
}
const deleteRange = () => edits.do(async () => {
  if (!ui.range) return
  if ((await run(rangeLine('range.delete'))).at(-1)?.ok) { ui.range = null; changed() }
})
/** Whether an audio clip on the marked tracks starts (in) or ends (out) inside the marked part. */
function rangeFades(side: 'in' | 'out'): boolean {
  const r = ui.range
  return !!r && state.project.clips.some((c) => {
    if (!r.tracks.includes(c.track) || c.content.kind !== 'audio') return false
    const at = (side === 'in' ? c.start : c.start + c.length) / PPQ
    return side === 'in' ? at >= r.start && at < r.end : at > r.start && at <= r.end
  })
}
hooks.rangeMenu = (at) => {
  if (!ui.range) return
  const fin = rangeFades('in'), fout = rangeFades('out')
  menu(at, [
    { label: 'Split into its own clip', kbd: 'Ctrl+E', action: splitClips },
    { label: 'Fade in over it', action: () => run(rangeLine('range.fade', ' in')), disabled: !fin, small: fin ? undefined : "Mark from before a clip's start" },
    { label: 'Fade out over it', action: () => run(rangeLine('range.fade', ' out')), disabled: !fout, small: fout ? undefined : "Mark to past a clip's end" },
    { label: 'Export it…', action: () => openExport('marked') },
    'sep',
    { label: 'Delete it', kbd: 'Del', danger: true, action: deleteRange },
  ])
}

hooks.openClip = (c) => {
  if (c.content.kind === 'audio' && isMissing(c)) return findMissing(c.content.source)
  selectClips([c.id]); selectTab(c.content.kind === 'midi' ? 'piano' : 'clip')
}
hooks.clipMenu = (c, at) => {
  const n = ui.selClips.size
  const many = n > 1 ? ` ${n} clips` : ''
  const lost = c.content.kind === 'audio' && isMissing(c) ? c.content.source : null
  menu(at, [
    ...(lost ? [{ label: 'Find the missing file…', action: () => findMissing(lost) }, 'sep' as const] : []),
    { label: `Cut${many}`, kbd: 'Ctrl+X', action: cutClips },
    { label: `Copy${many}`, kbd: 'Ctrl+C', action: copyClips },
    { label: 'Paste at playhead', kbd: 'Ctrl+V', action: () => pasteClips() },
    { label: `Duplicate${many}`, kbd: 'Ctrl+D', action: duplicateClips },
    { label: 'Split at playhead', kbd: 'Ctrl+E', action: splitClips },
    'sep',
    { label: 'Open in editor', action: () => hooks.openClip(c) },
    { label: 'Rename…', action: () => renameClip(c), disabled: n > 1 },
    ...(c.content.kind === 'midi' ? [{ label: 'Quantize to 1/16', action: () => run(`clip.quantize #${c.id}`) }] : []),
    'sep',
    { label: `Delete${many}`, kbd: 'Del', danger: true, action: deleteClips },
  ])
}
hooks.emptyMenu = (trackId, at, pos) => {
  const t = track(trackId)
  menu(pos, [
    { label: 'Paste here', kbd: 'Ctrl+V', action: () => pasteClips(trackId, at) },
    { label: 'Import audio here…', kbd: 'Ctrl+I', action: () => importPick(trackId, at) },
    ...(t ? [{ label: 'New MIDI clip here', action: () => runSelecting(`clip.add #${t.id} ${Math.floor(at / bpb()) * bpb()} ${bpb()}`) }] : []),
    { label: 'Select all clips', kbd: 'Ctrl+A', action: () => { selectClips(state.project.clips.map((c) => c.id)); changed() } },
  ])
}

// ------------------------------------------------------------------ audio import
/** Import files. `after`: onto this track, each file after the track's last clip (Browse, his
 *  word 2026-12-05: "Subsequent browse selections on that track should always put the file in front
 *  of the previous"). Otherwise the first at `at` on this track, and every other one, and any that
 *  would overlap, on a new track named after its file. Files are used where they are, never copied
 *  (D-049), so a project that was never saved takes them too. One that cannot be read is left out
 *  and named at the end; it does not keep the others out (2026-12-22). A second lot waits for the
 *  first, so the two do not take the same place. */
const importFiles = (paths: string[], trackId: number | null, at: number, after = false) => {
  const project = projectNo
  return imports.do(() => importNow(paths, trackId, at, after, () => project !== projectNo))
}
async function importNow(paths: string[], trackId: number | null, at: number, after: boolean, gone: () => boolean) {
  let target = track(trackId) ? trackId : null, done = 0
  const made: number[] = [], bad: string[] = []
  // Once the person has agreed to convert, the rest of the files in this drop are converted too.
  let convert = false
  for (const path of paths) {
    if (gone()) break // another project is there, or on its way: these were not for it
    let [imp] = await run(`audio.import ${q(path)}${convert ? ' --convert' : ''}`, { handles: 'all' })
    if (imp?.code === 'E5017') {
      // A file at another rate: ask, instead of refusing it. Not in place of what is open just now.
      const { rate, seconds } = rateIn(imp)
      const audioClips = state.project.clips.some((c) => c.content.kind === 'audio' && c.content.frames)
      await layerFree()
      const answer = gone() ? null : await askConvert([[fileName(path), rate, seconds]], state.project.sample_rate, 'import', !audioClips)
      if (gone() || !answer || (answer === 'project' && !(await run(`project.rate ${rate}`))[0]?.ok)) break
      convert ||= answer === 'convert'
      ;[imp] = await run(`audio.import ${q(path)}${convert ? ' --convert' : ''}`, { handles: 'all' })
    }
    if (gone()) break
    done++
    const refuse = (why: string) => bad.push(`${fileName(path)}: ${why}`)
    if (!imp?.ok) { refuse(imp ? `${imp.title}. ${imp.message} (${imp.code})` : 'no answer'); continue }
    // Four channels are an impulse response, which the reverb takes and a clip does not. The engine
    // says so (E5012) only to a track, and none is made for a file that is refused.
    if (imp.data.channels > 2) {
      const why = `it has ${imp.data.channels} channels; a clip has one or two`
      note('E5012', `${fileName(path)}: ${why}`)
      refuse(`${why} (E5012)`)
      continue
    }
    const converted = imp.data.converted === true
    // The track can be gone by now: removed meanwhile, or of the project before this one, chosen in
    // the moment before the new one showed (2026-12-23). The file gets one of its own.
    if (target !== null && !track(target)) target = null
    if (after && target !== null) at = trackEnd(target)
    // Never stack a file on top of audio already there: use a new track instead.
    const p = state.project, lenBeats = imp.data.frames / ((imp.data.rate * 60) / p.tempo_bpm)
    if (target !== null && p.clips.some((c) => c.track === target && c.start / PPQ < at + lenBeats && (c.start + c.length) / PPQ > at)) target = null
    if (target === null) {
      // A file's name can be longer than a track's may be.
      const [added] = await run(`track.add ${q([...String(imp.data.name).replace(/\.\w+$/, '')].slice(0, 100).join('').trim() || 'Audio')}`)
      if (gone() || !added?.ok) break
      target = added.data.id
    }
    const [placed] = await run(`clip.place #${target} ${beats(Math.round(at * PPQ))} ${q(imp.data.source)}${converted ? ' --convert' : ''}`, { handles: 'all' })
    if (placed?.ok) made.push(...created([placed]))
    else if (!gone()) refuse(placed ? `${placed.message} (${placed.code})` : 'no answer')
    if (!after) target = null
  }
  const left = paths.length - done
  if (left && paths.length > 1) toast('info', 'The import was stopped', `${left} of ${paths.length} files ${left === 1 ? 'was' : 'were'} left out.`)
  if (gone()) return
  if (made.length) { selectClips(made); changed() }
  if (bad.length) toast('error', bad.length === 1 ? 'A file could not be imported' : `${bad.length} of ${paths.length} files could not be imported`, bad.slice(0, 3).join(' ') + (bad.length > 3 ? ' The console names the rest.' : ''))
}

/** A clip's file is not where the project says (D-049): the system's picker, to show where it
 *  is now. The engine looks beside it for the project's other missing files. */
async function findMissing(source: string) {
  const [file] = await pickFiles(`Where is ${fileName(source)} now?`, parentOf(source))
  if (!file) return
  const [r] = await run(`audio.locate ${q(source)} ${q(file)}`)
  if (r?.ok) toast('info', r.text?.split('\n')[0] ?? 'Found', r.text?.split('\n')[1] ?? '')
}

/** Browse for audio (Ctrl+I, the menus, + Audio): straight to the system's file picker. Before
 *  2026-11-26 it asked for a path to be typed. */
async function importPick(trackId: number | null, at: number, after = false) {
  const files = await pickFiles('Import audio')
  if (files.length) await importFiles(files, trackId, at, after)
}
/** Where a track's last clip ends, in beats: where Browse puts the next file. */
function trackEnd(id: number): number {
  return Math.max(0, ...state.project.clips.filter((c) => c.track === id).map((c) => (c.start + c.length) / PPQ))
}
/** Browse from the project menu or Ctrl+I: onto the selected track, after its last clip, like the
 *  track's own Browse; with no track selected, onto a new track. */
function browseSelected() {
  const t = track(ui.selTrack)
  void importPick(t ? t.id : null, t ? trackEnd(t.id) : 0, !!t)
}

/** The FX button on a track: its effects, and adding one. Straight to the picker when it has none. */
function fxMenu(trackId: number, at: { x: number; y: number }) {
  const t = track(trackId)
  if (!t) return
  if (!t.effects.length) return openEffectPicker(t)
  menu(at, [
    ...t.effects.map((f, i): Item => ({ label: `${fxLabel(f)}…`, small: f.bypass ? 'bypassed' : `slot ${i + 1}`, action: () => openEffectEditor(t.id, i + 1) })),
    'sep',
    { label: 'Add effect…', action: () => openEffectPicker(t), disabled: t.effects.length >= 8 },
  ])
}

// Files dropped on the window (Tauri gives real paths; a plain browser does not).
if (inTauri) {
  import('@tauri-apps/api/webview').then(({ getCurrentWebview }) => getCurrentWebview().onDragDropEvent((ev) => {
    if (ev.payload.type === 'drop') void dropped(ev.payload.paths, ev.payload.position)
  }))
}
async function dropped(paths: string[], pos: { x: number; y: number }) {
  if (layerOpen()) return toast('info', 'Not imported', 'Close the open dialog first, then drop the files again.')
  if (opening()) return toast('info', 'Not imported', 'Another project is opening. Drop the files again once it is there.')
  const dpr = devicePixelRatio || 1
  const t = dropTarget(pos.x / dpr, pos.y / dpr)
  // A project is opened, not imported (2026-12-22).
  const songs = paths.filter((p) => /\.crucible$/i.test(p))
  if (songs.length && songs.length === paths.length) { if (await confirmUnsaved()) await openFile(songs[0]) }
  else {
    if (songs.length) toast('info', 'The project was left out', 'Drop a Crucible project on its own to open it.')
    await importFiles(paths.filter((p) => !songs.includes(p)), t.track, t.at)
  }
}

// ------------------------------------------------------------------ frames: resize and hide (frames.ts)
setUpFrames()

// ------------------------------------------------------------------ transport loop
// The draw loop runs only while something moves: playing, or meters falling back after stop.
let last = 0, looping = false
loop.start = () => {
  if (looping) return
  looping = true
  last = performance.now()
  requestAnimationFrame(frame)
}
// Frame cost, measured: the budget is 8 ms of work per frame (01-vision-and-priorities.md).
export const perf = { frames: 0, totalMs: 0, worstMs: 0 }
let rolling = false
function frame(now: number) {
  const t0 = performance.now()
  const dt = Math.min(0.1, (now - last) / 1000)
  last = now
  advance(dt)
  if (tp.playing !== rolling) { rolling = tp.playing; if (rolling) showPlayhead() }
  if (tp.playing) follow()
  if (tp.recording) recordingTracks.ids = [...inst.byTrack.values()].filter((i) => i.state === 'loaded' && i.live).map((i) => i.track)
  draw(); drawMeters(); updateReadouts()
  const ms = performance.now() - t0
  perf.frames++; perf.totalMs += ms; perf.worstMs = Math.max(perf.worstMs, ms)
  frameDrawn(ms)
  if (settling()) requestAnimationFrame(frame)
  else looping = false
}
// What the window holds, from outside: for its tests (tools/gui-*.ts) and for looking into a problem.
Object.assign(window, { __crucible: { perf, draw, drawMeters, state: () => state, ui, tp, run, edits, imports, changed, flush, advance, press } })

// ------------------------------------------------------------------ render on change
// Delete and the arrows act where the last press among notes or clips was: in the piano roll, or on
// the timeline, which says so itself. Play, a tab or a track's button leaves that as it is: the note is
// still lit, and Delete took the clip that holds it instead (2026-12-23).
addEventListener('pointerdown', (e) => {
  if (ui.tab === 'piano' && e.target instanceof Element && e.target.closest('#panel-body')) ui.focus = 'piano'
}, true)
const inPiano = () => ui.focus === 'piano' && ui.tab === 'piano' && ui.panelOpen

onChange(() => {
  if (ui.selTrack !== null && !track(ui.selTrack)) ui.selTrack = null
  // A track removed takes its part of the mark with it.
  const marked = ui.range?.tracks.filter(track)
  if (ui.range && marked!.length < ui.range.tracks.length) ui.range = marked!.length ? { ...ui.range, tracks: marked! } : null
  if ([...ui.selClips].some((i) => !clip(i))) selectClips([...ui.selClips].filter((i) => clip(i)))
  if (ui.selClip !== null && !clip(ui.selClip)) ui.selClip = null
  clampScroll()
  rows.style.transform = `translateY(${-ui.scrollY}px)`
  // With a mouse button held, only the canvas is redrawn. Rebuilding the page now would replace
  // the element being clicked or dragged; it is rebuilt when the button is released. The same
  // while a name or a number is typed in its place.
  if (pointerHeld() || typingInPlace()) { owe(); draw(); return }
  updateTop()
  renderHeaders()
  renderTabs()
  renderPanel()
  draw()
})

// ------------------------------------------------------------------ keyboard
// The browser inside the window has keys and a menu of its own: reload, print, find, back. In a DAW
// they only do harm: F5 in a take loaded the whole window afresh (2026-12-22). Text fields and the
// console keep the menu, for copy and paste.
if (inTauri) addEventListener('contextmenu', (e) => {
  if (!(e.target instanceof Element && e.target.closest('input, textarea, .console .out'))) e.preventDefault()
})
/** With Ctrl: Save, Open, New, Import, Export, Settings. They work while something is typed on the
 *  page as well: Ctrl+S in the tempo box or the console used to do nothing (2026-12-23). */
function fileKey(e: KeyboardEvent): (() => unknown) | null {
  if (!(e.ctrlKey || e.metaKey) || e.altKey) return null
  switch (e.key.toLowerCase()) {
    case 's': return e.shiftKey ? saveAs : save
    case 'o': return openProject
    case 'n': return newProject
    case 'i': return browseSelected
    case 'e': return e.shiftKey ? () => openExport() : null
    case ',': return () => openSettings()
  }
  return null
}
const BROWSER_KEYS = new Set(['F3', 'F5', 'F7', 'BrowserBack', 'BrowserForward', 'BrowserRefresh', 'BrowserSearch', 'BrowserHome'])
// Heard before anything else: a text field keeps its keys to itself, and F5 in the console did it too.
addEventListener('keydown', (e) => {
  const ctrl = e.ctrlKey || e.metaKey
  if (inTauri && (BROWSER_KEYS.has(e.key) || (e.altKey && /^Arrow(Left|Right)$/.test(e.key)) || (ctrl && /^[a-z0-9]$/i.test(e.key) && !'acvxyz'.includes(e.key.toLowerCase())))) e.preventDefault()
  // F9 marks the moment in the log. It works everywhere, also while typing or in a dialog.
  if (e.key === 'F9') { e.preventDefault(); if (!e.repeat) markPrompt() }
  const file = !layerOpen() && !opening() && e.target instanceof HTMLElement && e.target.matches('input, select, textarea') ? fileKey(e) : null
  if (file) {
    e.preventDefault(); e.stopPropagation()
    if (e.repeat) return
    ;(e.target as HTMLElement).blur() // what was typed is taken first
    void file()
  }
}, true)

/** A held key repeats thirty times a second. For the few that may, the next repeat waits until
 *  the last one's command is done, so nothing goes on after the key is let go. */
let repeating: Promise<unknown> | null = null
function steady(e: KeyboardEvent, f: () => Promise<unknown>) {
  e.preventDefault()
  if (e.repeat && repeating) return
  const mine = f().finally(() => { if (repeating === mine) repeating = null })
  repeating = mine
}
const MAY_REPEAT = new Set(['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', '+', '=', '-', '_'])

addEventListener('keydown', (e) => {
  const ctrl = e.ctrlKey || e.metaKey
  const k = e.key.toLowerCase()
  if (e.key === 'F9') return
  if (e.key === 'Escape' && layerOpen()) return closeLayer()
  if (e.target instanceof Element && e.target.matches('input, select, textarea')) return
  if (layerOpen() || opening()) return
  const sel = ui.selTrack
  const handled = () => e.preventDefault()
  // Any other key does its thing once, however long it is held: a held Space used to start and stop
  // the song again and again (2026-12-22).
  if (e.repeat && !MAY_REPEAT.has(e.key) && !(ctrl && (k === 'z' || k === 'y'))) { if (e.key !== 'Tab') handled(); return }
  // While something is dragged only Play and Record work: undo or Delete would pull it out from
  // under the pointer. (Escape takes the drag back: drag.ts.)
  if (dragging() && !(!ctrl && [' ', 'r'].includes(k))) return handled()
  // Selected text (the Console's output, a message) is the person's to copy to the Windows
  // clipboard. Copy, cut and select-all act on clips only when no text is selected. Before
  // 2026-11-25 Ctrl+C always copied clips, so copying an error message from the Console failed.
  const text = getSelection()
  if (ctrl && (k === 'c' || k === 'x' || k === 'a') && text && !text.isCollapsed && text.toString().trim()) return
  const file = fileKey(e)
  if (file) { handled(); void file(); return }
  if (ctrl) {
    if (k === 'z' && !e.shiftKey) steady(e, undo)
    else if ((k === 'z' && e.shiftKey) || k === 'y') steady(e, redo)
    else if (k === 'e') { handled(); splitClips() }
    else if (k === 'c') { handled(); copyClips() }
    else if (k === 'x') { handled(); cutClips() }
    else if (k === 'v') { handled(); pasteClips() }
    else if (k === 'd') { handled(); duplicateClips() }
    else if (k === 'a') { handled(); ui.focus = 'timeline'; selectClips(state.project.clips.map((c) => c.id)); changed() }
    else if (k === 'l' && e.shiftKey) { handled(); toast('info', `Layout: ${cycleLayout().name}`) }
    else if (k === 'delete' || k === 'backspace') { handled(); removeTrack(ui.selTrack) }
    else if (k === 't') { handled(); addTrack(e.shiftKey ? 'audio' : 'instrument') }
    return
  }
  switch (e.key) {
    case ' ': handled(); press('play'); break
    case 'r': case 'R': handled(); press('record'); break
    case 'Home': case 'Enter': handled(); toStart(); break
    case 'm': case 'M': if (sel) toggleMute(sel); break
    case 's': case 'S': if (sel) toggleSolo(sel); break
    case 'Delete': case 'Backspace':
      handled()
      // In the piano roll it means the note, never the clip the notes are in (2026-12-22).
      if (inPiano()) { if (!deleteSelectedNote()) toast('info', 'No note is selected', 'Click a note, then press Del. To delete the clip, click it in the timeline first.'); break }
      if (ui.range) deleteRange()
      else if (ui.selClips.size) deleteClips()
      else if (sel) toast('info', 'Ctrl+Delete removes the track', 'Delete on its own removes selected clips.')
      break
    case 'Escape': if (ui.range) { ui.range = null; changed() } else if (ui.selClips.size) { selectClips([]); changed() } break
    case 'ArrowLeft': case 'ArrowRight': if (selIds().length && !inPiano()) steady(e, () => nudge(e.key === 'ArrowLeft' ? -1 : 1, e.shiftKey)); break
    case 'F2': if (sel) { handled(); rename(track(sel)!) } break
    case 'ArrowUp': case 'ArrowDown': {
      handled()
      const ts = state.project.tracks
      if (!ts.length) break
      const i = ts.findIndex((t) => t.id === sel)
      const j = i < 0 ? 0 : Math.max(0, Math.min(ts.length - 1, i + (e.key === 'ArrowUp' ? -1 : 1)))
      ui.selTrack = ts[j].id; ensureVisible(ts[j].id); changed(); break
    }
    case '+': case '=': zoom(1.25); break
    case '-': case '_': zoom(0.8); break
    case '1': selectTab('mixer'); break
    case '2': selectTab('piano'); break
    case '3': selectTab('clip'); break
    case '`': handled(); selectTab('console'); break
    case 'b': case 'B': ui.panelOpen = !ui.panelOpen; changed(); break
  }
})

// ------------------------------------------------------------------ start
async function start() {
  ui.log.push({ kind: 'help', text: `Crucible console. Connected to the engine through the ${transportName}. Type help.` })
  await run('project.state', { quiet: true })
  await pickUp()
  await loadKinds()
  ui.selTrack = state.project.tracks[0]?.id ?? null
  watchDevices()
  watchInstruments()
  void loadInstruments()
  watchInputs()
  document.fonts?.ready.then(() => changed()) // canvases redraw once the bundled fonts are in
  const help = await run('help', { quiet: true })
  setCommandNames([...(help[0]?.text ?? '').matchAll(/^\s{2}([a-z][\w.]*)/gm)].map((m) => m[1]))
  // Started by a double-click on a project file (D-046): open it.
  if (inTauri) {
    const [asked] = await run('ui.startup_file', { quiet: true })
    const file = asked?.ok ? asked.data?.file : null
    // Asked, in case something was begun already while the window was starting.
    if (file && await confirmUnsaved()) await openFile(file)
  }
  changed()
}
start()
