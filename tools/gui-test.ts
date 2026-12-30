// GUI test: drives the REAL window program the way a hand does, and fails loudly on the basic
// things: a button that does nothing, a popup that opens empty or off screen, controls that jump
// about, Stop not stopping. Run it after any change to the window:
//
//   node tools/gui-test.ts                              # tests target/release/crucible-app.exe
//   node tools/gui-test.ts dist/app/crucible-app.exe    # another build
//   node tools/gui-test.ts --no-dropouts                # without freezing the mixing thread
//
// It starts the window with its debugging port open, gives it a plugin folder, a per-user folder
// and answers for the system's pickers of its own (so the machine's real ones are left alone),
// plays the test project through the default output for about fifteen seconds, closes it,
// starts it again with the saved project as its argument, and reads the session log for errors.
// How the window is started and worked is in gui-window.ts; gui-chaos.ts is the same hand gone wild.
// Exit code 0 means every check passed.
//
// TypeScript, run by Node directly (D-048: Rust and TypeScript only). Window calls that a page
// cannot make (closing a window, freezing a thread) are `devtool` commands (tools/devtool).
//
// PLATFORM: Windows, as gui-window.ts.
import { spawn } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { basename, dirname, join, resolve } from 'node:path'
import { alive, attach, midiFile, PPQ, repo, setUp, sleep } from './gui-window.ts'

const argv = process.argv.slice(2)
const exe = resolve(argv.find((a) => !a.startsWith('--')) ?? join(repo, 'target', 'release', 'crucible-app.exe'))
const dropouts = !argv.includes('--no-dropouts')
const port = process.env.CRUCIBLE_TEST_PORT ?? '9333'
// The file and folder pickers answer with these: a 44.1 kHz file (for the convert question), and an
// empty folder to save the test's project in. A project to open is there once a check puts it there.
const { devtool, saveRoot, cdFile, env, logFile, tool, start, stop, cleanUp } = setUp(exe, port, 'gui-test')
const picked = env.CRUCIBLE_TEST_PICK_PROJECT = join(saveRoot, 'Picked song.crucible')
let app = start()
const appPid = String(app.pid)
const results: { name: string; ok: boolean; detail: string }[] = []
const check = (name: string, ok: unknown, detail = '') => { results.push({ name, ok: !!ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  (${detail})` : ''}`) }
const win = await attach(port)
if (!win) { console.log('FAIL  the window did not open its debugging port'); await stop(app); await cleanUp(); process.exit(2) }
const { ws, send, js, pageErrors, exec, status, project, rectOf, mouse, clickAt, click, rightClick, menuLines, menuPick, trackOptions, drag, dragWith, key, wheel, drop, popupProblems, escape, layerOpen, view, rollNow } = win

/** Watch one action: what changed on the page, and which commands went to the engine.
 *  The commands are read from the session log, which gets a line for each as it starts. Until
 *  2026-11-26 this replaced the page's `invoke` to count them, but Tauri makes that property
 *  read-only, so the replacement never took and no command was ever seen: "Ctrl+C leaves the
 *  clips alone" passed without testing anything. */
await js(`(() => {
  window.__t = { mutations: 0 }
  new MutationObserver((ms) => { window.__t.mutations += ms.length }).observe(document.body, { childList: true, subtree: true, attributes: true, characterData: true })
})()`)
let logFrom = 0
const logSize = () => { try { return statSync(logFile).size } catch { return 0 } }
const reset = async () => { logFrom = logSize(); await js(`window.__t.mutations = 0`) }
const seen = async () => {
  let text = ''
  try { text = readFileSync(logFile).subarray(logFrom).toString('utf8') } catch { /* no log: no commands seen, and the checks that need them fail */ }
  const commands = [...text.matchAll(/ INFO +> (.*)$/gm)].map((m) => m[1].trim()).filter((c) => !/^(transport\.status|log\.ui|audio\.changes|project\.info|project\.state|project\.sync|instrument\.status)/.test(c))
  return { mutations: await js(`window.__t.mutations`), commands }
}

// ---------------------------------------------------------------- the test
await sleep(1500)
check('the window starts empty: no demo song', (await project()).tracks.length === 0)
check('the top bar names a real output device', /kHz|No audio output/.test(await js(`document.getElementById('dev-text').textContent`)), await js(`document.getElementById('dev-text').textContent`))
// The test project (five tracks, nine clips, no sound) is made by typing its command into the
// Console tab, like a person would: the window then knows about it, and the Console is tested.
const rightAt = async (x, y) => {
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })
  await mouse('mousePressed', x, y, { button: 'right' }); await sleep(90); await mouse('mouseReleased', x, y, { button: 'right' }); await sleep(200)
}
const tab = async (name) => click('#panel-tabs button', await js(`[...document.querySelectorAll('#panel-tabs button')].findIndex((b) => b.textContent.trim().toLowerCase().startsWith('${name}'))`))
await tab('console')
await click('.console input')
await send('Input.insertText', { text: 'project.demo' })
await key('Enter', 'Enter', 13, 0, '\r')
await sleep(500)
check('a command typed in the Console runs and the window shows the result', await js(`document.querySelectorAll('#header-rows .track').length`) === 5, `${await js(`document.querySelectorAll('#header-rows .track').length`)} tracks on screen`)
await tab('mixer')
// (Its audio clips have no file and make no sound: two over each other do not "both sound".)
await js(`window.__crucible.run('clip.copy #1 --to 0', { quiet: true }).then(() => window.__crucible.flush())`)
await sleep(400)
check('clips without a file are not said to sound', (await project()).clips.length === 10 && (await js(`document.getElementById('timeline').dataset.signs ?? ''`)) === '', await js(`document.getElementById('timeline').dataset.signs`))
await js(`window.__crucible.run('undo', { quiet: true }).then(() => 0)`)

// 1. Mute and solo say what the engine holds.
const first = (await project()).tracks[0]
await click('#header-rows .tbtn.m')
check('Mute in the track header mutes the track', (await project()).tracks.find((t) => t.id === first.id).mute === true && await js(`document.querySelector('#header-rows .tbtn.m').classList.contains('on')`))
await click('#header-rows .tbtn.m')
check('...and a second click unmutes it', (await project()).tracks.find((t) => t.id === first.id).mute === false)
await reset()
await click('#header-rows .tbtn.s')
check('the test sees the commands the window sends (read from the session log)', (await seen()).commands.some((c) => c.startsWith('track.solo')), (await seen()).commands.join(' | ') || `none in ${logFile}`)
await click('#header-rows .tbtn.s')

// 2. The volume slider by the track and the mixer fader are one control.
const hf = await rectOf('#header-rows .hfader')
await drag(hf.cx + 10, hf.cy, hf.cx - 25, hf.cy)
const afterSlider = (await project()).tracks[0].gain_db
check('dragging the slider in the track header changes the volume', afterSlider < -1, `${afterSlider} dB`)
const capShare = await js(`(() => { const f = document.querySelector('.strip .fader'); return 1 - Number(getComputedStyle(f).getPropertyValue('--p')) })()`)
const sliderShare = await js(`Number(getComputedStyle(document.querySelector('#header-rows .hfader')).getPropertyValue('--p'))`)
check('the mixer fader moved with it', Math.abs(capShare - sliderShare) < 0.01, `mixer ${capShare.toFixed(3)}, header ${sliderShare.toFixed(3)}`)
const fd = await rectOf('.strip .fader')
await drag(fd.cx, fd.cy, fd.cx, fd.cy - 20)
const afterFader = (await project()).tracks[0].gain_db
check('dragging the mixer fader changes the same volume', afterFader > afterSlider, `${afterSlider} to ${afterFader} dB`)
await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: hf.cx, y: hf.cy })
await mouse('mousePressed', hf.cx, hf.cy, { clickCount: 1 }); await mouse('mouseReleased', hf.cx, hf.cy, { clickCount: 1 })
await mouse('mousePressed', hf.cx, hf.cy, { clickCount: 2 }); await mouse('mouseReleased', hf.cx, hf.cy, { clickCount: 2 })
await sleep(300)
check('double-click on the slider goes back to 0 dB', (await project()).tracks[0].gain_db === 0, `${(await project()).tracks[0].gain_db} dB`)
// Calm faders (Dzyan, 2026-11-29: "way too sensitive ... hard to get back to exact value"): a
// short drag moves a few dB, dragging back lands on 0.0 exactly, the wheel steps half a dB.
await drag(hf.cx, hf.cy, hf.cx - 20, hf.cy)
const small = (await project()).tracks[0].gain_db
check('a 20-pixel drag on the slider moves the volume a few dB, not most of the way', small < -1 && small > -6, `${small} dB`)
await drag(hf.cx, hf.cy, hf.cx + 21, hf.cy)
check('...and dragging back lands on 0.0 dB exactly', (await project()).tracks[0].gain_db === 0, `${(await project()).tracks[0].gain_db} dB`)
for (let i = 0; i < 2; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseWheel', x: hf.cx, y: hf.cy, deltaX: 0, deltaY: -100 }); await sleep(60) }
await sleep(700)
check('two notches of the wheel on the slider add 1 dB, as one command', (await project()).tracks[0].gain_db === 1, `${(await project()).tracks[0].gain_db} dB`)
await mouse('mousePressed', hf.cx, hf.cy, { clickCount: 1 }); await mouse('mouseReleased', hf.cx, hf.cy, { clickCount: 1 })
await mouse('mousePressed', hf.cx, hf.cy, { clickCount: 2 }); await mouse('mouseReleased', hf.cx, hf.cy, { clickCount: 2 })
await sleep(300)
const zeroLine = await js(`[...document.querySelectorAll('.strip')].filter((s) => /0\\.0 dB/.test(s.querySelector('.db').textContent)).map((s) => Math.round(s.querySelector('.cap').getBoundingClientRect().top))`)
check('faders at 0 dB sit at the same height on every strip', new Set(zeroLine).size <= 1, zeroLine.join(', '))
// A fader is heard while it is dragged (review D10): with the button still down the engine
// already has the new level; letting go adds nothing; one undo puts the whole drag back.
{
  await reset()
  const f = await rectOf('.strip .fader')
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: f.cx, y: f.cy })
  await mouse('mousePressed', f.cx, f.cy)
  for (let i = 1; i <= 8; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: f.cx, y: f.cy + 3 * i, button: 'left', buttons: 1 }); await sleep(15) }
  await sleep(300)
  const heldAt = (await project()).tracks[0].gain_db
  check('a fader held mid-drag has already reached the engine, so it is heard while it moves', heldAt < -0.5, `${heldAt} dB with the button still down`)
  for (let i = 1; i <= 4; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: f.cx, y: f.cy + 24 + 3 * i, button: 'left', buttons: 1 }); await sleep(15) }
  await mouse('mouseReleased', f.cx, f.cy + 36)
  await sleep(300)
  const letGo = (await project()).tracks[0].gain_db
  const shown = await js(`document.querySelector('.strip .db').textContent`)
  await key('z', 'KeyZ', 90, 2)
  await sleep(200)
  const undone = (await project()).tracks[0].gain_db
  check('...and the whole drag is one undo step', letGo < heldAt && undone === 0, `held ${heldAt} dB, let go at ${letGo} dB (shown: ${shown}), after one undo ${undone} dB`)
  const gainLines = (await seen()).commands.filter((c) => c.startsWith('track.gain'))
  check('...and the log keeps one line for it, not one per mouse move', gainLines.length === 1 && !gainLines[0].includes('--drag'), gainLines.slice(0, 4).join(' | ') || 'no track.gain line')
}
// Sliders, faders, knobs and dragged numbers show a small drag cursor, not the system's big
// double arrow (asked for 2026-11-29).
const cursors = await js(`[...document.querySelectorAll('#header-rows .hfader, .strip .fader, .strip .pan-knob, .knob-num, .field.edit')].map((e) => getComputedStyle(e).cursor)`)
check('sliders, faders, knobs and numbers show the small drag cursor', cursors.length > 3 && cursors.every((c: string) => c.includes('data:image/svg')), `${cursors.length} controls; first: ${String(cursors[0]).slice(0, 60)}`)

// 3. Popups: every Settings page, the project menu, export, the mark box.
await click('#gear')
check('the gear opens Settings', await layerOpen())
const pages = await js(`[...document.querySelectorAll('.settings nav button')].map((b) => b.textContent)`)
for (let i = 0; i < pages.length; i++) {
  await click('.settings nav button', i)
  await sleep(i === 0 ? 1500 : 150)   // the Audio page waits for the device list
  const problems = await popupProblems()
  const filled = await js(`document.querySelector('.settings .pane').textContent.trim().length`)
  check(`Settings page "${pages[i]}" is filled in and sound`, filled > 40 && problems.length === 0, problems.slice(0, 3).join('; ') || `${filled} characters`)
}
await click('.settings nav button', 0)
const outputs = await js(`document.querySelectorAll('.settings .pane .list')[0]?.children.length ?? 0`)
check('Settings lists the audio outputs that are connected', outputs >= 1, `${outputs} listed`)
// D-056: instruments played live on one core or several, a setting of this machine.
{
  const spreadOn = () => js(`document.querySelector('.settings [data-spread] button[data-v="on"]')?.classList.contains('on') ?? null`)
  const before = await spreadOn()
  await click('.settings [data-spread] button', 1)
  await sleep(300)
  const chosen = (await exec('audio.output'))[0]?.data?.choice?.spread
  check('Settings, Audio: "Several cores" for live instruments is a setting of this machine', before === false && chosen === true && (await spreadOn()) === true, `before ${before}, engine ${chosen}, shown ${await spreadOn()}`)
  await click('.settings [data-spread] button', 0)
  await sleep(300)
  check('...and "One core" puts it back', (await exec('audio.output'))[0]?.data?.choice?.spread === false && (await spreadOn()) === false)
}
// D-057 follow-up: two plain choices for the driver, not four names (his word, 2026-12-05).
{
  const labels = await js(`[...document.querySelectorAll('.settings [data-drv] button')].map((b) => b.textContent)`)
  await click('.settings [data-drv] button', 1)
  await sleep(300)
  const shared = (await exec('audio.output'))[0]?.data?.choice?.driver
  await click('.settings [data-drv] button', 0)
  await sleep(300)
  const back = (await exec('audio.output'))[0]?.data?.choice?.driver
  const tips = await js(`[...document.querySelectorAll('.settings [data-drv] button')].map((b) => b.title)`)
  check('Settings, Audio: mode "Exclusive" or "Shared", nothing else', JSON.stringify(labels) === '["Exclusive","Shared"]' && shared === 'shared' && back === null, `${JSON.stringify(labels)}: ${shared} then ${back}`)
  check('...each saying what it means when hovered, not on the page', tips.length === 2 && /Other programs on this device are silent/.test(tips[0]) && /Other programs keep playing/.test(tips[1]) && !(await js(`/Other programs keep playing/.test(document.querySelector('.settings').textContent)`)), JSON.stringify(tips).slice(0, 200))
}
await click('.dialog [data-close]')
check('the X closes Settings', !(await layerOpen()))
for (const [what, open, sel] of [['the project menu', () => click('#proj'), '.menu'], ['Export', () => key('E', 'KeyE', 69, 2 | 8), '.dialog'], ['the mark box (F9)', () => key('F9', 'F9', 120), '.dialog']] as [string, () => Promise<void>, string][]) {
  await open()
  const there = await js(`!!document.querySelector('#layer ${sel}')`)
  const problems = there ? await popupProblems() : ['did not open']
  check(`${what} opens and is sound`, there && problems.length === 0, problems.slice(0, 3).join('; '))
  await escape()
  check(`Escape closes ${what}`, !(await layerOpen()))
}

// 4. Play, a steady screen, Stop.
const layout = (ms) => js(`(async () => { const seen = new Set(); const t0 = performance.now(); let n = 0
  while (performance.now() - t0 < ${ms}) {
    seen.add([...document.querySelectorAll('.strip .cap, #header-rows .thumb, #topbar button, .strip')].map((e) => { const r = e.getBoundingClientRect(); return Math.round(r.left) + ':' + Math.round(r.top) }).join(' '))
    n++; await new Promise((r) => requestAnimationFrame(r)) }
  return { frames: n, layouts: seen.size } })()`)
await click('#t-play')
await sleep(800)
let st = await status()
check('Play starts playback', st.playing === true, st.playing ? `${st.driver}, ${st.device.device}` : 'not playing')
let lay = await layout(2500)
check('nothing on screen jumps about while playing', lay.layouts === 1, `${lay.layouts} different layouts in ${lay.frames} frames`)
await click('#t-play', 0, 110)
await sleep(400)
st = await status()
check('Stop stops playback, first click', st.playing === false)

// 5. The same with dropouts coming all the time: the worst case for the screen.
if (dropouts) {
  await click('#t-play')
  await sleep(1000)
  const again = await status()
  check('Play starts playback a second time', again.playing === true)
  const before = again.dropouts ?? 0
  let said = ''
  // For longer than the queue lasts: three of the device's buffers, 66 ms with a USB headset.
  const child = spawn(devtool, ['freeze-thread', appPid, 'crucible feeder', '9', '120', '250'])
  child.stdout.on('data', (d) => { said += d })
  child.stderr.on('data', (d) => { said += d })
  await sleep(2500)
  await reset()
  lay = await layout(3000)
  const during = await status()
  const rebuilt = await js(`window.__t.mutations`)
  check('dropouts were forced (the mixing thread frozen 4 times a second)', during.dropouts > before + 3, `${during.dropouts - before} dropouts${said.trim() ? '; the helper said: ' + said.trim().slice(0, 160) : ''}`)
  check('...and still nothing jumps about', lay.layouts === 1, `${lay.layouts} layouts in ${lay.frames} frames`)
  check('...the dropout count is shown in the top bar', /dropout/.test(await js(`document.getElementById('xruns').textContent`)), await js(`document.getElementById('xruns').textContent`))
  await click('#t-play', 0, 110)
  await sleep(400)
  check('...and Stop still stops, first click', (await status()).playing === false, `page changes during 3 s of dropouts: ${rebuilt}`)
  child.kill()
  if ((await status()).playing) await exec('transport.stop')
}

// 7. Every button does something when clicked the way a person clicks.
const buttons = await js(`[...document.querySelectorAll('#topbar button, #topbar .device, #topbar .field.edit, #header-rows button, #headers .snap-btn, #panel-tabs button, .strip button')].map((b, i) => { b.dataset.t = i; return { i, label: (b.id ? '#' + b.id : '') + ' ' + (b.title || b.textContent.trim() || b.className).slice(0, 40) } })`)
const dead = []
for (const b of buttons) {
  if (/t-play/.test(b.label)) continue   // played with below
  const r = await rectOf(`[data-t="${b.i}"]`)
  if (!r || r.w === 0) continue   // redrawn away by an earlier click, or not on show
  await reset()
  await clickAt(r.cx, r.cy)
  await sleep(220)
  const s = await seen()
  if (s.mutations === 0 && s.commands.length === 0) dead.push(b.label.trim())
  const problems = await popupProblems()
  if (problems.length) check(`popup after "${b.label.trim()}" is sound`, false, problems.slice(0, 3).join('; '))
  if (await layerOpen()) await escape()
  if (await layerOpen()) { check(`Escape closes the popup after "${b.label.trim()}"`, false); await js(`document.getElementById('layer').replaceChildren()`) }
}
check(`every button responds to a click (${buttons.length} tried)`, dead.length === 0, dead.join(' | '))

// 9. Ctrl+C on selected text copies the text, not clips (found by Dzyan 2026-11-25).
await tab('console')
await js(`(() => { const d = [...document.querySelectorAll('.console .out div')].pop(); const r = document.createRange(); r.selectNodeContents(d); getSelection().removeAllRanges(); getSelection().addRange(r) })()`)
await reset()
await key('c', 'KeyC', 67, 2)
check('Ctrl+C with text selected leaves the clips alone', !(await seen()).commands.some((c) => c.startsWith('edit.copy')) && (await js(`window.__clipboard`)).length > 3, (await seen()).commands.join(' | '))
await js(`getSelection().removeAllRanges()`)
await tab('mixer')

/// 10 to 16. Found by Dzyan on 2026-11-26, his first long session with real songs (D-042, D-043).
const typeInConsole = async (text) => {
  // A click on the tab that is open folds the panel away.
  if (!(await js(`!!document.querySelector('.console input')?.offsetParent`))) await tab('console')
  await click('.console input')
  await send('Input.insertText', { text })
  await key('Enter', 'Enter', 13, 0, '\r')
  await done()
  await sleep(300)
  await tab('mixer')
}
/** Until the window has the answer to everything it asked for so far. The engine can be busy for a
 *  second or two; clicks on what the window still shows of before go to the wrong things. */
const done = () => js(`window.__crucible.run('project.info', { quiet: true }).then(() => new Promise((r) => requestAnimationFrame(() => setTimeout(r, 0))))`)
/** What the window itself holds: asked through the page, so it is the page's own state. */
const pageState = () => js(`window.__TAURI_INTERNALS__.invoke('exec', { line: 'project.info', since: null }).then((r) => ({ folder: r.state.folder, dirty: r.state.dirty, name: r.state.project.name, end: r.state.project.end ?? 0, tracks: r.state.project.tracks, clips: r.state.project.clips.length }))`)

/** Show a clip in the piano roll, as the window's own state has it: for what is not about how it opens. */
const rollOpen = async (id: number) => {
  await js(`(() => { const u = window.__crucible.ui, c = window.__crucible.state().project.clips.find((x) => x.id === ${id}); u.selTrack = c.track; u.selClips = new Set([c.id]); u.selClip = c.id; u.range = null; const slides = u.tab !== 'piano'; u.tab = 'piano'; u.panelOpen = true; window.__crucible.flush(); return slides })()`).then((slides) => slides && sleep(400)) // the panel slides in
  await done()
}
/** Several notes at once, zoom and scroll (2026-12-29), on clips of their own at beat 8 of the track of clip
 *  `near`. `at`, `y`: where a beat and that track are in the timeline. */
