// The window in other hands than a tester's with a mouse and a US keyboard: five keyboards, a
// touchpad, a finger, the keyboard alone, a contrast theme, another screen; and the engine giving
// answers that are rare on a PC where all is well.
//
//   node tools/gui-hands.ts                         # tests target/release/crucible-app.exe
//
// About two minutes. Exit code 0 means every check passed.
//
// PLATFORM: Windows, as gui-window.ts.
import { copyFileSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { attach, PPQ, repo, setUp, sleep } from './gui-window.ts'
import { KEYBOARDS, keyFor } from './keyboards.ts'

const exe = resolve(process.argv.slice(2).find((a) => !a.startsWith('--')) ?? join(repo, 'target', 'release', 'crucible-app.exe'))
const port = process.env.CRUCIBLE_TEST_PORT ?? '9336'
const { saveRoot, cdFile, env, logFile, tool, start, stop, cleanUp } = setUp(exe, port, 'gui-hands')
// Replies made up for commands (app/src-tauri/src/testing.rs), changed as the checks go on.
const answers = `${saveRoot}-answers.json`
const madeUp: Record<string, { ok: boolean; data?: unknown; text?: string; code?: string; message?: string }> = {}
const pretend = (more: typeof madeUp, ...away: string[]) => { Object.assign(madeUp, more); for (const k of away) delete madeUp[k]; writeFileSync(answers, JSON.stringify(madeUp)) }
pretend({ 'transport.panic': { ok: true, text: 'Every note is off' } })
env.CRUCIBLE_TEST_ANSWERS = answers
env.CRUCIBLE_TEST_ADMINISTRATOR = '1'
env.CRUCIBLE_TEST_PANIC = '1' // for test.hold
let failed = 0, passed = 0
const check = (name: string, ok: unknown, detail = '') => { if (ok) passed++; else failed++; console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  (${detail})` : ''}`) }

const app = start()
const win = await attach(port)
if (!win) { console.log('FAIL  the window did not open its debugging port'); await stop(app); await cleanUp(); process.exit(2) }
const { ws, send, js, pageErrors, exec, status, project, rectOf, clickAt, click, menuLines, menuPick, finger, swipe, key, wheel, drop, escape, layerOpen, view, rollNow } = win
const soon = async (f: () => any, ok: (v: any) => boolean = Boolean, tries = 40) => { let v = await f(); for (let i = 0; i < tries && !ok(v); i++) { await sleep(100); v = await f() } return v }
const run = (line: string) => js(`window.__crucible.run(${JSON.stringify(line)}, { quiet: true, handles: 'all' }).then((r) => r.at(-1) ?? null)`)
const title = () => js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)
const text = (sel: string) => js(`document.querySelector(${JSON.stringify(sel)})?.textContent ?? ''`)
const told = () => js(`[...document.querySelectorAll('#toasts .toast')].map((t) => t.textContent).join(' | ')`)
const hush = () => js(`document.getElementById('toasts').replaceChildren()`)
const uiNow = (k: string) => js(`JSON.stringify(window.__crucible.ui[${JSON.stringify(k)}])`)
const setUi = (what: string) => js(`(() => { Object.assign(window.__crucible.ui, ${what}); window.__crucible.flush() })()`)
const settled = async () => { await js(`Promise.all([window.__crucible.edits.over(), window.__crucible.imports.over()]).then(() => window.__crucible.run('project.info', { quiet: true })).then(() => new Promise((r) => setTimeout(r, 60)))`) }
const closeAll = async () => { for (let i = 0; i < 5 && await layerOpen(); i++) await escape() }
const gains = async () => (await project()).tracks.map((t: any) => t.gain_db)
const biggest = (a: number[], b: number[]) => Math.max(0, ...a.map((v, i) => Math.abs(v - (b[i] ?? v))))

/** One part of the run: what goes wrong in it does not take the rest with it. */
async function part(name: string, f: () => Promise<void>) {
  try { await f() } catch (e) { check(`${name}: came to its end`, false, String(e).slice(0, 300)) }
  await closeAll().catch(() => {})
}

await sleep(1200)
await part('administrator', async () => {
  check('started as administrator, the window says why files cannot be dragged in', /runs as administrator/.test(await soon(told, (t) => /administrator/.test(t), 20)), await told())
  await hush()
})
await run('project.demo')
await run('master.gain -60')

