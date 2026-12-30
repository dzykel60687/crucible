// A big song, and a long day. Two questions that no other tool asks:
//   - does what is out of view cost anything? Two songs that look the same on the screen, one of 10
//     tracks and 200 clips, one of 300 tracks, 5,000 clips and 100,000 notes. A frame and a move of
//     the mouse may take twice as long in the big one, no more.
//   - does the window grow? Everything that opens and closes, 400 times over: an hour's use in a
//     minute. Memory, page parts and listeners have to come back to where they were, and at rest
//     nothing may run.
//
//   node tools/gui-big.ts                           # tests target/release/crucible-app.exe
//   node tools/gui-big.ts --cycles 100              # a shorter day
//
// About two minutes. Exit code 0 means every check passed.
//
// PLATFORM: Windows, as gui-window.ts.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { attach, PPQ, repo, setUp, sleep } from './gui-window.ts'

const argv = process.argv.slice(2), at = argv.indexOf('--cycles')
const cycles = at < 0 ? 400 : Number(argv[at + 1])
const exe = resolve(argv.find((a, i) => !a.startsWith('--') && argv[i - 1] !== '--cycles') ?? join(repo, 'target', 'release', 'crucible-app.exe'))
const port = process.env.CRUCIBLE_TEST_PORT ?? '9337'
const { saveRoot, start, stop, cleanUp } = setUp(exe, port, 'gui-big')
let failed = 0, passed = 0
const check = (name: string, ok: unknown, detail = '') => { if (ok) passed++; else failed++; console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  (${detail})` : ''}`) }

const app = start()
const win = await attach(port)
if (!win) { console.log('FAIL  the window did not open its debugging port'); await stop(app); await cleanUp(); process.exit(2) }
const { ws, send, js, pageErrors } = win
const run = (line: string) => js(`window.__crucible.run(${JSON.stringify(line)}, { quiet: true, handles: 'all' }).then((r) => r.at(-1) ?? null)`)