async function rollChecks(near: number, at: (beat: number) => number, y: number) {
  const home = (await project()).clips.find((c) => c.id === near).track
  const page = (line: string) => js(`window.__crucible.run(${JSON.stringify(line)}, { quiet: true }).then((r) => r.filter((x) => !x.ok).map((x) => x.message).join('; '))`)
  let id = 0
  /** A clip with just these notes ([pitch, beat, length, velocity]), shown in the roll: whatever went wrong before. */
  const fresh = async (list: number[][], long = 8) => {
    if (id) await page(`clip.remove #${id}`)
    id = (await project()).next_clip_id
    const no = await page([`clip.add #${home} 8 ${long}`, ...list.map(([p, s, l = 1, v = 100]) => `note.add #${id} ${p} ${s} ${l} --velocity ${v}`)].join('; '))
    if (no) throw new Error(no)
    await rollOpen(id)
    await js(`document.getElementById('toasts').replaceChildren()`)
    await reset()
  }
  const FOUR = [[60, 0], [64, 1], [67, 2], [72, 5]]
  const clipNow = async () => (await project()).clips.find((c) => c.id === id)
  /** The notes as pitch@beat+length. */
  const told = () => js(`[...document.querySelectorAll('#toasts .toast')].map((t) => t.textContent).join(' | ')`)
  const list = async () => ((await clipNow())?.content.notes ?? []).map((n) => `${n.pitch}@${+(n.start / PPQ).toFixed(4)}+${+(n.length / PPQ).toFixed(4)}`).join(' ')
  const lines = async () => (await seen()).commands.filter((c) => /^(notes?|clip|edit)\./.test(c))
  const undo = async () => { await key('z', 'KeyZ', 90, 2); await done() }
  /** A press where it is, with modifiers: 2 Ctrl, 8 Shift. */
  const tap = async ([x, y]: [number, number], modifiers = 0, clickCount = 1) => {
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, modifiers })
    await mouse('mousePressed', x, y, { modifiers, clickCount }); await sleep(40)
    await mouse('mouseReleased', x, y, { modifiers, clickCount }); await sleep(40)
    await done()
  }
  const pull = async (from: [number, number], to: [number, number], modifiers = 0) => { await dragWith(...from, ...to, modifiers); await done() }
  /** A rubber band over the first three of FOUR. */
  const three = async () => { const v = await rollNow(); await pull(v.at(69, 0.05), v.at(59, 2.5)) }

  await fresh(FOUR)
  await three()
  check('a rubber band over three notes selects them, and only them', (await rollNow()).picked === '1-3', (await rollNow()).picked)
  let v = await rollNow()
  await tap(v.at(72, 5.5), 8)
  const added = (await rollNow()).picked
  await tap(v.at(64, 1.5), 2)
  check('Shift+click adds a note, Ctrl+click takes it out again', added === '1-4' && (await rollNow()).picked === '1,3-4' && !(await lines()).length, `${added}, then ${(await rollNow()).picked}`)

  await fresh(FOUR)
  await three()
  const as = await list()
  v = await rollNow()
  await pull(v.at(64, 1.5), v.at(66, 2.5))
  const moved = await list(), cmds = await lines()
  await undo()
  check('dragging one of them moves all, one undo step', moved === '62@1+1 66@2+1 69@3+1 72@5+1' && cmds.length === 1 && (await list()) === as, `${moved}; ${cmds.join(' | ')}; undone: ${await list()}`)
  await three()
  await reset()
  const from = v.at(64, 1.5), to = v.at(70, 3.5)
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: from[0], y: from[1] })
  await mouse('mousePressed', ...from)
  for (const f of [0.3, 0.6, 1]) await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: from[0] + (to[0] - from[0]) * f, y: from[1] + (to[1] - from[1]) * f, button: 'left', buttons: 1 })
  await sleep(60)
  const saying = await js(`document.querySelector('.roll .muted').textContent`)
  await key('Escape', 'Escape', 27)
  await mouse('mouseReleased', ...to)
  await done()
  check('...and Escape in the middle takes it back', /A#4 \(\+6\) · 2 beats later/.test(saying) && (await list()) === as && !(await lines()).length && (await rollNow()).picked === '1-3', `"${saying}", then ${await list()}, selected ${(await rollNow()).picked}`)

  await pull(v.at(64, 1.5), v.at(64, 30))
  const atEdge = await list()
  check('a drag past the clip\'s edge stops there with every note in it', atEdge === '60@5.75+1 64@6.75+1 67@7.75+1 72@5+1', atEdge)
  await fresh(FOUR)
  v = await rollNow()
  const [hx, hy] = v.at(67, 2.5)
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: hx, y: hy })
  await mouse('mousePressed', hx, hy)
  for (let i = 0; i < 9; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: hx + i % 2, y: v.y - 4 - i, button: 'left', buttons: 1 }); await sleep(20) }
  // Back down by three rows and a half: on the fourth from the top.
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: hx, y: v.y + v.rul + 3.5 * v.row, button: 'left', buttons: 1 })
  await sleep(60)
  const up = await rollNow()
  await mouse('mouseReleased', hx, v.y + v.rul + 3.5 * v.row)
  await done()
  check('a note dragged above the rows scrolls them, and lands on the pitch under the pointer', up.hi >= v.hi + 5 && (await list()) === `60@0+1 64@1+1 ${up.hi - 3}@2+1 72@5+1`, `top row ${v.hi}, then ${up.hi}; ${await list()}`)

  await fresh(FOUR)
  await three()
  v = await rollNow()
  await pull(v.at(60, 0.5), v.at(60, 4.5), 2)
  check('Ctrl+drag copies the notes and the copies are selected', (await list()) === `${as} 60@4+1 64@5+1 67@6+1` && (await rollNow()).picked === '5-7', `${await list()}, selected ${(await rollNow()).picked}`)

  await fresh(FOUR)
  await three()
  v = await rollNow()
  const [ex, ey] = v.at(60, 1)
  await pull([ex - 3, ey], [ex - 3 + v.ppb / 2, ey])
  check('the right end of one makes all of them longer', (await list()) === '60@0+1.5 64@1+1.5 67@2+1.5 72@5+1' && (await lines()).length === 1, await list())

  await fresh(FOUR.map(([p, s], i) => [p, s, 1, 50 + 10 * i]))
  await three()
  v = await rollNow()
  const stem = (vel: number) => v.y + v.h - v.bar - 4 - (vel / 127) * (v.vel - 10)
  await pull([v.at(60, 0)[0] + 1, stem(50)], [v.at(60, 0)[0] + 1, stem(70)])
  const vels = (await clipNow()).content.notes.map((n) => n.velocity), by = vels[0] - 50
  check('a stem dragged up makes all of them louder by the same', by > 10 && by < 30 && vels.join() === [50 + by, 60 + by, 70 + by, 80].join() && (await lines()).length === 1, vels.join())

  await fresh([[60, 0], [64, 1], [67, 2], [72, 3]])
  v = await rollNow()
  await tap(v.at(62, 4.05))
  const head = await js(`window.__crucible.tp.pos`)
  await key('a', 'KeyA', 65, 2); await key('c', 'KeyC', 67, 2); await key('v', 'KeyV', 86, 2)
  await done()
  const pasted = await list(), long = (await clipNow()).length / PPQ
  check('Ctrl+A, Ctrl+C, Ctrl+V at the playhead: twice the notes, the clip as it was', head === 12 && pasted === '60@0+1 64@1+1 67@2+1 72@3+1 60@4+1 64@5+1 67@6+1 72@7+1' && long === 8 && (await rollNow()).picked === '5-8', `playhead ${head}; ${pasted}; ${long} beats long, selected ${(await rollNow()).picked}`)
  await key('Delete', 'Delete', 46)
  await done()
  check('...and Del takes the pasted ones away, not the others', (await list()) === '60@0+1 64@1+1 67@2+1 72@3+1', await list())

  await fresh([[60, 0], [64, 1], [67, 2], [72, 3, 1.05]], 4)
  v = await rollNow()
  await tap(v.at(60, 0.5))
  await key('a', 'KeyA', 65, 2); await key('d', 'KeyD', 68, 2)
  await done()
  const two = await clipNow(), copies = await list()
  await undo()
  const back = await clipNow()
  check('Ctrl+D past the end: the clip is a bar longer, and one undo takes both back', two.length === 8 * PPQ && copies.endsWith('60@4+1 64@5+1 67@6+1 72@7+1.05') && back.length === 4 * PPQ && back.content.notes.length === 4, `${two.length / PPQ} beats, ${copies}; undone: ${back.length / PPQ} beats, ${back.content.notes.length} notes`)

  await fresh([[60, 0]])
  v = await rollNow()
  await tap(v.at(63, 2.1)); await tap(v.at(63, 2.1), 0, 2)
  const wrote = await list(), itself = (await rollNow()).picked
  await tap(v.at(66, 4.05))
  const [wx, wy] = v.at(66, 4.05), [zx] = v.at(66, 5.02)
  await mouse('mousePressed', wx, wy, { clickCount: 2 })
  for (const f of [0.5, 1]) { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: wx + (zx - wx) * f, y: wy, button: 'left', buttons: 1 }); await sleep(30) }
  await mouse('mouseReleased', zx, wy, { clickCount: 2 })
  await done()
  check('a double-click on empty space writes a note in that cell; held and dragged, a longer one', wrote === '60@0+1 63@2+0.25' && itself === '2' && (await list()) === `${wrote} 66@4+1`, `${wrote}, selected ${itself}; then ${await list()}`)

  await fresh(FOUR)
  await three()
  v = await rollNow()
  await tap(v.at(64, 1.5)); await tap(v.at(64, 1.5), 0, 2)
  check('a double-click on a note deletes that note only', (await list()) === '60@0+1 67@2+1 72@5+1' && (await lines()).length === 1, await list())

  // The Draw tool: one press writes, a drag makes it longer, and a double-click there is one note.
  await click('.roll [data-t="draw"]')
  await tap(v.at(70, 3.1)); await tap(v.at(70, 3.1), 0, 2)
  const drew = await list()
  await pull(v.at(62, 4.05), v.at(62, 5.52))
  check('the Draw tool writes a note with one press, not two or none with a double-click, and drags it longer', drew === '60@0+1 67@2+1 72@5+1 70@3+0.25' && (await list()) === `${drew} 62@4+1.5`, `${drew}; then ${await list()}`)
  await click('.roll [data-t="select"]')

  // Opened by a double-click, the notes have the keys, and one can see it.
  await fresh(FOUR)
  await tab('mixer')
  await clickAt(at(9), y, 60, 1)
  const inTime = await js(`window.__crucible.ui.focus`)
  await clickAt(at(9), y, 60, 2)
  await sleep(400)
  const shows = await rollNow(), lit = await js(`document.querySelector('.roll').classList.contains('has-keys')`)
  await key('Delete', 'Delete', 46)
  await done()
  check('a clip opened with a double-click: Del does not delete it', shows.clip === id && inTime === 'timeline' && lit && (await list()) === as && /No note is selected/.test(await told()), `${await list() || 'the clip is gone'}; the line is ${lit ? 'there' : 'not there'}`)
  await tap(shows.at(64, 1.5))
  await key('Delete', 'Delete', 46, 2)
  await done()
  check('...and Ctrl+Del with a note selected does not remove the track', (await project()).tracks.some((t) => t.id === home) && (await list()) === as && /Ctrl\+Del removes the track/.test(await told()), await told())
  await clickAt(at(9), y)
  await sleep(200)
  check('...and a click in the timeline takes the keys back', !(await js(`document.querySelector('.roll').classList.contains('has-keys')`)))

  await fresh(FOUR)
  v = await rollNow()
  const px = v.at(64, 3)[0]
  for (let i = 0; i < 12; i++) await wheel(px, v.y + 80, -100, 2)
  await done()
  let w = await rollNow()
  check('Ctrl+wheel zooms at the pointer: the beat under it stays', w.ppb > 3 * v.ppb && Math.abs(w.beat(px) - 3) < 0.02 && w.bar === 10, `${v.ppb.toFixed(1)} to ${w.ppb.toFixed(1)} px a beat, beat ${w.beat(px).toFixed(3)} under it`)
  await pull([w.x + w.keys + (w.w - w.keys) * 0.4, w.y + w.h - 5], [w.x + w.w - 5, w.y + w.h - 5])
  const right = (await rollNow()).left
  for (let i = 0; i < 10; i++) await wheel(px, v.y + 80, -600, 8)
  const left = (await rollNow()).left
  await js(`(() => { window.__crucible.tp.pos = 8; window.__crucible.changed() })()`)
  await js(`window.__crucible.press('play')`)
  let turned = 0
  for (let i = 0; i < 80 && !turned; i++) { await sleep(100); turned = (await rollNow()).left }
  const heard = await js(`window.__crucible.tp.pos`) - 8
  await js(`window.__crucible.press('play')`)
  w = await rollNow()
  check('zoomed in, the scroll bar and Shift+wheel move through time, and the playhead turns the page', right > 4 && left === 0 && turned > 0 && Math.abs(heard - turned) < 1.5, `the bar to beat ${right.toFixed(2)}, the wheel to ${left}, the page turned to ${turned.toFixed(2)} with the song at ${heard.toFixed(2)}`)
  for (let i = 0; i < 40 && (await status()).playing; i++) await sleep(100)

  // A loop inside this clip that fits, but ends beyond the right edge: the page goes to it once, and stands.
  {
    const room = (w.w - w.keys) / w.ppb, from = 8 + w.left + room * 0.5
    await page(`transport.loop ${from.toFixed(3)} ${(from + room * 0.7).toFixed(3)}`)
    await js(`(() => { window.__crucible.tp.pos = ${from.toFixed(3)}; window.__crucible.changed() })()`)
    await js(`window.__crucible.press('play')`)
    for (let i = 0; i < 40 && !(await status()).playing; i++) await sleep(50)
    const calm = await js(`(async () => { const cv = document.querySelector('#panel-body .roll canvas'), { tp } = window.__crucible, r = { turns: 0, lefts: [] }
      for (let was = tp.pos, t0 = performance.now(); performance.now() - t0 < 5000; was = tp.pos) { await new Promise((f) => requestAnimationFrame(f)); if (tp.pos < was - 0.2) r.turns++; const l = JSON.parse(cv.dataset.view).left.toFixed(2); if (l !== r.lefts.at(-1)) r.lefts.push(l) } return r })()`)
    await js(`window.__crucible.press('play')`)
    for (let i = 0; i < 40 && (await status()).playing; i++) await sleep(100)
    await page('transport.loop --state off')
    check('...and it stands still while a loop in this clip goes round', calm.turns >= 2 && calm.lefts.length === 2, `${calm.turns} laps, the page at beat ${calm.lefts.join(', ')}`)
  }

  const late = 1.0203
  await fresh([[60, late, 0.5]])
  const was = (await clipNow()).content.notes[0].start
  v = await rollNow()
  await pull(v.at(60, 1.2), v.at(61, 1.22))
  const now = (await clipNow()).content.notes[0]
  check('a take\'s note dragged up a semitone keeps its time to the tick', now.pitch === 61 && now.start === was, `${now.pitch}, ${now.start - was} ticks off`)

  // Beats 2 to 5 of the clip are left: one note of four.
  const CUT = [[60, 0], [62, 3, 0.5], [64, 5], [66, 6]]
  await fresh(CUT)
  await page(`clip.trim #${id} --start 10 --end 13`)
  v = await rollNow()
  await tap(v.at(65, 4))
  await key('a', 'KeyA', 65, 2)
  await done()
  const only = (await rollNow()).picked
  await key('Delete', 'Delete', 46)
  await done()
  check('what lies outside a trimmed clip is still there after Ctrl+A and Del', only === '2' && (await list()) === '60@0+1 64@5+1 66@6+1', `selected ${only}; left ${await list()}`)
  await fresh(CUT)
  v = await rollNow()
  await tap(v.at(65, 4))
  await key('a', 'KeyA', 65, 2)
  await page(`clip.trim #${id} --start 10 --end 13`)
  await key('Delete', 'Delete', 46)
  await done()
  check('...also when it was selected before the edge was dragged in', (await list()) === '60@0+1 64@5+1 66@6+1', await list())

  // The menu, and the arrows.
  await fresh(FOUR)
  await three()
  v = await rollNow()
  const menuAt = async ([x, y]: [number, number]) => { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y }); await mouse('mousePressed', x, y, { button: 'right' }); await mouse('mouseReleased', x, y, { button: 'right' }); await sleep(200) }
  await menuAt(v.at(64, 1.5))
  const words = await menuLines(), odd = await popupProblems()
  await menuPick('Copy 3 notes')
  await menuAt(v.at(62, 4.1))
  await menuPick('Paste here')
  await done()
  check('the menu says how many notes it means, and pastes into the cell it was opened on', words.length === 8 && words[0].startsWith('Cut 3 notes') && words[4] === 'Quantize 3 notes to 1/16' && !odd.length && (await list()) === `${as} 60@4+1 64@5+1 67@6+1`, `${words.join(' | ')}; ${await list()}`)
  await reset()
  await key('ArrowUp', 'ArrowUp', 38); await key('ArrowRight', 'ArrowRight', 39); await key('ArrowLeft', 'ArrowLeft', 37, 8)
  await done()
  check('the arrows move the selected notes by a semitone and a step, and not at all where a bar does not fit', (await list()) === `${as} 61@0.25+1 65@1.25+1 68@2.25+1`, `${await list()}; ${(await lines()).join(' | ')}`)

  // What a second reader found the same day, each with what went wrong.
  const none = (r: { picked: string }) => !r.picked
  await fresh([[60, 0, 3], [64, 5], [67, 6]])
  await page(`clip.trim #${id} --start 10`) // of the first note one beat of three is left
  await done()
  v = await rollNow()
  const [tx, ty] = v.at(60, 3)
  await pull([tx - 3, ty], [v.x + v.keys - 100, ty])
  check('a note of which only the tail is heard, made as short as it goes, is still heard and seen (it vanished)', (await list()) === '60@0+2.0156 64@5+1 67@6+1' && !/outside/.test(await js(`document.querySelector('.roll .muted').textContent`)), await list())

  await fresh([[60, 0]], 4)
  v = await rollNow()
  await tap(v.at(60, 0.5))
  await key('c', 'KeyC', 67, 2)
  await tap(v.at(65, 3.95))
  const inLast = await js(`window.__crucible.tp.pos`)
  await key('v', 'KeyV', 86, 2)
  await done()
  check('a click in the right half of the last cell keeps the playhead in the clip, and Ctrl+V works there', inLast === 11.75 && (await list()) === '60@0+1 60@3.75+1' && !(await told()), `playhead ${inLast}; ${await list()}; ${await told()}`)

  await fresh(FOUR)
  v = await rollNow()
  await tap(v.at(64, 1.5), 2); await tap(v.at(64, 1.5), 2, 2)
  check('two quick Ctrl+clicks on a note select it and let it go again, they do not delete it', (await list()) === as && none(await rollNow()), `${await list()}, selected ${(await rollNow()).picked}`)

  await fresh([[60, 0], [64, 3, 4]], 4)
  v = await rollNow()
  await tap(v.at(60, 0.5))
  await key('a', 'KeyA', 65, 2); await key('d', 'KeyD', 68, 2)
  await done()
  check('Ctrl+D goes by what is seen: a last note that rings past the clip\'s end leaves no empty bar', (await list()) === '60@0+1 64@3+4 60@4+1 64@7+4', await list())

  // Up to an eighth of a beat over a bar is a bar; more is two.
  const over: string[] = []
  for (const [long, next] of [[4.125, 4], [4.13, 8], [0.99, 1], [1.125, 1], [1.13, 2]]) {
    await fresh([[60, 0, long]], 16)
    v = await rollNow()
    await tap(v.at(60, 0.5))
    await key('d', 'KeyD', 68, 2)
    await done()
    const got = await list()
    if (got !== `60@0+${long} 60@${next}+${long}`) over.push(`${long} beats: ${got}`)
  }
  check('Ctrl+D forgives an eighth of a beat over the beat or the bar, not more', !over.length, over.join('; '))

  await fresh(FOUR)
  const middle = (await rollNow()).at(64, 4)[0]
  for (let i = 0; i < 6; i++) await wheel(middle, v.y + 80, -100, 2)
  await done()
  const sides: string[] = []
  for (const side of ['left', 'right']) {
    v = await rollNow()
    const x = side === 'left' ? v.x + v.keys + 8 : v.x + v.w - 14, row = 65
    await page(`note.add #${id} ${row} ${v.beat(x).toFixed(3)} 0.4`)
    await done()
    v = await rollNow()
    const lay = (await clipNow()).content.notes.at(-1)!, y0 = v.at(row, 0)[1], y1 = v.at(row + 2, 0)[1]
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: x + 3, y: y0 })
    await mouse('mousePressed', x + 3, y0)
    for (let i = 1; i <= 12; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: x + 3, y: y0 + ((y1 - y0) * i) / 12, button: 'left', buttons: 1 }); await sleep(15) }
    await mouse('mouseReleased', x + 3, y1)
    await done()
    const lies = (await clipNow()).content.notes.at(-1)!
    if (lies.pitch !== row + 2 || lies.start !== lay.start) sides.push(`${side}: ${lies.pitch - row} semitones, ${((lies.start - lay.start) / PPQ).toFixed(3)} beats`)
  }
  check('a note at the edge of the view dragged straight up goes nowhere in time', !sides.length, sides.join('; '))

  // Scrolled to the end, and Play from before the clip.
  for (let i = 0; i < 10; i++) await wheel(middle, v.y + 80, 600, 8)
  const away = (await rollNow()).left
  await js(`(() => { window.__crucible.tp.pos = 7; window.__crucible.changed() })()`)
  await js(`window.__crucible.press('play')`)
  let came = away
  for (let i = 0; i < 40 && came > 1; i++) { await sleep(100); came = (await rollNow()).left }
  const songAt = await js(`window.__crucible.tp.pos`) - 8
  await js(`window.__crucible.press('play')`)
  for (let i = 0; i < 40 && (await status()).playing; i++) await sleep(100)
  check('Play from before the clip: the page comes along when the song gets there', away > 3 && came < 1 && songAt < 2, `the view at beat ${away.toFixed(2)}, then ${came.toFixed(2)} with the song at ${songAt.toFixed(2)}`)

  // Undo takes a clip's number back too, and the next clip gets it: without the old one's view and selection.
  {
    await fresh(FOUR)
    const same = (await project()).next_clip_id
    const make = async (low: number) => {
      const no = await page(`track.add Once; clip.add Once 0 4; note.add #${same} ${low} 0 0.5; note.add #${same} ${low + 1} 1 0.5; note.add #${same} ${low + 2} 2 0.5`)
      if (no) throw new Error(no)
      await rollOpen(same)
      return rollNow()
    }
    await make(30)
    await key('a', 'KeyA', 65, 2)
    await done()
    const had = await rollNow()
    await tab('mixer')
    await page('undo; undo; undo; undo; undo')
    await done()
    const none = (await project()).tracks.some((t) => t.name === 'Once'), next = await make(90)
    check('a clip made after an undone one: the roll shows its notes, and selects none', had.clip === same && had.picked === '1-3' && !none && next.clip === same && next.hi >= 92 && next.hi - next.rows < 90 && next.picked === '', `first pitch ${had.hi} down, selected ${had.picked}; then ${next.hi} down over ${next.rows} rows, selected "${next.picked}"`)
    // One that is deleted and brought back is looked at as before.
    const [mx, my] = next.at(91, 1)
    for (let i = 0; i < 6; i++) await wheel(mx, my, -100, 2)
    await done()
    const near = await rollNow()
    await page(`clip.remove #${same}`)
    await done()
    await page('undo')
    await rollOpen(same)
    const again = await rollNow()
    check('...and one that is deleted and brought back is shown as it was', near.ppb > 1.5 * next.ppb && again.ppb === near.ppb && again.left === near.left, `${near.ppb.toFixed(1)} px a beat from ${near.left.toFixed(2)}, then ${again.ppb.toFixed(1)} from ${again.left.toFixed(2)}`)
    await page('track.remove Once')
    // The number goes to a sound file: that is nothing for the roll.
    if (cdFile) {
      await page(`track.add Wave; clip.add #${home} 60 4`)
      const freed = (await project()).clips.at(-1)!.id
      await rollOpen(freed)
      await page(`undo; clip.place Wave 0 "${cdFile}" --convert`)
      await done()
      const kind = (await project()).clips.find((c) => c.id === freed)?.content.kind, shows = await js(`document.querySelector('.roll .quant').disabled`)
      check('...and a sound file with the number of an undone MIDI clip is not shown as one', kind === 'audio' && shows === true, `clip ${freed} is ${kind}; Quantize ${shows ? 'off' : 'on'}`)
      await page('undo; undo')
    }
  }

  // An import that comes to its end selects what it made, on its own track, whatever the hand is doing.
  await fresh(FOUR)
  const other = (await project()).next_clip_id
  await page(`track.add Elsewhere; clip.add Elsewhere 0 8; note.add #${other} 40 0 1; note.add #${other} 41 1 1; note.add #${other} 42 2 1; note.add #${other} 43 3 1`)
  v = await rollNow()
  const [gx, gy] = v.at(64, 1.5), [kx, ky] = v.at(66, 2.5)
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: gx, y: gy })
  await mouse('mousePressed', gx, gy)
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: (gx + kx) / 2, y: (gy + ky) / 2, button: 'left', buttons: 1 })
  await js(`(() => { const u = window.__crucible.ui, c = window.__crucible.state().project.clips.find((x) => x.id === ${other}); u.selTrack = c.track; u.selClips = new Set([c.id]); u.selClip = c.id; window.__crucible.flush() })()`)
  await sleep(100)
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: kx, y: ky, button: 'left', buttons: 1 })
  await mouse('mouseReleased', kx, ky)
  await done()
  const apart = (await project()).clips.find((c) => c.id === other)!.content.notes.map((n) => `${n.pitch}@${n.start / PPQ}`).join(' '), landed = await list()
  await page('track.remove Elsewhere')
  check('another clip selected while a note is dragged: the note lands in its own clip, the other is not touched', landed === '60@0+1 66@2+1 67@2+1 72@5+1' && apart === '40@0 41@1 42@2 43@3', `${landed}; the other: ${apart}`)

  await page(`clip.remove #${id}`)
  await tab('mixer')
}