// ------------------------------------------------------------------ keyboards
await part('keyboards', async () => {
  const tabNow = () => uiNow('tab')
  for (const layout of Object.keys(KEYBOARDS)) {
    const wrong: string[] = []
    const strike = async (k: string, modifiers = 0) => { const { key: ch, code, vk } = keyFor(layout, k); await key(ch, code, vk, modifiers); await settled() }
    await setUi(`{ selTrack: 1, focus: 'timeline', tab: 'mixer', panelOpen: true }`)
    await js(`document.activeElement?.blur()`)
    const expect = async (what: string, ok: () => Promise<unknown>) => { if (!(await ok())) wrong.push(what) }
    const muted = async () => (await project()).tracks[0].mute
    await strike('m'); await expect('M', muted)
    await strike('z', 2); await expect('Ctrl+Z', async () => !(await muted()))
    await strike('y', 2); await expect('Ctrl+Y', muted)
    await strike('z', 2)
    await strike('2'); await expect('2', async () => (await tabNow()) === '"piano"')
    await strike('3'); await expect('3', async () => (await tabNow()) === '"clip"')
    await strike('`'); await expect('the console key', async () => (await tabNow()) === '"console"')
    await js(`document.activeElement?.blur()`)
    await strike('1'); await expect('1', async () => (await tabNow()) === '"mixer"')
    await strike('b'); await expect('B', async () => (await uiNow('panelOpen')) === 'false')
    await strike('b')
    await strike('a', 2); await expect('Ctrl+A', async () => (await js(`window.__crucible.ui.selClips.size`)) === (await project()).clips.length)
    await strike('s', 2); await expect('Ctrl+S', async () => /^Save project/.test(await title()))
    await closeAll()
    await strike(',', 2); await expect('Ctrl+,', async () => (await title()) === 'Settings')
    await closeAll()
    // The browser's own keys: load again, print, find.
    await js(`(() => { window.__stay = 1; window.__let = []; addEventListener('keydown', (e) => { if (e.ctrlKey && !e.defaultPrevented) window.__let.push(e.code) }) })()`)
    for (const k of ['r', 'p', 'f']) await strike(k, 2)
    await sleep(200)
    await expect('Ctrl+R, P and F kept from the browser', async () => (await js(`window.__stay ?? 0`)) === 1 && (await js(`window.__let.join()`)) === '')
    // AltGr (Ctrl and Alt together) writes characters: no shortcut.
    const before = JSON.stringify((await project()).tracks)
    for (const k of ['m', 's', 'd', 'x']) await strike(k, 3)
    await expect('AltGr does nothing', async () => JSON.stringify((await project()).tracks) === before && !(await layerOpen()) && !(await status()).playing)
    check(`the shortcuts work on a ${layout} keyboard`, wrong.length === 0, wrong.join(', '))
  }
  // Among the notes the same keys mean notes, on another alphabet and on one with its letters elsewhere.
  const roll = (await project()).next_clip_id
  await run(`clip.add 1 300 8; note.add #${roll} 60 1 1; note.add #${roll} 64 2 1`)
  const heights = async () => (await project()).clips.find((c: any) => c.id === roll).content.notes.map((n: any) => `${n.pitch}@${n.start / PPQ}`).join()
  for (const layout of ['Russian', 'French']) {
    await setUi(`{ selTrack: 1, selClips: new Set([${roll}]), selClip: ${roll}, focus: 'piano', tab: 'piano', panelOpen: true }`)
    const { key: ch, code, vk } = keyFor(layout, 'a')
    await key(ch, code, vk, 2)
    const all = (await rollNow()).picked
    await key('ArrowUp', 'ArrowUp', 38); await key('ArrowRight', 'ArrowRight', 39)
    await settled()
    const there = await heights()
    await key('ArrowDown', 'ArrowDown', 40); await key('ArrowLeft', 'ArrowLeft', 37)
    await settled()
    check(`Ctrl+A and the arrows move the notes of the piano roll on a ${layout} keyboard`, all === '1-2' && there === '61@1.25,65@2.25' && (await heights()) === '60@1,64@2', `selected ${all}; ${there}; ${await heights()}`)
  }
  await run(`clip.remove #${roll}`)
  // A character made with AltGr still arrives in a field.
  await js(`document.querySelector('#panel-tabs [data-tab=console]').click()`)
  await click('.console input')
  await key('€', 'KeyE', 69, 3, '€')
  check('AltGr writes its character into a field', (await js(`document.querySelector('.console input').value`)) === '€', await js(`document.querySelector('.console input').value`))
  await js(`(() => { const i = document.querySelector('.console input'); i.value = ''; i.dispatchEvent(new Event('input')); i.blur() })()`)
  // Enter that ends a word of a Japanese keyboard is not the Enter that closes the box.
  await js(`document.querySelector('#panel-tabs [data-tab=mixer]').click()`)
  await setUi(`{ selTrack: 1 }`)
  await key('F2', 'F2', 113)
  const stays = await js(`(() => { const i = document.querySelector('#header-rows .tname input'); if (!i) return 'no box'; i.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', isComposing: true, bubbles: true, cancelable: true })); return i.isConnected })()`)
  check('Enter for a word of a Japanese keyboard leaves the name box open', stays === true, String(stays))
  await escape()
})

// ------------------------------------------------------------------ touchpad and wheel
await part('touchpad', async () => {
  await run(Array.from({ length: 16 }, (_, i) => `track.add Row${i}`).join('; '))
  await setUi(`{ scrollY: 0 }`)
  await sleep(600)
  const slider = await rectOf('#header-rows .hfader', 1), name = await rectOf('#header-rows .tname', 1)
  const g0 = await gains()
  await swipe(name.cx, name.cy, 0, 300, 30)
  await swipe(slider.cx, slider.cy, 0, 300, 30)
  await sleep(700)
  check('a swipe that scrolls the track list goes on when a slider comes under it, and no level changes', biggest(g0, await gains()) === 0 && (await js(`window.__crucible.ui.scrollY`)) > 400, `${await js(`window.__crucible.ui.scrollY`)} px, ${biggest(g0, await gains())} dB`)
  await setUi(`{ scrollY: 0 }`)
  await sleep(600)
  await swipe(slider.cx, slider.cy, 0, 600)
  await sleep(700)
  const g1 = await gains()
  check('a swipe over a slider is as much as the same way with a wheel: 3 dB, not 30', Math.abs(biggest(g0, g1) - 3) <= 0.6, `${biggest(g0, g1)} dB`)
  await swipe(slider.cx, slider.cy, 600, 20)
  await sleep(700)
  check('...and one sideways changes nothing', biggest(g1, await gains()) === 0, `${biggest(g1, await gains())} dB`)
  const tl = await rectOf('#timeline'), v0 = await view()
  await swipe(tl.cx, tl.cy, 0, -100 * Math.log(2), 20, 2)
  await sleep(200)
  const v1 = await view()
  check('two fingers spread to twice the distance make the song twice as wide', v1.ppb / v0.ppb > 1.8 && v1.ppb / v0.ppb < 2.2, `${(v1.ppb / v0.ppb).toFixed(2)} times`)
  await key('Control', 'ControlLeft', 17, 2)
  // Piano roll: three semitones for a notch's worth, however it comes.
  const midi = (await project()).clips.find((c: any) => c.content.kind === 'midi')
  await setUi(`{ selClip: ${midi.id}, tab: 'piano' }`)
  await sleep(400)
  const roll = await rectOf('#panel-body canvas')
  const picture = () => js(`document.querySelector('#panel-body canvas').toDataURL().length + ':' + document.querySelector('#panel-body canvas').toDataURL().slice(-3000)`)
  const p0 = await picture()
  await swipe(roll.cx, roll.cy, 0, 90, 30)
  const p1 = await picture()
  await sleep(600)
  await wheel(roll.cx, roll.cy, 100)
  const p2 = await picture()
  await wheel(roll.cx, roll.cy, -100)
  check('in the piano roll a little swipe does not fly to the end of the keys', p0 === p1 && p2 !== p1 && (await picture()) === p1, p0 === p1 ? '' : 'it scrolled')
  await key('Shift', 'ShiftLeft', 16) // no Ctrl is down
  const r0 = await rollNow()
  await swipe(roll.cx, roll.cy, 0, -100 * Math.log(2), 20, 2)
  await sleep(200)
  const r1 = await rollNow()
  check('two fingers spread in the piano roll make it twice as wide', r1.ppb / r0.ppb > 1.8 && r1.ppb / r0.ppb < 2.2, `${(r1.ppb / r0.ppb).toFixed(2)} times`)
  await run(Array.from({ length: 16 }, (_, i) => `track.remove Row${i}`).join('; '))
})

