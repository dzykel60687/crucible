// Bottom panel: Mixer, Piano roll, Clip editor, Console. One shown at a time.
import { followPointer } from './drag'
import { pickUp, tp } from './transport'
import { clipPeaks, levelAt } from './wave'
import { piano } from './piano'
import { icon } from './icons'
import { effectMenu, fxLabel, openEffectEditor, openEffectPicker } from './effects'
import { bpb, changed, dbToPos, dragNumber, eachOf, esc, faderDrag, fmtDb, fmtPan, focus, inlineEdit, liveDrag, run, state, toggleMute, toggleSolo, track, ui, type Tab } from './store'
import { mutedTag } from './takes'
import { trackColor } from './timeline'
import { beats, PPQ, q, type Track } from './engine'
import { beginningWith } from './commands'

const body = document.getElementById('panel-body')!
const tabsEl = document.getElementById('panel-tabs')!
const panelEl = document.getElementById('panel')!
let shownTab: Tab | null = null

/** Put the open editor's playhead where the song is. Each frame while it plays: until 2026-12-28 the
 *  line in the piano roll and the clip editor stood still until something else redrew them. A line of
 *  its own over the canvas, so no note is drawn again for it. */
export let movePlayhead = () => {}
/** `at`: its place in pixels, or null when the song is not in this clip. */
export function playheadIn(view: HTMLElement, at: () => number | null) {
  const line = view.querySelector<HTMLElement>('.ph')!
  let shown = ''
  movePlayhead = () => {
    const x = at(), to = x === null ? 'none' : `translateX(${x.toFixed(1)}px)`
    if (to === shown) return
    shown = to
    line.hidden = x === null
    if (x !== null) line.style.transform = to
  }
}

const TABS: [Tab, string][] = [['mixer', 'Mixer'], ['piano', 'Piano roll'], ['clip', 'Clip editor'], ['console', 'Console']]

export function selectTab(t: Tab) {
  if (t === 'piano') focus('piano') // opened to work in it: Del means its notes, not the clip that was double-clicked
  if (ui.tab === t && ui.panelOpen) { renderPanel(); return }
  ui.tab = t
  ui.panelOpen = true
  changed()
}

export function renderTabs() {
  // Problems put in the console behind the scenes are counted on its tab until it is looked at.
  if (ui.tab === 'console' && ui.panelOpen) ui.unseen = 0
  const badge = (k: Tab) => (k === 'console' && ui.unseen ? ` <span class="badge" title="${ui.unseen} new problem${ui.unseen > 1 ? 's' : ''} in the console">${ui.unseen}</span>` : '')
  tabsEl.innerHTML = TABS.map(([k, label]) => `<button class="tab ${ui.tab === k && ui.panelOpen ? 'on' : ''}" data-tab="${k}">${label}${badge(k)}</button>`).join('')
    + `<span class="spacer"></span><span class="hint">${hint()}</span><button class="btn icon collapse" title="Show or hide the panel (B)">${icon.chevron}</button>`
  tabsEl.querySelectorAll<HTMLButtonElement>('.tab').forEach((b) => (b.onclick = () => {
    const t = b.dataset.tab as Tab
    if (ui.tab !== t || !ui.panelOpen) return selectTab(t)
    ui.panelOpen = false
    changed()
  }))
  tabsEl.querySelector<HTMLButtonElement>('.collapse')!.onclick = () => { ui.panelOpen = !ui.panelOpen; changed() }
  panelEl.classList.toggle('collapsed', !ui.panelOpen)
}

function hint() {
  switch (ui.tab) {
    case 'mixer': return 'Volume and pan: drag · double-click resets · Shift for fine'
    case 'piano': return 'Drag empty space: select · double-click: add or delete a note · Ctrl+wheel: zoom · Shift+wheel: through time'
    case 'clip': return 'Clip gain is applied before the effects · drag the value'
    case 'console': return 'Every button above is one of these commands'
  }
}

export function renderPanel() {
  if (!ui.panelOpen) { shownTab = null; return }
  const enter = shownTab !== ui.tab
  shownTab = ui.tab
  movePlayhead = () => {}
  // The console is never rebuilt while it is open: new lines are added to it, so a half-typed
  // command, a selection and the place scrolled to all stay.
  if (ui.tab === 'console' && !enter) return consoleLines()
  if (ui.tab === 'mixer' && !enter) return mixer()
  if (ui.tab === 'piano' && !enter) return piano()
  const view = document.createElement('div')
  view.className = 'panel-view' + (enter ? ' enter' : '')
  body.replaceChildren(view)
  if (ui.tab === 'mixer') { view.appendChild(strips); strips.scrollLeft = scrolledTo; mixer() }
  else if (ui.tab === 'piano') piano(view)
  else if (ui.tab === 'clip') clipEditor(view)
  else consoleView(view)
}