if (cdFile && saveRoot) {
  // 10. Work first, save later: a project never saved takes a file, from "Browse for audio" in the
  // track's options (D-060: the empty lane no longer has its own "Add audio" button), chosen in the
  // system's file picker (the test answers for the picker).
  await typeInConsole('project.new --discard; track.add Gtr')
  const tl = await rectOf('#timeline')
  const rowH = await js(`parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--row-h')) || 72`)
  await reset()
  await trackOptions()
  const opts = await js(`[...document.querySelectorAll('#layer .menu > *')].map((b) => b.textContent)`)
  check('a track\'s wrench offers Browse, its inputs and instruments, as one plain list', opts[0]?.startsWith('Browse for audio') && opts.includes('Input') && opts.includes('Instrument') && opts.some((x) => x.startsWith('Input 1')) && opts.some((x) => x.startsWith('More instruments')) && !opts.some((x) => x.startsWith('No input')), opts.join(' | ').slice(0, 300))
  await menuPick('Browse for audio')
  await sleep(1300)
  check('"Browse for audio" opens the file picker, with no path to type', (await seen()).commands.some((c) => c.startsWith('ui.pick_files')), (await seen()).commands.join(' | ').slice(0, 160))
  const asked = await js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)
  check('importing a file at another rate asks whether to convert', /Convert/.test(asked), asked)
  let problems = await popupProblems()
  check('...and that question is sound', problems.length === 0, problems.join('; '))
  const answers = await js(`[...document.querySelectorAll('#layer footer button')].map((b) => b.textContent)`)
  const convert = answers.findIndex((b) => b.startsWith('Convert'))
  if (convert >= 0) await click('#layer footer button', convert)
  await sleep(1500)
  const clips = (await project()).clips
  check('Convert places the clip, converted', clips.length === 1 && clips[0].content.rate === 44100, `${clips.length} clips${clips[0] ? `, file at ${clips[0].content.rate} Hz` : ''}`)
  let st = await pageState()
  check('...in a project that was never saved: nothing asked for a folder', st.folder === null && st.dirty === true, `folder ${st.folder}`)

  // 11. The position is minutes, seconds and tenths; playback stops at the end of the song, and
  // Play from there starts over.
  const position = () => js(`document.querySelector('.position .v').textContent`)
  check('the position reads minutes:seconds.tenths', /^\d+:\d\d\.\d$/.test(await position()), await position())
  await click('#t-play')
  await sleep(700)
  const playing = await status()
  check('Play with the playhead past the end starts from the beginning', playing.playing === true && playing.seconds < 1.5, `${playing.playing ? playing.seconds.toFixed(2) + ' s' : 'not playing'}`)
  // The window finds out by itself, from its own asking; a device can take a second to start.
  for (let i = 0; i < 60 && await js(`document.getElementById('t-play').classList.contains('on')`); i++) await sleep(150)
  check('playback stops by itself at the end of the song', !(await js(`document.getElementById('t-play').classList.contains('on')`)) && (await status()).playing === false, await position())
  check('...with the playhead at the end (the file is 2.0 s long)', (await position()) === '0:02.0', await position())
  if ((await status()).playing) await exec('transport.stop')
  // Peak over the ceiling reads with a plus (it said "1.6" for +1.6 dB, 2026-11-28). The file
  // peaks at -12 dBFS; 12.5 dB more puts it just over, about as loud as a mastered song.
  await exec('track.gain #1 12.5')
  await sleep(300)
  // Where a track will go over the ceiling is marked on its waveform (asked for 2026-11-29).
  await typeInConsole('track.gain #1 12.5')
  await sleep(500)
  const marked = Number(await js(`document.getElementById('timeline').dataset.overs ?? '0'`))
  check('the waveform is marked red where the track will go over the ceiling', marked > 0, `${marked} columns marked`)
  await click('#t-play')
  await sleep(700)
  let over = { peak: '', hot: false }
  for (let i = 0; i < 60 && await js(`document.getElementById('t-play').classList.contains('on')`); i++) {
    const now = await js(`({ peak: document.getElementById('peak').textContent, hot: document.getElementById('clip').classList.contains('hot') })`)
    if (now.peak.startsWith('+')) over = now
    await sleep(150)
  }
  check('a peak over the ceiling reads with a plus, and the clip light is on', /^\+\d+\.\d$/.test(over.peak) && over.hot, JSON.stringify(over))
  // Peak follows the music and falls back by itself (2026-11-29: it held the loudest since Play,
  // so one loud key kept it up for the rest of the song); the red light stays until clicked.
  await sleep(2000)
  const later = await js(`({ peak: document.getElementById('peak').textContent, hot: document.getElementById('clip').classList.contains('hot') })`)
  check('...and falls back by itself afterwards, the clip light staying on until clicked', !later.peak.startsWith('+') && later.hot, JSON.stringify(later))
  if ((await status()).playing) await exec('transport.stop')
  await typeInConsole('track.gain #1 0')
  await sleep(500)
  const clean = Number(await js(`document.getElementById('timeline').dataset.overs ?? '0'`))
  check('...and nothing is marked once it is turned down', clean === 0, `${clean} columns marked`)
  // A fader dragged while the song plays is heard as it moves (review D10): with the button
  // still down the track's level has already dropped, and no new mixer was built for it.
  {
    await click('#t-play')
    await sleep(500)
    const before = await status()
    const s = await rectOf('#header-rows .hfader')
    const to = Math.max(6, s.cx - 130)
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: s.cx, y: s.cy })
    await mouse('mousePressed', s.cx, s.cy)
    for (let i = 1; i <= 8; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: s.cx + (to - s.cx) * i / 8, y: s.cy, button: 'left', buttons: 1 }); await sleep(15) }
    await sleep(250)
    const gain = (await project()).tracks[0].gain_db
    // The level since the last question: ask until an answer holds this track's.
    let level = null, held = await status()
    for (let i = 0; i < 12 && level === null && held.playing; i++) {
      await sleep(60)
      held = await status()
      level = held.tracks?.find((t) => t.id === 1)?.peak?.[0] ?? null
    }
    await mouse('mouseReleased', to, s.cy)
    await sleep(250)
    check('a fader dragged down while the song plays is heard at once: the level drops with the button still down', gain < -8 && level !== null && level < -12 + gain + 4, `fader at ${gain} dB, the track's level ${level === null ? 'never reported' : level.toFixed(1) + ' dBFS'} (the file peaks at -12)`)
    check('...without a new mixer being built for it', held.edits_taken_over === before.edits_taken_over, `${before.edits_taken_over} before, ${held.edits_taken_over} during`)
    if ((await status()).playing) await exec('transport.stop')
    await typeInConsole('undo')
    await sleep(300)
    check('...and one undo puts the fader back', (await project()).tracks[0].gain_db === 0, `${(await project()).tracks[0].gain_db} dB`)
  }

  // 12. The end of the song can be dragged further out by its tab on the ruler.
  let v = await view()
  await dragWith(tl.x + v.end - v.x, tl.y + 22, tl.x + v.end - v.x + 220, tl.y + 22)
  st = await pageState()
  check('dragging the end tab on the ruler moves the song\'s end out', st.end > 4 * PPQ, `end at ${(st.end / PPQ).toFixed(2)} beats`)

  // 13. Getting around: wheel, Ctrl+wheel out to the whole song, Ctrl+drag, the scroll bar.
  const body = { x: tl.x + tl.w / 2, y: tl.y + 30 + rowH + 80 }
  await typeInConsole('project.end 2000')
  const before = await view()
  await wheel(body.x, body.y, 360)
  v = await view()
  check('the wheel moves through time when the tracks all fit', v.x > before.x + 100, `scroll ${before.x} to ${v.x} px`)
  for (let i = 0; i < 8; i++) await wheel(body.x, body.y, 600, 2)
  v = await view()
  check('Ctrl+wheel zooms out until the whole song is on screen', v.x === 0 && v.end > 0 && v.end <= tl.w, `the end is drawn at ${v.end} px of ${Math.round(tl.w)}, ${v.ppb} px per beat`)
  // The song is 2000 beats at 120 BPM, 16:40. The ruler said bar numbers ("179"), read as minutes.
  const ruler = (await js(`document.getElementById('timeline').dataset.ruler ?? ''`)).split(' ').filter(Boolean)
  check('the ruler reads minutes and seconds, no part past 59', ruler.length > 2 && ruler.every((l) => /^(\d+:)?[0-5]?\d:[0-5]\d(\.\d)?$/.test(l)) && ruler.includes('10:00'), ruler.join(' ').slice(0, 160))
  for (let i = 0; i < 3; i++) await wheel(tl.x + 40, body.y, -600, 2)
  const zoomed = await view()
  await dragWith(body.x, body.y, body.x - 160, body.y, 2)
  v = await view()
  check('Ctrl+drag on empty space drags the view', Math.abs(v.x - zoomed.x - 160) <= 4, `scroll ${zoomed.x} to ${v.x} px`)
  await dragWith(tl.x + 30, tl.y + tl.h - 5, tl.x + 30 + tl.w / 3, tl.y + tl.h - 5)
  const barred = await view()
  check('the scroll bar along the bottom moves through the song', barred.x > v.x + 200, `scroll ${v.x} to ${barred.x} px`)
  await typeInConsole('project.end 0')

  // 13b. Marking part of a track (D-045, asked for 2026-11-28): a drag in a clip's body marks,
  // a drag on its name strip moves, a top corner fades; the marked part's menu splits, fades and
  // deletes, each one undo step. The clip from step 10 is beats 0 to 4 on the first track.
  await wheel(body.x, body.y, -50000)
  for (let i = 0; i < 14 && (await view()).ppb < 60; i++) await wheel(tl.x + 20, body.y, -600, 2)
  await wheel(body.x, body.y, -50000)
  const vw = await view()
  const bx = (beat) => tl.x + beat * vw.ppb - vw.x
  const rowTop = tl.y + 30, inBody = rowTop + rowH / 2 + 10, inStrip = rowTop + 11
  const clips0 = (await project()).clips
  const mark = () => js(`document.getElementById('timeline').dataset.range ?? ''`)
  const menuText = () => js(`[...document.querySelectorAll('#layer .menu button')].map((b) => (b.disabled ? '(off) ' : '') + b.querySelector('span').textContent).join(' | ')`)
  const pick = async (text) => click('#layer .menu button', await js(`[...document.querySelectorAll('#layer .menu button')].findIndex((b) => b.textContent.includes(${JSON.stringify(text)}))`))
  await drag(bx(1.02), inBody, bx(2.02), inBody)
  let clipsNow = (await project()).clips
  check('a drag in a clip marks part of it and leaves the clip where it was', (await mark()) === `${clips0[0].track} 1 2` && clipsNow.length === 1 && clipsNow[0].start === clips0[0].start, `marked "${await mark()}", ${clipsNow.length} clips`)
  await rightAt(bx(1.5), inBody)
  let items = await menuText()
  check('...right-clicking the marked part offers split, fades, export and delete', ['Split into its own clip', 'Fade in over it', 'Fade out over it', 'Export it', 'Delete it'].every((t) => items.includes(t)) && /\(off\) Fade in/.test(items), items)
  problems = await popupProblems()
  check('...and that menu is sound', problems.length === 0, problems.join('; '))
  await pick('Split into its own clip')
  await sleep(400)
  clipsNow = (await project()).clips
  check('"Split into its own clip" cuts it out as a clip of its own', clipsNow.length === 3 && clipsNow.some((c) => c.start === PPQ && c.length === PPQ), JSON.stringify(clipsNow.map((c) => [c.start, c.length])))
  await key('z', 'KeyZ', 90, 2)
  await sleep(300)
  check('...and one Ctrl+Z puts it back', (await project()).clips.length === 1)
  await drag(bx(1.02), inBody, bx(2.02), inBody)
  await key('Delete', 'Delete', 46)
  await sleep(400)
  clipsNow = (await project()).clips
  check('Del deletes the marked part, leaving a gap', clipsNow.length === 2 && !clipsNow.some((c) => c.start < 2 * PPQ && c.start + c.length > PPQ) && (await mark()) === '', JSON.stringify(clipsNow.map((c) => [c.start, c.length])))
  await key('z', 'KeyZ', 90, 2)
  await sleep(300)
  await drag(bx(3.02), inBody, bx(5.02), inBody)
  await rightAt(bx(3.5), inBody)
  await pick('Fade out over it')
  await sleep(400)
  check('"Fade out over it", marked to past the clip\'s end, fades its last beat', (await project()).clips[0].fade_out === PPQ, `fade out ${(await project()).clips[0].fade_out} ticks`)
  await key('Escape', 'Escape', 27)
  check('Escape lets go of the marked part', (await mark()) === '')
  await drag(bx(0) + 4, inStrip, bx(1.02), inStrip)
  check("dragging a clip's top-left corner fades it in", (await project()).clips[0].fade_in === PPQ, `fade in ${(await project()).clips[0].fade_in} ticks`)
  await drag(bx(2.02), inStrip, bx(3.02), inStrip)
  clipsNow = (await project()).clips
  check('dragging the name strip still moves the clip', clipsNow[0].start === clips0[0].start + PPQ, `start ${clipsNow[0].start}`)
  for (let i = 0; i < 3; i++) await key('z', 'KeyZ', 90, 2)
  await sleep(300)

  // 13c. Clips over each other on one track, as takes are (Q35): muting one, "both sound", keeping only one,
  // and reaching the one underneath. (No track has an instrument yet: the takes are audio, and the clip
  // beside them is MIDI.)
  {
    const start = JSON.stringify(await project()), track = clips0[0].track, one = clips0[0].id, two = (await project()).next_clip_id
    const drawn = (what) => js(`document.getElementById('timeline').dataset.${what} ?? ''`)
    const at = async (id) => (await project()).clips.find((c) => c.id === id)
    const chosen = () => js(`[...window.__crucible.ui.selClips].join()`)
    const said = () => js(`[...document.querySelectorAll('#toasts .toast')].at(-1)?.textContent ?? ''`)
    const lines = () => js(`[...document.querySelectorAll('#layer .menu > *')].map((e) => e.textContent).filter(Boolean).join(' | ')`)
    const muted = async () => (await project()).clips.filter((c) => c.mute).map((c) => c.id).join()
    const shiftM = async () => { await key('M', 'KeyM', 77, 8); await done() }
    const nothing = async () => { await clickAt(body.x, body.y); await sleep(200) }
    const zoomTo = async (ppb) => { await js(`(() => { const { ui, flush } = window.__crucible; ui.pxPerBeat = ${ppb}; ui.scrollX = 0; flush() })()`); return view() }
    const doubleAt = async (x, y) => { await clickAt(x, y, 40, 1); await clickAt(x, y, 40, 2); await sleep(400); await done() }
    const v = await zoomTo(70), bx = (beat) => tl.x + beat * v.ppb - v.x

    await typeInConsole(`track.gain #${track} 12.5`)
    const loud = Number(await drawn('overs'))
    await clickAt(bx(0.5), inStrip)
    await sleep(200)
    await shiftM()
    let p = await project()
    check('Shift+M mutes the selected clip, and not its track', p.clips[0].mute === true && !p.tracks.some((t) => t.mute), `clip ${p.clips[0].mute}, tracks ${p.tracks.map((t) => t.mute)}`)
    check('...it is drawn muted', (await drawn('muted')) === '1', await drawn('muted'))
    check('...and its columns over the ceiling are no longer marked', loud > 0 && (await drawn('overs')) === '0', `${loud} before, ${await drawn('overs')} now`)
    await shiftM()
    check('...and Shift+M again unmutes it', (await muted()) === '' && (await drawn('muted')) === '0' && Number(await drawn('overs')) === loud, `${await drawn('overs')} columns marked`)

    await typeInConsole(`track.gain #${track} 0; clip.rename #${one} "Take 1"; clip.copy #${one} --to 1; clip.rename #${two} "Take 2"; clip.mute #${one}`)
    await clickAt(bx(0.5), inStrip)
    await mouse('mousePressed', bx(4.5), inStrip, { modifiers: 8 }); await sleep(60); await mouse('mouseReleased', bx(4.5), inStrip, { modifiers: 8 })
    await sleep(200)
    await shiftM()
    const both = await muted()
    await key('z', 'KeyZ', 90, 2)
    await done()
    check('with one of two muted, Shift+M mutes both, as one undo step', (await chosen()) === `${one},${two}` && both === `${one},${two}` && (await muted()) === String(one), `selected ${await chosen()}, muted ${both}, after Ctrl+Z ${await muted()}`)
    await typeInConsole(`clip.mute #${one},#${two} --state off`)

    await nothing()
    const was = JSON.stringify(await project())
    await shiftM()
    const none = await said()
    await drag(bx(2.02), inBody, bx(3.02), inBody)
    await shiftM()
    const part = await said()
    await escape()
    check('Shift+M with no clip selected says so and changes nothing', /No clip is selected/.test(none) && /whole clips/.test(part) && JSON.stringify(await project()) === was, `"${none}", "${part}"`)

    await nothing()
    check('two clips that sound at once say so on the upper one', (await drawn('signs')) === `${two}:2`, await drawn('signs'))
    // Half of the shorter one is where a second take begins; a crossfade is none. (Wide enough for the words, all of them.)
    const words = []
    const says = async (line, want, again = '') => { await typeInConsole(line); const got = await drawn('signs'); if (got !== want) words.push(`${line}: "${got}"`); if (again) await typeInConsole(again) }
    const other = (await project()).next_track_id
    await typeInConsole('track.add Other')
    await says(`clip.move #${two} --by 1`, `${two}:2`)
    await says(`clip.move #${two} --by 0.01`, '', `clip.move #${two} --by -1.01`)
    await says(`clip.trim #${two} --end 3`, `${two}:2`)
    await says(`clip.move #${two} --by 2`, `${two}:2`)
    await says(`clip.move #${two} --by 0.01`, '', `clip.move #${two} --by -2.01; clip.trim #${two} --end 5`)
    check('...from half of the shorter one on, and not in a crossfade', !words.length, words.join('; '))
    words.length = 0
    await says(`track.mute #${track}`, '', `track.mute #${track} --state off`)
    await says(`track.solo #${other}`, '', `track.solo #${other} --state off`)
    await says(`track.solo #${track}`, `${two}:2`, `track.solo #${track} --state off`)
    check('...and only where they are heard: not on a muted track, nor beside a soloed one', !words.length, words.join('; '))
    await typeInConsole(`track.remove #${other}`)

    // The name strip's tooltip names what lies below, where a right-click can pick it.
    const tipAt = async (x) => { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: x - 3, y: inStrip }); await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y: inStrip }); await sleep(120); return js(`document.getElementById('timeline').title`) }
    const tip = await tipAt(bx(2.5))
    await js(`(() => { const { ui, flush } = window.__crucible; ui.selClips = new Set([${one}, ${two}]); flush() })()`)
    const tipBoth = await tipAt(bx(2.6))
    await rightAt(bx(2.6), inStrip)
    let menu = await lines()
    await escape()
    check('the tooltip of the name strip names the clip below, and not while a right-click means several', tip === 'Also here: Take 1. Right-click to pick it, or to keep only one.' && !/Also here/.test(tipBoth) && !/Also here/.test(menu) && /Keep only these 2|Mute 2 clips/.test(menu), `"${tip}", "${tipBoth}", ${menu}`)

    await nothing()
    await rightAt(bx(2.5), inBody)
    menu = await lines()
    check('...its right-click menu has "Keep only this one" and what is also here', /\| MuteShift\+M \| Keep only this oneremoves Take 1 here \|/.test(menu) && /Also here \| Take 10:00\.0$/.test(menu), menu)
    problems = await popupProblems()
    check('...and that menu is sound', problems.length === 0, problems.join('; '))
    await escape()
    await doubleAt(bx(2.5), inStrip)
    check('...a double-click on its name strip opens it, with no menu in the way', (await js(`window.__crucible.ui.tab`)) === 'clip' && (await js(`window.__crucible.ui.selClip`)) === two && !(await layerOpen()), `tab ${await js(`window.__crucible.ui.tab`)}, clip ${await js(`window.__crucible.ui.selClip`)}`)
    await tab('mixer')

    // A third one wholly over Take 1, and then nine more: the longest menu, in the smallest window.
    const cover = (await project()).next_clip_id
    await typeInConsole(`clip.copy #${one} --to 0; clip.rename #${cover} Cover`)
    await nothing()
    await rightAt(bx(0.5), inBody)
    const over = await chosen()
    await pick('Take 1')
    await sleep(200)
    const picked = await chosen()
    await nothing()
    await rightAt(bx(0.5), inBody)
    await pick('Take 1')
    await sleep(200)
    await clickAt(bx(0.5), inBody)
    await sleep(200)
    check('a clip wholly under another one is reached from "Also here", and is then on top', over === String(cover) && picked === String(one) && (await chosen()) === String(one), `${over}, then ${picked}, and a click in it takes ${await chosen()}`)
    await typeInConsole(Array.from({ length: 9 }, () => `clip.copy #${one} --to 0`).join('; ') + `; clip.rename #${cover} "${'W'.repeat(100)}"`)
    await send('Emulation.setDeviceMetricsOverride', { width: 800, height: 520, deviceScaleFactor: 0, mobile: false })
    await sleep(400)
    const small = await rectOf('#timeline')
    await rightAt(small.x + 90, small.y + 30 + 30)
    problems = await popupProblems()
    const long = (await lines()).split(' | ')
    check('...also with twelve clips in one place, in the smallest window', problems.length === 0 && long.length - long.indexOf('Also here') - 1 === 11 && long.some((l) => /^MuteShift/.test(l)), `${problems.join('; ')} ${long.length} lines`)
    await escape()
    await send('Emulation.clearDeviceMetricsOverride')
    await sleep(400)
    await zoomTo(70)
    await typeInConsole(`clip.remove ${(await project()).clips.filter((c) => c.id >= cover).map((c) => `#${c.id}`).join()}`)

    // Beside the two a MIDI clip, and one more far from them all.
    const guide = (await project()).next_clip_id, alone = guide + 1
    await typeInConsole(`clip.add #${track} 2 6; clip.rename #${guide} Guide; note.add #${guide} 60 0 6; clip.add #${track} 9 2; clip.rename #${alone} Alone`)
    await nothing()
    await rightAt(bx(1.5), inBody)
    await pick('Keep only this one')
    await done()
    let left = (await project()).clips
    check('"Keep only this one" cuts the other clip away under it and leaves what sticks out', left.length === 4 && left[0].id === one && left[0].start === 0 && left[0].length === PPQ && (await at(two)).start === PPQ && (await at(two)).length === 4 * PPQ && (await chosen()) === String(two), JSON.stringify(left.map((c) => [c.name, c.start / PPQ, c.length / PPQ])))
    const guided = await at(guide)
    await key('z', 'KeyZ', 90, 2)
    await done()
    left = (await project()).clips
    check('...one Ctrl+Z puts it back', left.length === 4 && left[0].length === 4 * PPQ, JSON.stringify(left.map((c) => [c.name, c.start / PPQ, c.length / PPQ])))
    check('...a clip of the other kind beside them on the track is not touched, and has no such words', guided.start === 2 * PPQ && guided.length === 6 * PPQ && (await drawn('signs')) === `${two}:2`, `${JSON.stringify([guided.start / PPQ, guided.length / PPQ])}, ${await drawn('signs')}`)
    await nothing()
    await rightAt(bx(10), inBody)
    menu = await lines()
    check('...and a clip that lies alone has no such line and no such words', /MuteShift\+M/.test(menu) && !/Keep only|Also here/.test(menu) && (await chosen()) === String(alone), menu)
    await escape()
    await typeInConsole(`clip.mute #${one}`)
    check('the words go when one of the two is muted', (await drawn('signs')) === '' && (await drawn('muted')) === '1', `"${await drawn('signs')}", ${await drawn('muted')} muted`)

    // The editors say it too, and unmute.
    const tag = () => js(`document.querySelector('#panel [data-unmute]')?.textContent ?? ''`)
    const editor = async (beat, id, name) => {
      await doubleAt(bx(beat), inStrip)
      const before = await tag()
      await shiftM()
      const on = await tag(), was = (await at(id)).mute
      if (on) await click('#panel [data-unmute]')
      await done()
      check(`the ${name} says a clip is muted, and a click there unmutes it`, before === '' && on === 'Muted' && was === true && (await tag()) === '' && !(await at(id)).mute, `"${before}", "${on}" (${was}), then "${await tag()}" (${(await at(id)).mute})`)
    }
    await editor(7, guide, 'piano roll')
    await editor(1.5, two, 'clip editor')
    // With "Muted" in it the editors' bar is fuller: in no layout may it squeeze a button, or be too small for a finger.
    const bar = () => js(`(() => {
      const bad = [], b = document.querySelector('#panel .toolbar').getBoundingClientRect(), all = [...document.querySelectorAll('#panel .toolbar button')]
      let last = null // (In the side editor's layout the bar has several lines.)
      for (const e of all) {
        const r = e.getBoundingClientRect(), say = document.documentElement.dataset.layout + ' ' + innerWidth + ', ' + (e.textContent.trim() || e.title)
        if (e.scrollWidth > e.clientWidth + 1) bad.push(say + ': ' + e.clientWidth + ' of ' + e.scrollWidth + ' px')
        if (r.right > b.right + 0.5 || (last && r.left < last.right - 0.5 && r.top < last.bottom - 0.5)) bad.push(say + ' at ' + Math.round(r.left) + ' to ' + Math.round(r.right))
        if (e.dataset.unmute && document.documentElement.dataset.layout === 'touch' && r.height < (e.closest('.tight') ? 24 : 34)) bad.push(say + ' is ' + r.height + ' px high')
        last = r
      }
      return all.some((e) => e.dataset.unmute) ? bad : ['no tag']
    })()`)
    const tight: string[] = []
    await typeInConsole(`clip.mute #${two},#${guide}`)
    for (const [w, h] of [[1280, 800], [800, 520]]) {
      await send('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: 0, mobile: false })
      for (let i = 0; i < 5; i++) {
        await key('l', 'KeyL', 76, 10)
        for (const [id, name] of [[guide, 'piano'], [two, 'clip']]) {
          await js(`(() => { const { ui, flush } = window.__crucible; ui.selClips = new Set([${id}]); ui.selClip = ${id}; ui.tab = '${name}'; flush() })()`)
          await sleep(200)
          tight.push(...await bar())
        }
      }
    }
    await send('Emulation.clearDeviceMetricsOverride')
    await sleep(400)
    await typeInConsole(`clip.mute #${two},#${guide} --state off`)
    check('...and its bar has room for that in every layout, also in the smallest window', !tight.length, tight.join(' | '))
    await tab('mixer')

    await key('E', 'KeyE', 69, 10)
    let left_out = ''
    for (let i = 0; i < 20 && !left_out; i++) { await sleep(100); left_out = await js(`(() => { const e = document.querySelector('#layer [data-left]'); return e && !e.hidden ? e.textContent.trim() : '' })()`) }
    check('Export names a track with muted clips', left_out === `Not in it: ${(await project()).tracks[0].name} (muted clips).`, left_out)
    await escape()

    // As it was before all this.
    for (let i = 0; i < 80 && JSON.stringify(await project()) !== start; i++) await exec('undo')
    await done()
    await nothing()
    await zoomTo(vw.ppb)
  }

  // 13d. The loop and the metronome (Q31). The clip is beats 0 to 4 at 120 BPM; the song is made longer, so
  // that there is something behind the loop to go on into.
  {
    const cr = (code) => js(`window.__crucible.${code}`), inWindow = (line) => cr(`run(${JSON.stringify(line)}, { quiet: true }).then(() => 0)`)
    const soon = async (f, ok: (v: any) => boolean = Boolean, tries = 60) => { let v = await f(); for (let i = 0; i < tries && !ok(v); i++) { await sleep(50); v = await f() } return v }
    const band = () => js(`document.getElementById('timeline').dataset.loop ?? ''`)
    const lit = (id) => js(`document.getElementById('${id}').classList.contains('on')`)
    const metro = async () => (await exec('transport.metronome'))[0].data
    const toasts = () => js(`document.querySelectorAll('#toasts .toast').length`)
    /** The playhead at every frame: between which places it was, how often it went back, and where the view stood. */
    const watch = (ms) => js(`(async () => { const { tp, ui } = window.__crucible, r = { lo: tp.pos, hi: tp.pos, turns: 0, views: [Math.round(ui.scrollX)] }
      for (let was = tp.pos, t0 = performance.now(); performance.now() - t0 < ${ms}; was = tp.pos) {
        await new Promise((f) => requestAnimationFrame(f))
        r.lo = Math.min(r.lo, tp.pos); r.hi = Math.max(r.hi, tp.pos); if (tp.pos < was - 0.2) r.turns++
        const v = Math.round(ui.scrollX); if (v !== r.views.at(-1)) r.views.push(v)
      } return r })()`)
    const ruler = tl.y + 22, onBand = tl.y + 6, bx = (beat) => tl.x + beat * 60
    const zoomTo = (ppb) => js(`(() => { const { ui, changed } = window.__crucible; ui.pxPerBeat = ${ppb}; ui.scrollX = 0; changed() })()`)
    await inWindow('transport.metronome --state off; project.end 40')
    await zoomTo(60)
    await sleep(300)
    await drag(bx(1.02), inBody, bx(2.02), inBody)
    await key('l', 'KeyL', 76)
    await soon(band)
    check('L loops the marked part: button lit, band on the ruler', (await band()) === '1 2 on' && await lit('t-loop'), `"${await band()}"`)
    await click('#t-play')
    await soon(status, (s) => s.playing && s.beat > 1)
    const beats: number[] = [], [laps] = await Promise.all([watch(2600), (async () => { for (let i = 0; i < 20; i++) { beats.push((await status()).beat); await sleep(100) } })()])
    check('...the song turns back at its end, and the playhead with it', laps.turns >= 3 && laps.lo > 0.99 && laps.hi < 2.01 && beats.every((b) => b >= 1 && b <= 2), `${laps.turns} laps; the playhead from ${laps.lo.toFixed(3)} to ${laps.hi.toFixed(3)}, the engine from ${Math.min(...beats).toFixed(3)} to ${Math.max(...beats).toFixed(3)}`)
    await clickAt(bx(3.5), inBody)
    await sleep(200)
    check('...a click on the tracks lets go of the mark, not of the loop', (await mark()) === '' && (await band()) === '1 2 on' && (await status()).loop?.end === 2, `mark "${await mark()}", band "${await band()}"`)
    // Beyond the loop and back in: the song goes where it was clicked, and there it goes on.
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: bx(8), y: ruler })
    await mouse('mousePressed', bx(8), ruler)
    const beyond = await watch(200)
    await mouse('mouseReleased', bx(8), ruler)
    const after = await watch(400), gone = await status()
    check('...a click beyond the loop while it plays: the playhead stays there', beyond.lo > 7.9 && after.lo > 7.9 && after.hi < 11 && gone.playing && gone.beat > 8 && gone.loop === null, `from beat ${beyond.lo.toFixed(2)}, then to ${after.hi.toFixed(2)}; the engine at ${gone.beat?.toFixed(2)}`)
    await clickAt(bx(1), ruler)
    await soon(status, (s) => s.beat < 2)
    await key('l', 'KeyL', 76)
    const through = await soon(status, (s) => s.beat > 2.5)
    check('L again turns it off, and the song plays through', (await band()) === '1 2 off' && !(await lit('t-loop')) && through.playing && through.beat > 2.5, `"${await band()}", the engine at ${through.beat?.toFixed(2)}`)
    await click('#t-play')
    await soon(status, (s) => !s.playing)

    // The band under the mouse, with the song stopped.
    await key('l', 'KeyL', 76)
    await reset()
    await drag(bx(2), onBand, bx(3.02), onBand)
    const once = (await seen()).commands.filter((c) => c.startsWith('transport.loop'))
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: bx(3), y: onBand })
    await mouse('mousePressed', bx(3), onBand)
    for (let i = 1; i <= 6; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: bx(3 + i / 6), y: onBand, button: 'left', buttons: 1 }); await sleep(15) }
    await sleep(60)
    const held = await band()
    await key('Escape', 'Escape', 27)
    await mouse('mouseReleased', bx(4), onBand)
    await sleep(150)
    check("dragging the loop's end moves it, Escape takes it back", once.length === 1 && held === '1 4 on' && (await band()) === '1 3 on' && (await exec('transport.loop'))[0].data.end === 3, `${once.join(' | ')}; held "${held}", then "${await band()}"`)
    await clickAt(bx(2.02), onBand)
    await sleep(150)
    check('...a plain click on the band moves the playhead', Math.abs((await cr('tp.pos')) - 2) < 0.01 && (await band()) === '1 3 on', `beat ${await cr('tp.pos')}`)
    await drag(bx(2.02), onBand, bx(3.02), onBand)
    const middle = await band()
    await drag(bx(3.02), onBand, bx(0.2), onBand)
    check('...its middle takes all of it along, not before the start of the song', middle === '2 4 on' && (await band()) === '0 2 on', `"${middle}", then "${await band()}"`)
    await inWindow('project.end 0; transport.loop 1 4')
    await sleep(200)
    await drag(bx(4), ruler, bx(6.02), ruler)
    const ended = (await project()).end / PPQ
    check('...with the loop ending where the song ends, the end tab can still be dragged', ended === 6 && (await band()) === '1 4 on', `the song ends at beat ${ended}, band "${await band()}"`)
    const said = await toasts()
    await drag(bx(4), onBand, bx(0.3), onBand)
    const short = await band()
    await dragWith(bx(2), onBand, bx(0.3), onBand, 1)
    check('...an end dragged past the other one stops before it, with no message', short === '1 2 on' && (await band()) === '1 1.1 on' && (await toasts()) <= said, `"${short}"; with Alt "${await band()}"`)

    // A loop that fits, but ends at the right edge: the view goes to it once, and stands still from then on.
    await inWindow('project.end 40; transport.loop 2 4')
    const wide = Math.round(tl.w * 0.3)
    await cr(`tp.pos = 2`)
    await zoomTo(wide)
    await click('#t-play')
    await soon(status, (s) => s.playing)
    const calm = await watch(4000)
    check('...the view stands still while a loop that fits is played', calm.turns >= 3 && calm.views.length <= 2 && Math.abs(calm.views.at(-1) - (2 * wide - tl.w * 0.08)) < 2, `${calm.turns} laps, scrolled to ${calm.views.join(', ')}`)
    await click('#t-play')
    await soon(status, (s) => !s.playing)
    await zoomTo(60)

    // The loop goes off, or gets another end, right where the song turns: the playhead goes on from where it is. Until 2026-12-29
    // it went by the old loop up to the next answer, and flashed back to its start. The page itself waits for the place
    // (`turned`: the playhead has come over the end) and acts there: from here it would be too late.
    const atTheTurn = async (place: string, act: string, before = async () => {}, tries = 6) => {
      const all: { at: number; back: number; far: number; wrong: boolean }[] = []
      for (let i = 0; i < tries; i++) {
        await inWindow('transport.loop 2 4')
        await before()
        all.push(await js(`(async () => { const { tp } = window.__crucible, frame = () => new Promise((f) => requestAnimationFrame(f))
          let late = false, turned = false
          for (const t0 = performance.now(); performance.now() - t0 < 9000;) {
            if (tp.looping?.end === 4) { turned = late && tp.pos < 3; late ||= tp.pos > 3.5; if (${place}) break }
            await frame()
          }
          const r = { at: tp.pos, back: 0, far: tp.pos, wrong: false }
          ${act}
          for (let was = tp.pos, t0 = performance.now(); performance.now() - t0 < 300; was = tp.pos) { await frame(); r.back = Math.max(r.back, was - tp.pos); r.far = Math.max(r.far, tp.pos); if (was > 4 && was - tp.pos > 0.5) r.wrong = true }
          return r })()`))
      }
      return { all, said: all.map((r) => `from ${r.at.toFixed(2)} to ${r.far.toFixed(2)}, back by ${r.back.toFixed(2)}`).join('; ') }
    }
    const nearly = 'tp.pos > 3.9 && tp.pos < 3.96', switchIt = `document.getElementById('t-loop').click()`
    const straightOn = (r: { at: number; back: number; far: number }) => r.at > 3.9 && r.at < 3.96 && r.back < 0.1 && r.far > 4.2
    await cr('tp.pos = 2')
    await click('#t-play')
    await soon(status, (s) => s.playing)
    const off = await atTheTurn(nearly, switchIt)
    check('the loop switched off just before its end: the playhead goes straight on', off.all.every(straightOn) && (await band()) === '2 4 off', off.said)
    const over = await atTheTurn('turned && tp.pos > 2.03 && tp.pos < 2.2', switchIt)
    check('...and just after the turn: it is never shown beyond that end', over.all.every((r) => r.at < 2.2 && r.back < 0.1 && r.far < 3), over.said)
    // In the last hundredths of a second the engine may have turned back already, or not: it says so.
    const edge = await atTheTurn('tp.pos > 3.965 && tp.pos < 4', switchIt, undefined, 14)
    check('...and in the very last moment: it is not shown beyond the end and then thrown back', edge.all.every((r) => !r.wrong), edge.said)
    const drawn = await atTheTurn(nearly, `dispatchEvent(new PointerEvent('pointerup', { pointerId: 1 }))`, async () => {
      await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: bx(6.02), y: onBand, button: 'left' }) // of the time before
      await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: bx(4), y: onBand })
      await mouse('mousePressed', bx(4), onBand)
      await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: bx(6.02), y: onBand, button: 'left', buttons: 1 })
    })
    await mouse('mouseReleased', bx(6.02), onBand)
    check('...and its end drawn further out just before the song gets there', drawn.all.every(straightOn) && (await band()) === '2 6 on', `${drawn.said}; band "${await band()}"`)
    await click('#t-play')
    await soon(status, (s) => !s.playing)

    await drag(bx(2.02), inBody, bx(3.02), inBody)
    await rightAt(bx(2.5), inBody)
    const line = (await menuText()).includes('Loop it')
    await pick('Loop it')
    await soon(band, (b) => b === '2 3 on')
    check("\"Loop it\" is in the marked part's menu", line && (await band()) === '2 3 on', `"${await band()}"`)
    await rightAt(bx(2.5), inBody)
    const loops = await js(`[...document.querySelectorAll('#layer .menu .on span')].map((b) => b.textContent).join(' | ')`)
    await pick('Loop it')
    await soon(band, (b) => b === '2 3 off')
    check('...with a tick while it loops, and there it ends it', loops === 'Loop it' && (await band()) === '2 3 off', `ticked: "${loops}", then "${await band()}"`)
    await key('Escape', 'Escape', 27)

    // A mark of 10 ms, shorter than any loop: L makes it 50 ms, and the next L ends it.
    await js(`(() => { const { ui, changed } = window.__crucible; ui.range = { tracks: [1], start: 1, end: 1.02 }; changed() })()`)
    await key('l', 'KeyL', 76)
    const least = await soon(band, (b) => b.endsWith('on'))
    await key('l', 'KeyL', 76)
    const ends = await soon(band, (b) => b.endsWith('off'))
    check('L twice on a slip of a mark: 50 ms of loop, then none', least === '1 1.1 on' && ends === '1 1.1 off', `"${least}", then "${ends}"`)
    await key('Escape', 'Escape', 27)

    await key('c', 'KeyC', 67)
    const byKey = (await metro()).on && await lit('t-metro')
    await click('#t-metro')
    const byHand = (await metro()).on || await lit('t-metro')
    check('C and the button switch the metronome', byKey && !byHand, `on with C: ${byKey}, still on after a click: ${byHand}`)
    await rightClick('#t-metro')
    const wrong = await popupProblems(), offered = await menuLines()
    await menuPick('Quiet')
    await rightClick('#t-metro')
    const ticked = await js(`[...document.querySelectorAll('#layer .menu .on')].map((b) => b.textContent).join(' | ')`)
    await menuPick('One bar before')
    const set = await metro()
    check('its right-click menu sets the loudness and the count-in, and fits', !wrong.length && offered.join(' | ') === 'Quiet | Normal | Loud | One bar before recording' && ticked === 'Quiet | One bar before recording' && set.level === -18 && set.count_in === false, wrong.join('; ') || `${offered.join(' | ')}; ticked ${ticked}; ${JSON.stringify(set)}`)
    // Behind the clip there is only the click.
    await key('c', 'KeyC', 67)
    await cr(`tp.pos = 10`)
    await click('#t-play')
    await soon(status, (s) => s.playing && s.beat > 14)
    let loudest = 0
    for (let i = 0; i < 10; i++) { loudest = Math.max(loudest, await cr(`tp.levels.get(0)?.l ?? 0`)); await sleep(100) }
    const quiet = await status(), peak = await js(`document.getElementById('peak').textContent`)
    check('the metronome leaves Peak and the meters alone', (await metro()).on && quiet.playing && quiet.peak[0] === null && peak === '—' && loudest < 0.001, `Peak "${peak}", the master's meter at ${loudest.toFixed(5)}`)
    await click('#t-play')
    await soon(status, (s) => !s.playing)
    await inWindow('project.end 0')
    await zoomTo(vw.ppb)
    await sleep(200)
  }

  // Export: WAV or MP3, a sample rate, and the marked part as a range.
  await key('E', 'KeyE', 69, 10)
  await sleep(400)
  const exp = () => js(`(() => { const d = document.querySelector('#layer .dialog'); if (!d) return null
    return { mp3: !!d.querySelector('[data-g="fmt"] [data-v="mp3"]'), rates: [...d.querySelectorAll('[data-g="rate"] button')].map((b) => (b.disabled ? '-' : '') + b.dataset.v).join(' '),
      bitsOff: [...d.querySelectorAll('[data-g="bits"] button')].every((b) => b.disabled), file: d.querySelector('input.input').value } })()`)
  let ex = await exp()
  check('Export offers WAV or MP3 and the sample rates', ex?.mp3 && /48000/.test(ex.rates) && /192000/.test(ex.rates) && !ex.bitsOff, JSON.stringify(ex))
  await click('#layer [data-g="fmt"] [data-v="mp3"]')
  ex = await exp()
  check('...MP3 has no bit depth and holds 48 kHz at most', ex.bitsOff && /-96000/.test(ex.rates) && /-192000/.test(ex.rates) && !/-48000/.test(ex.rates), JSON.stringify(ex))
  problems = await popupProblems()
  check('...and the export dialog is sound', problems.length === 0, problems.join('; '))
  await escape()

  // 14. Save: a name, and a folder chosen with Browse. The audio goes along.
  await key('s', 'KeyS', 83, 2)
  await sleep(400)
  check('Ctrl+S on a project never saved asks where, with a Browse button', /Save project as/.test(await js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)) && await js(`!!document.querySelector('#layer [data-browse]')`))
  await escape()
  check('Escape closes it, with the cursor in the name box', !(await layerOpen()))
  await key('s', 'KeyS', 83, 2)
  await sleep(400)
  problems = await popupProblems()
  check('...and that dialog is sound', problems.length === 0, problems.join('; '))
  await send('Input.insertText', { text: 'Test Song' })
  await click('#layer [data-browse]')
  await sleep(500)
  check('Browse fills in the folder chosen', (await js(`document.querySelector('#layer [data-in]')?.value ?? ''`)) === saveRoot, await js(`document.querySelector('#layer [data-in]')?.value ?? ''`))
  await click('#layer [data-go]')
  await sleep(1500)
  st = await pageState()
  check('Save makes a folder named after the project there', st.folder === `${saveRoot}\\Test Song` && st.name === 'Test Song' && st.dirty === false, `${st.name} in ${st.folder}${st.dirty ? ', still unsaved' : ''}`)
  const songFile = `${saveRoot}\\Test Song\\Test Song.crucible`
  check('...with its audio left where it is (D-049)', existsSync(songFile) && readFileSync(songFile, 'utf8').includes(JSON.stringify(cdFile).slice(1, -1)))
  // D-046, D-049: the project is one file, and nothing else is in its folder.
  const inFolder = readdirSync(`${saveRoot}\\Test Song`).sort()
  check('the project is one .crucible file, nothing else', JSON.stringify(inFolder) === JSON.stringify(['Test Song.crucible']), inFolder.join(', '))
  await typeInConsole('track.add Journaled')
  await sleep(300)
  check('...also after an unsaved change (the crash journal is kept out of sight)', readdirSync(`${saveRoot}\\Test Song`).length === 1, readdirSync(`${saveRoot}\\Test Song`).join(', '))
  await key('z', 'KeyZ', 90, 2)
  await sleep(300)

  // 14a. A file that moved (D-049): the project opens with its clip red and silent and says so,
  // and a double-click shows where it is now. The project is pointed at a copy elsewhere and
  // saved, the copy is removed, and the picker then answers with the original.
  const elsewhere = join(`${saveRoot}-elsewhere`, 'cd-44k1.wav')
  mkdirSync(dirname(elsewhere), { recursive: true })
  copyFileSync(cdFile, elsewhere)
  await typeInConsole(`audio.locate "${cdFile}" "${elsewhere}"; project.save`)
  await sleep(600)
  rmSync(elsewhere)
  await key('o', 'KeyO', 79, 2)
  await sleep(400)
  await send('Input.insertText', { text: songFile })
  await key('Enter', 'Enter', 13)
  await sleep(1500)
  const toasts = await js(`[...document.querySelectorAll('#toasts .toast')].map((t) => t.textContent).join(' | ')`)
  check('a project whose audio file is gone opens and says so', /1 audio file is missing/.test(toasts) && (await pageState()).clips > 0, toasts)
  const lostNow = Number(await js(`document.getElementById('timeline').dataset.missing ?? '0'`))
  const audioClips = (await project()).clips.filter((c) => c.content.kind === 'audio').length
  check('...with its clips drawn red as missing', lostNow > 0 && lostNow === audioClips, `${lostNow} of ${audioClips} audio clips drawn missing`)
  const p14 = await project()
  const gone = p14.clips.find((c) => c.content.kind === 'audio')
  const row14 = p14.tracks.findIndex((t) => t.id === gone.track)
  const v14 = await view()
  const gx = tl.x + Math.max(0, (gone.start / PPQ) * v14.ppb - v14.x) + 30, gy = tl.y + 30 + row14 * rowH + rowH / 2 + 10
  await clickAt(gx, gy, 60, 1)
  await clickAt(gx, gy, 60, 2)
  await sleep(1200)
  const lostAfter = Number(await js(`document.getElementById('timeline').dataset.missing ?? '0'`))
  const now14 = (await project()).clips.find((c) => c.content.kind === 'audio')?.content.source
  check('a double-click on the red clip finds the file where it is now', lostAfter === 0 && now14 === cdFile, `${lostAfter} missing; the clip uses ${now14}`)

  // 15. Effects from the track itself, and an editor with sliders, typed values and ranges.
  const track1 = (await pageState()).tracks[0]
  await click('#header-rows .tbtn.fx')
  check('FX on a track with no effects opens the effect picker', /Add effect/.test(await js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)))
  await click('#layer [data-k="echo"]')
  await sleep(700)
  const ed = await js(`(() => { const e = document.querySelector('#layer .fx-editor'), d = document.querySelector('#layer .dialog'); if (!e) return null
    return { sliders: e.querySelectorAll('input[type=range]').length, fields: e.querySelectorAll('.fxin').length, lists: e.querySelectorAll('select').length,
      ranges: [...e.querySelectorAll('.fxnum small')].every((s) => / to /.test(s.textContent)), sideways: Math.max(e.scrollWidth - e.clientWidth, d.scrollWidth - d.clientWidth),
      cut: [...e.querySelectorAll('.row > *')].filter((c) => c.getBoundingClientRect().right > e.getBoundingClientRect().right + 1).length } })()`)
  check('the effect editor gives every number a slider, a value to type and its range', !!ed && ed.sliders > 0 && ed.sliders === ed.fields && ed.ranges, JSON.stringify(ed))
  check('...and nothing in it runs off the side (Echo\'s Sync did)', !!ed && ed.sideways <= 0 && ed.cut === 0 && ed.lists >= 1, JSON.stringify(ed))
  problems = await popupProblems()
  check('...and it is sound', problems.length === 0, problems.join('; '))
  const numbers = (await exec('fx.kinds'))[0].data.find((k) => k.name === 'echo').params.filter((p) => p.control.type === 'number')
  const [typed, slid] = [numbers.find((p) => p.name === 'feedback') ?? numbers[0], numbers.find((p) => p.name === 'mix') ?? numbers.at(-1)]
  const param = async (name) => (await pageState()).tracks.find((t) => t.id === track1.id).effects[0]?.params[name]
  const want = Math.round((typed.control.min + typed.control.max) / 2) + 3
  await click(`#layer .fxin[data-p="${typed.name}"]`)
  await send('Input.insertText', { text: String(want) })
  await key('Enter', 'Enter', 13, 0, '\r')
  await sleep(500)
  check('typing a value sets it, in place, with no second popup', (await param(typed.name)) === want && (await js(`document.querySelectorAll('#layer .dialog').length`)) === 1, `${typed.label}: ${await param(typed.name)}, wanted ${want}`)
  const rail = await rectOf(`#layer input[type=range][data-p="${slid.name}"]`)
  await clickAt(rail.x + rail.w * 0.85, rail.cy)
  await sleep(500)
  const set = await param(slid.name)
  check('the slider sets it too, and the value beside it follows', set > slid.control.min + (slid.control.max - slid.control.min) * 0.7 && Number(await js(`document.querySelector('#layer .fxin[data-p="${slid.name}"]').value`)) === set, `${slid.label}: ${set}`)
  await click('#layer footer [data-close]')
  await click('#header-rows .tbtn.fx')
  check('FX on a track with effects lists them', /Echo/.test(await js(`document.querySelector('#layer .menu')?.textContent ?? ''`)))
  await escape()

  // 16. IR Reverb with an impulse response at another rate (review D2): the window asks before
  // converting it, as for a clip, and the yes is kept with the file's rate. The test's picker
  // answers with the 2-second 44.1 kHz WAV, which serves as a stereo impulse response.
  await typeInConsole(`fx.add #${track1.id} irreverb`)
  await sleep(400)
  await click('#header-rows .tbtn.fx')
  await click('#layer .menu button', await js(`[...document.querySelectorAll('#layer .menu button')].findIndex((b) => /IR/.test(b.textContent))`))
  await sleep(700)
  await click('#layer [data-file]')
  await sleep(1500)
  const irAsk = await js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)
  check('choosing an impulse response at another rate asks whether to convert', /Convert/.test(irAsk), irAsk)
  const irAnswers = await js(`[...document.querySelectorAll('#layer footer button')].map((b) => b.textContent)`)
  const irConvert = irAnswers.findIndex((b) => b.startsWith('Convert'))
  if (irConvert >= 0) await click('#layer footer button', irConvert)
  await sleep(1000)
  const irFx = (await pageState()).tracks.find((t) => t.id === track1.id).effects.find((f) => /ir/i.test(f.kind))
  check('...and Convert gives the IR Reverb the file, with the rate agreed to', irFx?.file === cdFile && irFx?.rate === 44100, JSON.stringify(irFx ?? null))
  await escape()
  await typeInConsole(`fx.remove #${track1.id} 2`)
}