// ------------------------------------------------------------------ a mouse's wheel
/** Notches over the second track's slider, one at a time, as Windows itself sends them; how far it went. */
async function notches(w: NonNullable<typeof win>, pid: number | undefined, n: number) {
  const at = await w.rectOf('#header-rows .hfader', 1), dpr = await w.js('devicePixelRatio')
  const level = async () => (await w.project()).tracks[1].gain_db, was = await level()
  for (let i = 0; i < n; i++) { await tool('wheel', '--pid', String(pid), String(Math.round(at.cx * dpr)), String(Math.round(at.cy * dpr)), '-120'); await sleep(600) }
  await sleep(500)
  return Math.round((await level() - was) * 10) / 10
}
await part('wheel', async () => {
  // Half a dB each, however large everything is drawn.
  const zoom = (z: number) => js(`window.__TAURI_INTERNALS__.invoke('plugin:webview|set_webview_zoom', { value: ${z} })`)
  const got: string[] = []
  for (const size of [0.8, 1.25, 1]) { await zoom(size); await sleep(500); got.push(`${size * 100} %: ${await notches(win, app.pid, 2)} dB`) }
  check('a notch of the wheel is half a dB at every interface size', got.every((g) => / -1 dB$/.test(g)), got.join(', '))
  // Windows' own setting makes a notch 33 px (one line), 333 px (ten) or a "1" that means a page.
  const made: string[] = []
  for (const [px, mode] of [[33.33, 0], [333.33, 0], [1, 2]]) {
    const was = (await gains())[1]
    for (let i = 0; i < 2; i++) { await js(`document.querySelectorAll('#header-rows .hfader')[1].dispatchEvent(new WheelEvent('wheel', { deltaY: ${px}, deltaMode: ${mode}, wheelDeltaY: -120, bubbles: true, cancelable: true }))`); await sleep(600) }
    await sleep(500)
    made.push(`${px} px: ${Math.round(((await gains())[1] - was) * 10) / 10} dB`)
  }
  check('...and however many lines Windows is set to scroll for it', made.every((m) => / -1 dB$/.test(m)), made.join(', '))
  await run('track.gain 2 0')
})

// ------------------------------------------------------------------ a finger
await part('finger', async () => {
  await run('undo') // the sixteen tracks again: more than fit
  await run(Array.from({ length: 16 }, (_, i) => `track.add Row${i}`).join('; '))
  await setUi(`{ scrollY: 0, tab: 'mixer' }`)
  const h = await rectOf('#header-rows .tname', 2)
  await finger(h.cx, h.cy, h.cx, h.cy - 150)
  const y1 = await js(`window.__crucible.ui.scrollY`)
  const tl = await rectOf('#timeline')
  await finger(tl.x + tl.w - 60, tl.y + 350, tl.x + tl.w - 60, tl.y + 250) // a lane with no clips
  const y2 = await js(`window.__crucible.ui.scrollY`)
  check('a finger scrolls the track list, and the timeline on an empty place', y1 > 120 && y2 > y1 + 60, `${y1}, then ${y2} px`)
  const tempo = await rectOf('#f-tempo'), bpm = (await project()).tempo_bpm
  await finger(tempo.cx, tempo.cy, tempo.cx, tempo.cy + 60)
  await settled()
  check('a finger drags the tempo', (await project()).tempo_bpm !== bpm, `${bpm}, then ${(await project()).tempo_bpm}`)
  const midi = (await project()).clips.find((c: any) => c.content.kind === 'midi')
  await run(`clip.add #${midi.track} 200 4`)
  const c = (await project()).clips.at(-1)
  await run(`note.add #${c.id} 60 0 1`)
  await setUi(`{ selClip: ${c.id}, tab: 'piano' }`)
  await sleep(400)
  const roll = await rollNow(), [x0, y] = roll.at(60, 0.4), notes = async () => (await project()).clips.find((x: any) => x.id === c.id).content.notes
  await finger(x0, y, x0 + roll.ppb, y)
  await settled()
  const [n] = await notes()
  check('a finger moves a note, which stays where it was let go', n.start === PPQ, `beat ${n.start / PPQ}`)
  const [ex, ey] = roll.at(63, 3)
  await finger(ex, ey, ex, ey + 4 * roll.row)
  const lower = await rollNow()
  check('a finger on an empty place moves the piano roll\'s view', lower.hi === roll.hi + 4 && (await notes()).length === 1 && lower.picked === '1', `top row ${roll.hi}, then ${lower.hi}, still selected: ${lower.picked}`)
  // Two taps, as quick as a hand's.
  const [tx, ty] = lower.at(62, 3.1)
  for (let i = 0; i < 2; i++) {
    await send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: tx, y: ty }] })
    await sleep(40)
    await send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await sleep(80)
  }
  await sleep(400)
  await settled()
  const tapped = (await notes()).map((n: any) => `${n.pitch}@${n.start / PPQ}+${n.length / PPQ}`).join()
  check('...and two taps there write a note, one step long', tapped === '60@1+1,62@3+0.25', tapped)
  await setUi(`{ tab: 'mixer', scrollY: 0 }`)
})