// ------------------------------------------------------------------ mixer
const meterCanvases = new Map<number, HTMLCanvasElement>()
/** The mixer's strips stand from one change to the next, also while another tab is open. */
const strips = document.createElement('div')
strips.className = 'mixer'
let scrolledTo = 0
strips.onscroll = () => { if (strips.isConnected) { scrolledTo = strips.scrollLeft; drawMeters() } }

function mixer() {
  eachOf<Track | null>(strips, [...state.project.tracks, null], (t) => t?.id ?? 0, (t) => (t?.id === ui.selTrack) + stripHtml(t) + JSON.stringify(t ?? state.project.master_gain_db), strip)
  for (const id of meterCanvases.keys()) if (id && !track(id)) meterCanvases.delete(id)
  drawMeters()
}

function stripHtml(t: Track | null): string {
  const gain = t ? t.gain_db : state.project.master_gain_db, effects = t?.effects ?? []
  return `
    <div class="sname"><i></i><span>${esc(t ? t.name : 'Master')}</span></div>
    <div class="inserts">
      ${effects.map((f, i) => `<button class="insert filled ${f.bypass ? 'off' : ''}" data-fx="${i + 1}" title="${esc(fxLabel(f))}${f.bypass ? ' (bypassed)' : ''}: click to edit, right-click for more">${esc(fxLabel(f))}</button>`).join('')}
      ${t && effects.length < 8 ? '<button class="insert empty" data-slot="fx">+ effect</button>' : ''}
    </div>
    ${t ? `<svg class="pan-knob" viewBox="0 0 34 34" title="Pan"></svg>` : '<div style="height:34px;display:grid;place-items:center;font-size:10.5px;color:var(--text-faint)">STEREO</div>'}
    <div class="fader-area">
      <div class="fader" title="${t ? 'Volume' : 'Master volume'}: drag, Shift for fine, double-click for 0 dB" style="--p:${1 - dbToPos(gain)}"><div class="rail"></div><div class="cap"></div></div>
      <canvas class="meter"></canvas>
    </div>
    <div class="db">${fmtDb(gain)} dB</div>
    <div class="ms">${t ? `<button class="tbtn m ${t.mute ? 'on' : ''}" title="Mute" aria-pressed="${t.mute}">M</button><button class="tbtn s ${t.solo ? 'on' : ''}" title="Solo" aria-pressed="${t.solo}">S</button>` : '<span class="tbtn" style="visibility:hidden"></span>'}</div>`
}