// 17. Settings lists MIDI inputs (a keyboard must show up when plugged in).
await click('#gear')
await sleep(1500)
check('Settings, Audio has a MIDI inputs list', await js(`[...document.querySelectorAll('.settings h3')].some((h) => /MIDI/.test(h.textContent))`))
await escape()

// 20. Instruments (D-044). The launcher gave this window a plugin folder of its own holding the
// test instrument (crates/crucible-test-synth: a real VST3 plugin, loaded like any other) and a
// plugin list of its own, so this is the first scan on this "machine".
{
  const said = (title: string): Promise<string> => new Promise((done) => {
    let out = ''
    const p = spawn(devtool, ['close-window', title])
    p.stdout.on('data', (d) => { out += d })
    p.on('close', () => done(out))
  })
  const inst = async () => (await exec('instrument.status'))[0].data
  const mine = async () => (await inst()).instruments.at(-1)
  const until = async (ok, tries = 60) => { let v; for (let i = 0; i < tries; i++) { v = await mine(); if (ok(v)) break; await sleep(250) } return v }
  const last = (sel) => js(`document.querySelectorAll(${JSON.stringify(sel)}).length - 1`)
  /** The title of the instrument's own window: its track's name comes first, to tell two apart. */
  const windowOf = async (track: number) => `${(await project()).tracks.find((t) => t.id === track)?.name}: Crucible Test Tone`
  const menuItem = async (text) => click('#layer .menu button', await js(`[...document.querySelectorAll('#layer .menu button')].findIndex((b) => b.textContent.includes(${JSON.stringify(text)}))`))

  await reset()
  await click('[data-add="instrument"]')
  let names = []
  for (let i = 0; i < 80 && !names.length; i++) { await sleep(250); names = await js(`[...document.querySelectorAll('#layer .inst-pick [data-id] b')].map((b) => b.textContent)`) }
  check('+ Instrument opens the picker, which finds the plugins installed', names.includes('Crucible Test Tone'), names.join(', ') || await js(`document.querySelector('#layer .inst-pick')?.textContent.slice(0, 160) ?? 'no picker'`))
  let problems = await popupProblems()
  check('...and the picker is sound, with Scan again and Add a folder', problems.length === 0 && await js(`['#pl-scan', '#pl-folder'].every((s) => document.querySelector(s))`), problems.join('; '))
  await click('#pl-find')
  await send('Input.insertText', { text: 'zzz' })
  await sleep(250)
  const none = await js(`document.querySelectorAll('#layer .inst-pick [data-id]').length`)
  await key('a', 'KeyA', 65, 2)
  await key('Backspace', 'Backspace', 8)
  await send('Input.insertText', { text: 'mono' })
  await sleep(250)
  const one = await js(`document.querySelectorAll('#layer .inst-pick [data-id]').length`)
  await key('a', 'KeyA', 65, 2)
  await key('Backspace', 'Backspace', 8)
  await send('Input.insertText', { text: 'tone' })
  await sleep(250)
  check('...and its search narrows the list', none === 0 && one === 1, `${none} for "zzz", ${one} for "mono"`)
  await click('#layer .inst-pick [data-id]')
  let me = await until((v) => v?.state === 'loaded' && v.editor)
  check('choosing a plugin loads it on the track', me?.state === 'loaded' && me.plugin?.name === 'Crucible Test Tone', JSON.stringify(me ?? null).slice(0, 220))
  check('...the keyboards play it', me?.live === true)
  check('...and its own window opens', me?.editor === true)
  const s = await seen()
  check('...all through the engine\'s commands', ['track.add', 'plugin.scan', 'instrument.set', 'instrument.show'].every((c) => s.commands.some((x) => x.startsWith(c))), s.commands.join(' | ').slice(0, 300))
  await sleep(400)
  check('the track shows its instrument and a lit keyboard button', await js(`(() => { const row = [...document.querySelectorAll('#header-rows .track')].at(-1); return row.querySelector('.tinst.inst span')?.textContent === 'Crucible Test Tone' && !!row.querySelector('.tbtn.k.on') })()`), await js(`[...document.querySelectorAll('#header-rows .track')].at(-1).querySelector('.row1').textContent`))

  // The plugin's window is a real one: found by its title and closed the way its own X closes it.
  const closed = await said(await windowOf(me?.track))
  me = await until((v) => v && !v.editor, 30)
  check('the plugin\'s window is a real window, and closing it is noticed', /closed/.test(closed) && me?.editor === false, closed.trim() || 'no such window')
  check('...and it floats above the main window (it has it as its owner)', /had an owner/.test(closed), closed.trim())

  // A key at velocity 1 (56 dB below full scale: nothing to hear) answers through the device.
  if (me) {
    await inst()
    await exec(`instrument.note #${me.track} 60 --velocity 1`)
    // The device can take longer than half a second to open (silent once, 2026-11-28): up to 4 s.
    let st = await inst()
    for (let i = 0; i < 16 && st.instruments.at(-1).peak?.[0] == null; i++) { await sleep(250); st = await inst() }
    await exec(`instrument.note #${me.track} 60 --off`)
    const pk = st.instruments.at(-1).peak
    check('a key makes the instrument sound through the audio device', st.output.open && pk && pk[0] !== null && pk[0] < -40 && pk[0] > -70, JSON.stringify({ output: st.output, peak: pk, silent: st.silent }).slice(0, 260))
    await sleep(300)
    const pk2 = (await inst()).instruments.at(-1).peak
    check('...and stops when the key comes up', pk2 && pk2[0] === null, JSON.stringify(pk2))
  }

  // An export takes the instrument away from the live sound, tells it this is a render, and
  // gives it back afterwards: the file holds the clip's note, and a key still sounds after.
  if (me) {
    const out = `${saveRoot}\\instrument.wav`.replaceAll('\\', '/')
    // Soloed, so the file holds this track alone: one key at velocity 100 is 0.25 * 100 / 127 of
    // full scale, -14.1 dBFS.
    const made = await exec(`clip.add #${me.track} 0 2; note.add ${(await project()).next_clip_id} 64 0 1; track.solo #${me.track} on; project.export "${out}" --bits 32f --end 2`)
    const exported = made.at(-1)
    await exec(`track.solo #${me.track} off`)
    check('an export holds the notes of a track whose instrument is loaded, at the level the plugin made', exported?.ok && Math.abs(exported.data.peak_dbfs + 14.1) < 0.2, (exported?.text ?? JSON.stringify(made.at(-1) ?? null)).slice(0, 200))
    await inst()
    await exec(`instrument.note #${me.track} 60 --velocity 1`)
    // The device can take longer than half a second to come back after the export (failed once
    // in three runs, 2026-11-28): wait up to 4 s for the sound.
    let after = await inst()
    for (let i = 0; i < 16 && after.instruments.at(-1).peak?.[0] == null; i++) { await sleep(250); after = await inst() }
    await exec(`instrument.note #${me.track} 60 --off`)
    const pk = after.instruments.at(-1).peak
    check('...and the instrument plays live again afterwards', pk && pk[0] !== null && pk[0] < -40, JSON.stringify({ me: after.instruments.at(-1), out: after.output, silent: after.silent }).slice(0, 400))
    // A share of a few blocks says nothing.
    for (let i = 0; i < 20 && after.instruments.at(-1).blocks <= 200; i++) { await sleep(250); after = await inst() }
    const mineNow = after.instruments.at(-1)
    check('hardly any of its blocks were lost to the plugin being busy', mineNow.blocks > 200 && mineNow.busy_blocks + mineNow.failed_blocks <= Math.max(4, mineNow.blocks / 200), `${mineNow.busy_blocks} busy and ${mineNow.failed_blocks} failed of ${mineNow.blocks}`)

    // Record (D-047, asked for 2026-11-28): the Record button plays and takes what the keys
    // play; Stop puts it on the timeline as one clip, which one Ctrl+Z takes away again.
    const clipsBefore = (await project()).clips.length
    await exec('transport.metronome --count-in off') // the take is what is looked at here, not the bar before it
    await click('#t-rec')
    await sleep(1000)
    let ts = await status()
    check('Record starts playback and a take', ts.playing === true && !!ts.recording && await js(`document.getElementById('t-rec').classList.contains('on')`), JSON.stringify({ playing: ts.playing, recording: ts.recording ?? null }))
    await exec(`instrument.note #${me.track} 62 --velocity 90`)
    await sleep(500)
    await exec(`instrument.note #${me.track} 62 --off`)
    await sleep(400)
    ts = await status()
    check('...which counts the keys as they are played', ts.recording?.notes === 1, JSON.stringify(ts.recording ?? null))
    // The notes show while recording, not only after Stop (asked for 2026-11-29).
    let drawn = ''
    for (let i = 0; i < 20 && drawn !== '1'; i++) { await sleep(100); drawn = await js(`document.getElementById('timeline').dataset.take ?? ''`) }
    check('...and the note played shows on the timeline while recording', drawn === '1', `notes drawn: "${drawn}"`)
    await click('#t-rec')
    await sleep(1000)
    const taken = (await project()).clips
    const take = taken.at(-1)
    const note = take?.content?.notes?.[0]
    check('Record again (or Stop) puts what was played on the timeline as one clip', taken.length === clipsBefore + 1 && take.content.kind === 'midi' && take.content.notes.length === 1 && note.pitch === 62 && note.velocity === 90 && note.length / PPQ > 0.31 && note.length / PPQ < 1.67, JSON.stringify(take?.content?.notes ?? null))
    check('...and playback has stopped, with the Record button off', (await status()).playing === false && !(await js(`document.getElementById('t-rec').classList.contains('on')`)))
    await key('z', 'KeyZ', 90, 2)
    await sleep(400)
    check('...one Ctrl+Z takes the whole take away', (await project()).clips.length === clipsBefore)

    // A take over another one (Q35), with the older one selected, as it is while its notes are shown.
    const older = (await project()).clips.findLast((c) => c.track === me.track)
    await js(`(() => { const { ui, flush } = window.__crucible; ui.selClips = new Set([${older.id}]); ui.selClip = ${older.id}; flush() })()`)
    await key('Home', 'Home', 36)
    await click('#t-rec')
    await sleep(1000)
    await exec(`instrument.note #${me.track} 64 --velocity 90`)
    await sleep(500)
    await exec(`instrument.note #${me.track} 64 --off`)
    await sleep(400)
    await click('#t-rec')
    await sleep(1000)
    const told = await js(`[...document.querySelectorAll('#toasts .toast')].at(-1)?.textContent ?? ''`), newer = (await project()).clips.at(-1)
    // The selected one lies on top: a right-click there means it, and kept that one instead of the new take.
    check('a take over another one says that both sound', newer.id !== older.id && told.endsWith(`. ${newer.name} lies over ${older.name}, and both sound. Click an empty place first, then right-click it to keep only that one.`), told)
    {
      const v = await view(), row = await js(`window.__crucible.state().project.tracks.findIndex((t) => t.id === ${me.track})`), rowPx = await js(`parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--row-h'))`)
      const at = (await rectOf('#timeline')), top = at.y + 30 + row * rowPx - (await js(`window.__crucible.ui.scrollY ?? 0`)), px = at.x + ((Math.max(newer.start, older.start) / PPQ + 0.2) * v.ppb) - v.x
      await clickAt(at.x + at.w - 40, top + rowPx / 2)
      await rightAt(px, top + rowPx * 0.7)
      const offers = await js(`[...document.querySelectorAll('#layer .menu > *')].map((e) => e.textContent).filter(Boolean).join(' | ')`), means = await js(`[...window.__crucible.ui.selClips].join()`)
      await escape()
      check('...and doing what it says means the new take', means === String(newer.id) && offers.includes(`removes ${older.name}`), `clip ${means} of ${newer.id}: ${offers}`)
    }
    await key('z', 'KeyZ', 90, 2)
    await sleep(400)
    // One bar counted in (Q31): two seconds at 120 BPM, in which nothing is recorded yet.
    {
      const inWindow = (line) => js(`window.__crucible.run(${JSON.stringify(line)}, { quiet: true }).then(() => 0)`)
      const soon = async (f, ok: (v: any) => boolean, tries = 100) => { let v = await f(); for (let i = 0; i < tries && !ok(v); i++) { await sleep(50); v = await f() } return v }
      const now = () => js(`(() => { const c = window.__crucible, s = c.state(); return { clips: s.project.clips.length, undo: s.undo, at: c.tp.pos, lit: document.getElementById('t-rec').classList.contains('on'), count: document.querySelector('#t-rec .count').textContent,
        said: [...document.querySelectorAll('#toasts .toast:not([data-old])')].map((t) => t.textContent).filter((t) => !t.startsWith('Audio output')).join(' | ') } })()`) // (the driver's own note comes with every start)
      await inWindow('transport.metronome --count-in on')
      await js(`(window.__crucible.tp.pos = 5, document.querySelectorAll('#toasts .toast').forEach((t) => { t.dataset.old = '1' }))`)
      const before = await now()
      await click('#t-rec')
      const counting = await soon(now, (v) => v.count !== '')
      await key(' ', 'Space', 32, 0, ' ')
      await soon(status, (s) => !s.playing)
      await sleep(300)
      const left = await now()
      check('...Stop in the count leaves no clip, no undo step and no message', counting.count !== '' && counting.lit && JSON.stringify(left) === JSON.stringify(before), `counted "${counting.count}"; ${JSON.stringify(before)}, then ${JSON.stringify(left)}`)

      const watching = js(`(async () => { const { tp } = window.__crucible, b = document.querySelector('#t-rec .count'), r = { told: '', moved: 0 }, at = tp.pos
        for (const t0 = performance.now(); performance.now() - t0 < 9000 && !(r.told && !b.textContent);) {
          await new Promise((f) => requestAnimationFrame(f))
          if (b.textContent) { r.moved = Math.max(r.moved, Math.abs(tp.pos - at)); if (!r.told.endsWith(b.textContent)) r.told += b.textContent }
        } return r })()`)
      // A key an eighth of a second before the song begins, asked for by the page itself: from here it would be too late.
      const struck = js(`(async () => { const ask = (line) => window.__TAURI_INTERNALS__.invoke('exec', { line, since: null }).then((r) => r.replies[0]), rest = (ms) => new Promise((f) => setTimeout(f, ms))
        let left = null
        for (const t0 = performance.now(); performance.now() - t0 < 9000 && !(left !== null && left < 0.125);) { left = (await ask('transport.status')).data.count_in?.seconds_left ?? (left === null ? null : 0); await rest(4) }
        await ask('instrument.note #${me.track} 64 --velocity 90'); await rest(500); await ask('instrument.note #${me.track} 64 --off'); return left })()`)
      await click('#t-rec')
      const count = await watching, early = await struck
      check('Record counts one bar: numbers on the button, playhead still', count.told === '4321' && count.moved < 0.001, `"${count.told}", the playhead moved ${count.moved}`)
      const ran = await status()
      await click('#t-rec')
      await soon(status, (s) => !s.playing)
      await sleep(300)
      const made = (await project()).clips.at(-1), n = made?.content?.notes?.[0], off = made ? made.start + (n?.start ?? 0) - before.at * PPQ : NaN
      check('...after the count the take runs, and an early key is in it', early > 0 && !!ran.recording && ran.count_in === null && ran.beat > before.at && (await now()).clips === before.clips + 1 && n?.pitch === 64 && Math.abs(off) < 1000 && n.length > 0.3 * PPQ && n.length < 1.7 * PPQ, `struck ${early} s before the song, at beat ${before.at}; ${JSON.stringify(made?.content?.notes)} in a clip at ${made?.start}`)
      await key('z', 'KeyZ', 90, 2)

      // The loop rests while a take runs.
      const back = () => js(`(window.__crucible.tp.pos = ${before.at}, 0)`)
      await inWindow(`transport.metronome --count-in off; transport.loop ${before.at} ${before.at + 1}`)
      await back()
      // Pressed while it loops: with the engine's answer the playhead turns back no more either, not only with the next one.
      const pressed = await js(`(async () => { const { tp, press } = window.__crucible, until = async (f) => { for (const t0 = performance.now(); performance.now() - t0 < 5000 && !f();) await new Promise((g) => setTimeout(g, 0)) }
        press('play'); await until(() => tp.looping); const had = !!tp.looping
        press('record'); await until(() => tp.recording); return { had, took: !!tp.recording, left: tp.looping } })()`)
      const on = await soon(status, (s) => s.beat > before.at + 1.5)
      check('Record while the song loops: the playhead goes straight on, too', pressed.had && pressed.took && pressed.left === null && on.beat > before.at + 1.5 && !!on.recording, `${JSON.stringify(pressed)}; the engine at ${(on.beat - before.at).toFixed(2)} beats from the start`)
      await click('#t-rec')
      await soon(status, (s) => !s.playing)
      await back()
      await click('#t-rec')
      const past = await soon(status, (s) => s.beat > before.at + 1.5), rests = await js(`document.getElementById('t-loop').className`)
      check('with a loop on, Record runs straight on past its end', !!past.recording && past.loop === null && past.beat > before.at + 1.5 && /rests/.test(rests), `the engine at ${(past.beat - before.at).toFixed(2)} beats from the start, button "${rests}"`)
      await click('#t-rec')
      await soon(status, (s) => !s.playing)
      await back()
      await click('#t-play')
      await sleep(1200)
      const again = await status()
      check('...and the loop is on again after Stop', !!again.loop && again.beat >= before.at - 0.001 && again.beat <= before.at + 1.001 && !/rests/.test(await js(`document.getElementById('t-loop').className`)), `the engine at ${(again.beat - before.at).toFixed(2)} beats from the start, ${JSON.stringify(again.loop)}`)
      await click('#t-play')
      await soon(status, (s) => !s.playing)
      await inWindow('transport.loop --state off')
    }
  }

  // One click, one meaning (Dzyan, 2026-11-28): a left-click on the instrument opens its window
  // and shows no menu; the right-click menu, on the instrument or anywhere on the track, has it all.
  await click('#header-rows .tinst.inst', await last('#header-rows .tinst.inst'))
  me = await until((v) => v?.editor, 30)
  const noMenu = await js(`!document.querySelector('#layer .menu')`)
  check('a left-click on the instrument opens its window, with no menu', me?.editor === true && noMenu, `editor ${me?.editor}, menu ${!noMenu}`)
  // Minimised, a plugin's window shrank to a stub at the bottom of the screen that a click on the
  // instrument did not bring back (Dzyan, 2026-11-29). It has no minimise button of its own now,
  // and a click brings it back in front whatever happened to it.
  const pluginTitle = await windowOf(me?.track)
  const before = await tool('window', pluginTitle)
  await tool('window', pluginTitle, '--minimize')
  await click('#header-rows .tinst.inst', await last('#header-rows .tinst.inst'))
  await sleep(600)
  const after = await tool('window', pluginTitle)
  check("the plugin's window has no minimise button of its own", /minimize-box=no/.test(before), before.trim())
  check('...and a click on the instrument brings it back when it was minimised anyway', /minimized=no/.test(after), after.trim())
  await exec(`instrument.hide #${me?.track}`)
  // Wait for the window to be gone before asking for the menu, whose label says Open or Close
  // (it read "Close" once, 2026-11-28, when asked too soon).
  await until((v) => v && !v.editor, 30)
  await sleep(400)
  await rightClick('#header-rows .tinst.inst', await last('#header-rows .tinst.inst'))
  const items = await js(`document.querySelector('#layer .menu')?.textContent ?? ''`)
  const ticked = await js(`[...document.querySelectorAll('#layer .menu button.on')].map((b) => b.textContent)`)
  check('...and the right-click menu has the track\'s options: its instrument ticked, a test note, the keyboard, more instruments, removal, Browse and inputs', ['test note', 'Keyboard and channel', 'More instruments', 'Remove instrument', 'Browse for audio', 'Input 1', 'Rename', 'Effects'].every((t) => items.includes(t)) && ticked.length === 1 && ticked[0].startsWith('Crucible Test Tone'), items.slice(0, 300))
  await menuItem('Keyboard and channel')
  problems = await popupProblems()
  check('the keyboard question is sound and offers all keyboards and all channels', problems.length === 0 && await js(`document.querySelector('#kb-name')?.options[0].textContent === 'All keyboards' && document.querySelector('#kb-ch')?.options.length === 17`), problems.join('; '))
  await escape()

  await click('#header-rows .tbtn.k', await last('#header-rows .tbtn.k'))
  me = await until((v) => v && !v.live, 20)
  const lit = await js(`!![...document.querySelectorAll('#header-rows .track')].at(-1).querySelector('.tbtn.k.on')`)
  await click('#header-rows .tbtn.k', await last('#header-rows .tbtn.k'))
  const back = await until((v) => v?.live, 20)
  check('the keyboard button takes the keyboards off the track and gives them back', me?.live === false && !lit && back?.live === true)

  // Two instruments on one keyboard (Dzyan, 2026-11-29: two Keyscapes, "it should still send
  // those notes to both tracks"): a click on the second track's button adds it; the first stays.
  await typeInConsole('track.add "Second Keys"; instrument.set "Second Keys" "Crucible Test Tone"')
  await sleep(1500)
  const liveNow = async () => (await inst()).instruments.filter((i: any) => i.live).map((i: any) => i.track)
  // Loading an instrument gives it the keyboards alone (D-044); put them back on the first track
  // only, then add the second with its button.
  await typeInConsole('track.live #' + me.track + ' on --only')
  await sleep(300)
  await click('#header-rows .tbtn.k', await last('#header-rows .tbtn.k'))
  let both: number[] = []
  for (let i = 0; i < 20 && both.length < 2; i++) { await sleep(200); both = await liveNow() }
  check('a click on a second track\'s keyboard button adds it: both tracks play from the keyboard', both.length === 2, JSON.stringify(both))
  const kb = await rectOf('#header-rows .tbtn.k', await last('#header-rows .tbtn.k'))
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: kb.cx, y: kb.cy })
  await mouse('mousePressed', kb.cx, kb.cy, { modifiers: 2 })
  await sleep(90)
  await mouse('mouseReleased', kb.cx, kb.cy, { modifiers: 2 })
  let only: number[] = []
  for (let i = 0; i < 20; i++) { await sleep(200); only = await liveNow(); if (only.length === 1) break }
  check('...and Ctrl+click plays that track only', only.length === 1, JSON.stringify(only))
  await typeInConsole('track.remove "Second Keys"; track.live #' + me.track + ' on')
  await sleep(800)

  await rightClick('#header-rows .track .tname', await last('#header-rows .track .tname'))
  const keysId = me.track
  await menuItem('Remove instrument')
  let gone = false
  for (let i = 0; i < 20 && !gone; i++) { await sleep(250); gone = !(await inst()).instruments.some((x) => x.track === keysId) }
  await sleep(300)
  const left = await js(`[...document.querySelectorAll('#header-rows .track')].at(-1).querySelector('.tinst.inst, .tbtn.k') === null`)
  await click('#timeline')
  await key('z', 'KeyZ', 90, 2)
  const again = await until((v) => v?.track === keysId && v.state === 'loaded', 40)
  check('removing the instrument leaves a plain track, and undoing it brings it back, loaded', gone && left && again?.state === 'loaded', `${gone} | ${left} | ${again?.state}`)
}