// ------------------------------------------------------------------ the keyboard alone
await part('keys alone', async () => {
  await clickAt((await rectOf('.position')).cx, (await rectOf('.position')).cy)
  await js(`document.querySelector('#header-rows .tbtn.m').focus()`)
  await key('Tab', 'Tab', 9) // to Solo, and so by the keyboard
  await key('Enter', 'Enter', 13, 0, '\r')
  await settled()
  const solo = (await project()).tracks[0].solo
  const still = await js(`document.activeElement?.matches('#header-rows .tbtn.s')`)
  await key(' ', 'Space', 32, 0, ' ')
  await settled()
  check('Tab to a button, Enter presses it, the keys stay on it, and Space presses it again', solo && still && !(await project()).tracks[0].solo && !(await status()).playing, `solo ${solo}, stays ${still}`)
  await clickAt((await rectOf('.position')).cx, (await rectOf('.position')).cy)
  await click('#proj')
  await key('ArrowDown', 'ArrowDown', 40)
  await key('ArrowDown', 'ArrowDown', 40)
  const at = await js(`(document.activeElement?.textContent ?? '').slice(0, 40)`)
  check('the arrows go through a menu', /^Open/.test(at), at)
  const bare = await js(`[...document.querySelectorAll('#layer button, #app button')].filter((b) => !(b.ariaLabel || b.title || b.textContent.trim())).map((b) => b.className)`)
  await escape()
  await click('#gear')
  await click('.settings nav button', 2)
  bare.push(...await js(`[...document.querySelectorAll('#layer button')].filter((b) => !(b.ariaLabel || b.title || b.textContent.trim())).map((b) => b.className)`))
  check('every button has a name for a screen reader', bare.length === 0, bare.slice(0, 6).join(', '))
})

// ------------------------------------------------------------------ the piano roll owns its keys; the effect is heard
await part('editors', async () => {
  await run('project.new --discard'); await run('project.demo'); await run('master.gain -60')
  const midi = (await project()).clips.find((c: any) => c.content.kind === 'midi')
  const own = (await project()).next_clip_id
  await run(`clip.add #${midi.track} 200 8; note.add #${own} 60 0 1; note.add #${own} 64 1 1`)
  const n = (await project()).clips.length
  await setUi(`{ selTrack: ${midi.track}, selClips: new Set([${own}]), selClip: ${own}, tab: 'piano' }`)
  await sleep(300)
  await clickAt(...(await rollNow()).at(62, 3.02)) // the playhead: where they are pasted
  const left: number[] = []
  const press = async (k: string, vk: number) => { await key(k, k.length > 1 ? k : `Key${k.toUpperCase()}`, vk, k.length > 1 ? 0 : 2); await settled(); left.push((await project()).clips.find((c: any) => c.id === own)?.content.notes.length ?? -1) }
  for (const [k, vk] of [['a', 65], ['c', 67], ['v', 86], ['d', 68], ['x', 88], ['v', 86], ['a', 65], ['Delete', 46], ['Delete', 46]] as const) await press(k, vk)
  const p = await project()
  check('Ctrl+A, X, C, V, D and Del in the piano roll work on notes and leave the clips alone', left.join() === '2,2,4,6,4,6,6,0,0' && p.clips.length === n, `${left} notes; ${n} clips, then ${p.clips.length}`)
  await setUi(`{ selClip: ${midi.id}, tab: 'piano' }`)
  await js(`window.__crucible.tp.pos = ${midi.start / PPQ}`)
  await js(`window.__crucible.press('play')`)
  const line = () => js(`document.querySelector('#panel-body .ph')?.style.transform ?? ''`)
  await soon(async () => (await status()).playing)
  await sleep(300)
  const l1 = await line(); await sleep(400); const l2 = await line()
  check('the playhead runs through the piano roll while the song plays', l1 && l2 && l1 !== l2, `${l1}, ${l2}`)
  await js(`window.__crucible.press('play')`)
  await soon(async () => !(await status()).playing)

  await run('fx.add 1 reverb')
  await setUi(`{ tab: 'mixer' }`)
  await click('.insert.filled')
  await sleep(200)
  await js(`document.querySelector('#layer input[type=range]').focus()`)
  const lit = async () => (await status()).playing
  await key(' ', 'Space', 32, 0, ' ')
  const playing = await soon(lit, Boolean, 30)
  await click('#layer [data-bypass]')
  const bypassed = (await project()).tracks[0].effects[0]?.bypass
  await key(' ', 'Space', 32, 0, ' ')
  const stopped = !(await soon(lit, (v) => !v, 30))
  check('Space plays and stops with an effect\'s settings open, from a slider and from a button', playing && stopped && (await layerOpen()) && (await project()).tracks[0].effects[0]?.bypass === bypassed, `playing ${playing}, stopped ${stopped}`)
  await click('#t-play')
  check('...and so does the Play button', await soon(lit, Boolean, 30) && await layerOpen())
  await click('#t-play')
  await soon(lit, (v) => !v, 30)
  await closeAll()

  // A forgotten Solo.
  await run('track.solo 2')
  await sleep(200)
  const sign = await js(`(() => { const s = document.getElementById('solo-sign'); return s && !s.hidden ? s.title : '' })()`)
  if (sign) await click('#solo-sign')
  await settled()
  check('a Solo is said above the track list, and one click there ends it', /Bass|Only/.test(sign) && !(await project()).tracks.some((t: any) => t.solo), sign)
  await click('#snap'); await win.menuPick('Snap: 1/8')
  check('the grid chosen is remembered', (await js(`localStorage.getItem('crucible.snap')`)) === '0.5')
})