function strip(t: Track | null, was?: HTMLElement): HTMLElement {
  const id = t?.id ?? 0
  const gain = t ? t.gain_db : state.project.master_gain_db
  const el = document.createElement('div')
  el.className = 'strip' + (t ? '' : ' master') + (t && t.id === ui.selTrack ? ' sel' : '')
  el.style.setProperty('--c', t ? trackColor(t.id) : 'var(--accent)')
  el.innerHTML = stripHtml(t)
  // Its list of effects stays where it was scrolled to, once it is on the page.
  const down = was?.querySelector('.inserts')?.scrollTop
  if (down) queueMicrotask(() => { el.querySelector('.inserts')!.scrollTop = down })
  el.onclick = () => { if (t && ui.selTrack !== t.id) { ui.selTrack = t.id; changed() } }
  meterCanvases.set(id, el.querySelector('canvas')!)

  // fader: heard while it is dragged (review D10); the release is the undo step
  // The cap's place comes from a CSS variable, so it is right in the very first frame. Placing it
  // a frame late made every cap jump whenever the mixer was redrawn (found 2026-11-25).
  const fader = el.querySelector<HTMLElement>('.fader')!, dbEl = el.querySelector<HTMLElement>('.db')!
  const place = (db: number) => {
    fader.style.setProperty('--p', String(1 - dbToPos(db)))
    dbEl.textContent = `${fmtDb(db)} dB`
  }
  const target = t ? `track.gain #${t.id}` : 'master.gain'
  faderDrag(fader, 'y', () => gain, place, (db) => `${target} ${db}`)
  // The number under the fader: click it and type the exact value.
  dbEl.style.cursor = 'text'
  dbEl.addEventListener('click', () => inlineEdit(dbEl, fmtDb(gain), (v) => run(`${target} ${q(v.replace(/\s*db$/i, ''))}`)))

  if (t) {
    const knob = el.querySelector<SVGSVGElement>('.pan-knob')!
    const drawKnob = (p: number) => {
      const a = (deg: number) => { const r = (deg - 90) * Math.PI / 180; return [17 + 13 * Math.cos(r), 17 + 13 * Math.sin(r)] }
      const [x0, y0] = a(0), [x1, y1] = a(p * 135)
      const [bx0, by0] = a(-135), [bx1, by1] = a(135)
      knob.innerHTML = `<path d="M${bx0} ${by0} A13 13 0 1 1 ${bx1} ${by1}" stroke="var(--surface-4)" stroke-width="3" fill="none" stroke-linecap="round"/>
        ${Math.abs(p) > 0.005 ? `<path d="M${x0} ${y0} A13 13 0 0 ${p > 0 ? 1 : 0} ${x1} ${y1}" stroke="var(--c)" stroke-width="3" fill="none" stroke-linecap="round"/>` : ''}
        <circle cx="17" cy="17" r="8.5" fill="var(--surface-4)"/><text x="17" y="20.5" text-anchor="middle" font-size="9" fill="var(--text-dim)" font-family="var(--mono)">${fmtPan(p)}</text>`
    }
    drawKnob(t.pan)
    knob.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return
      e.preventDefault(); e.stopPropagation()
      const y0 = e.clientY, p0 = t.pan
      let p = p0
      // Heard while it turns (review D10); the release is the undo step.
      const live = liveDrag((v) => `track.pan #${t.id} ${v}`)
      followPointer(e, {
        move: (m) => { p = Math.max(-1, Math.min(1, p0 + (y0 - m.clientY) / 120 * (m.shiftKey ? 0.1 : 1))); drawKnob(p); live.move(Math.round(p * 100)) },
        end: (kept) => {
          if (!kept) drawKnob(p = p0)
          // Whole percents, but taken back it is what it was, to the last digit.
          if (Math.round(p * 100) !== Math.round(p0 * 100) || live.moved()) void live.end(kept ? Math.round(p * 100) : +(p0 * 100).toFixed(6))
        },
      })
    })
    knob.addEventListener('dblclick', () => run(`track.pan #${t.id} 0`))
    el.querySelector<HTMLButtonElement>('.m')!.onclick = (e) => { e.stopPropagation(); toggleMute(t.id) }
    el.querySelector<HTMLButtonElement>('.s')!.onclick = (e) => { e.stopPropagation(); toggleSolo(t.id) }
    el.querySelectorAll<HTMLButtonElement>('.insert').forEach((b) => {
      const slot = Number(b.dataset.fx)
      b.onclick = (e) => {
        e.stopPropagation()
        if (slot) openEffectEditor(t.id, slot)
        else openEffectPicker(t)
      }
      if (slot) b.oncontextmenu = (e) => { e.preventDefault(); e.stopPropagation(); effectMenu(t, slot, { x: e.clientX, y: e.clientY }) }
    })
  }
  return el
}

const gradients = new WeakMap<CanvasRenderingContext2D, { h: number; g: CanvasGradient }>()
function meterGradient(c: CanvasRenderingContext2D, h: number): CanvasGradient {
  const hit = gradients.get(c)
  if (hit && hit.h === h) return hit.g
  const g = c.createLinearGradient(0, h, 0, 0)
  g.addColorStop(0, '#2fbf7a'); g.addColorStop(0.72, '#3fd18b'); g.addColorStop(0.86, '#f5c542'); g.addColorStop(1, '#ff4757')
  gradients.set(c, { h, g })
  return g
}

/** Draw every meter in view. Called each frame only while something moves. */
export function drawMeters() {
  if (!strips.isConnected) return
  const from = strips.scrollLeft, to = from + strips.clientWidth, dpr = devicePixelRatio || 1
  for (const [id, cv] of meterCanvases) {
    const x = cv.closest<HTMLElement>('.strip')!.offsetLeft
    if (x > to || x + 200 < from) continue
    const w = cv.clientWidth, h = cv.clientHeight
    if (cv.width !== Math.round(w * dpr) || cv.height !== Math.round(h * dpr)) { cv.width = Math.round(w * dpr); cv.height = Math.round(h * dpr) }
    const c = cv.getContext('2d')!
    c.setTransform(dpr, 0, 0, dpr, 0, 0)
    c.fillStyle = '#0a0c10'; c.fillRect(0, 0, w, h)
    const lv = tp.levels.get(id) ?? { l: 0, r: 0, pl: 0, pr: 0 }
    const toY = (lin: number) => { const db = 20 * Math.log10(Math.max(lin, 1e-6)); return h - Math.max(0, Math.min(1, (db + 60) / 66)) * h }
    const bw = (w - 3) / 2
    const g = meterGradient(c, h)
    ;[[lv.l, lv.pl], [lv.r, lv.pr]].forEach(([v, p], k) => {
      const x0 = 1 + k * (bw + 1), y = toY(v)
      c.fillStyle = g; c.fillRect(x0, y, bw, h - y)
      if (p > 0.002) { c.fillStyle = p >= 1 ? '#ff4757' : '#e7e9ee'; c.fillRect(x0, toY(p), bw, 1.5) }
    })
    c.fillStyle = '#ffffff22'; c.fillRect(0, toY(1), w, 1)
  }
}