// 8. Nothing went wrong inside the page itself.
check('no errors in the window\'s own code', pageErrors.length === 0, pageErrors.slice(0, 2).join(' | ').slice(0, 200))

// 18. Browse shows the system's own folder picker. Everywhere else in this test the picker is
// answered for (see the top); here the real one is asked for, found by its title, and closed.
{
  const title = `Crucible GUI test ${process.pid}`
  const reply = exec(`ui.pick_folder --ask --title "${title}"`)
  let said = ''
  const closer = spawn(devtool, ['close-window', title])
  closer.stdout.on('data', (d) => { said += d })
  closer.stderr.on('data', (d) => { said += d })
  const answer = await Promise.race([reply, sleep(20000).then(() => null)])
  check('Browse shows the system\'s own folder picker (closed again by the test)', /closed/.test(said) && answer?.[0]?.ok === true && answer[0].data?.folder == null, said.trim().slice(0, 160) || 'the picker never answered')
}

// 18b. D-057: an input track hears its input live, with no switch to press (his word,
// 2026-12-05). "+ Input" adds a track that hears input 1; its input button's menu chooses another
// input; its wrench takes an instrument too (D-060) and removes the input.
// Whether this machine's inputs open is not the point here (the dev laptop has no interface).
{
  await typeInConsole('project.new --discard')
  const row = `[...document.querySelectorAll('#header-rows .track')].at(-1)`
  const hears = async () => ((await exec('input.status'))[0]?.data?.listening ?? []).map((l) => `${l.name}:${l.hears}`)
  const squashed = await js(`[...document.querySelectorAll('.add-track .btn')].filter((b) => b.scrollWidth > b.clientWidth + 1).map((b) => b.textContent)`)
  check('the add buttons are Audio, Input and Instrument, none squashed', (await js(`[...document.querySelectorAll('.add-track .btn')].map((b) => b.textContent.trim()).join('|')`)) === 'Audio|Input|Instrument' && squashed.length === 0, JSON.stringify(squashed))
  await click('.add-track [data-add="input"]')
  await sleep(900)
  const t = (await project()).tracks.at(-1)
  check('+ Input adds a track that hears input 1 at once, with no other click', JSON.stringify(t.sound_in) === '[1]' && (await hears()).includes(`${t.name}:input 1`) && await js(`${row}.querySelector('.tinst.in.on')?.textContent === 'In 1'`), `${t.name} ${JSON.stringify(t.sound_in)} engine: ${JSON.stringify(await hears())}`)
  check('...and it has no headphones button to press', await js(`!${row}.querySelector('.tbtn.l')`))
  await click('#header-rows .tinst.in', (await js(`document.querySelectorAll('#header-rows .tinst.in').length`)) - 1)
  const items = await menuLines()
  const bars = await js(`[...document.querySelectorAll('#layer .menu button')].filter((b) => /^Input/.test(b.textContent)).map((b) => Math.round(b.querySelector('.lvl')?.getBoundingClientRect().width ?? 0))`)
  check('each input in that menu has a bar for how loud it is just now', bars.length > 1 && bars.every((w) => w >= 30), `${JSON.stringify(bars)} px wide`)
  await menuPick('Inputs 1-2')
  await sleep(400)
  const t2 = (await project()).tracks.at(-1)
  check('the input button\'s menu offers each input and pairs, no "No input" (his word: mute instead), and chooses inputs 1-2', items[0].startsWith('Input 1') && items.some((x) => x.startsWith('Input 2')) && !items.some((x) => /no input/i.test(x)) && JSON.stringify(t2.sound_in) === '[1,2]' && await js(`${row}.querySelector('.tinst.in')?.textContent === 'In 1-2'`), `${items.join(' | ')} -> ${JSON.stringify(t2.sound_in)}`)

  // D-060: the same track takes an instrument from its wrench, from the remembered list, and keeps
  // hearing its input; the instrument shows on the track. (Needs the test instrument, found above.)
  if ((await exec('plugin.list'))[0]?.data?.plugins?.some((p) => p.name === 'Crucible Test Tone')) {
    await trackOptions()
    await menuPick('Crucible Test Tone')
    let loaded = null
    for (let i = 0; i < 40 && !loaded; i++) { await sleep(250); loaded = (await exec('instrument.status'))[0].data.instruments.find((x) => x.track === t.id && x.state === 'loaded') ?? null }
    await sleep(300)
    check('any track takes an instrument from its wrench\'s list, and keeps hearing its input', !!loaded && (await hears()).includes(`${t.name}:inputs 1-2`) && await js(`${row}.querySelector('.tinst.inst span')?.textContent === 'Crucible Test Tone' && !!${row}.querySelector('.tinst.in')`), `${JSON.stringify(loaded)?.slice(0, 120)} ${JSON.stringify(await hears())}`)
    await exec(`instrument.hide #${t.id}`)
    await trackOptions()
    await menuPick('Remove instrument')
    await sleep(400)
  }

  // His word, 2026-12-05: "These errors should go into the Console", not over the window. An input
  // that cannot be heard (here: a rate no shared device runs at) puts one red line in the console,
  // counts it on the Console tab and turns the input button red.
  const driver = (await exec('audio.output'))[0]?.data?.choice?.driver ?? null
  const toasts0 = await js(`document.querySelectorAll('.toast').length`)
  await click('#panel-tabs .tab[data-tab="mixer"]')
  await exec('audio.output --driver shared; project.rate 176400')
  let badge = ''
  for (let i = 0; i < 30 && !badge; i++) { await sleep(200); badge = await js(`document.querySelector('#panel-tabs .tab[data-tab="console"] .badge')?.textContent ?? ''`) }
  const red = await js(`!!${row}.querySelector('.tinst.in.bad')`)
  const toasted = await js(`[...document.querySelectorAll('.toast')].slice(${toasts0}).map((x) => x.textContent).filter((x) => /cannot be heard/.test(x))`)
  await click('#panel-tabs .tab[data-tab="console"]')
  await sleep(300)
  const line = await js(`[...document.querySelectorAll('.console .out .err')].map((x) => x.textContent).filter((x) => x.startsWith('The input cannot be heard')).length`)
  const cleared = await js(`!document.querySelector('#panel-tabs .tab[data-tab="console"] .badge')`)
  check('an input that cannot be heard goes into the console with a count on its tab, no message over the window', +badge >= 1 && red && toasted.length === 0 && line >= 1 && cleared, `badge "${badge}", red ${red}, messages ${JSON.stringify(toasted)}, lines ${line}, cleared ${cleared}`)
  await exec(`project.rate 48000; audio.output --driver ${driver ?? 'auto'}`)
  await sleep(800)

  await trackOptions()
  await menuPick('Remove input')
  await sleep(500)
  check('..."Remove input" in the wrench stops hearing it, leaving a plain track with no Browse button', (await hears()).length === 0 && await js(`!${row}.querySelector('.tinst')`), JSON.stringify(await hears()))
}