// ------------------------------------------------------------------ files
await part('files', async () => {
  const dir = join(saveRoot, 'stems')
  mkdirSync(dir)
  if (!cdFile) return
  await run('project.new --discard'); await run('project.rate 44100'); await run('track.add Stems')
  const names = ['take 10.wav', 'Take 2.wav', 'take 1.wav']
  for (const n of names) copyFileSync(cdFile, join(dir, n))
  const tl = await rectOf('#timeline')
  await drop(names.map((n) => join(dir, n)), tl.cx, tl.y + tl.h - 40)
  await soon(async () => (await project()).clips.length === 3)
  await settled()
  const order = (await project()).tracks.slice(1).map((t: any) => t.name).join(', ')
  check('files dropped together come in the order Explorer shows them', order === 'take 1, Take 2, take 10', order)
  pretend({ 'audio.folder': { ok: true, data: { files: ['take 1.wav', 'Take 2.wav', 'take 10.wav'].map((n) => join(dir, n)) } } })
  await win.js(`window.__crucible.run('help', { quiet: true })`)
  await js(`location.reload()`)
  await soon(() => js(`!!window.__crucible && window.__crucible.state().project.tracks.length > 0`).catch(() => false))
  await sleep(800)
  const from = statSync(logFile).size, logSince = () => readFileSync(logFile).subarray(from).toString('utf8')
  await drop([dir], tl.cx, tl.y + tl.h - 40)
  await sleep(1500)
  await settled()
  const did = logSince()
  check('a folder dropped on the window is the audio in it, all of it one undo step', /audio\.import .*take 1\.wav/.test(did) && !/audio\.import .*stems"?$/m.test(did) && /track\.add .*take 1/.test(did) && /clip\.place .*--join on/.test(did), did.split('\n').filter((l) => /> (audio\.import|track\.add|clip\.place)/.test(l)).slice(0, 4).map((l) => l.slice(30, 150)).join(' | '))
  pretend({}, 'audio.folder')
  await settled()
  await hush()
  // Escape ends a long import. (The page asks at its start which commands there are.)
  await js(`location.reload()`)
  await soon(() => js(`!!window.__crucible && window.__crucible.state().project.tracks.length > 0`).catch(() => false))
  await sleep(800)
  const c0 = (await project()).clips.length
  await drop(Array(60).fill(join(dir, names[0])), tl.cx, tl.y + tl.h - 40)
  await sleep(250)
  await escape()
  await settled()
  const got = (await project()).clips.length - c0
  check('Escape stops an import of many files, and says what was left out', got > 0 && got < 60 && /was stopped/.test(await told()), `${got} of 60; ${(await told()).slice(-120)}`)
  await hush()
  // Windows' own file window, really open.
  void js(`window.__crucible.run('ui.pick_files --ask --title "Song #1; take 2"', { quiet: true })`)
  await sleep(900)
  const answered = await js(`Promise.race([window.__crucible.run('project.info', { quiet: true }).then(() => true), new Promise((r) => setTimeout(r, 1500, false))])`)
  await tool('close-window', 'Song #1; take 2')
  check('with ; and # in a project\'s name, an open file window does not hold up the other commands', answered)
})

// ------------------------------------------------------------------ a share that is silent
await part('a silent share', async () => {
  await run(`project.new Far --discard; project.save "${join(saveRoot, 'Share').replaceAll('\\', '/')}"; project.new --discard; track.add Unsaved`)
  await sleep(300)
  const offered = async () => { await click('#proj'); const has = (await menuLines()).some((l: string) => l.startsWith('Far')); await closeAll(); return has }
  const before = await offered()
  pretend({ 'ui.there': { ok: true, text: '', data: { state: 'silent', folder: false } } })
  await click('#proj'); await menuPick('Far')
  const said = await soon(title, Boolean, 20), kept = async () => (await project()).tracks.map((t: any) => t.name).join()
  check('a recent song on a share that does not answer is not opened, and nothing is asked about the song that is open', before && /Share does not answer$/.test(said) && await kept() === 'Unsaved', `${before}, "${said}", ${await kept()}`)
  await click('#layer footer .btn.primary')
  await sleep(300)
  check('...and can be taken off the list', !(await layerOpen()) && !(await offered()) && await kept() === 'Unsaved')
  pretend({}, 'ui.there')
})

// ------------------------------------------------------------------ rare answers
await part('rare answers', async () => {
  await run('project.new --discard'); await run('project.demo'); await run('master.gain -60')
  const real = (await exec('audio.devices'))[0].data
  const out = { name: 'Speakers (Test Card)', input: false, default: true, rate: 48000, channels: 2, bits: 16, used_by: [], muted: false, volume: 0.5 }
  // The system's default output, unless `more` says what the choice means (the engine's rule, devices.rs).
  const list = (more: object, output = out) => ({ 'audio.devices': { ok: true, data: { ...real, outputs: [output], asio: [], changes: [], generation: 99, choice: { ...real.choice, driver: null, device: null }, means: { output: output.name, asio: null }, ...more } } })
  const relist = async () => { await click('#gear'); await sleep(700); await closeAll(); await sleep(150) }
  const audioPage = async () => { await click('#gear'); await sleep(500); const t = await text('.pane[data-s="Audio"]'); await closeAll(); return t }
  const away = { choice: { ...real.choice, driver: null, device: 'OUT 1-2 (Red Box 2)' }, means: { output: null, asio: null } }
  pretend(list(away))
  await relist()
  const bar = await text('#dev-text')
  await click('#gear'); await sleep(500)
  const shown = await js(`document.querySelector('[data-out]')?.selectedOptions[0]?.textContent ?? ''`)
  await closeAll()
  check('an output that is chosen and not connected is shown as that, and not as another one', /Red Box 2 \(not connected\)/.test(bar) && /Red Box 2\) \(not connected\)/.test(shown), `"${bar}", "${shown}"`)
  pretend({ ...list(away), 'transport.play': { ok: false, code: 'E2002', message: "no output matches 'OUT 1-2 (Red Box 2)'" } })
  await key(' ', 'Space', 32, 0, ' ')
  const asked = await soon(title, Boolean, 20)
  check('...and Play offers the system\'s own output', /not connected/.test(asked) && /Use the system default/.test(await text('#layer footer')), asked)
  await closeAll()
  // An ASIO driver that belongs to something else is installed: the sound goes through Windows.
  pretend(list({ asio: ['Another Card ASIO'] }, { ...out, muted: true }), 'transport.play')
  await relist()
  check('an output muted in Windows is said so', /Muted in Windows/.test(await text('#dev-text')), await text('#dev-text'))
  const page = await audioPage()
  check('...and Settings names no ASIO driver that is not used', /muted in Windows/.test(page) && !/Uses Another Card|Another Card ASIO is set to/.test(page), page.slice(0, 300))
  pretend(list({ asio: ['Another Card ASIO', 'Test Card ASIO'], means: { output: out.name, asio: 'Test Card ASIO' } }, { ...out, muted: true }))
  await relist()
  const around = await audioPage()
  check('through its own ASIO driver Windows\' mute does not matter', !/Muted/.test(await text('#dev-text')) && /Uses Test Card ASIO/.test(around) && /Test Card ASIO is set to/.test(around), `${await text('#dev-text')}; ${around.slice(0, 200)}`)
  // Two equal monitors: the second is the one that is chosen.
  const second = { ...out, name: `${out.name} (2)`, default: false }
  pretend(list({ outputs: [out, second], choice: { ...real.choice, driver: null, device: second.name }, means: { output: second.name, asio: null } }))
  await relist()
  await click('#gear'); await sleep(500)
  const both = await js(`document.querySelector('[data-out]')?.selectedOptions[0]?.textContent ?? ''`)
  await closeAll()
  check('of two equal outputs the chosen one is shown, and as connected', both === second.name && !/not connected/.test(await text('#dev-text')), `"${both}", "${await text('#dev-text')}"`)
  pretend({}, 'audio.devices')
  await relist()

  // "Scan again" loads what was missing, and leaves alone what took Crucible down.
  await run('plugin.scan'); await run('track.add Synth; instrument.set Synth "Crucible Test Tone"')
  const synth = (await project()).tracks.length
  for (const leftOut of [true, false]) {
    pretend({ 'instrument.status': { ok: true, data: { instruments: [{ track: (await project()).tracks[synth - 1].id, state: 'failed', why: leftOut ? 'E4020: it took Crucible down' : 'E4003: no licence', left_out: leftOut, note: null, live: false, peak: null }], keyboards: [], refused: [], silent: null, peak: null, midi_error: null, output: null, unsaved: false } } })
    await soon(() => js(`/did not load/.test(document.querySelectorAll('#header-rows .track')[${synth - 1}]?.textContent ?? '')`))
    await win.trackOptions(synth - 1)
    await win.menuPick('More instruments')
    await soon(() => js(`!!document.querySelector('#layer #pl-scan') && !document.querySelector('#layer #pl-check') && !!document.querySelector('#layer [data-id]')`))
    const before = statSync(logFile).size
    await click('#layer #pl-scan')
    await sleep(2500)
    const set = /> instrument\.set/.test(readFileSync(logFile).subarray(before).toString('utf8'))
    check(leftOut ? '"Scan again" does not load an instrument that was left out for taking Crucible down' : '...and does load one that failed for another reason', set === !leftOut)
    await closeAll()
  }
  pretend({ 'instrument.clear': { ok: true, text: 'Synth has no instrument\nE4007: its settings as they are now could not be kept' } }, 'instrument.status')
  await hush()
  await win.trackOptions(synth - 1)
  await win.menuPick('Remove instrument')
  const said = await soon(told, Boolean, 20)
  check('an instrument taken off without its last changes: that is said, not only written in the console', /last changes are lost/.test(said) && /could not be kept/.test(said), said)
  pretend({}, 'instrument.clear')
  await run('instrument.clear Synth')
  // Another sample rate takes every instrument down and up again: the same can be lost, here one whose
  // settings are more than can be kept. In Settings, and as the answer to a file at another rate.
  pretend({ 'project.rate': { ok: true, text: 'Sample rate 44100 Hz\nE4022: its settings as they are now could not be kept' } })
  await run('project.new --discard')
  const silent: string[] = []
  for (const how of ['Settings', 'an import']) {
    await hush()
    if (how === 'Settings') {
      await click('#gear')
      await click('.settings nav [data-s="Project"]')
      await js(`(() => { const s = document.querySelector('[data-cmd="project.rate"]'); s.value = '44100'; s.dispatchEvent(new Event('change')) })()`)
    } else {
      await drop([cdFile], 600, 300)
      await soon(title, (t) => /^Convert/.test(t))
      await click('#layer [data-k="project"]')
    }
    if (!/E4022.*last changes are lost.*could not be kept/.test(await soon(told, (t) => /are lost/.test(t), 20))) silent.push(how)
    await closeAll()
  }
  check('...nor does another sample rate lose them without a word', silent.length === 0, `nothing said: ${silent.join(', ')}`)
  pretend({}, 'project.rate')

  pretend({ 'project.export_check': { ok: true, data: { left_out: [{ track: 2, name: 'Bass', why: 'muted' }, { track: 3, name: 'Keys', why: 'not soloed' }, { track: 4, name: 'Vox', why: 'muted' }] } } })
  pretend({ 'project.versions': { ok: true, data: { versions: [{ file: 'C:\\\\x\\\\a.crucible', saved_unix: 1_798_000_000, size: 20480 }, { file: 'C:\\\\x\\\\b.crucible', saved_unix: 1_797_000_000, size: 1 }] } }, 'project.unsaved': { ok: true, data: { unsaved: [{ folder: 'C:\\\\x\\\\u1', name: 'Untitled', changed_unix: 1_798_000_000, changes: 12 }] } } })
  await run('project.new --discard')
  await js(`location.reload()`)
  await soon(() => js(`!!window.__crucible`).catch(() => false))
  const lost = await soon(title, Boolean, 40)
  check('songs that were never saved are offered at the start', /never saved/.test(lost) && /12 changes/.test(await text('#layer .content')), lost)
  await closeAll()
  await run('project.demo'); await run('master.gain -60')
  await key('E', 'KeyE', 69, 10)
  const left = await soon(() => js(`(() => { const e = document.querySelector('#layer [data-left]'); return e && !e.hidden ? e.textContent.trim() : '' })()`), Boolean, 20)
  check('Export says which tracks will not be in the file', left === 'Not in it: Bass, Vox (muted); Keys (not soloed).', left)
  const what = await js(`document.querySelector('#layer [data-v="selection"]')?.textContent ?? ''`)
  check('...and calls a stretch of time what it is', what === 'Time of the clips', what)
  await closeAll()
  await click('#proj')
  const lines = await menuLines()
  check('the project menu has the earlier versions, the songs never saved, and "Silence all notes"', ['Earlier versions', 'Songs never saved', 'Silence all notes'].every((w) => lines.some((l: string) => l.startsWith(w))), lines.join(' | ').slice(0, 300))
  await closeAll()
  pretend({ 'project.save': { ok: false, code: 'E5033', message: 'The folder E:\\\\Songs is not there any more.' } })
  // A project with a folder, so that Save does not ask by itself.
  pretend({}, 'project.save')
  await run(`project.save "${join(saveRoot, 'Gone', 'Gone.crucible')}"`)
  await run('track.add More')
  pretend({ 'project.save': { ok: false, code: 'E5033', message: 'The folder E:\\\\Songs is not there any more.' } })
  await key('s', 'KeyS', 83, 2)
  const gone = await soon(title, Boolean, 20)
  check('saving into a folder that is gone asks for another place, and says why', /^Save project/.test(gone) && /not there any more/.test(await text('#layer .content')), `"${gone}" ${(await text('#layer .content')).slice(0, 90)}`)
  await closeAll()
  // An earlier version opens as a copy. The list goes, and the place for the next Save as stays beside
  // the project: the version's own is a hidden folder.
  pretend({ 'project.open': { ok: true, text: 'Opened a copy', data: {} } }, 'project.save')
  await run('project.save')
  const place = await js(`localStorage.getItem('crucible.place')`)
  await click('#proj'); await win.menuPick('Earlier versions')
  await soon(title, (t) => /^Earlier versions/.test(t), 20)
  await exec('project.new --discard') // the copy has no folder of its own
  await click('#layer [data-do="open"]')
  await soon(told, (t) => /Opened a copy/.test(t), 20)
  await sleep(200)
  check('an earlier version opens and the list of them closes', !(await layerOpen()), await title())
  const next = await js(`localStorage.getItem('crucible.place')`)
  check('...and the next Save as offers the folder of the project, not the hidden one of its versions', next === saveRoot, `${place}, then ${next}`)
  await closeAll()
  pretend({}, 'project.open')
  await run('project.new --discard'); await run('project.demo; master.gain -60; track.add More')

  // Export starts as a lossless one, whatever the last was; the bit depth is remembered.
  const chosen = () => js(`['fmt', 'bits'].map((g) => document.querySelector('#layer [data-g="' + g + '"] .on')?.dataset.v).join()`)
  const exportAs = async (...what: string[]) => {
    await key('E', 'KeyE', 69, 10)
    await soon(title, (t) => t === 'Export', 20)
    const at = await chosen()
    for (const w of what) await click(`#layer [data-v="${w}"]`)
    if (!what.length) { await closeAll(); return at }
    await js(`(() => { const i = document.querySelector('#layer [data-file]'); i.value = 'C:\\\\x\\\\song'; i.dispatchEvent(new Event('input')) })()`)
    await click('#layer [data-go]')
    await soon(layerOpen, (v) => !v, 20)
    return at
  }
  pretend({ 'project.export': { ok: true, text: 'made up', data: {} } })
  const e1 = await exportAs('16', 'mp3'), e2 = await exportAs('32f'), e3 = await exportAs()
  check('after an MP3 Export offers WAV again, and the bit depth of the last time', e1 === 'wav,24' && e2 === 'wav,16' && e3 === 'wav,32f', [e1, e2, e3].join('; '))
  pretend({ 'project.export': { ok: true, text: 'made up', data: { cancelled: true, failed: ['The instrument on Keys did not come back.'] } } })
  await exportAs('24')
  const stopped = await text('#layer [data-say]')
  check('an export that was stopped says which instrument did not come back', /No file was written.*did not come back/.test(stopped), stopped)
  await closeAll()
  pretend({}, 'project.export')
  await hush()
  pretend({}, 'project.save', 'project.versions', 'project.unsaved', 'project.export_check')

  // Keys that a plugin's window hands on.
  const plug = (k: string) => js(`window.__TAURI_INTERNALS__.invoke('plugin:event|emit', { event: 'plugin-key', payload: ${JSON.stringify(k)} })`)
  await plug('Space')
  const on = await soon(async () => (await status()).playing, Boolean, 30)
  await plug('Space')
  const off = !(await soon(async () => (await status()).playing, (v) => !v, 30))
  const rows = (await project()).tracks.length
  await plug('Ctrl+Z')
  await settled()
  check('Space and Ctrl+Z from a plugin\'s window reach the song', on && off && (await project()).tracks.length === rows - 1, `played ${on}, stopped ${off}, ${rows} tracks, then ${(await project()).tracks.length}`)

  // Record with a guitar.
  await hush()
  await run('track.add Gtr --input 1')
  await key('r', 'KeyR', 82, 0, 'r')
  const why = await soon(told, (t) => /guitar/.test(t), 20)
  check('Record with only a guitar says that this is not built yet, and does not ask for an instrument', /not built yet/.test(why) && !/Give a track an instrument/.test(why), why.slice(0, 200))
  await run('track.remove Gtr')

  // A message is not gone before it could be read.
  await hush()
  pretend({ 'transport.status': { ok: true, data: { playing: false, stopped_because: 'The interface was unplugged.', dropouts: 0, problems: [], peak: [null, null], tracks: [] } } })
  await js(`(() => { window.__crucible.tp.playing = false; void window.__crucible.press('play') })()`)
  const stop1 = await soon(told, (t) => /unplugged/.test(t), 30)
  await sleep(4000)
  const there = /unplugged/.test(await told()), logged = await js(`window.__crucible.ui.log.some((l) => /unplugged/.test(l.text))`)
  check('why playback stopped is still there after four seconds, and in the console', /unplugged/.test(stop1) && there && logged, `${there ? '' : 'gone from the screen; '}${logged ? '' : 'not in the console'}`)
  pretend({}, 'transport.status')
  await run('transport.stop')
  await sleep(600)

  // A Stop that fails: the window goes on showing what is true, and the next Stop stops.
  await key(' ', 'Space', 32, 0, ' ')
  await soon(async () => (await status()).playing, Boolean, 30)
  pretend({ 'transport.stop': { ok: false, code: 'E9002', message: 'made up' } })
  await key(' ', 'Space', 32, 0, ' ')
  await sleep(800)
  const shows = await js(`window.__crucible.tp.playing`)
  pretend({}, 'transport.stop')
  await key(' ', 'Space', 32, 0, ' ')
  check('a Stop that fails is not shown as stopped, and the next one stops the song', shows && !(await soon(async () => (await status()).playing, (v) => !v, 30)), `shown playing ${shows}`)

  // Stop while an instrument loads: that has the window's own thread, as this hold has, and nothing gets by.
  await hush()
  await key(' ', 'Space', 32, 0, ' ')
  await soon(async () => (await status()).playing, Boolean, 30)
  void run('test.hold 3').catch(() => {})
  await sleep(300)
  await key(' ', 'Space', 32, 0, ' ')
  const waits = await soon(told, (t) => /stops in a moment/.test(t), 15)
  await key(' ', 'Space', 32, 0, ' ')
  await settled()
  await sleep(600)
  check('a Stop that has to wait says so, and pressed again it does not start the song anew', /stops in a moment/.test(waits) && !(await status()).playing, waits)

  // The person's own doing is no error.
  await hush()
  await key(' ', 'Space', 32, 0, ' ')
  await soon(async () => (await status()).playing, Boolean, 30)
  await run('project.rate 96000')
  const kinds = await soon(() => js(`[...document.querySelectorAll('#toasts .toast')].filter((t) => /sample rate changed/.test(t.textContent)).map((t) => t.className).join()`), Boolean, 30)
  check('another sample rate stops the song, which is told and is no error', /info/.test(kinds) && !/error/.test(kinds) && !(await status()).playing, kinds)
  await run('undo')
})

