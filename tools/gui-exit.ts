// Crucible always ends, and always leaves the project free: the real window with an instrument that
// hangs or crashes while it is taken down.
//
//   node tools/gui-exit.ts                              # target/release/crucible-app.exe
//   node tools/gui-exit.ts dist/app/crucible-app.exe
//   node tools/gui-exit.ts --only removed               # the faults with that in their name
//
// For each fault: a window of its own with the test instrument on a track, its window open, the
// project saved; then the window is closed as its X does. The program must be gone within 17 seconds,
// and if it had to be ended by itself its log must say what it was waiting for. Then the project is
// opened again: it must open, not be "open in another Crucible", and have nothing to recover.
// A key pressed in the plugin's window must reach the page, and closing with nothing wrong must be
// quick and leave no crash behind.
//
// How the window is started and worked is in gui-window.ts, on a desktop nobody sees.
// PLATFORM: Windows, as gui-window.ts.
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { alive, attach, repo, setUp, sleep } from './gui-window.ts'

const argv = process.argv.slice(2)
const only = argv.includes('--only') ? argv[argv.indexOf('--only') + 1]! : ''
const exe = resolve(argv.find((a, i) => !a.startsWith('--') && argv[i - 1] !== '--only') ?? join(repo, 'target', 'release', 'crucible-app.exe'))
const port = process.env.CRUCIBLE_TEST_PORT ?? '9354'
let wrong = 0
const check = (name: string, ok: unknown, detail = '') => { if (!ok) wrong++; console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail && !ok ? `  (${detail})` : ''}`) }

/** What the instrument does, and what the log must say if the program could not end by itself. */
const FAULTS: [faults: string, told: string][] = [
  ['clean', ''],
  ['removed:hang', 'closing its window'],
  ['terminate:hang', 'taking it down'],
  ['exitdll:hang', ''],
  ['process:hang@400', ''],
  ['removed:crash', ''],
  ['terminate:crash', ''],
]

for (const [faults, told] of FAULTS.filter(([f]) => f.includes(only))) {
  const t = setUp(exe, port, `gui-exit-${faults.replace(/\W/g, '-')}`)
  // Beside the instrument's own file, where it looks (crates/crucible-test-synth/src/faults.rs).
  const beside = join(`${t.saveRoot}-plugins`, 'vst3', 'Crucible Test Tone.vst3', 'Contents', 'x86_64-win')
  writeFileSync(join(beside, 'faults.txt'), faults)
  const song = join(t.saveRoot, 'Song', 'Song.crucible').replaceAll('\\', '/')
  const app = t.start()
  const win = await attach(port)
  if (!win) { check(`${faults}: the window opens`, false); await t.stop(app); await t.cleanUp(); continue }
  const say = async (line: string) => (await win.exec(line)).at(-1)
  await say('plugin.scan')
  // The page listens for the keys itself; this looks over its shoulder.
  await win.js(`window.__keys = []; window.__TAURI_INTERNALS__.invoke('plugin:event|listen', { event: 'plugin-key', target: { kind: 'Any' }, handler: window.__TAURI_INTERNALS__.transformCallback((e) => window.__keys.push(e.payload)) })`)
  const set = await say('track.add Keys; instrument.set Keys "Crucible Test Tone"')
  const shown = await say('instrument.show Keys')
  // The one that hangs while it plays is saved for the first time when it hangs already.
  const hangs = faults.startsWith('process:hang')
  if (hangs) for (let i = 0; i < 80 && (await say('instrument.status'))?.data?.instruments?.[0]?.blocks < 399; i++) await sleep(250)
  if (hangs) await sleep(500)
  const saved = await say(`project.save "${song}"`)
  if (hangs) check(`${faults}: the song is saved all the same, and what is not in it is said`, saved?.ok && saved.text.includes('E4007'), JSON.stringify(saved).slice(0, 300))
  check(`${faults}: the instrument is loaded, saved and shown`, set?.ok && saved?.ok && shown?.ok, JSON.stringify([set, saved, shown]).slice(0, 400))
  if (faults === 'clean') {
    const pressed = await t.tool('window', 'Keys: Crucible Test Tone', '--space')
    await sleep(400)
    check('Space in the plugin\'s window reaches the page', (await win.js('window.__keys')).join() === 'Space', `${pressed.trim()}, ${await win.js('window.__keys')}`)
  }
  await sleep(600)
  // What the page does first when it is closed. A plugin that hangs there has the main thread.
  if (faults.startsWith('removed')) { void win.exec('instrument.hide --all'); await sleep(200) }
  await t.tool('close-window', '--pid', String(app.pid))
  const t0 = Date.now()
  while (alive(app.pid) && Date.now() - t0 < 25_000) await sleep(100)
  const took = (Date.now() - t0) / 1000
  check(`${faults}: the program is gone ${faults === 'clean' ? 'at once' : 'within 17 seconds'}`, took < (faults === 'clean' ? 5 : 17), `${took.toFixed(1)} s`)
  if (alive(app.pid)) app.kill()
  await sleep(300)
  const log = existsSync(t.logFile) ? readFileSync(t.logFile, 'utf8') : ''
  if (told) check(`${faults}: ...and its log says what it waited for`, log.includes('E4023') && log.includes(told), log.slice(-500))
  if (faults === 'clean') {
    check('clean: ...with nothing but a good end in its log', log.includes('finished: OK') && !log.includes('CRASH') && !log.includes('PANIC'), log.slice(-500))
    // The instrument notes there what no host may do to a plugin.
    const seen = join(beside, 'violations.txt')
    check('clean: ...and the plugin was treated by the rules of VST3 to the end', !existsSync(seen), existsSync(seen) ? readFileSync(seen, 'utf8') : '')
  }

  const again = t.start()
  const back = await attach(port)
  const opened = back ? (await back.exec(`project.open "${song}"`)).at(-1) : null
  check(`${faults}: the project opens again, with nothing left over`, opened?.ok && !/Recovered|E5031/.test(opened.text), JSON.stringify(opened).slice(0, 300))
  await t.stop(again)
  if (alive(again.pid)) again.kill()
  await t.cleanUp()
}
console.log(wrong ? `${wrong} failed` : 'all passed')
process.exit(wrong ? 1 : 0)