// 18c. His word, 2026-12-05: "+ Audio" goes straight to the file browser; a track's wrench has
// "Browse for audio", and each file browsed onto it goes after the last one. The test answers the picker
// with its 44.1 kHz file, so the convert question comes first, as it would for him.
if (cdFile) {
  const convert = async () => {
    for (let i = 0; i < 20 && !(await js(`/Convert/.test(document.querySelector('#layer .dialog h2')?.textContent ?? '')`)); i++) await sleep(150)
    const answers = await js(`[...document.querySelectorAll('#layer footer button')].map((b) => b.textContent)`)
    if (answers.some((b) => b.startsWith('Convert'))) await click('#layer footer button', answers.findIndex((b) => b.startsWith('Convert')))
    await sleep(1500)
  }
  await reset()
  await click('.add-track [data-add="audio"]')
  await sleep(600)
  const opened = (await seen()).commands.some((c) => c.startsWith('ui.pick_files'))
  await convert()
  const t = (await project()).tracks.at(-1)
  const on = async () => (await project()).clips.filter((c) => c.track === t.id).sort((a, b) => a.start - b.start)
  const first = await on()
  check('+ Audio opens the file browser at once, and the file lands on the new track at the start', opened && first.length === 1 && first[0].start === 0, `browser ${opened}, ${first.length} clip(s) on ${t.name}`)
  await trackOptions()
  await menuPick('Browse for audio')
  await convert()
  const two = await on()
  check('"Browse for audio" in the track\'s wrench puts the next file right after the last one', two.length === 2 && two[1].start === two[0].start + two[0].length, JSON.stringify(two.map((c) => [c.start, c.length])))
}

// 18d. His word, 2026-12-05: the top bar, the track list and the bottom panel can be resized with
// the mouse and hidden. Each frame has a grip on its inner edge.
{
  const box = (id) => js(`(() => { const r = document.getElementById(${JSON.stringify(id)}).getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height } })()`)
  const dbl = async (x, y) => { await clickAt(x, y, 60, 1); await clickAt(x, y, 60, 2); await sleep(300) }
  const s0 = await box('headers')
  await drag(s0.x + s0.w - 3, s0.y + 200, s0.x + s0.w + 57, s0.y + 200)
  const s1 = await box('headers')
  check('the track list is made wider by dragging its edge', Math.abs(s1.w - s0.w - 60) <= 3, `${s0.w} -> ${s1.w}`)
  const t0 = await box('topbar')
  await drag(t0.x + 400, t0.y + t0.h - 1, t0.x + 400, t0.y + t0.h + 19)
  const t1 = await box('topbar')
  const big = await js(`document.getElementById('t-play').getBoundingClientRect().height`)
  check('the top bar is made taller by dragging its edge, its buttons with it', t1.h > t0.h + 15 && big > 33, `${t0.h} -> ${t1.h}, Play ${big} px`)
  await dbl(t1.x + 400, t1.y + t1.h - 1)
  const t2 = await box('topbar')
  check('...double-clicking that edge hides the top bar, leaving a strip', t2.h <= 8 && !(await js(`document.getElementById('t-play').offsetParent`)), `${t2.h} px`)
  await clickAt(t2.x + 400, t2.y + t2.h / 2)
  await sleep(300)
  check('...and a click on the strip brings it back', (await box('topbar')).h > 30)
  const s2 = await box('headers')
  await dbl(s2.x + s2.w - 3, s2.y + 200)
  const s3 = await box('headers')
  check('double-clicking the track list\'s edge hides it', s3.w <= 8, `${s3.w} px`)
  await clickAt(s3.x + s3.w / 2, s3.y + 200)
  await sleep(300)
  check('...and a click on the strip brings it back', (await box('headers')).w > 150)
  const p0 = await box('panel')
  await drag(p0.x + 300, p0.y + 1, p0.x + 300, p0.y - 39)
  const p1 = await box('panel')
  check('the bottom panel is made taller by dragging its edge', p1.h > p0.h + 30, `${p0.h} -> ${p1.h}`)
  await dbl(p1.x + 300, p1.y + 1)
  check('...double-clicking that edge hides it, its tabs left', await js(`document.getElementById('panel').classList.contains('collapsed')`))
  await key('b', 'KeyB', 66)
  // Back as they were for the rest of the run.
  await js(`localStorage.removeItem('crucible.frames'); ['--top-zoom', '--header-w', '--panel-h'].forEach((p) => document.documentElement.style.removeProperty(p))`)
}

