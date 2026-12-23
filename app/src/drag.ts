// One press of a mouse button (or pen, or finger) followed until it ends, however it ends. Every
// drag in the window goes through here, so they all end the same way (2026-12-22). Until then each
// waited for `pointerup` on its own element: a button let go where this window could not see it, or
// an element redrawn under the pointer, left the drag stuck to the mouse, and Escape did nothing.

export interface Drag {
  move: (e: PointerEvent) => void
  /** Called once. `kept`: the button was let go. If not, the drag was taken back with Escape, or
   *  the system took the pointer away: put back what was there. */
  end: (kept: boolean, e: Event | null) => void
}

let current: ((kept: boolean, e: Event | null) => void) | null = null

/** Whether something is being dragged. */
export const dragging = () => current !== null
/** Take back the drag under way, if any: another project was opened, or a new press began. */
export const dropDrag = () => current?.(false, null)

export function followPointer(e: PointerEvent, d: Drag) {
  dropDrag()
  // Captured, the moves keep coming when the pointer leaves the element or the window.
  try { (e.target as Element).setPointerCapture(e.pointerId) } catch { /* a made-up event, or the pointer is gone already */ }
  const button = e.button === 1 ? 4 : e.button === 2 ? 2 : 1
  const off = new AbortController(), how = { capture: true, signal: off.signal }
  const mine = (f: (p: PointerEvent) => void) => (p: PointerEvent) => { if (p.pointerId === e.pointerId) f(p) }
  const end = (kept: boolean, ev: Event | null) => {
    if (current !== end) return
    current = null
    off.abort()
    d.end(kept, ev)
  }
  current = end
  // A move with the button up means the release was missed: another program had the mouse.
  addEventListener('pointermove', mine((m) => (m.buttons & button ? d.move(m) : end(true, m))), how)
  addEventListener('pointerup', mine((u) => end(true, u)), how)
  addEventListener('pointercancel', mine((c) => end(false, c)), how)
  addEventListener('keydown', (k) => {
    if (k.key !== 'Escape') return
    k.preventDefault(); k.stopImmediatePropagation()
    end(false, k)
  }, how)
}