// ------------------------------------------------------------------ clip editor
/** A clip was deleted here: show none until one is chosen. The next one on the track used to take
 *  its place, so a second click on Delete took that away too. */
let emptied = false
function clipEditor(view: HTMLElement) {
  const chosen = state.project.clips.find((x) => x.id === ui.selClip && x.content.kind === 'audio')
  if (chosen) emptied = false
  const c = chosen ?? (emptied ? undefined : state.project.clips.find((x) => x.track === ui.selTrack && x.content.kind === 'audio'))
  const per = bpb()
  const pos = (t: number) => { const b = t / PPQ; return `${Math.floor(b / per) + 1}.${Math.floor(b % per) + 1}.${Math.floor((b % 1) * 4) + 1}` }
  const src = c?.content.kind === 'audio' ? c.content : null
  view.innerHTML = `<div class="editor">
    <div class="toolbar"><span class="title">${c ? esc(c.name) : 'Clip editor'}</span>${mutedTag(c)}
      ${c ? `<button class="btn solid" data-split title="Split at the playhead (Ctrl+E)">Split at playhead</button><button class="btn" data-del title="Delete (Del)">Delete</button>` : ''}
      <span class="muted">${src ? (src.frames ? `${esc(src.source)} · ${src.rate / 1000} kHz${src.rate !== state.project.sample_rate ? ` <span class="tag demo" title="The file is kept as it is; its sound is converted while it plays">converted to ${state.project.sample_rate / 1000} kHz</span>` : ''} · ${(src.frames / src.rate).toFixed(2)} s` : `${esc(src.source)} <span class="tag demo">no file</span>`) : ''}</span></div>
    ${c && src ? `<div class="split"><div class="lane"><canvas></canvas><i class="ph" hidden></i></div><div class="props">
      <label>Name <span class="val name-edit" title="Click to rename">${esc(c.name)}</span></label>
      <label>Start <span class="val">${pos(c.start)}</span></label>
      <label>Length <span class="val">${+(c.length / PPQ / per).toFixed(3)} bars</span></label>
      <label>From source <span class="val">${+(c.offset / PPQ).toFixed(3)} beats in</span></label>
      <label>Gain <span class="val knob-num" data-gain title="Drag; double-click for 0 dB">${fmtDb(c.gain_db)} dB</span></label>
      <label>Track <span class="val">${esc(state.project.tracks.find((t) => t.id === c.track)?.name ?? '')}</span></label>
      <label>Sample rate <span class="val">${src && src.frames && src.rate !== state.project.sample_rate ? `file ${src.rate} Hz, converted to ${state.project.sample_rate} Hz` : `${state.project.sample_rate} Hz, not converted`}</span></label>
    </div></div>` : '<div class="empty-note">No audio clip selected.<br>Double-click an audio clip in the timeline.</div>'}
  </div>`
  if (!c || !src) return
  view.querySelector<HTMLButtonElement>('[data-split]')!.onclick = () => run(`clip.split #${c.id} ${beats(Math.round(tp.pos * PPQ))}`)
  view.querySelector<HTMLButtonElement>('[data-del]')!.onclick = () => { emptied = true; run(`clip.remove #${c.id}`) }
  const nameEl = view.querySelector<HTMLElement>('.name-edit')!
  nameEl.style.cursor = 'text'
  nameEl.onclick = () => inlineEdit(nameEl, c.name, (v) => run(`clip.rename #${c.id} ${q(v)}`), true)
  const gainEl = view.querySelector<HTMLElement>('[data-gain]')!
  dragNumber(gainEl, () => c.gain_db, { min: -60, max: 24, perPx: 0.25, step: 0.1, reset: 0, preview: (v) => { gainEl.textContent = `${fmtDb(v)} dB`; drawWave(v) }, commit: (v) => run(`clip.gain #${c.id} ${+v.toFixed(1)}`) })
  const cv = view.querySelector('canvas')!
  const drawWave = (gainDb = c.gain_db) => {
    const w = cv.clientWidth, h = cv.clientHeight, dpr = devicePixelRatio || 1
    if (!w || !h) return
    cv.width = Math.round(w * dpr); cv.height = Math.round(h * dpr)
    const k = cv.getContext('2d')!
    k.setTransform(dpr, 0, 0, dpr, 0, 0)
    k.fillStyle = '#0e1014'; k.fillRect(0, 0, w, h)
    const col = trackColor(c.track), pk = clipPeaks(c)
    const mid = h / 2, lenB = c.length / PPQ, offB = c.offset / PPQ, gain = Math.pow(10, gainDb / 20)
    k.fillStyle = '#262b36'; k.fillRect(0, mid, w, 1)
    for (let b = 0; b <= lenB; b++) { k.fillStyle = (b + c.start / PPQ) % per === 0 ? '#343b4a' : '#1c2029'; k.fillRect(Math.round((b / lenB) * w), 0, 1, h) }
    k.fillStyle = col
    k.beginPath()
    for (let px = 0; pk && px < w; px++) {
      const v = levelAt(pk, offB + (px / w) * lenB, offB + ((px + 1) / w) * lenB)
      const a = Math.min(1, v * gain) * (h / 2 - 12)
      k.rect(px, mid - a, 1, a * 2 || 1)
    }
    k.fill()
    if (gain > 1) { k.fillStyle = '#ff475733'; k.fillRect(0, 0, w, 10); k.fillRect(0, h - 10, w, 10) }
    movePlayhead()
  }
  playheadIn(view, () => {
    const ph = (tp.pos - c.start / PPQ) / (c.length / PPQ)
    return ph >= 0 && ph <= 1 ? ph * cv.clientWidth : null
  })
  new ResizeObserver(() => drawWave()).observe(cv)
}