// 18f. Every size of window (his word, 2026-12-28: "try window resizing of the app and make sure
// things are still interactable and hoverable"). His top bar, made as tall as it went, had squeezed
// the project's name to nothing and pushed Settings out of a full HD window.
{
  const fitCheck = () => js(`(() => {
    const bad = [], seen = { bar: 0, rest: 0 }
    const say = (e) => (e.id ? '#' + e.id : e.className.split(' ').slice(0, 2).join('.')) + ' "' + (e.title || e.textContent).trim().slice(0, 24) + '"'
    for (const e of document.querySelectorAll('#topbar button, #topbar .device, #topbar .field, #panel-tabs button, #headers button, .strip button')) {
      const r = e.getBoundingClientRect(), cs = getComputedStyle(e)
      if (cs.visibility === 'hidden' || e.disabled) continue
      const always = !!e.closest('#topbar, #panel-tabs')
      const x = r.x + r.width / 2, y = r.y + r.height / 2
      // Tracks, strips and their effects scroll: only what is in view now counts. (The drag handles between the
      // parts of the window reach 3 px into them: a button cut in half there is not covered by one.)
      if (!always) { let p = e, hidden = !r.width; while ((p = p.parentElement) && !hidden) { const b = p.getBoundingClientRect(); if (getComputedStyle(p).overflow !== 'visible' && (x < b.left || x > b.right || y < b.top + 3 || y > b.bottom - 3)) hidden = true } if (hidden) continue }
      seen[always ? 'bar' : 'rest']++
      if (r.width < 14 || r.height < 14) { bad.push(say(e) + ' is ' + Math.round(r.width) + 'x' + Math.round(r.height)); continue }
      if (always && (r.left < 0 || r.right > innerWidth + 0.5 || r.top < 0 || r.bottom > innerHeight + 0.5)) { bad.push(say(e) + ' lies outside'); continue }
      const hit = document.elementFromPoint(x, y)
      if (!(hit && (e.contains(hit) || hit.contains(e) && hit.closest('button') === e))) bad.push(say(e) + ' is covered by ' + (hit ? say(hit) : 'nothing'))
    }
    const name = document.querySelector('#proj .name')
    if (name.clientWidth < 20 || (innerWidth >= 900 && name.scrollWidth > name.clientWidth + 1)) bad.push('the project name has ' + name.clientWidth + ' of ' + name.scrollWidth + ' px')
    const tops = [...document.querySelectorAll('#topbar .field .k')].map((e) => Math.round(e.getBoundingClientRect().top))
    if (Math.max(...tops) - Math.min(...tops) > 1) bad.push('the labels in the top bar are not in line: ' + tops)
    const fader = document.querySelector('.strip .fader')?.getBoundingClientRect()
    if (fader && fader.height < 40) bad.push('the faders are ' + Math.round(fader.height) + ' px high')
    const row = document.querySelector('#header-rows .track')?.getBoundingClientRect()
    if (row && Math.abs(row.height - parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--row-h'))) > 1) bad.push('a track is ' + row.height + ' px high, its lane is not')
    const view = document.getElementById('timeline').getBoundingClientRect()
    if (view.width < 240 || view.height < 90) bad.push('the timeline is ' + Math.round(view.width) + 'x' + Math.round(view.height))
    return { bad, seen, size: innerWidth + 'x' + innerHeight, zoom: document.documentElement.style.getPropertyValue('--top-zoom'), tight: document.getElementById('topbar').dataset.tight }
  })()`)
  /** The pointer over each thing in the top bar and on the first track: it must notice. */
  const hovers = async () => {
    const out: string[] = []
    for (const sel of ['#proj', '#t-start', '#t-play', '#t-rec', '#t-loop', '#t-metro', '#f-tempo', '#device', '#gear', '#header-rows .tbtn.opt', '#header-rows .tbtn.m', '#panel-tabs button']) {
      const r = await rectOf(sel)
      if (!r) { out.push(`${sel} is gone`); continue }
      await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: r.cx, y: r.cy })
      if (!(await js(`document.querySelector(${JSON.stringify(sel)}).matches(':hover')`))) out.push(sel)
    }
    return out
  }
  /** Settings and a track's menu open, fit and close; Play plays and Stop stops. */
  const works = async () => {
    const out: string[] = []
    for (const [what, sel] of [['Settings', '#gear'], ['a wrench menu', '#header-rows .tbtn.opt'], ['the project menu', '#proj'], ['Audio settings', '#device']]) {
      await click(sel)
      await sleep(250)
      const problems = await layerOpen() ? await popupProblems() : ['did not open']
      if (problems.length) out.push(`${what}: ${problems[0]}`)
      await escape()
      if (await layerOpen()) out.push(`${what} stays open`)
    }
    return out
  }
  const say = (r: any) => `${r.size}, bar at ${r.zoom}${r.tight === '0' ? '' : `, tight ${r.tight}`}, ${r.seen.bar} + ${r.seen.rest} controls${r.bad.length ? ': ' + r.bad.slice(0, 4).join('; ') : ''}`
  // The busiest track there is: an input, an instrument with its keyboard button, and the wrench.
  await exec('track.add Resize --input 1; instrument.set Resize "Crucible Test Tone"')
  await js(`window.__crucible.run('project.info', { quiet: true })`)
  // A size over the limit, as remembered on his computer, is what the window begins with here.
  const tall = async (z: number) => { await js(`(() => { document.documentElement.style.setProperty('--top-zoom', '1') })()`); const t = await rectOf('#topbar'); await drag(t.x + t.w * 0.55, t.y + t.h - 1, t.x + t.w * 0.55, t.y + t.h - 1 + t.h * (z - 1)) }
  // The smallest it can be made by hand (tauri.conf.json: 800 x 520 inside its frame), half a full HD
  // screen, and up. The call goes under the smallest size, which a hand cannot.
  const frame = await js(`[outerWidth - innerWidth, outerHeight - innerHeight]`), small = [String(800 + frame[0]), String(520 + frame[1])]
  for (const [w, h] of [[+small[0], +small[1]], [960, 1040], [1150, 720], [1300, 800], [1700, 950]]) {
    const real = (await tool('size-window', '--pid', appPid, String(w), String(h))).trim()
    await sleep(350)
    const f = await fitCheck(), hov = await hovers(), wrk = await works()
    check(`the window made ${w}x${h}${String(w) === small[0] ? ' (its smallest)' : ''}: all of it in place, under the pointer and working`, !f.bad.length && !hov.length && !wrk.length, `${real} px; ${say(f)}${hov.length ? `; not hovered: ${hov}` : ''}${wrk.length ? `; ${wrk.join('; ')}` : ''}`)
  }
  // Play, and a second press at the same place to stop, in the smallest window: Peak and the count of dropouts
  // must not push the buttons along. The second press hit Record, and a take began.
  {
    await tool('size-window', '--pid', appPid, ...small)
    const was = await js(`window.__crucible.state().project.name`), id = (await project()).next_clip_id
    await js(`window.__crucible.run('project.rename "My evening song"; clip.add Resize 0 16; note.add #${id} 60 0 16', { quiet: true }).then(() => { window.__crucible.tp.pos = 0; window.__crucible.changed() })`)
    await sleep(350)
    const lefts = () => js(`[...document.querySelectorAll('.transport .btn')].map((b) => b.getBoundingClientRect().left)`)
    const still = (a: number[], b: number[]) => a.every((x, i) => Math.abs(x - b[i]) <= 1)
    const rest = await lefts(), play = await rectOf('#t-play')
    await clickAt(play.cx, play.cy)
    for (let i = 0; i < 40 && (await js(`document.getElementById('peak').textContent`)) === '—'; i++) await sleep(50)
    const peak = await js(`document.getElementById('peak').textContent`), loud = await lefts()
    const count = async (n: number) => { await js(`(() => { Object.defineProperty(window.__crucible.tp, 'dropouts', { get: () => ${n}, set() {}, configurable: true }) })()`); await sleep(150); return lefts() }
    const others = [await count(1), await count(123)], pill = await js(`(() => { const t = document.createRange(); t.selectNodeContents(document.getElementById('xruns')); return t.getBoundingClientRect().right - document.getElementById('device').getBoundingClientRect().right })()`)
    const late = await count(17), drops = await js(`(() => { const x = document.getElementById('xruns'), t = document.createRange(); t.selectNodeContents(x); const r = t.getBoundingClientRect(), g = document.getElementById('gear').getBoundingClientRect(); return { right: r.right, gear: g.left, out: g.right - innerWidth, title: x.title } })()`)
    await clickAt(play.cx, play.cy)
    await sleep(500)
    const s = await status()
    await js(`(() => { delete window.__crucible.tp.dropouts; window.__crucible.tp.dropouts = 0 })()`)
    if (s.playing) await exec('transport.stop')
    check('the transport buttons stand still while Peak counts and dropouts are shown, and a second click on Play stops', peak !== '—' && still(rest, loud) && still(rest, late) && others.every((l) => still(rest, l)) && pill <= 0 && drops.right <= drops.gear && drops.out <= 0 && /17 dropouts/.test(drops.title) && !s.playing && !s.recording, `Play at ${rest[1]}, ${loud[1]} with Peak ${peak}, ${others[0][1]} with 1 dropout, ${others[1][1]} with 123 (${pill.toFixed(1)} px past the pill's edge), ${late[1]} with 17 (to ${Math.round(drops.right)}, the gear from ${Math.round(drops.gear)}); then ${s.recording ? 'recording' : s.playing ? 'playing' : 'stopped'}`)
    await js(`window.__crucible.run('clip.remove #${id}; project.rename "${was}"', { quiet: true })`)
  }
  await tool('size-window', '--pid', appPid, 'maximize')
  await sleep(400)
  const full = await fitCheck(), fullHover = await hovers(), fullWorks = await works()
  check('...and maximised', !full.bad.length && !fullHover.length && !fullWorks.length, say(full) + fullHover + fullWorks)
  // The top bar pulled as far as it goes, there and in the smallest window.
  await tall(3)
  const big = await fitCheck()
  await tool('size-window', '--pid', appPid, ...small)
  await sleep(350)
  const bigSmall = await fitCheck(), bigHover = await hovers()
  check('the top bar pulled as tall as it goes still fits: maximised, and in the smallest window', Number(big.zoom) <= 1.4 && !big.bad.length && !bigSmall.bad.length && !bigHover.length, `${say(big)} | ${say(bigSmall)}${bigHover}`)
  // Every layout in that window, then screens this computer does not have.
  const layouts: string[] = []
  for (let i = 0; i < 5; i++) { await key('l', 'KeyL', 76, 10); await sleep(250); const f = await fitCheck(); if (f.bad.length) layouts.push(`${await js(`document.documentElement.dataset.layout`)}: ${say(f)}`) }
  check('all five layouts fit the smallest window', !layouts.length, layouts.join(' | '))
  // The piano roll in each, with the bottom panel (or the side one) as small as a hand can make it.
  const slim: string[] = [], strip = (await project()).next_clip_id
  await js(`window.__crucible.run('clip.add Resize 0 64; clip.rename #${strip} "Keys take 3, the slow one with the long ending"; note.add ${strip} 60 0 1; note.add ${strip} 64 1 1', { quiet: true })`)
  /** What of the roll cannot be reached. */
  const rollFits = () => js(`(() => {
    const cv = document.querySelector('#panel-body .roll canvas'), r = cv.getBoundingClientRect(), v = JSON.parse(cv.dataset.view), out = [], bar = document.querySelector('.roll .toolbar').getBoundingClientRect()
    const under = (x, y, e) => { const h = document.elementFromPoint(x, y); return !!h && (h === e || e.contains(h)) }
    const rows = Math.round((r.height - v.rul - v.vel - v.bar) / v.row), body = document.querySelector('#panel-body').getBoundingClientRect()
    if (r.right > body.right + 1) out.push('its last ' + Math.round(r.right - body.right) + ' pixels')
    if (document.documentElement.dataset.layout !== 'side') for (const t of document.querySelectorAll('#panel-tabs .tab')) { const words = document.createRange(); words.selectNodeContents(t); if (words.getBoundingClientRect().height > 26) out.push('the tab ' + t.textContent + ' in one line') }
    if (!v.bar || !under(r.x + r.width / 2, r.bottom - 5, cv)) out.push('the scroll bar')
    if (!under(r.x + r.width / 2, r.y + v.rul / 2, cv)) out.push('the ruler')
    if (rows < 3 || !under(r.x + r.width / 2, r.y + v.rul + v.row / 2, cv) || !under(r.x + 20, r.y + v.rul + (rows - 0.5) * v.row, cv)) out.push(rows + ' rows')
    for (const b of document.querySelectorAll('.roll .toolbar button')) { const q = b.getBoundingClientRect(); if (q.width < 16 || q.bottom > bar.bottom + 1 || q.right > bar.right + 1 || !under(q.x + q.width / 2, q.y + q.height / 2, b)) out.push('the button ' + (b.textContent.trim() || b.dataset.t)) }
    return out
  })()`)
  for (let i = 0; i < 5; i++) {
    await key('l', 'KeyL', 76, 10)
    await js(`(() => { const s = document.documentElement.style; s.setProperty('--panel-h', '120px'); s.setProperty('--side-w', '320px') })()`)
    await rollOpen(strip)
    await sleep(250)
    const bad: string[] = await rollFits(), now = await js(`document.documentElement.dataset.layout`)
    // Its words about the mouse are the longest of all: they made the whole page wider than the window.
    const page = await fitCheck(), wide = await js(`document.getElementById('app').scrollWidth - innerWidth`)
    if (wide > 0) bad.push(`the page is ${wide} px wider than the window`)
    bad.push(...page.bad)
    if (bad.length) slim.push(`${now}: ${bad.join(', ')}`)
    if (now !== 'side') continue
    // At the side it is as wide as it comes, in a window as large as most: a long name pushed the buttons out.
    await js(`document.documentElement.style.removeProperty('--side-w')`)
    await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 870, deviceScaleFactor: 1, mobile: false })
    await sleep(300)
    const roomy: string[] = await rollFits()
    if (roomy.length) slim.push(`side, 1440x870: ${roomy.join(', ')}`)
    await send('Emulation.clearDeviceMetricsOverride')
  }
  await js(`(() => { const s = document.documentElement.style; s.removeProperty('--panel-h'); s.removeProperty('--side-w') })()`)
  await tab('mixer')
  check('the piano roll can be used at the smallest panel, in every layout', !slim.length, slim.join(' | '))
  const screens: string[] = []
  for (const [w, h, scale] of [[800, 520, 2], [1024, 600, 1], [1280, 672, 1.5], [1536, 816, 1.25], [1920, 1032, 1], [2560, 1392, 1], [3840, 2112, 1]]) {
    await send('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: scale, mobile: false })
    await sleep(300)
    const f = await fitCheck(), hov = await hovers()
    if (f.bad.length || hov.length) screens.push(say(f) + hov)
  }
  await send('Emulation.clearDeviceMetricsOverride')
  check('from a small laptop\'s screen to 4K, everything is in place and under the pointer', !screens.length, screens.join(' | '))
  // A long device name and a long project name together.
  await tool('size-window', '--pid', appPid, '1440', '900')
  await sleep(350)
  // Settings, Appearance, Interface size: the web view's own zoom.
  const w0 = await js('innerWidth')
  await click('#gear')
  await click('.settings nav button', await js(`[...document.querySelectorAll('.settings nav button')].findIndex((b) => /Appearance/.test(b.textContent))`))
  await click('.settings [data-size="80"]')
  await sleep(600)
  const w1 = await js('innerWidth'), smaller = await fitCheck()
  await js(`document.querySelector('.settings [data-size="125"]').click()`)
  await sleep(600)
  const w2 = await js('innerWidth')
  await js(`document.querySelector('.settings [data-size="100"]').click()`)
  await sleep(600)
  const w3 = await js('innerWidth')
  check('Interface size makes all of it smaller or bigger, and 100% is as before', Math.abs(w1 / w0 - 1.25) < 0.02 && Math.abs(w2 / w0 - 0.8) < 0.02 && w3 === w0 && smaller.bad.every((b: string) => /covered/.test(b)), `${w0} px wide, ${w1} at 80%, ${w2} at 125%, ${w3} again`)
  await escape()
  // The smallest window at 110% and 125%: the buffer sizes stood out of the box (random hand, 723).
  const wide: string[] = [], had = await js(`document.documentElement.dataset.layout`)
  for (const layout of ['studio', 'compact', 'touch', 'side', 'mixing']) {
    for (const [w, h] of [[800, 520], [727, 473], [640, 416]]) {
      await send('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: 1, mobile: false })
      await js(`document.documentElement.dataset.layout = '${layout}'; 1`)
      await js(`document.getElementById('gear').click(); 1`)
      await sleep(300)
      for (let i = 0; i < pages.length; i++) {
        await js(`document.querySelectorAll('.settings nav button')[${i}].click(); 1`)
        await sleep(i ? 100 : 500)
        wide.push(...(await popupProblems()).map((p: string) => `${layout}, ${w} px, ${pages[i]}: ${p}`))
      }
      await escape()
      await key('E', 'KeyE', 69, 10)
      await sleep(300)
      wide.push(...(await layerOpen() ? await popupProblems() : ['did not open']).map((p: string) => `${layout}, ${w} px, Export: ${p}`))
      await escape()
    }
  }
  await js(`document.documentElement.dataset.layout = ${JSON.stringify(had)}; 1`)
  await send('Emulation.clearDeviceMetricsOverride')
  await sleep(300)
  check('Settings and Export fit the smallest window, in every layout and interface size', !wide.length, wide.slice(0, 3).join(' | '))
  await exec('track.remove Resize')
  await js(`window.__crucible.run('project.info', { quiet: true })`)
}

// 18e. Found by breaking it on purpose (his word, 2026-12-22: "try to break stuff ... try to create
// chaos and see how it handles it"). What a random hand finds (gui-chaos.ts) ends up here as well.
if (cdFile) {
  const soon = async (f: () => any, ok: (v: any) => boolean = Boolean, tries = 40) => { let v = await f(); for (let i = 0; i < tries && !ok(v); i++) { await sleep(100); v = await f() } return v }
  const title = () => js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)
  const told = () => js(`[...document.querySelectorAll('#toasts .toast')].map((t) => t.textContent).join(' | ')`)
  const text = (sel: string) => js(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); return (e?.matches('input') ? e.value : e?.textContent) ?? '' })()`)
  const answer = async (starts: string) => click('#layer footer button', await js(`[...document.querySelectorAll('#layer footer button')].findIndex((b) => b.textContent.startsWith(${JSON.stringify(starts)}))`))
  /** One key event, without the pause a finger makes. `more`: 2 for Ctrl, autoRepeat for a held key. */
  const stroke = (type: string, k: string, code: string, vk: number, more = {}) => send('Input.dispatchKeyEvent', { type, key: k, code, windowsVirtualKeyCode: vk, ...more })
  const typeOver = async (sel: string, s: string) => { await click(sel); await key('a', 'KeyA', 65, 2); await send('Input.insertText', { text: s }) }
  const gain = async () => (await project()).tracks[0].gain_db

  await typeInConsole(`project.new --discard; project.rate 44100; track.add Gtr; clip.place Gtr 0 "${cdFile}"`)
  await key('Home', 'Home', 36)

  // Menus: "Sizing of some menu items as a little large" (his word, 2026-12-22).
  await trackOptions()
  const tall = await js(`Math.max(...[...document.querySelectorAll('#layer .menu button')].map((b) => b.getBoundingClientRect().height))`)
  check('a menu\'s lines are small: 26 px at most', tall > 14 && tall <= 26, `${tall} px`)
  await escape()

  await click('#header-rows .track .tname')
  await key('F2', 'F2', 113)
  await key('a', 'KeyA', 65, 2)
  await send('Input.insertText', { text: '--- Drums ---' })
  await key('Enter', 'Enter', 13, 0, '\r')
  await done()
  check('a track can be called "--- Drums ---"', (await project()).tracks[0].name === '--- Drums ---', (await project()).tracks[0].name)

  // Ctrl+S did nothing while the cursor was in a text box on the page.
  await click('#header-rows .track .tname')
  await key('F2', 'F2', 113)
  await key('a', 'KeyA', 65, 2)
  await send('Input.insertText', { text: 'Saved name' })
  await key('s', 'KeyS', 83, 2)
  const saving = await soon(title, (t) => /^Save project/.test(t))
  check('Ctrl+S in the middle of typing a name takes the name and saves', /^Save project/.test(saving) && (await project()).tracks[0].name === 'Saved name', `${(await project()).tracks[0].name}, "${saving}"`)
  await escape()

  // A long menu opened near the lower edge of a small window ended below it.
  await send('Emulation.setDeviceMetricsOverride', { width: 1024, height: 520, deviceScaleFactor: 0, mobile: false })
  await sleep(300)
  await rightClick('#header-rows .track .tname')
  await sleep(400)
  const menuAt = await js(`(() => { const r = document.querySelector('#layer .menu')?.getBoundingClientRect(); return r ? [r.top, r.bottom, innerHeight] : [] })()`)
  check('a long menu fits a small window', menuAt.length === 3 && menuAt[0] >= 0 && menuAt[1] <= menuAt[2] && (await popupProblems()).length === 0, `from ${menuAt[0]} to ${menuAt[1]} of ${menuAt[2]} px`)
  await send('Emulation.clearDeviceMetricsOverride')
  check('...and closes when the window changes size', await soon(async () => !(await layerOpen())))
  await sleep(300)

  // The list of instruments came up between the press on the tempo and its release: the text box
  // behind it never closed, and the page showed nothing new from then on.
  const beat = await rectOf('#f-tempo')
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: beat.cx, y: beat.cy })
  await mouse('mousePressed', beat.cx, beat.cy)
  await js(`document.querySelector('.add-track [data-add="instrument"]').click()`)
  await soon(layerOpen)
  await mouse('mouseReleased', beat.cx, beat.cy)
  await sleep(200)
  await escape()
  await js(`window.__crucible.run('track.mute 1 --state on', { quiet: true })`)
  check('a dialog that comes up during a click leaves the page alive', await soon(() => js(`document.querySelectorAll('#header-rows .track').length === 2 && !!document.querySelector('#header-rows .tbtn.m.on')`)), await js(`document.querySelectorAll('#header-rows .track').length + ' tracks on screen'`))
  await typeInConsole('track.mute 1 --state off; track.remove 2')

  // Play and Stop, by a hand in a hurry.
  await click('#timeline')
  await stroke('keyDown', ' ', 'Space', 32)
  // Fourteen in all: if each counted, the song would end stopped.
  for (let i = 0; i < 13; i++) { await stroke('keyDown', ' ', 'Space', 32, { autoRepeat: true }); await sleep(30) }
  await stroke('keyUp', ' ', 'Space', 32)
  await soon(status, (s) => s.playing, 20)
  await sleep(300)
  check('Space held down starts the song once', (await status()).playing === true)
  await key(' ', 'Space', 32)
  check('...and pressed again stops it', !(await soon(status, (s) => !s.playing)).playing)
  const play = await rectOf('#t-play')
  for (let i = 0; i < 2; i++) { await clickAt(play.cx, play.cy, 20); await sleep(30) }
  await sleep(1500)
  check('Play and a Stop right after it leave the song stopped, on screen too', !(await status()).playing && !(await js(`window.__crucible.tp.playing`)))
  await typeInConsole('transport.play')
  const lit = await soon(() => js(`window.__crucible.tp.playing`))
  const p0 = await js(`window.__crucible.tp.pos`)
  await sleep(400)
  check('a song started from the console shows as playing, its playhead moving', lit && (await js(`window.__crucible.tp.pos`)) > p0)
  // The list of devices takes up to three seconds: Stop waited behind it.
  await click('#gear')
  let slowest = 0
  for (let i = 0; i < 8; i++) { const t0 = Date.now(); await status(); slowest = Math.max(slowest, Date.now() - t0); await sleep(50) }
  check('opening Settings while the song plays does not hold up the engine', slowest < 500, `${slowest} ms at most`)
  await escape()
  if ((await status()).playing) await key(' ', 'Space', 32)
  await soon(status, (s) => !s.playing)
  await key('Home', 'Home', 36)

  // Drags taken back, or not meant as drags.
  const box = await rectOf('#timeline'), high = await js(`parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--row-h')) || 72`), now = await view()
  const at = (beat: number) => box.x + beat * now.ppb - now.x, strip = box.y + 30 + 11, body = box.y + 30 + high / 2 + 10
  const c0 = (await project()).clips[0], len = c0.length / PPQ
  const mid = async (x: number, y: number) => send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, button: 'left', buttons: 1 })
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: at(1), y: strip })
  await mouse('mousePressed', at(1), strip)
  for (let i = 1; i <= 6; i++) { await mid(at(1 + i / 2), strip); await sleep(15) }
  await escape()
  await mid(at(5), strip)
  await mouse('mouseReleased', at(5), strip)
  await sleep(300)
  check('Escape in the middle of a drag leaves the clip where it was', (await project()).clips[0].start === c0.start, `start ${(await project()).clips[0].start}`)
  // An end off the grid: a 3 px drag that counted would snap it to beat 4.
  await typeInConsole('clip.trim #1 --end 3.9')
  const c1 = (await project()).clips[0]
  await drag(at(3.9) - 2, body, at(3.9) - 5, body)
  check('a click on a clip\'s edge with an unsteady hand (3 px) trims nothing', c1.length !== c0.length && (await project()).clips[0].length === c1.length, `${c1.length / PPQ} to ${(await project()).clips[0].length / PPQ} beats`)

  // Escape puts back what was selected, marked and in view before the press (D-061).
  const uiNow = (what: string) => js(`(() => { const v = window.__crucible.ui.${what}; return JSON.stringify(v instanceof Set ? [...v] : v) })()`)
  const empty = box.y + 30 + high * 1.5
  /** Press, move, Escape while still moving, let go. What `mid` was just before Escape. */
  const takeBack = async (x0: number, y0: number, x1: number, y1: number, mid = 'scrollX', modifiers = 0) => {
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: x0, y: y0, modifiers })
    await mouse('mousePressed', x0, y0, { modifiers })
    for (let i = 1; i <= 6; i++) { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: x0 + (x1 - x0) * i / 6, y: y0 + (y1 - y0) * i / 6, button: 'left', buttons: 1, modifiers }); await sleep(20) }
    const was = await uiNow(mid)
    await escape()
    await mouse('mouseReleased', x1, y1, { modifiers })
    await sleep(250)
    return was
  }
  await clickAt(at(1), strip)
  const chosen = await uiNow('selClips')
  const during = await takeBack(at(0.5), empty, at(3), box.y + 40, 'selClips')
  check('a rubber band taken back with Escape leaves the clips that were selected', chosen === '[1]' && (await uiNow('selClips')) === chosen, `${chosen}, ${during} during, ${await uiNow('selClips')} after`)
  await drag(at(0.5), body, at(2.5), body)
  const markedPart = await uiNow('range')
  await takeBack(at(0.5), empty, at(3), empty)
  check('...and the part that was marked', markedPart !== 'null' && (await uiNow('range')) === markedPart, `${markedPart}, then ${await uiNow('range')}`)
  await typeInConsole('project.end 400')
  const viewed = await uiNow('scrollX'), panned = await takeBack(at(3), empty, at(3) - 150, empty, 'scrollX', 2)
  check('...and a view dragged away is back where it was', panned !== viewed && (await uiNow('scrollX')) === viewed, `${viewed}, ${panned} during, ${await uiNow('scrollX')} after`)
  await typeInConsole('project.end 0')

  // Faders past their ends.
  await typeInConsole('track.gain #1 20')
  const slider = await rectOf('#header-rows .hfader')
  await drag(slider.cx, slider.cy, slider.cx - 6, slider.cy)
  const less = await gain()
  check('a level typed above the fader\'s top (+20 dB) changes a little for a small drag', less > 14 && less < 20, `${less} dB`)
  await typeInConsole('track.gain #1 -90')
  await wheel(slider.cx, slider.cy, 100)
  await sleep(700)
  check('turning the wheel down on a silent track leaves it silent', (await gain()) <= -90, `${await gain()} dB`)
  await typeInConsole('track.gain #1 -3.25')
  const num = await rectOf('#header-rows .knob-num.gain')
  await takeBack(num.cx, num.cy, num.cx, num.cy - 40)
  check('a level dragged and taken back with Escape is exactly what it was (-3.25 dB)', (await gain()) === -3.25, `${await gain()} dB`)
  await typeInConsole('track.gain #1 0')

  // Ctrl+D twice before the first copy is there.
  await clickAt(at(1), strip)
  for (let i = 0; i < 2; i++) for (const type of ['keyDown', 'keyUp']) await stroke(type, 'd', 'KeyD', 68, { modifiers: 2 })
  await done()
  await sleep(400)
  const copies = (await project()).clips.filter((c) => c.track === 1).sort((a, b) => a.start - b.start)
  check('Ctrl+D twice in a hurry makes two copies, one after the other', copies.length === 3 && copies.every((c, i) => i === 0 || c.start >= copies[i - 1].start + copies[i - 1].length), JSON.stringify(copies.map((c) => [c.start / PPQ, c.length / PPQ])))

  // Files dropped on the window.
  const panel = await rectOf('#panel'), rowsNow = (await project()).tracks.length, head = Math.round((await js(`window.__crucible.tp.pos`)) * PPQ)
  await drop([cdFile], panel.cx, panel.cy)
  const more = await soon(project, (p) => p.tracks.length > rowsNow && p.clips.length === 4)
  check('a file dropped outside the tracks gets a track of its own, at the playhead', more.tracks.length === rowsNow + 1 && more.clips.at(-1).track === more.tracks.at(-1).id && Math.abs(more.clips.at(-1).start - head) <= 1, JSON.stringify([more.tracks.length, more.clips.at(-1)?.start, head]))
  const broken = join(dirname(cdFile), 'broken.wav')
  writeFileSync(broken, 'this is no sound file')
  await drop([broken], box.cx, box.cy)
  const why = await soon(told, (t) => /could not be imported/.test(t))
  check('a broken file is refused by name, with the reason, and leaves no empty track behind', /broken\.wav/.test(why) && (await project()).tracks.length === rowsNow + 1, why.slice(-200))

  // Export: the place to save in Windows' own window; a taken name; stopping half-way.
  const picked = join(saveRoot, 'Picked name.wav'), openExport = async () => { await key('E', 'KeyE', 69, 10); await soon(title, (t) => t === 'Export') }
  await openExport()
  await click('#layer [data-browse]')
  const filled = await soon(() => text('#layer [data-file]'), (v) => v === picked)
  check('Export\'s Browse opens the system\'s "save as" window and fills in what was chosen there', filled === picked, filled)
  let out = false
  for (let i = 0; i < 12; i++) { await stroke('keyDown', 'Tab', 'Tab', 9); await stroke('keyUp', 'Tab', 'Tab', 9); out ||= await js(`!!document.activeElement?.closest('#app')`) }
  check('Tab stays in an open dialog and never reaches a button behind it', !out)
  await click('#layer [data-go]')
  await soon(layerOpen, (v) => !v, 100)
  check('Export writes that file', existsSync(picked) && statSync(picked).size > 100_000 && /Exported/.test(await told()), await told())
  const written = existsSync(picked) ? statSync(picked).mtimeMs : 0
  await openExport()
  await typeOver('#layer [data-file]', picked)
  await key('Enter', 'Enter', 13, 0, '\r')
  const taken = await soon(() => text('#layer [data-say]'), (t) => /already there/.test(t))
  check('a name that is taken is asked about before anything is written', /already there/.test(taken) && /Replace it/.test(await text('#layer [data-go]')) && statSync(picked).mtimeMs === written, taken)
  await click('#layer [data-go]')
  await soon(layerOpen, (v) => !v, 100)
  check('...and "Replace it" replaces it', !(await layerOpen()) && statSync(picked).mtimeMs > written)
  await typeInConsole('project.end 2000')
  await openExport()
  await click('#layer [data-g="fmt"] [data-v="mp3"]')
  await typeOver('#layer [data-file]', join(saveRoot, 'Stopped.mp3'))
  await key('Enter', 'Enter', 13, 0, '\r')
  const pct = await soon(() => text('#layer .pct'), (t) => /\d+ ?%/.test(t))
  await escape()
  const stays = await layerOpen()
  // F9 while the export holds the engine: the moment is marked now, not when it ends.
  await key('F9', 'F9', 120)
  const markTold = await soon(told, (t) => /Marked in the log/.test(t), 20)
  const markLine = () => { try { return readFileSync(logFile, 'utf8').split('\n').find((l) => / MARK /.test(l) && /busy for [\d.]+ s with: project\.export/.test(l)) ?? '' } catch { return '' } }
  const marking = await soon(async () => markLine(), Boolean, 20)
  const exporting = await layerOpen() && /\d+ ?%|ring out/.test(await text('#layer .pct'))
  check('F9 during an export marks the moment in the log at once', /Marked in the log/.test(markTold) && !!marking && exporting, marking.slice(0, 160) || markTold.slice(-120))
  await click('#layer [data-stop]')
  const end = await soon(() => text('#layer [data-say]'), (t) => /No file was written/.test(t))
  check('a long export says how far it is, Escape does not hide it, and Cancel stops it with no file left behind', /\d+ ?%/.test(pct) && stays && /No file was written/.test(end) && !readdirSync(saveRoot).some((f) => /Stopped/.test(f)), `"${pct}", then "${end}"`)
  await escape()
  await typeInConsole('project.end 0')

  // The browser's own keys, from inside a text field.
  await js(`window.__stay = 1; addEventListener('keydown', (e) => { (window.__keys ??= []).push(e.key + (e.defaultPrevented ? ' held back' : '')) }, true)`)
  await tab('console')
  await click('.console input')
  await key('F5', 'F5', 116)
  await sleep(500)
  const stay = await js(`window.__stay ?? 0`), keys = await js(`window.__keys ?? []`)
  await key('F9', 'F9', 120)
  const marked = await title()
  await escape()
  check('F5 in the console does not load the window afresh, and F9 marks the moment from there too', stay === 1 && keys[0] === 'F5 held back' && /Marked/.test(marked), `${JSON.stringify(keys)} "${marked}"`)
  await click('.console input')
  await click('#header-rows .track .tname')
  await js(`window.__crucible.changed()`)
  await sleep(150)
  check('a click elsewhere takes the keys out of the console\'s box, also after the next redraw', !(await js(`document.activeElement?.matches('.console input')`)))
  await tab('mixer')

  // The piano roll: Del means the note, never the clip that holds it.
  const id = (await project()).next_clip_id, row = (await project()).tracks.length
  await typeInConsole(`track.add Keys; clip.add Keys 0 4; note.add ${id} 60 0 1; note.add ${id} 64 1 1`)
  const keyRow = box.y + 30 + high * (row + 0.5)
  await clickAt(at(3.5), keyRow, 60, 1)
  await clickAt(at(3.5), keyRow, 60, 2)
  await sleep(400) // the panel slides in
  const roll = await rollNow(), noteAt = roll.at
  const notes = async () => (await project()).clips.find((c) => c.id === id)?.content.notes.map((n) => n.pitch).join() ?? 'the clip is gone'
  await clickAt(...noteAt(62, 3.4))
  await key('Delete', 'Delete', 46)
  await done()
  check('Del in the piano roll with no note chosen deletes nothing, and says so', (await notes()) === '60,64' && /No note is selected/.test(await told()), await notes())
  await clickAt(...noteAt(64, 1.4))
  // A press elsewhere (the position in the top bar) leaves the keys with the piano roll.
  await click('.position')
  await key('Delete', 'Delete', 46)
  await done()
  check('...and with one chosen, that note, also after a click elsewhere in the window', (await notes()) === '60', await notes())
  await rollChecks(id, at, keyRow)

  // What an instrument plays is on its track ("a quick highlight or preview of what input it's on,
  // and what item in the VST's library is playing", his word, 2026-12-22), and a take is left alone.
  if ((await exec('plugin.list'))[0]?.data?.plugins?.some((p) => p.name === 'Crucible Test Tone')) {
    await typeInConsole('instrument.set Keys "Crucible Test Tone"')
    const sound = await soon(() => js(`[...document.querySelectorAll('#header-rows .tinst.inst em')].at(-1)?.textContent ?? ''`), Boolean, 80)
    check('the track shows the name of the sound its instrument has chosen', sound === 'Soft Piano', sound || 'nothing')
    const seen = await js(`(() => { const e = [...document.querySelectorAll('#header-rows .tinst.inst em')].at(-1); if (!e) return []; const r = e.getBoundingClientRect(), b = e.closest('.tinst').getBoundingClientRect(); return [Math.round(r.width), e.scrollWidth - e.clientWidth, Math.round(b.right - r.right)] })()`)
    check('...in full: without room for both, the plugin\'s name gives way', seen[0] > 30 && seen[1] <= 1 && seen[2] >= 0, `${seen[0]} px wide, ${seen[1]} px cut`)
    await click('#t-rec')
    const rec = await soon(status, (s) => !!s.recording)
    const t0 = Date.now()
    await clickAt(at(12), box.y + 12)
    await sleep(600)
    const later = await status(), beats = (Date.now() - t0) / 500
    check('a click on the ruler during a take leaves the take and the playhead alone', !!rec.recording && !!later.recording && Math.abs(later.beat - rec.beat - beats) < 1 && Math.abs((await js(`window.__crucible.tp.pos`)) - later.beat) < 1, `beat ${rec.beat?.toFixed(2)} to ${later.beat?.toFixed(2)}, ${beats.toFixed(2)} beats later`)
    // The same during a take, with a click on a note of the roll: a key pressed in the window is recorded.
    await rollOpen(id)
    const one = (await rollNow()).at(60, 0.5)
    await clickAt(...one)
    await sleep(500)
    const inTake = (await status()).recording?.notes, clips = (await project()).clips.length
    await click('#t-rec')
    await soon(status, (s) => !s.playing)
    /** The loudest instrument's level, null when all are silent. */
    const level = async (): Promise<number | null> => (await exec('instrument.status'))[0].data.instruments.map((i) => i.peak?.[0]).filter((p) => typeof p === 'number').sort((a, b) => b - a)[0] ?? null
    const still = await soon(level, (v) => v === null, 80)
    const taken = (await project()).clips.length
    await clickAt(...(await rollNow()).at(60, 0.5))
    const loud = await soon(level, (v) => v !== null, 20)
    check('a click on a note is heard, and none of it lands in a take that runs', still === null && typeof loud === 'number' && loud > -60 && inTake === 0 && taken === clips, `${still ?? 'silent'} before, ${loud?.toFixed(1) ?? 'silent'} dB at the click; in the take ${inTake} notes, ${taken - clips} clips more after it`)
    await tab('mixer')
    await exec('instrument.hide Keys')
  }

  // Settings, Project: one field after the other, with Tab.
  await click('#gear')
  await click('.settings nav button', 1)
  await typeOver('.settings [data-cmd="project.rename"]', 'Chaos')
  await key('Tab', 'Tab', 9)
  await sleep(300)
  await key('Tab', 'Tab', 9)
  await key('a', 'KeyA', 65, 2)
  await send('Input.insertText', { text: '133' })
  await key('Tab', 'Tab', 9)
  await done()
  const set = await project()
  check('Settings, Project: Tab goes from field to field, and each takes what is typed', set.name === 'Chaos' && set.tempo_bpm === 133, `${set.name}, ${set.tempo_bpm} BPM`)
  await escape()

  // F2 on a track out of view: the list shows it, and every header stays beside its lane.
  const extra = Array.from({ length: 14 }, (_, i) => `Row${i}`)
  await typeInConsole(extra.map((n) => `track.add ${n}`).join('; '))
  const lastId = (await project()).tracks.at(-1).id
  await js(`(() => { document.activeElement?.blur(); const u = window.__crucible.ui; u.selTrack = ${lastId}; u.scrollY = 0; window.__crucible.flush() })()`)
  await key('F2', 'F2', 113)
  await sleep(300)
  const lined = await js(`(() => { const h = document.getElementById('headers'), b = h.getBoundingClientRect(), r = document.querySelector('#header-rows .track[data-id="${lastId}"]').getBoundingClientRect(); return [h.scrollTop, window.__crucible.ui.scrollY, r.top >= b.top && r.bottom <= b.bottom + 1, !!document.querySelector('#header-rows .tname input')] })()`)
  check('F2 on a track out of view scrolls to it, headers and lanes in line', lined[0] === 0 && lined[1] > 0 && lined[2] && lined[3], JSON.stringify(lined))
  // A right-click in that box is the box's own (copy, paste), not the track's menu.
  const kept = await js(`(() => { const i = document.querySelector('#header-rows .tname input'); if (!i) return []; const e = new MouseEvent('contextmenu', { bubbles: true, cancelable: true }); i.dispatchEvent(e); return [e.defaultPrevented, !!document.querySelector('#layer .menu'), document.activeElement === i] })()`)
  check('a right-click in a name box keeps the box, with its own menu for copy and paste', kept.length === 3 && !kept[0] && !kept[1] && kept[2], JSON.stringify(kept))
  await escape()
  await typeInConsole(extra.map((n) => `track.remove ${n}`).join('; '))

  // A project dropped on the window is opened, not imported, after asking about this one.
  const saved = join(saveRoot, 'Test Song', 'Test Song.crucible')
  await drop([saved], box.cx, box.cy)
  const asks = await soon(title, (t) => /Save changes/.test(t))
  if (/Save changes/.test(asks)) await answer('Don')
  const there = await soon(project, (p) => p.name === 'Test Song')
  check('a project dropped on the window opens, after asking about unsaved changes', /Save changes/.test(asks) && there.name === 'Test Song', `"${asks}", then ${there.name}`)

  // Saved by another computer since it was opened here (E5032): Save asks before it replaces theirs.
  if (there.name === 'Test Song') {
    writeFileSync(saved, readFileSync(saved, 'utf8') + '\n')
    await typeInConsole('track.add Late')
    await key('s', 'KeyS', 83, 2)
    const asked = await soon(title, (t) => /Replace the newer/.test(t))
    if (/Replace the newer/.test(asked)) await answer('Replace it')
    await soon(async () => (await pageState()).dirty, (d) => !d)
    check('saving over a version saved elsewhere asks first, and "Replace it" saves', /Replace the newer/.test(asked) && readFileSync(saved, 'utf8').includes('"Late"') && !(await pageState()).dirty, `"${asked}"`)
  }
}