// ------------------------------------------------------------------ long names
await part('long names', async () => {
  const name = 'The_song_with_a_name_that_somebody_typed_without_a_single_space_in_it_and_never_shortened_final_v3', bad: string[] = []
  pretend({ 'project.unsaved': { ok: true, data: { unsaved: [name, 'Short'].map((n, i) => ({ folder: `C:\\x\\${i}`, name: n, changed_unix: 1_798_000_000, changes: 12 })) } } })
  await run(`project.new --discard; project.rename ${name}; track.add ${name}`)
  // A small laptop's screen, and the same at 150 %.
  for (const [width, height] of [[1366, 689], [911, 433]]) {
    await send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 0, mobile: false })
    await sleep(200)
    for (const [what, open] of [['Save changes', () => key('n', 'KeyN', 78, 2)], ['Add effect', () => click('#header-rows .tbtn.fx')], ['never saved', async () => { await click('#proj'); await win.menuPick('Songs never saved') }], ['Export', () => key('E', 'KeyE', 69, 10)], ['a message', () => js(`window.__crucible.run('audio.import "C:/${name.replaceAll('_', '-')}/${name}.wav"').then(() => 1)`)]] as [string, () => Promise<unknown>][]) {
      await hush()
      await open()
      await soon(async () => what === 'a message' ? told() : title())
      await sleep(200)
      if (!`${await title()} ${await told()}`.includes(what === 'a message' ? name : what)) bad.push(`${what} did not come up`)
      bad.push(...(await win.popupProblems()).map((p: string) => `${what} at ${width}: ${p}`))
      await closeAll()
    }
  }
  check('a long name or path without a space breaks where it must, in every dialog and message', bad.length === 0, bad.slice(0, 5).join('; '))
  await send('Emulation.clearDeviceMetricsOverride')
  pretend({}, 'project.unsaved')
  await hush()
  await run('project.new --discard; project.demo; master.gain -60')
})

