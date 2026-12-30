// The window with Windows' own file windows: gui-test.ts answers for them, this uses them, the way a
// person does who types into the name box (2026-12-28: "interact with file explorer ... without any
// problems or awkward bugs"). Awkward names, several files at once, a file that is there already, a
// window closed under an open picker, a drive that goes away; folders that must not be held; the program
// killed in the middle of a song that has no name yet, and started several times.
//
//   node tools/gui-files.ts                          # tests target/release/crucible-app.exe
//
// About a minute, no sound and out of sight; the mouse is not touched.
// Exit code 0 means every check passed.
//
// PLATFORM: Windows, as gui-window.ts; `subst` for the drive that goes away.
import { spawnSync } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, readFileSync, realpathSync, renameSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { alive, attach, repo, setUp, sleep } from './gui-window.ts'

const exe = resolve(process.argv.slice(2).find((a) => !a.startsWith('--')) ?? join(repo, 'target', 'release', 'crucible-app.exe'))
const port = process.env.CRUCIBLE_TEST_PORT ?? '9334'
const { saveRoot: made, cdFile, logFile, tool, start, startIn, stop, cleanUp } = setUp(exe, port, 'gui-files', 'real')
// Windows answers with the long names, where %TEMP% may hold a short one (LONGNA~1).
const saveRoot = realpathSync.native(made)
if (!cdFile) { console.log('FAIL  no test audio in dist/test-audio'); process.exit(2) }
let failed = 0, passed = 0
const check = (name: string, ok: unknown, detail = '') => { if (ok) passed++; else failed++; console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  (${detail})` : ''}`) }

/** Nothing in a folder is held, nor the folder itself: Windows lets it be renamed. */
const isFree = async (dir: string) => { let why = ''; for (let i = 0; i < 20; i++) { try { renameSync(dir, `${dir}~`); renameSync(`${dir}~`, dir); return '' } catch (e) { why = String(e); await sleep(100) } } return why }

let app = start()
const win = await attach(port)
if (!win) { console.log('FAIL  the window did not open its debugging port'); await stop(app); await cleanUp(); process.exit(2) }
const { ws, js, pageErrors, exec, status, project, click, clickAt, key, escape, menuPick, rectOf, layerOpen } = win
const soon = async (f: () => any, ok: (v: any) => boolean = Boolean, tries = 50) => { let v = await f(); for (let i = 0; i < tries && !ok(v); i++) { await sleep(100); v = await f() } return v }
const run = (line: string) => js(`window.__crucible.run(${JSON.stringify(line)}, { quiet: true }).then((r) => r.at(-1) ?? null)`)
const title = () => js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)
const value = (sel: string) => js(`document.querySelector(${JSON.stringify(sel)})?.value ?? ''`)
const told = () => js(`[...document.querySelectorAll('#toasts .toast')].map((t) => t.textContent).join(' | ')`)
const last = (p: string) => p.split(/[\\/]/).at(-1)!
/** Something that opens a file window, and what is typed into it. */
const answer = async (open: () => Promise<unknown>, its: string, text: string) => { const said = tool('answer-picker', its, text); await sleep(150); await open(); return (await said).trim().replace(/\s+/g, ' ') }