// 18g. The songs opened before, Show in Explorer, and files that are neither WAV, MP3 nor FLAC.
if (cdFile) {
  const soon = async (f: () => any, ok: (v: any) => boolean = Boolean, tries = 50) => { let v = await f(); for (let i = 0; i < tries && !ok(v); i++) { await sleep(100); v = await f() } return v }
  const title = () => js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)
  const told = () => js(`[...document.querySelectorAll('#toasts .toast')].map((t) => t.textContent).join(' | ')`)
  const hush = () => js(`document.getElementById('toasts').replaceChildren()`)
  const answer = async (starts: string) => click('#layer footer button', await js(`[...document.querySelectorAll('#layer footer button')].findIndex((b) => b.textContent.startsWith(${JSON.stringify(starts)}))`))
  /** The project menu, and the songs in it. */
  const recents = async () => { await click('#proj'); return js(`(() => { const all = [...document.querySelector('#layer .menu').children], at = all.findIndex((e) => e.textContent === 'Recent' && e.matches('.head')); return at < 0 ? [] : all.slice(at + 1, all.findIndex((e, i) => i > at && e.matches('hr'))).map((e) => [e.querySelector('span').textContent, e.querySelector('small').textContent]) })()`) }
  /** What Explorer would have marked, since `before`. */
  const shownFile = `${saveRoot}-shown`, forgetShown = () => rmSync(shownFile, { force: true })
  const shown = () => soon(() => { try { return readFileSync(shownFile, 'utf8') } catch { return '' } }, Boolean, 30)
  const dir = join(saveRoot, 'recent'), song = (folder: string, name: string) => join(dir, folder, `${name}.crucible`), LONG = 'A long name '.repeat(9).slice(0, 99) + '!'
  await typeInConsole(`project.new "Drum idea" --discard; project.save "${join(dir, 'Old', 'Songs')}"; project.new "Drum idea" --discard; track.add Kick; project.save "${join(dir, 'Songs')}"`)
  for (const [folder, name] of [['Sketches', LONG], ['Backup', 'Second'], ['Gone', 'Lost take'], ['Last', 'Evening']]) await typeInConsole(`project.new "${name}" --discard; project.save "${join(dir, folder)}"`)
  await sleep(300)
  const list = await recents()
  check('the project menu lists the songs opened before, without the open one', JSON.stringify(list) === JSON.stringify([['Lost take', 'Gone'], ['Second', 'Backup'], [LONG, 'Sketches'], ['Drum idea', 'recent\\Songs'], ['Drum idea', 'Old\\Songs']]), JSON.stringify(list).slice(0, 300))
  await escape()
  // The save box puts a song into a folder of its own name: the one around that says where it is.
  for (const [folder, name] of [['2025/Songs/Slow', 'Slow'], ['2026/Songs/Slow', 'Slow'], ['Album/Fast', 'Fast'], ['Last', 'Evening']]) await typeInConsole(`project.new "${name}" --discard; project.save "${join(dir, folder)}"`)
  await sleep(300)
  const own = (await recents()).slice(0, 3)
  check("...and where each is, not its own name again", JSON.stringify(own) === JSON.stringify([['Fast', 'Album'], ['Slow', '2026\\Songs'], ['Slow', '2025\\Songs']]), JSON.stringify(own))
  await escape()
  // One lies loose beside the folder the other has to itself.
  await exec(`project.recent_remove "${song('2026/Songs/Slow', 'Slow')}"`)
  for (const [folder, name] of [['2025/Songs', 'Slow'], ['Last', 'Evening']]) await typeInConsole(`project.new "${name}" --discard; project.save "${join(dir, folder)}"`)
  await sleep(300)
  const loose = (await recents()).filter((r: string[]) => r[0] === 'Slow')
  check('...also when one is loose beside the folder of the other', JSON.stringify(loose) === JSON.stringify([['Slow', 'Songs'], ['Slow', 'Songs\\Slow']]), JSON.stringify(loose))
  await escape()
  for (const [folder, name] of [['2025/Songs/Slow', 'Slow'], ['2025/Songs', 'Slow'], ['Album/Fast', 'Fast']]) await exec(`project.recent_remove "${song(folder, name)}"`)
  // (Taken off behind the window's back: it asks again when a song opens.)
  await typeInConsole(`project.open "${join(dir, 'Last')}"`)
  await sleep(300)

  await typeInConsole('track.add Unsaved')
  await recents()
  await menuPick('Drum idea')
  const asks = await soon(title, (t) => /Save changes/.test(t))
  if (/Save changes/.test(asks)) await answer('Don')
  const came = await soon(project, (p) => p.name === 'Drum idea')
  check('a click on a recent song asks about unsaved changes, then opens it', /Save changes/.test(asks) && came.name === 'Drum idea' && came.tracks[0]?.name === 'Kick' && (await soon(recents))[0]?.[0] === 'Evening', `"${asks}", then ${came.name}`)
  await escape()

  await send('Emulation.setDeviceMetricsOverride', { width: 800, height: 520, deviceScaleFactor: 0, mobile: false })
  await sleep(300)
  // The long name among the three that show there.
  await typeInConsole(`project.open "${song('Sketches', LONG)}"; project.open "${song('Songs', 'Drum idea')}"`)
  const few = await recents(), room = await js(`(() => { const m = document.querySelector('#layer .menu'), r = m.getBoundingClientRect(); return [r.top, r.bottom, m.scrollHeight - m.clientHeight, r.width] })()`)
  const odd = await popupProblems()
  check('the menu with recent songs fits a window of 800x520', few.length === 3 && few[0][0] === LONG && room[0] >= 0 && room[1] <= 520 && room[2] <= 1 && room[3] < 420 && !odd.length, `${few.length} songs, from ${room[0]} to ${room[1]}, ${room[3]} px wide, ${room[2]} px to scroll${odd.length ? `; ${odd[0]}` : ''}`)
  await escape()
  // The same songs in the Open box, each with an x.
  await key('o', 'KeyO', 79, 2)
  await soon(title, (t) => t === 'Open project')
  const rows = await js(`[...document.querySelectorAll('#layer .recent > div')].map((e) => e.querySelector('b').textContent)`), boxOdd = await popupProblems()
  // The touch layout's lines are higher: the list scrolls there, and the box around it does not as well.
  const was = await js(`document.documentElement.dataset.layout`)
  await js(`document.documentElement.dataset.layout = 'touch'; 1`)
  await sleep(200)
  const bars = await js(`[...document.querySelectorAll('#layer .content, #layer .recent')].map((e) => e.scrollHeight - e.clientHeight)`), touchOdd = await popupProblems()
  check('...in the touch layout too, with one scroll bar and not two', rows.length > 4 && bars[0] <= 1 && bars[1] > 0 && !touchOdd.length, `${rows.length} rows, ${bars.join(' and ')} px to scroll${touchOdd.length ? `; ${touchOdd[0]}` : ''}`)
  await js(`document.documentElement.dataset.layout = ${JSON.stringify(was)}; 1`)
  await sleep(200)
  await click('#layer .recent [data-drop]', rows.indexOf('Second'))
  const fewer = await soon(() => js(`[...document.querySelectorAll('#layer .recent > div')].map((e) => e.querySelector('b').textContent)`), (r) => r.length === rows.length - 1)
  check('the Open box lists them as well, and its x takes one off', rows.length >= 4 && rows[0] === LONG && !boxOdd.length && !fewer.includes('Second') && existsSync(song('Backup', 'Second')), `${rows.length} rows, then ${fewer.length}${boxOdd.length ? `; ${boxOdd[0]}` : ''}`)
  await send('Emulation.clearDeviceMetricsOverride')
  await sleep(300)
  await click('#layer .recent [data-open]', fewer.indexOf('Evening'))
  check('...and a click on a line opens it', (await soon(project, (p) => p.name === 'Evening')).name === 'Evening' && !(await soon(layerOpen, (v) => !v)))

  // Gone, while a take is being recorded: it is said, and the take goes on.
  renameSync(song('Gone', 'Lost take'), `${song('Gone', 'Lost take')}.moved`)
  const plays = (await exec('plugin.list'))[0]?.data?.plugins?.some((p) => p.name === 'Crucible Test Tone')
  if (plays) {
    await typeInConsole('track.add Keys; instrument.set Keys "Crucible Test Tone"')
    await click('#header-rows .track .tname')
    await click('#t-rec')
    await soon(status, (s) => !!s.recording)
  }
  await recents()
  await menuPick('Lost take')
  const lost = await soon(title), why = await js(`document.querySelector('#layer .dialog p')?.textContent ?? ''`), wrong = await popupProblems()
  const during = await status()
  if (plays) check('a recent song that is gone does not stop a take', !!during.recording && lost !== '', JSON.stringify([!!during.recording, lost]))
  await answer('Remove')
  await sleep(300)
  if (plays) { await click('#t-rec'); await soon(status, (s) => !s.playing); await exec('instrument.hide Keys') }
  const without = await recents()
  check('a recent song that is gone says so and can be taken off the list', lost === "'Lost take' is not where it was" && why === `It was in ${join(dir, 'Gone')}. It may have been moved, renamed or deleted.` && !wrong.length && !without.some((r) => r[0] === 'Lost take') && (await project()).name === 'Evening', `"${lost}" "${why}"${wrong.length ? `; ${wrong[0]}` : ''}`)
  await escape()

  // Moved to where the picker finds it. What earlier saves kept is known by the old place.
  await typeInConsole(`project.new "Picked song" --discard; track.add One; project.save "${join(dir, 'Moved')}"; track.add Two; project.save; project.open "${song('Last', 'Evening')}"`)
  renameSync(song('Moved', 'Picked song'), picked)
  await recents()
  await menuPick('Picked song')
  await soon(title, (t) => /is not where it was/.test(t))
  await answer('Earlier')
  const kept = await soon(title, (t) => /^Earlier versions/.test(t))
  await click('#layer .list button')
  const older = await soon(project, (p) => p.tracks.length === 1 && p.tracks[0].name === 'One')
  check('an earlier version of a recent song that is gone opens', kept === 'Earlier versions of Picked song' && older.tracks.map((t) => t.name).join() === 'One', `"${kept}", then ${older.tracks.map((t) => t.name).join()}`)
  await soon(layerOpen, (v) => !v)
  await recents()
  await menuPick('Picked song')
  await soon(title, (t) => /is not where it was/.test(t))
  await answer('Look')
  if (/Save changes/.test(await soon(title, (t) => /Save changes/.test(t), 15))) await answer('Don')
  const found = await soon(project, (p) => p.tracks.length === 2)
  await typeInConsole(`project.open "${song('Last', 'Evening')}"`)
  await sleep(300)
  const places = (await recents()).filter((r) => r[0] === 'Picked song')
  check('...and the song itself is looked for, found, and stands on the list once, at its new place', found.name === 'Picked song' && found.tracks.length === 2 && places.length === 1 && places[0][1] === basename(saveRoot), `${found.name}, ${found.tracks.length} tracks; ${JSON.stringify(places)}`)
  await escape()

  // Show in Explorer.
  forgetShown()
  await recents()
  await menuPick('Show in Explorer')
  const songShown = await shown()
  check('the project menu shows the song\'s file in Explorer', songShown === song('Last', 'Evening'), songShown)
  const awkward = join(dir, "Take 1, it's 100% & more.wav")
  copyFileSync(cdFile, awkward)
  await typeInConsole(`project.new --discard; project.rate 44100; track.add Gtr; clip.place Gtr 0 "${awkward}"`)
  await key('Home', 'Home', 36)
  const lanes = await rectOf('#timeline'), rowNow = await js(`parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--row-h')) || 72`), seenNow = await view()
  const spot = (beat: number, row: number): [number, number] => [lanes.x + beat * seenNow.ppb - seenNow.x, lanes.y + 30 + rowNow * (row + 0.5)]
  const clipMenu = async () => { const [x, y] = spot(1, 0); await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y }); await mouse('mousePressed', x, y, { button: 'right' }); await sleep(90); await mouse('mouseReleased', x, y, { button: 'right' }); await soon(menuLines, (l) => l.length > 0) }
  forgetShown()
  await clipMenu()
  await menuPick('Show in Explorer')
  const clipShown = await shown()
  check('a clip\'s file with a comma and quotes in its name is shown', clipShown === awkward, clipShown)
  forgetShown()
  rmSync(awkward)
  await hush()
  await clipMenu()
  await menuPick('Show in Explorer')
  const nearest = await shown(), saysGone = await soon(told)
  check('...and when it is gone, the folder it was in, which is said', nearest.startsWith(dir) && /The file is not there any more/.test(saysGone) && saysGone.includes(dir), `${nearest}; ${saysGone}`)
  copyFileSync(cdFile, awkward)
  await hush()
  const mix = join(dir, 'Mix; 1.wav')
  forgetShown()
  await key('E', 'KeyE', 69, 10)
  await soon(title, (t) => t === 'Export')
  await click('#layer [data-file]')
  await key('a', 'KeyA', 65, 2)
  await send('Input.insertText', { text: mix })
  await click('#layer [data-go]')
  await soon(layerOpen, (v) => !v, 100)
  const said = await soon(told, (t) => /Exported/.test(t)), high = (await rectOf('#toasts .toast button'))?.h
  // Longer than a message without a button stands.
  await sleep(4000)
  await click('#toasts .toast button')
  const mixShown = await shown()
  check('the button in the message after an export can be clicked, and shows the file in Explorer', existsSync(mix) && mixShown === mix && Math.round(high) === 24, `${mixShown}; ${said}; ${high} px`)

  // Files of other kinds.
  const data = join(repo, 'crates', 'crucible-engine', 'src', 'testdata')
  for (const f of ['tone.m4a', 'tone.ogg']) copyFileSync(join(data, f), join(dir, f))
  const sound = Buffer.alloc(4 * 48_000)
  for (let i = 0; i < 48_000; i++) for (const c of [0, 2]) sound.writeInt16BE(Math.round(8000 * Math.sin(i / 20)), 4 * i + c)
  const chunk = (id: string, body: Buffer) => { const n = Buffer.alloc(4); n.writeUInt32BE(body.length); return Buffer.concat([Buffer.from(id), n, body]) }
  // 2 channels, 48,000 frames of 16 bits, at 48 kHz (a number of 80 bits).
  const about = Buffer.from([0, 2, 0, 0, 0xBB, 0x80, 0, 16, 0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0])
  writeFileSync(join(dir, 'take.aif'), chunk('FORM', Buffer.concat([Buffer.from('AIFF'), chunk('COMM', about), chunk('SSND', Buffer.concat([Buffer.alloc(8), sound]))])))
  await typeInConsole('project.new --discard; project.rate 48000')
  await hush()
  await drop(['tone.m4a', 'tone.ogg', 'take.aif'].map((f) => join(dir, f)), lanes.cx, lanes.cy)
  const kinds = await soon(project, (p) => p.clips.length === 3)
  await done()
  check('an M4A, an OGG and an AIFF come in on a track each', kinds.clips.length === 3 && new Set(kinds.clips.map((c) => c.track)).size === 3 && kinds.tracks.map((t) => t.name).join() === 'take,tone,tone' && !/could not|damaged/.test(await told()), `${kinds.tracks.map((t) => t.name).join()}; ${await told()}`)
  // Three pages of an OGG with Opus in it. Each has its checksum.
  const page = (flags: number, n: number, at: number, packet: Buffer) => {
    const b = Buffer.concat([Buffer.from('OggS\0'), Buffer.from([flags]), Buffer.alloc(20), Buffer.from([1, packet.length]), packet])
    b.writeUInt32LE(at, 6); b.writeUInt32LE(7, 14); b.writeUInt32LE(n, 18)
    let sum = 0
    for (const v of b) { sum ^= v << 24; for (let i = 0; i < 8; i++) sum = sum << 1 ^ (sum < 0 ? 0x04C11DB7 : 0) }
    b.writeInt32LE(sum, 22)
    return b
  }
  writeFileSync(join(dir, 'voice.ogg'), Buffer.concat([page(2, 0, 0, Buffer.from('OpusHead\x01\x01\x38\x01\x80\xBB\0\0\0\0\0', 'latin1')), page(0, 1, 0, Buffer.from('OpusTags\x04\0\0\0test\0\0\0\0', 'latin1')), page(4, 2, 960, Buffer.from([0xF8, 0xFF, 0xFE]))]))
  await hush()
  await drop([join(dir, 'voice.ogg')], lanes.cx, lanes.cy)
  const opus = await soon(told, (t) => /could not be imported/.test(t))
  check('an OGG with Opus in it is refused in plain words', /voice\.ogg/.test(opus) && /it holds Opus sound \(voice messages often do\)/.test(opus) && (await project()).tracks.length === 3, opus)

  // MIDI files.
  const put = (name: string, bytes: Buffer) => { writeFileSync(join(dir, name), bytes); return join(dir, name) }
  const first = put('Song.mid', midiFile(97, { Lead: [[72, 0, 1], [74, 1, 3]], Bass: [[36, 0, 4]] })), second = put('Other.mid', midiFile(140, { Low: [[40, 0, 1]], High: [[90, 2, 1]] }, 3)), one = put('Riff.mid', midiFile(120, { Riff: Array.from({ length: 16 }, (_, i): [number, number, number] => [60, i, 1]) }))
  await typeInConsole('project.new --discard')
  await hush()
  await drop([first], lanes.cx, lanes.cy)
  const parts = await soon(project, (p) => p.clips.length === 2)
  const toldFirst = await soon(told, (t) => /Imported/.test(t)), toastOdd = await popupProblems()
  check('a MIDI file makes a track for each part and sets the tempo of an empty song', parts.tracks.map((t) => t.name).join() === 'Lead,Bass' && parts.tempo_bpm === 97 && parts.clips.every((c) => c.content.kind === 'midi') && /Imported Song\.mid2 tracks, 3 notes\. Tempo 97 BPM.* taken from the file\. The new tracks have no instrument yet, so they are silent/.test(toldFirst) && !toastOdd.length, toldFirst)
  await hush()
  await drop([second], lanes.cx, lanes.y + lanes.h - 20)
  const more = await soon(project, (p) => p.clips.length === 4), toldSecond = await soon(told, (t) => /Imported/.test(t))
  check('a second MIDI file leaves tempo and time signature alone and says so', more.clips.length === 4 && more.tempo_bpm === 97 && /The file is at 140 BPM; this song stays at 97 BPM\. The file is in 3\/4; this song stays in 4\/4\./.test(toldSecond), toldSecond)
  if (plays) {
    await typeInConsole('project.new --discard; track.add Synth; instrument.set Synth "Crucible Test Tone"; instrument.hide Synth')
    await key('Home', 'Home', 36)
    await soon(async () => (await exec('instrument.status'))[0]?.data?.instruments?.[0]?.state !== 'loading')
    await hush()
    const now = await view()
    await drop([one], lanes.x + 2 - now.x, lanes.y + 30 + rowNow / 2)
    const landed = await soon(project, (p) => p.clips.length === 1), toldOne = await soon(told, (t) => /Imported/.test(t))
    await click('#t-play')
    let loud: number | null = null
    for (let i = 0; i < 30 && loud === null; i++) { await sleep(100); loud = (await status()).tracks?.[0]?.peak?.[0] ?? null }
    await exec('transport.stop')
    check('one part dropped on a track with an instrument lands there and sounds', landed.tracks.length === 1 && landed.clips[0]?.track === landed.tracks[0].id && loud !== null && loud > -80 && /16 notes on 'Synth'\./.test(toldOne) && !/silent|taken/.test(toldOne), `${landed.tracks.length} track(s), ${loud} dB; ${toldOne}`)
    await soon(status, (s) => !s.playing)
  }
  await typeInConsole('project.new --discard; project.rate 44100')
  await drop([cdFile, first], lanes.cx, lanes.y + lanes.h - 20)
  const mixed = await soon(project, (p) => p.clips.length === 3)
  await done()
  await sleep(300)
  await key('z', 'KeyZ', 90, 2)
  await done()
  const back = await project()
  // The same with the question about the rate in the middle, answered with the file's own.
  await typeInConsole('project.new --discard; project.rate 48000')
  await hush()
  await drop([cdFile, first], lanes.cx, lanes.y + lanes.h - 20)
  const asked = await soon(() => js(`[...document.querySelectorAll('#layer .dialog button')].find((b) => /^Set the project to/.test(b.textContent))?.textContent ?? ''`))
  await js(`[...document.querySelectorAll('#layer .dialog button')].find((b) => /^Set the project to/.test(b.textContent))?.click()`)
  const all = await soon(project, (p) => p.clips.length === 3)
  await done()
  await sleep(300)
  await key('z', 'KeyZ', 90, 2)
  await done()
  const before = await project()
  check('...also when the song took the rate of a file in it', asked === 'Set the project to 44.1 kHz' && all.clips.length === 3 && all.sample_rate === 44100 && before.tracks.length === 0 && before.sample_rate === 48000 && before.tempo_bpm === 120, `"${asked}"; ${all.clips.length} clips at ${all.sample_rate} Hz, then ${before.tracks.length} tracks at ${before.sample_rate} Hz and ${before.tempo_bpm} BPM`)
  check('one undo takes a mixed drop back', mixed.clips.length === 3 && mixed.tempo_bpm === 97 && back.clips.length === 0 && back.tracks.length === 0 && back.tempo_bpm === 120, `${mixed.clips.length} clips at ${mixed.tempo_bpm} BPM, then ${back.clips.length} clips, ${back.tracks.length} tracks at ${back.tempo_bpm} BPM`)
}

// 19. Closing the window with unsaved changes asks first; "Don't save" then closes it (D-042).
// Last, because the window is gone afterwards. The close is asked for the way the title bar's X
// asks: from outside the page.
{
  await typeInConsole('track.add Unsaved')
  void tool('close-window', '--pid', appPid)
  let asked = ''
  for (let i = 0; i < 40 && !/Save changes/.test(asked); i++) { await sleep(150); asked = await js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`).catch(() => '') }
  check('closing the window with unsaved changes asks first', /Save changes/.test(asked) && alive(app.pid), asked || (alive(app.pid) ? 'no question' : 'the window just closed'))
  if (/Save changes/.test(asked)) {
    const problems = await popupProblems()
    check('...and that question is sound', problems.length === 0, problems.join('; '))
    const answers = await js(`[...document.querySelectorAll('#layer footer button')].map((b) => b.textContent)`)
    check('...with Save, Don\'t save and Cancel', ['Cancel', 'Save'].every((a) => answers.includes(a)) && answers.some((a) => a.startsWith('Don')), answers.join(' | '))
    await click('#layer footer button', answers.findIndex((a) => a.startsWith('Don')))
    for (let i = 0; i < 50 && alive(app.pid); i++) await sleep(150)
    check('"Don\'t save" closes the window', !alive(app.pid))
  }
}

// Section 8 again: what was done after it counts as well.
check('no errors in the window\'s own code, to the very end', pageErrors.length === 0, pageErrors.slice(0, 2).join(' | ').slice(0, 200))
ws.close()

// 21. Started with a project file, as a double-click on a .crucible file starts it (D-046): the
// window has to open it by itself. The project is the one saved above. The first run's log is
// kept beside the new one, which starts afresh.
await stop(app)
try { copyFileSync(logFile, logFile.replace(/\.log$/, '.first-run.log')) } catch { /* no log */ }
const proj = join(saveRoot, 'Test Song', 'Test Song.crucible')
if (existsSync(proj)) {
  app = start(proj)
  const second = await attach(port)
  let seen: any = null
  for (let i = 0; second && i < 80; i++) {
    seen = await second.js(`window.__TAURI_INTERNALS__.invoke('exec', { line: 'project.info', since: null })
      .then((r) => ({ name: r.state.project.name, tracks: r.state.project.tracks.length, file: r.state.file ?? null, title: document.querySelector('#proj')?.textContent ?? '' }))`).catch(() => null)
    if (seen && seen.name === 'Test Song' && seen.tracks > 0 && seen.title.includes('Test Song')) break
    await sleep(250)
  }
  const click = (await second?.exec('transport.metronome'))?.[0]?.data, lap = await second?.js(`window.__crucible.state().loop`)
  second?.ws.close()
  if (cdFile) check('the loudness and the count-in are there after a restart; the loop and the metronome are off', click?.level === -18 && click.count_in === false && click.on === false && lap === null, JSON.stringify({ click, lap }))
  check('started with a project file, the window opens it', seen?.name === 'Test Song' && seen.tracks > 0 && /\.crucible$/i.test(seen.file ?? '') && seen.title.includes('Test Song'), JSON.stringify(seen))
  await stop(app)
} else if (cdFile) check('started with a project file, the window opens it', false, 'the run saved no project to start with')

// 22. The session log holds no errors from the window itself.
await sleep(300)
let bad: string[] = []
// Both runs: each starts its log afresh, and the first one's is kept beside it.
for (const f of [logFile.replace(/\.log$/, '.first-run.log'), logFile]) {
  try { bad.push(...readFileSync(f, 'utf8').split('\n').filter((l) => / ERROR E9003 | PANIC | CRASH /.test(l)).slice(0, 5)) } catch { /* no log */ }
}
check('the session log holds no errors from the window itself', bad.length === 0, bad.map((l) => l.slice(0, 180)).join(' | '))

await cleanUp()
const failed = results.filter((r) => !r.ok)
console.log(`\n${results.length - failed.length} passed, ${failed.length} failed`)
console.log(`log: ${logFile}`)
process.exit(failed.length ? 1 : 0)