// ------------------------------------------------------------------ another screen
await part('another screen', async () => {
  const sharp = () => js(`(() => { const c = document.getElementById('timeline'); return [c.width, Math.round(c.clientWidth * devicePixelRatio), devicePixelRatio] })()`)
  const box = await js(`[innerWidth, innerHeight]`), bad: string[] = []
  for (const scale of [1.5, 1.25, 2, 1]) {
    // The browser tells of it with its next frame, which a real change of screen brings, and only of
    // the first change while it is made to believe in a scale.
    const frames = () => js(`new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))`)
    await send('Emulation.clearDeviceMetricsOverride'); await frames(); await sleep(200)
    await send('Emulation.setDeviceMetricsOverride', { width: box[0], height: box[1], deviceScaleFactor: scale, mobile: false }); await frames(); await sleep(300)
    const [w, want, dpr] = await sharp()
    if (w !== want) bad.push(`${w} instead of ${want} pixels at ${dpr}`)
  }
  await send('Emulation.clearDeviceMetricsOverride')
  check('on a screen with another scale the timeline is drawn for it', bad.length === 0, bad.join('; '))
  // A contrast theme: what is on looks different from what is off.
  await send('Emulation.setEmulatedMedia', { features: [{ name: 'forced-colors', value: 'active' }] })
  await run('track.mute 1 on')
  await sleep(300)
  const seen = await js(`(() => {
    const bg = (e) => getComputedStyle(e).backgroundColor, m = document.querySelectorAll('#header-rows .tbtn.m'), f = document.querySelector('#header-rows .hfader')
    return { on: bg(m[0]), off: bg(m[1]), thumb: bg(f.querySelector('.thumb')), rail: bg(f.querySelector('.rail')) }
  })()`)
  check('in a Windows contrast theme a mute and a fader can still be seen', seen.on !== seen.off && seen.thumb !== seen.rail, JSON.stringify(seen))
  await send('Emulation.setEmulatedMedia', { features: [] })
  await run('track.mute 1 off')
})

check('no errors in the window\'s own code', pageErrors.length === 0, pageErrors.slice(0, 2).join(' | ').slice(0, 300))
await run('project.new --discard') // or the next window begins by offering this song
ws.close()
await stop(app)
// A window of its own, on a screen at 200 %: there a notch is as many of the page's pixels as at 100.
env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS += ' --force-device-scale-factor=2'
// (Without the song the first window was ended with: it would be offered, over the page.)
rmSync(join(`${saveRoot}-data`, 'unsaved'), { recursive: true, force: true })
const large = start(), there = await attach(port)
if (there) {
  await sleep(1000)
  await there.js(`window.__crucible.run('project.demo; master.gain -60', { quiet: true }).then(() => 1)`)
  await soon(() => there.rectOf('#header-rows .hfader', 1))
  const went = await notches(there, large.pid, 2), dpr = await there.js('devicePixelRatio')
  check('a notch of the wheel is half a dB on a screen at 200 % as well', went === -1 && dpr === 2, `${went} dB at ${dpr}`)
  there.ws.close()
} else check('the window opens on a screen at 200 %', false)
await stop(large)
await cleanUp()
console.log(`\n${passed} passed, ${failed} failed`)
process.exit(failed ? 1 : 0)