try {
  await sleep(1200)
  // ---------------------------------------------------------------- the big song
  const first = join(saveRoot, 'Seed', 'Seed.crucible')
  await run('project.demo; master.gain -60; track.add "One MIDI"; clip.add "One MIDI" 0 4; note.add #10 60 0 1')
  await run(`project.save "${first}"`)
  const seed = JSON.parse(readFileSync(first, 'utf8'))
  const midi = seed.clips.find((c: any) => c.content.kind === 'midi')
  /** The same ten tracks with 200 clips on top of the list, and as much again out of view as asked. */
  const write = (name: string, tracks: number, clips: number, notes: number) => {
    const song = structuredClone(seed), t0 = song.tracks[0]
    song.name = name
    song.tracks = Array.from({ length: tracks }, (_, i) => ({ ...structuredClone(t0), id: i + 1, name: `Track ${i + 1}`, effects: [] }))
    const each = Math.ceil(notes / clips)
    song.clips = Array.from({ length: clips }, (_, i) => {
      const near = i < 200, track = near ? i % 10 : 10 + (i % (tracks - 10)), k = near ? Math.floor(i / 10) : Math.floor(i / (tracks - 10))
      const list = Array.from({ length: near ? 4 : each }, (_, n) => ({ pitch: 48 + (n * 7) % 36, start: Math.round((n % 16) * PPQ / 4), length: PPQ / 8, velocity: 90 }))
      return { ...structuredClone(midi), id: i + 1, track: track + 1, name: `Clip ${i + 1}`, start: k * 5 * PPQ, length: 4 * PPQ, offset: 0, content: { ...midi.content, notes: list.sort((a, b) => a.start - b.start || a.pitch - b.pitch).filter((x, n, all) => !n || x.start !== all[n - 1].start || x.pitch !== all[n - 1].pitch) } }
    })
    song.next_track_id = tracks + 1
    song.next_clip_id = clips + 1
    mkdirSync(join(saveRoot, name), { recursive: true })
    const file = join(saveRoot, name, `${name}.crucible`)
    writeFileSync(file, JSON.stringify(song))
    return file
  }
  /** The middle of 15 goes, in ms of the page's own work. */
  const cost = (code: string) => js(`(() => { const c = window.__crucible, all = []; for (let i = 0; i < 15; i++) { const t = performance.now(); (${code})(c, i); all.push(performance.now() - t) } return all.sort((a, b) => a - b)[7] })()`)
  const measure = async (file: string) => {
    const r = await run(`project.open "${file}" --discard`)
    if (!r?.ok) throw new Error(`the song does not open: ${JSON.stringify(r)}`)
    await js(`(() => { const u = window.__crucible.ui; u.tab = 'mixer'; u.panelOpen = true; u.pxPerBeat = 28; u.scrollX = u.scrollY = 0; window.__crucible.flush() })()`)
    await sleep(300)
    const out: Record<string, number> = {}
    out.frame = await cost(`(c) => { c.tp.pos += 0.1; c.draw(); c.drawMeters() }`)
    // A rubber band over empty places: pressed right of the clips, moved by turns.
    await js(`(() => { const cv = document.getElementById('timeline'), b = cv.getBoundingClientRect(); window.__move = (type, x, y) => cv.dispatchEvent(new PointerEvent(type, { clientX: b.x + x, clientY: b.y + y, button: 0, buttons: type === 'pointerup' ? 0 : 1, pointerId: 7, bubbles: true })); window.__crucible.ui.scrollX = 20 * 5 * 28 - 200; window.__crucible.flush(); window.__move('pointerdown', b.width - 60, 60) })()`)
    out['rubber band'] = await cost(`(c, i) => { window.__move('pointermove', 100 + (i % 2) * 200, 300); c.draw() }`)
    await js(`(() => { window.__move('pointerup', 300, 300); window.__crucible.ui.scrollX = 0; window.__crucible.flush() })()`)
    out['a change'] = await cost(`(c) => c.flush()`)
    out['arrow down'] = await cost(`(c, i) => { c.ui.selTrack = c.state().project.tracks[i % 10].id; c.flush() }`)
    out['another tab'] = await cost(`(c, i) => { c.ui.tab = i % 2 ? 'console' : 'mixer'; c.flush() }`)
    await js(`(() => { window.__crucible.ui.tab = 'mixer'; window.__crucible.flush() })()`)
    const t = Date.now()
    for (let i = 0; i < 6; i++) await run(`track.mute 1 ${i % 2 ? 'off' : 'on'}`)
    out['Mute, there and back'] = (Date.now() - t) / 6
    out['parts of the page'] = await js(`document.getElementsByTagName('*').length`)
    return out
  }
  const small = await measure(write('Small', 10, 200, 800)), big = await measure(write('Big', 300, 5000, 100_000))
  for (const k of Object.keys(big)) console.log(`      ${k.padEnd(22)} ${small[k].toFixed(1).padStart(8)} ${big[k].toFixed(1).padStart(8)}`)
  // Both under two milliseconds is as good as nothing, whatever one is over the other.
  const fair = (k: string) => big[k] <= Math.max(2, 2 * small[k])
  check('a frame costs no more in a song of 300 tracks and 5,000 clips, and is within its 8 ms', fair('frame') && big.frame < 8, `${small.frame.toFixed(2)} and ${big.frame.toFixed(2)} ms`)
  check('...nor does a move of the rubber band', big['rubber band'] < 8, `${small['rubber band'].toFixed(2)} and ${big['rubber band'].toFixed(2)} ms`)
  const slow = ['a change', 'arrow down', 'another tab'].filter((k) => big[k] >= 50)
  check('...and no single thing done in it takes 50 ms', slow.length === 0, slow.map((k) => `${k} ${big[k].toFixed(0)} ms`).join(', '))

  // With the engine's part, and the wait for the next picture.
  check('...and Mute has come back from the engine before a person sees it was away', big['Mute, there and back'] < 150, `${big['Mute, there and back'].toFixed(0)} ms`)

  // ---------------------------------------------------------------- the piano roll, with a long take in it
  /** One clip of so many notes, five on each sixteenth, all of it shown and all of it selected. */
  const take = async (notes: number) => {
    const song = structuredClone(seed), beats = Math.ceil(notes / 20)
    song.name = `Take ${notes}`
    song.clips = [{ ...structuredClone(midi), id: 1, track: midi.track, start: 0, length: beats * PPQ, offset: 0, content: { ...midi.content, notes: Array.from({ length: notes }, (_, i) => ({ pitch: 54 + (i % 5) * 2 + (Math.floor(i / 5) % 3), start: Math.floor(i / 5) * PPQ / 4, length: PPQ / 5, velocity: 30 + i % 90 })) } }]
    song.next_clip_id = 2
    mkdirSync(join(saveRoot, song.name), { recursive: true })
    const file = join(saveRoot, song.name, `${song.name}.crucible`)
    writeFileSync(file, JSON.stringify(song))
    const r = await run(`project.open "${file}" --discard`)
    if (!r?.ok) throw new Error(`the song does not open: ${JSON.stringify(r)}`)
    await js(`(() => { const u = window.__crucible.ui; u.selTrack = ${midi.track}; u.selClips = new Set([1]); u.selClip = 1; u.focus = u.tab = 'piano'; u.panelOpen = true; window.__crucible.flush() })()`)
    await sleep(400)
    await js(`(() => { const cv = document.querySelector('.roll canvas'), b = cv.getBoundingClientRect(); cv.dispatchEvent(new WheelEvent('wheel', { deltaY: 6000, ctrlKey: true, clientX: b.x + 300, clientY: b.y + 80, bubbles: true, cancelable: true })); dispatchEvent(new KeyboardEvent('keydown', { key: 'a', code: 'KeyA', ctrlKey: true, bubbles: true, cancelable: true })) })()`)
    await sleep(200)
  }
  const drawn = () => js(`Number(document.querySelector('.roll canvas').dataset.drawn)`)
  const dragging = `(() => {
    const cv = document.querySelector('.roll canvas'), b = cv.getBoundingClientRect(), v = JSON.parse(cv.dataset.view)
    window.__roll = (type, dx, dy) => cv.dispatchEvent(new PointerEvent(type, { clientX: b.x + v.keys + 1 + dx, clientY: b.y + v.rul + (v.hi - 54 + 0.5) * v.row + dy, button: 0, buttons: type === 'pointerup' ? 0 : 1, pointerId: 7, bubbles: true }))
    window.__roll('pointerdown', 0, 0)
  })()`
  await take(5000)
  const seen = await drawn(), sel = await js(`document.querySelector('.roll canvas').dataset.picked`)
  await js(dragging)
  const pulled = await cost(`(c, i) => { window.__roll('pointermove', 40 + (i % 2) * 60, -11 * (i % 3)); c.drawRoll() }`), twice = await drawn()
  await js(`(() => { window.__roll('pointermove', 0, 0); window.__roll('pointerup', 0, 0) })()`)
  check('a frame while 5,000 notes are dragged is within its 8 ms', sel === '1-5000' && seen === 5000 && twice > 9000 && pulled < 8, `${pulled.toFixed(2)} ms, ${seen} notes in view, ${twice} drawn while dragged`)
  const edits = async () => {
    const t = Date.now()
    for (let i = 0; i < 10; i++) { const r = await run(`notes.move #1 all --pitch ${i % 2 ? -1 : 1}`); if (!r?.ok) throw new Error(JSON.stringify(r)) }
    return (Date.now() - t) / 10
  }
  const each = await edits()
  check('...and moving them is back from the engine within 150 ms', each < 150, `${each.toFixed(0)} ms`)
  await take(100_000)
  const whole = await cost(`(c) => c.drawRoll()`)
  console.log(`      moving 100,000 notes, there and back: ${(await edits()).toFixed(0)} ms each`)
  check('a clip of 100,000 notes is drawn whole within 16 ms', whole < 16, `${whole.toFixed(2)} ms, ${await drawn()} notes in view`)

  // ---------------------------------------------------------------- the long day
  await run('project.new --discard'); await run('project.demo'); await run('master.gain -60'); await run('fx.add 1 reverb')
  await js(`window.__crucible.flush()`) // the page shows the new song with the next frame, and the first click came before it
  await js(`window.__cycle = async (i) => {
    const c = window.__crucible, $ = (s) => document.querySelector(s), esc = () => dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    const click = (s) => { const e = $(s); if (!e) throw new Error('nothing matches ' + s); e.click() }
    for (const s of ['#proj', '#f-sig', '#snap', '#header-rows .tbtn.opt', '#header-rows .tbtn.fx', '#gear']) { click(s); await 0; esc() }
    click('#gear')
    for (const b of document.querySelectorAll('.settings nav button')) b.click()
    esc()
    for (const t of ['piano', 'clip', 'console', 'mixer']) { c.ui.tab = t; c.flush() }
    $('.insert.filled').click(); esc()
    c.ui.selTrack = 1 + i % 5
    c.ui.selClips = new Set([1 + i % 9]); c.flush(); c.ui.selClips = new Set(); c.flush()
    await c.run('track.mute 1 on', { quiet: true }); c.flush()
    await c.run('undo', { quiet: true }); c.flush()
    if (i % 20 === 0) { await c.press('play'); await new Promise((r) => setTimeout(r, 300)); await c.press('play') }
    document.getElementById('toasts').replaceChildren()
  }`)
  const days = async (from: number, to: number) => { for (let i = from; i < to; i += 10) await js(`(async () => { for (let i = ${i}; i < ${Math.min(to, i + 10)}; i++) await window.__cycle(i) })()`) }
  const size = async () => {
    for (let i = 0; i < 3; i++) { await send('HeapProfiler.collectGarbage'); await sleep(150) }
    const m = Object.fromEntries((await send('Performance.getMetrics')).result.metrics.map((x: any) => [x.name, x.value]))
    return { mb: m.JSHeapUsedSize / 1_048_576, nodes: m.Nodes, listeners: m.JSEventListeners }
  }
  await send('Performance.enable')
  const half = 40 + Math.round(cycles / 2)
  await days(0, 40)
  const warm = await size()
  await days(40, half)
  const mid = await size()
  await days(half, 40 + cycles)
  let end = await size()
  // One dialog can be held a moment longer by an answer still on its way; what is really lost stays lost.
  const grown = () => end.nodes > mid.nodes * 1.02 + 30 || end.listeners > mid.listeners * 1.02 + 10
  if (grown()) { await days(40 + cycles, 60 + cycles); end = await size() }
  const show = (s: typeof end) => `${s.mb.toFixed(1)} MB, ${s.nodes} nodes, ${s.listeners} listeners`
  console.log(`      after 40, ${half} and ${40 + cycles} rounds: ${show(warm)} | ${show(mid)} | ${show(end)}`)
  check('an hour of opening and closing everything leaves nothing behind: page parts and listeners', !grown(), `${show(mid)}, then ${show(end)}`)
  check('...nor memory', end.mb < mid.mb + 1, `${mid.mb.toFixed(2)}, then ${end.mb.toFixed(2)} MB`)
  await sleep(2500) // meters fall back
  const f0 = await js(`window.__crucible.perf.frames`), t0 = (await send('Performance.getMetrics')).result.metrics.find((x: any) => x.name === 'TaskDuration').value
  await sleep(5000)
  const f1 = await js(`window.__crucible.perf.frames`), t1 = (await send('Performance.getMetrics')).result.metrics.find((x: any) => x.name === 'TaskDuration').value
  check('at rest nothing is drawn, and the page does next to nothing', f1 === f0 && (t1 - t0) / 5 < 0.02, `${f1 - f0} frames, ${((t1 - t0) / 5 * 100).toFixed(1)}% of a processor`)
} catch (e) { check('the run came to its end', false, String(e).slice(0, 500)) }
check('no errors in the window\'s own code', pageErrors.length === 0, pageErrors.slice(0, 2).join(' | ').slice(0, 300))
ws.close()
await stop(app)
await cleanUp()
console.log(`\n${passed} passed, ${failed} failed`)
process.exit(failed ? 1 : 0)
