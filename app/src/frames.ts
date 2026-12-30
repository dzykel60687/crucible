// The window's three frames: the top bar, the track list and the bottom panel (his word,
// 2026-12-05: "You should be able to resize top navbar, and left sidebar, and bottom with mouse,
// and also hide them"). Each has a grip on its inner edge: drag it to resize, double-click it to
// hide the frame. A hidden top bar or track list leaves its grip as a thin strip; a click on the
// strip brings it back. A hidden bottom panel keeps its tabs, which bring it back (as the B key
// does). Sizes are remembered per machine and belong to the layout they were made in.
import { followPointer } from './drag'
import { changed, ui } from './store'

const KEY = 'crucible.frames'
interface Saved { top?: number; side?: number; panel?: number; hideTop?: boolean; hideSide?: boolean }
let saved: Saved = {}
const root = document.documentElement

function store() {
  try { localStorage.setItem(KEY, JSON.stringify(saved)) } catch { /* private mode: still applied */ }
}

/** The tallest the top bar is made. It went to twice its size until 2026-12-28: at that it did not
 *  fit a full HD screen, and was remembered. */
const TALLEST = 1.4

/** Give the top bar the size asked for, or the largest that fits the window: until 2026-12-28 the
 *  project's name was squeezed to nothing and the Settings button lay outside. First a bar made
 *  taller gives that up; then the output's name goes (`data-tight`, style.css), its light and its
 *  tooltip stay; then all of it gets smaller. */
export function fitTop() {
  const top = document.getElementById('topbar')!
  if (saved.hideTop) return
  const fits = (zoom: number, tight: number) => {
    root.style.setProperty('--top-zoom', zoom.toFixed(3))
    top.dataset.tight = String(tight)
    return top.scrollWidth <= top.clientWidth
  }
  const want = saved.top ?? 1
  for (let z = want; z > 1; z -= 0.05) if (fits(z, 0)) return
  const plain = Math.min(1, want)
  if (fits(plain, 0) || fits(plain, 1)) return
  for (let z = plain; z >= 0.6; z -= 0.05) if (fits(z, 2)) return
}

/** Put the remembered sizes on the page. */
function apply() {
  const set = (name: string, v: string | null) => (v === null ? root.style.removeProperty(name) : root.style.setProperty(name, v))
  set('--header-w', saved.side ? `${saved.side}px` : null)
  set('--panel-h', saved.panel ? `${saved.panel}px` : null)
  root.classList.toggle('hide-top', !!saved.hideTop)
  root.classList.toggle('hide-side', !!saved.hideSide)
  fitTop()
}

/** Forget every hand-made size: a new layout starts from its own (`applyLayout`). */
export function resetFrames() {
  saved = {}
  store()
  apply()
}

/** Follow the pointer from a press on a grip until it is let go. `move` gets how far it went;
 *  Escape puts the frame back. */
function follow(e: PointerEvent, move: (dx: number, dy: number) => void, done: (moved: boolean) => void) {
  const x0 = e.clientX, y0 = e.clientY
  let moved = false
  followPointer(e, {
    move: (m) => {
      if (Math.abs(m.clientX - x0) + Math.abs(m.clientY - y0) > 2) moved = true
      if (moved) move(m.clientX - x0, m.clientY - y0)
    },
    end: (kept) => { if (!kept && moved) move(0, 0); done(moved) },
  })
}

function grip(parent: HTMLElement, cls: string, title: string): HTMLElement {
  parent.insertAdjacentHTML('beforeend', `<div class="grip ${cls}" title="${title}"></div>`)
  return parent.lastElementChild as HTMLElement
}

/** Put the grips on the frames and the remembered sizes on the page. Once, at start. */
export function setUpFrames() {
  try { saved = JSON.parse(localStorage.getItem(KEY) ?? '{}') ?? {} } catch { saved = {} }
  if ((saved.top ?? 1) > TALLEST) { delete saved.top; store() } // from before there was that limit
  apply()
  addEventListener('resize', fitTop)
  void document.fonts.ready.then(fitTop) // the names have their real width only now

  // The top bar: its height, and everything in it scaled with it, so a taller bar is bigger to hit.
  const top = document.getElementById('topbar')!
  const tg = grip(top, 'grip-top', 'Drag to make the top bar bigger or smaller. Double-click to hide it.')
  tg.onpointerdown = (e) => {
    if (saved.hideTop) return follow(e, () => {}, () => { saved.hideTop = false; store(); apply(); changed() })
    const h0 = top.getBoundingClientRect().height, z0 = Number(root.style.getPropertyValue('--top-zoom')) || 1, was = saved.top
    // Near its own size it is that size: it was hard to find back.
    const at = (z: number) => (Math.abs(z - 1) < 0.05 ? undefined : +Math.max(0.6, Math.min(TALLEST, z)).toFixed(3))
    follow(e, (_, dy) => { saved.top = dy ? at((z0 * (h0 + dy)) / h0) : was; apply() }, (moved) => { if (moved) { store(); changed() } })
  }
  tg.ondblclick = () => { if (!saved.hideTop) { saved.hideTop = true; store(); apply(); changed() } }

  // The track list: its width.
  const side = document.getElementById('headers')!
  const sg = grip(side, 'grip-side', 'Drag to make the track list wider or narrower. Double-click to hide it.')
  sg.onpointerdown = (e) => {
    if (saved.hideSide) return follow(e, () => {}, () => { saved.hideSide = false; store(); apply(); changed() })
    const w0 = side.getBoundingClientRect().width
    follow(e, (dx) => { saved.side = Math.round(Math.max(170, Math.min(innerWidth * 0.6, w0 + dx))); apply() }, (moved) => { if (moved) { store(); changed() } })
  }
  sg.ondblclick = () => { if (!saved.hideSide) { saved.hideSide = true; store(); apply(); changed() } }

  // The bottom panel: its height (or, in the Side editor layout, its width). Hidden, its tabs stay.
  const panel = document.getElementById('panel')!
  const pg = grip(panel, 'grip-panel', 'Drag to make the bottom panel taller or shorter. Double-click to hide it; its tabs, or B, bring it back.')
  pg.onpointerdown = (e) => {
    if (!ui.panelOpen) return
    if (root.dataset.layout === 'side') {
      const w0 = panel.clientWidth
      return follow(e, (dx) => root.style.setProperty('--side-w', `${Math.max(320, Math.min(innerWidth - 480, w0 - dx))}px`), () => changed())
    }
    const h0 = document.getElementById('panel-body')!.clientHeight
    follow(e, (_, dy) => { saved.panel = Math.round(Math.max(120, Math.min(innerHeight - 220, h0 - dy))); apply() }, (moved) => { if (moved) { store(); changed() } })
  }
  pg.ondblclick = () => { ui.panelOpen = false; changed() }
}