let drive = ''
try {
  await sleep(1200)
  // Names that a command line, a path or a list of files could trip over.
  const NAMES = ['Gitarre Ümläut é.wav', "100% done; take #2 'x' (1) & more.wav", '日本語 🎸.wav', '--start.wav', 'two  spaces .wav']
  const inDir = join(saveRoot, 'in here; #1')
  mkdirSync(inDir, { recursive: true })
  for (const n of NAMES) copyFileSync(cdFile, join(inDir, n))
  await run('project.rate 44100; track.add Gtr')
  const browse = async () => { await click('#proj'); await menuPick('Browse for audio') }

  for (const n of NAMES) {
    const before = (await project()).clips.length
    const said = await answer(browse, 'Import audio or MIDI', join(inDir, n))
    const p = await soon(project, (p) => p.clips.length > before)
    const got = p.clips.at(-1)?.content.source ?? ''
    check(`a file called ${n} comes in through Windows' own window`, p.clips.length === before + 1 && last(got) === n, p.clips.length > before ? '' : `${said}; ${await told()}`)
  }
  const n0 = (await project()).clips.length
  const both = await answer(browse, 'Import audio or MIDI', NAMES.slice(0, 3).map((n) => `"${join(inDir, n)}"`).join(' '))
  const three = await soon(project, (p) => p.clips.length === n0 + 3)
  const row = three.clips.filter((c: any) => c.track === 1).sort((a: any, b: any) => a.start - b.start)
  check('three files chosen at once all come in, one after the other', three.clips.length === n0 + 3 && row.every((c: any, i: number) => !i || c.start >= row[i - 1].start + row[i - 1].length), `${both}; ${three.clips.length - n0} of 3`)
  check('...and the keys are Crucible\'s again without a click', await js('document.hasFocus()'))

  // Closed without choosing; opened twice in a hurry; the song goes on under it.
  await run('transport.play')
  void browse()
  await sleep(900)
  const n1 = (await project()).clips.length
  await exec('transport.status')
  const t0 = Date.now(), s1 = await status()
  await sleep(300)
  const s2 = await status()
  const quick = Date.now() - t0 < 900
  const closing = tool('close-window', 'Import audio or MIDI')
  await closing
  await sleep(400)
  check('while the file window is open the song plays on and the engine answers; closed, nothing is imported', s1.playing && s2.beat > s1.beat && quick && (await project()).clips.length === n1 && !(await layerOpen()))
  await run('transport.stop')

  // Save as: into a folder chosen there, under an awkward name.
  await key('S', 'KeyS', 83, 10)
  await soon(title, (t) => /^Save project/.test(t))
  const inn = join(saveRoot, 'Söngs & more')
  mkdirSync(inn)
  const said = await answer(() => click('#layer [data-browse]'), 'Save the project in', inn)
  const chosen = await soon(() => value('#layer [data-in]'), (v) => v === inn)
  check('Save as, Browse: the folder chosen in Windows\' window stands in the dialog', chosen === inn, `${said}; ${chosen}`)
  await js(`(() => { const n = document.querySelector('#layer [data-name]'); n.value = 'Söng #1; take 2'; n.dispatchEvent(new Event('input')) })()`)
  await click('#layer [data-go]')
  const file = join(inn, 'Söng #1; take 2', 'Söng #1; take 2.crucible')
  check('...and the project is there', await soon(() => existsSync(file)) && !(await layerOpen()), await told())

  // Export: a new name; without an ending; one that is there, which Windows itself asks about.
  const openExport = async () => { await key('E', 'KeyE', 69, 10); await soon(title, (t) => t === 'Export') }
  await openExport()
  const wanted = join(saveRoot, 'Mix ü 50%')
  const e1 = await answer(() => click('#layer [data-browse]'), 'Export to', wanted)
  const f1 = await soon(() => value('#layer [data-file]'), (v) => v === `${wanted}.wav`)
  check('Export, Browse: a name typed without an ending gets one', f1 === `${wanted}.wav`, `${e1}; ${f1}`)
  await click('#layer [data-go]')
  await soon(layerOpen, (v) => !v, 100)
  check('...and the file is written there', existsSync(`${wanted}.wav`) && statSync(`${wanted}.wav`).size > 10_000)
  const m0 = statSync(`${wanted}.wav`).mtimeMs
  await openExport()
  const e2 = await answer(() => click('#layer [data-browse]'), 'Export to', `${wanted}.wav`)
  await soon(() => value('#layer [data-file]'), (v) => v === `${wanted}.wav`)
  await sleep(300)
  await click('#layer [data-go]')
  const once = await soon(layerOpen, (v) => !v, 100)
  check('a name that is taken is asked about by Windows, and not a second time by Crucible', /it asked/.test(e2) && once === false && statSync(`${wanted}.wav`).mtimeMs > m0, `${e2}${once ? '; still open: ' + await js(`document.querySelector('#layer [data-say]')?.textContent ?? ''`) : ''}`)
  await escape()

  // The name offered there holds a ; and that must not put the picker in the line the playhead waits in.
  await run('transport.play --from 0')
  await openExport()
  const waiting = click('#layer [data-browse]')
  await sleep(1200)
  const q0 = Date.now()
  await run('transport.status')
  const waited = Date.now() - q0
  await tool('close-window', 'Export to')
  await waiting
  await sleep(300)
  await escape()
  await run('transport.stop')
  check('with a ; in the project\'s name an open file window holds up nothing', waited < 1000, `${waited} ms`)
  const held = [await isFree(inDir), await isFree(join(inn, 'Söng #1; take 2')), await isFree(inn)].filter(Boolean)
  check('no folder is held: not the project\'s, nor the recordings\', nor one last looked at in a file window', !held.length, held[0])

  // Open: a project through Windows' window.
  await run('project.new --discard')
  await key('o', 'KeyO', 79, 2)
  await soon(title, (t) => t === 'Open project')
  const e3 = await answer(() => click('#layer [data-browse]'), 'Open a project', file)
  const there = await soon(project, (p) => p.name === 'Söng #1; take 2')
  check('Open, Browse: that project opens, all its files found', there.name === 'Söng #1; take 2' && !(await js(`window.__crucible.state().missing?.length`)), `${e3}; ${there.name}`)

  // A stick is pulled out: a drive of its own (`subst`: a folder under a letter), gone while the song plays.
  drive = 'QRTUVWXYZ'.split('').map((l) => `${l}:`).find((l) => !existsSync(`${l}\\`)) ?? ''
  const stick = join(saveRoot, 'stick')
  mkdirSync(stick)
  copyFileSync(cdFile, join(stick, 'on the stick.wav'))
  if (drive && spawnSync('subst', [drive, stick]).status === 0) {
    const e4 = await answer(browse, 'Import audio or MIDI', `${drive}\\on the stick.wav`)
    const p = await soon(project, (p) => p.clips.some((c: any) => /on the stick/.test(c.content.source)))
    check('a file on another drive comes in', p.clips.some((c: any) => /on the stick/.test(c.content.source)), e4)
    await run('project.save')
    await run('master.gain -60; audio.output --driver shared; transport.play --from 0')
    await sleep(400)
    spawnSync('subst', [drive, '/d'])
    await sleep(900)
    const s = await status()
    await run('transport.stop')
    await run('transport.play --from 0')
    await sleep(500)
    const after = await status()
    await run('transport.stop')
    const red = await soon(() => js(`window.__crucible.state().missing?.length ?? 0`), Boolean, 20)
    check('the drive is pulled out while the song plays: it plays on, and the clip is shown as missing', s.playing && after.playing && red === 1, `${red} missing; ${await told()}`)
    const r = await run('project.save')
    check('...and the project can still be saved', r?.ok, r?.message ?? '')
    spawnSync('subst', [drive, stick])
    await run('transport.play --from 0'); await sleep(300); await run('transport.stop')
    check('...plugged in again, the clip is back by itself', await soon(() => js(`window.__crucible.state().missing?.length ?? 0`), (n) => n === 0, 20) === 0)
    // A song on it, opened before: looked for when it is clicked, and the open one stays.
    await run(`project.new Portable --discard; project.save "${drive}\\Songs"; project.new --discard; track.add Unsaved`)
    spawnSync('subst', [drive, '/d'])
    await sleep(300)
    await click('#proj'); await menuPick('Portable')
    const gone = await soon(title, Boolean, 60), says = await js(`document.querySelector('#layer .dialog p')?.textContent ?? ''`)
    check('a recent song on the drive that is gone: it says to plug it in, and the open one stays', gone === "The folder of 'Portable' is not there" && says.startsWith(`${drive}\\Songs. If it is on a drive`) && (await project()).tracks[0]?.name === 'Unsaved', `${gone}: ${says}`)
    await escape()
    spawnSync('subst', [drive, stick])
    await click('#proj'); await menuPick('Portable')
    await soon(title, (t) => /Save changes/.test(t))
    await js(`[...document.querySelectorAll('#layer footer button')].find((b) => b.textContent.startsWith('Don'))?.click()`)
    const portable = await soon(project, (p) => p.name === 'Portable')
    check('...plugged in again, the same line opens it', portable.name === 'Portable', portable.name)
    await run('project.new --discard')
    spawnSync('subst', [drive, '/d'])
  }

  // The X, with a file window still open over the page.
  await run('track.add Unsaved')
  void browse()
  await sleep(1200)
  await tool('close-window', '--pid', String(app.pid))
  await sleep(1500)
  const stands = alive(app.pid)
  await tool('close-window', 'Import audio or MIDI')
  await sleep(600)
  const q = await soon(title, (t) => /Save changes/.test(t), 20)
  check('the window\'s X while a file window is open loses nothing: it asks, or stays', stands && (await project().catch(() => null))?.tracks.some((t: any) => t.name === 'Unsaved'), `"${q}"`)
  await escape()
  check('no errors in the window\'s own code', pageErrors.length === 0, pageErrors[0]?.slice(0, 300))

  // The program dies with a song that was never saved. Started again by a double-click on another one.
  await exec('project.new Evening --discard')
  await exec('track.add Piano; project.tempo 77; track.gain Piano -3')
  app.kill()
  for (let i = 0; i < 50 && alive(app.pid); i++) await sleep(100)
  await sleep(500)
  app = startIn(join(inn, 'Söng #1; take 2'), 'Söng #1; take 2.crucible')
  const again = await attach(port)
  const opened = again && await soon(again.project, (p) => p.name === 'Söng #1; take 2')
  check('started by a double-click, with a path as short as that gives it: the project opens', opened?.name === 'Söng #1; take 2', opened?.name)
  const left = again ? (await again.exec('project.unsaved'))[0].data.unsaved : []
  check('the song that was never saved is offered', left.length === 1 && left[0].name === 'Evening' && left[0].changes === 3, JSON.stringify(left))
  const stuck = await isFree(join(inn, 'Söng #1; take 2'))
  check('the folder it was started in is not held', !stuck, stuck)
  await again!.exec(`project.recover "${left[0]?.folder}" --discard`)
  const back = await again!.project()
  check('...and it comes back whole when it is asked for', back.name === 'Evening' && back.tempo_bpm === 77 && back.tracks[0]?.gain_db === -3, JSON.stringify({ name: back.name, tempo: back.tempo_bpm }))
  // Started twice more: the log of the first one, which is still running, is left alone.
  await again!.exec('mark the first one')
  const more = [start(), start()]
  await sleep(2500)
  for (const m of more) m.kill()
  await again!.exec('mark and still')
  const log = readFileSync(logFile, 'utf8')
  check('two more starts leave the first one\'s log alone', /the first one/.test(log) && /and still/.test(log))
  again!.ws.close()
} catch (e) { check('the run came to its end', false, String(e).slice(0, 500)) }
finally { if (drive) spawnSync('subst', [drive, '/d']) }
ws.close()
await stop(app)
let bad: string[] = []
try { bad = readFileSync(logFile, 'utf8').split('\n').filter((l) => / ERROR E9003 | PANIC | CRASH /.test(l)) } catch { /* no log */ }
check('the log has no crash', bad.length === 0, bad[0]?.slice(0, 200))
await cleanUp()
console.log(`\n${passed} passed, ${failed} failed`)
process.exit(failed ? 1 : 0)