// ------------------------------------------------------------------ console
const history: string[] = []
let hIndex = 0
/** What is typed but not sent, kept while another tab is looked at. */
let draft = ''
/** The last line on screen: what the log holds after it is still to be added. */
let shownTo: (typeof ui.log)[number] | null = null

/** Add the lines that are new. Someone reading further up is left there. */
function consoleLines(jump = false) {
  const out = body.querySelector<HTMLElement>('.console .out')
  if (!out) return
  const atEnd = jump || out.scrollHeight - out.scrollTop - out.clientHeight < 24
  const fresh = ui.log.slice(shownTo ? ui.log.indexOf(shownTo) + 1 : 0)
  if (fresh.length) {
    out.insertAdjacentHTML('beforeend', fresh.map((l) => `<div class="${l.kind}">${l.kind === 'cmd' ? '› ' : ''}${esc(l.text)}</div>`).join(''))
    shownTo = ui.log.at(-1)!
  }
  while (out.childElementCount > ui.log.length) out.firstElementChild!.remove()
  if (atEnd) out.scrollTop = out.scrollHeight
}

function consoleView(view: HTMLElement) {
  view.innerHTML = `<div class="console"><div class="out"></div><form><span>›</span><input spellcheck="false" autocomplete="off" placeholder="type a command, e.g. track.add Strings  ·  help  ·  Tab completes"></form></div>`
  shownTo = null
  consoleLines(true)
  const input = view.querySelector('input')!
  input.value = draft
  input.oninput = () => { draft = input.value }
  input.focus()
  view.querySelector('form')!.onsubmit = (e) => {
    e.preventDefault()
    const line = input.value.trim()
    if (!line) return
    history.push(line); hIndex = history.length
    input.value = draft = ''
    // A line can start playback too: the window follows.
    run(line).then(() => { consoleLines(true); void pickUp() })
  }
  input.onkeydown = (e) => {
    if (e.key === 'ArrowUp' && hIndex > 0) { input.value = history[--hIndex]; e.preventDefault() }
    else if (e.key === 'ArrowDown') { hIndex = Math.min(history.length, hIndex + 1); input.value = history[hIndex] ?? ''; e.preventDefault() }
    else if (e.key === 'Tab') {
      e.preventDefault()
      const word = input.value.split(' ')[0]
      const m = beginningWith(word)
      if (m.length === 1) input.value = m[0] + ' '
      else if (m.length > 1) { ui.log.push({ kind: 'help', text: m.join('   ') }); consoleLines(true) }
    }
    draft = input.value
    e.stopPropagation()
  }
}
