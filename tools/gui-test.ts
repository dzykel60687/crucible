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
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { alive, attach, PPQ, repo, setUp, sleep } from './gui-window.ts'

const argv = process.argv.slice(2)
const exe = resolve(argv.find((a) => !a.startsWith('--')) ?? join(repo, 'target', 'release', 'crucible-app.exe'))
const dropouts = !argv.includes('--no-dropouts')
const port = '9333'
// The file and folder pickers answer with these: a 44.1 kHz file (for the convert question), and an
// empty folder to save the test's project in.
const { devtool, saveRoot, cdFile, logFile, tool, start, stop, cleanUp } = setUp(exe, port, 'gui-test')
let app = start()
const appPid = String(app.pid)
const results: { name: string; ok: boolean; detail: string }[] = []
const check = (name: string, ok: unknown, detail = '') => { results.push({ name, ok: !!ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  (${detail})` : ''}`) }
const win = await attach(port)
if (!win) { console.log('FAIL  the window did not open its debugging port'); await stop(app); await cleanUp(); process.exit(2) }
const { ws, send, js, pageErrors, exec, status, project, rectOf, mouse, clickAt, click, rightClick, menuLines, menuPick, trackOptions, drag, dragWith, key, wheel, drop, popupProblems, escape, layerOpen, view } = win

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
const tab = async (name) => click('#panel-tabs button', await js(`[...document.querySelectorAll('#panel-tabs button')].findIndex((b) => b.textContent.trim().toLowerCase().startsWith('${name}'))`))
await tab('console')
await click('.console input')
await send('Input.insertText', { text: 'project.demo' })
await key('Enter', 'Enter', 13, 0, '\r')
await sleep(500)
check('a command typed in the Console runs and the window shows the result', await js(`document.querySelectorAll('#header-rows .track').length`) === 5, `${await js(`document.querySelectorAll('#header-rows .track').length`)} tracks on screen`)
await tab('mixer')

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
  const child = spawn(devtool, ['freeze-thread', appPid, 'crucible feeder', '9', '70', '250'])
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
check('Ctrl+C with text selected leaves the clips alone', !(await seen()).commands.some((c) => c.startsWith('edit.copy')), (await seen()).commands.join(' | '))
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
  const rightAt = async (x, y) => {
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })
    await mouse('mousePressed', x, y, { button: 'right' }); await sleep(90); await mouse('mouseReleased', x, y, { button: 'right' }); await sleep(200)
  }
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
  await send('Input.insertText', { text: 'tone' })
  await sleep(250)
  check('...and its search narrows the list', none === 0 && await js(`document.querySelectorAll('#layer .inst-pick [data-id]').length`) === 1, `${none} for "zzz"`)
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
  const closed = await said('Crucible Test Tone - VST3')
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
    const mineNow = after.instruments.at(-1)
    check('hardly any of its blocks were lost to the plugin being busy', mineNow.blocks > 200 && mineNow.busy_blocks + mineNow.failed_blocks <= Math.max(4, mineNow.blocks / 200), `${mineNow.busy_blocks} busy and ${mineNow.failed_blocks} failed of ${mineNow.blocks}`)

    // Record (D-047, asked for 2026-11-28): the Record button plays and takes what the keys
    // play; Stop puts it on the timeline as one clip, which one Ctrl+Z takes away again.
    const clipsBefore = (await project()).clips.length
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
  const pluginTitle = 'Crucible Test Tone - VST3'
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
  const roll = await rectOf('#panel-body canvas')
  const least = await js(`parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--piano-row')) || 11`)
  const lines = Math.max(1, Math.min(128, Math.floor((roll.h - 76) / least))), top = Math.max(lines - 1, Math.min(127, Math.round(62 + lines / 2)))
  const noteAt = (pitch: number, beat: number): [number, number] => [roll.x + 52 + beat * (roll.w - 52) / 4, roll.y + 22 + (top - pitch + 0.5) * (roll.h - 76) / lines]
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
    await click('#t-rec')
    await soon(status, (s) => !s.playing)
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
  second?.ws.close()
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
