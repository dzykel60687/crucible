// The life of a song, in the real window with the real engine: never saved, lost in a crash, brought
// back, saved, its folder renamed under it, a take cut off by a crash, an earlier version, out of a ZIP
// file, double-clicked twice, its file damaged or marked read-only, copied with its recordings, and clicks
// that come twice or while a song still loads. Window and engine learnt these on 2026-12-28 apart from each other, each
// tested against replies it had made up.
//
//   node tools/gui-life.ts                          # tests target/release/crucible-app.exe
//
// Under three minutes, out of sight. Exit code 0: every check passed.
//
// PLATFORM: Windows, as gui-window.ts.
import { chmodSync, copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, rmdirSync, symlinkSync, writeFileSync } from 'node:fs'
import { basename, dirname, join, resolve } from 'node:path'
import type { ChildProcess } from 'node:child_process'
import { alive, attach, PPQ, repo, setUp, sleep, toBrowser } from './gui-window.ts'

const exe = resolve(process.argv.slice(2).find((a) => !a.startsWith('--')) ?? join(repo, 'target', 'release', 'crucible-app.exe'))
const port = process.env.CRUCIBLE_TEST_PORT ?? '9337'
const { saveRoot, cdFile, env, logFile, tool, start, stop, cleanUp } = setUp(exe, port, 'gui-life')
if (!cdFile) { console.log('FAIL  no test audio in dist/test-audio'); process.exit(2) }
let failed = 0, passed = 0
const check = (name: string, ok: unknown, detail = '') => { if (ok) passed++; else failed++; console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  (${detail})` : ''}`) }
const soon = async <T>(f: () => Promise<T> | T, ok: (v: T) => boolean = Boolean, tries = 60) => { let v = await f(); for (let i = 0; i < tries && !ok(v); i++) { await sleep(100); v = await f() } return v }

type Win = NonNullable<Awaited<ReturnType<typeof attach>>>
let app: ChildProcess | null = null, w: Win
const errors: string[] = []
async function open(...args: string[]) {
  app = start(...args)
  const win = await attach(port)
  if (!win) throw new Error('the window did not open its debugging port')
  w = win
  await sleep(1200)
}
/** The power goes: no word to the window, nothing is written any more. */
async function crash() {
  errors.push(...w.pageErrors)
  app!.kill()
  await soon(() => !alive(app!.pid))
  w.ws.close()
  await sleep(300)
}
const run = (line: string) => w.js(`window.__crucible.run(${JSON.stringify(line)}, { quiet: true, handles: 'all' }).then((r) => r.at(-1) ?? null)`)
const names = async () => (await w.project()).tracks.map((t: any) => t.name).join()
const title = () => w.js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`)
const told = () => w.js(`[...document.querySelectorAll('#toasts .toast')].map((t) => t.textContent).join(' | ')`)
const page = (what: string) => w.js(`window.__crucible.state().${what}`)
const button = async (text: string) => w.click('#layer .dialog button', await w.js(`[...document.querySelectorAll('#layer .dialog button')].findIndex((b) => b.textContent.startsWith(${JSON.stringify(text)}))`))
const fromMenu = async (text: string) => { await w.click('#proj'); await w.menuPick(text) }
type Rect = { x: number; y: number; w: number; h: number }
/** Where a dialog's button is: the `nth` whose text begins like this. */
const spot = (text: string, nth = 0): Promise<Rect | null> => w.js(`(() => { const r = [...document.querySelectorAll('#layer .dialog button')].filter((b) => b.textContent.startsWith(${JSON.stringify(text)}))[${nth}]?.getBoundingClientRect(); return r ? { x: r.x, y: r.y, w: r.width, h: r.height } : null })()`)
/** A double-click where the two lie over each other: Windows counts, the second click is a 2. */
async function doubleClick(a: Rect, b = a) {
  const mid = (p: number, l: number, p2: number, l2: number) => (Math.max(p, p2) + Math.min(p + l, p2 + l2)) / 2
  const x = mid(a.x, a.w, b.x, b.w), y = mid(a.y, a.h, b.y, b.h)
  await w.clickAt(x, y, 50); await sleep(60); await w.clickAt(x, y, 50, 2)
}
const never = async () => ((await run('project.unsaved'))?.data?.unsaved ?? []).map((u: any) => u.name).sort().join()

try {
  // 1. A song that was never saved, and the power goes.
  await open()
  check('the first start of all asks nothing', !(await title()), await title())
  await run(`project.rate 44100; track.add Evening; clip.place Evening 0 "${cdFile}"; track.gain Evening -3`)
  await sleep(300)
  await crash()
  await open()
  const offered = await soon(title, (t) => /never saved/.test(t))
  check('a song that was never saved is offered after a crash', /never saved/.test(offered), offered)
  check('...and that window is sound', (await w.popupProblems()).length === 0, (await w.popupProblems()).join('; '))
  await button('Bring it back')
  const back = await soon(w.project, (p) => p.tracks.length === 1)
  check('...brought back whole', back.tracks[0]?.name === 'Evening' && back.tracks[0].gain_db === -3 && back.clips.length === 1 && await page('folder') === null && await page('dirty') === true, JSON.stringify([back.tracks.length, back.clips.length]))
  await sleep(300)

  // 2. Again, and this time something else is begun first.
  await crash()
  await open()
  await soon(title, (t) => /never saved/.test(t))
  await w.escape()
  await run('track.add Other')
  await fromMenu('Songs never saved')
  await soon(title, (t) => /never saved/.test(t))
  await button('Bring it back')
  const asks = await soon(title, (t) => /Save changes/.test(t))
  if (/Save changes/.test(asks)) await button('Don')
  const evening = await soon(names, (n) => n === 'Evening')
  check('brought back in place of another unsaved one, after asking about that', /Save changes/.test(asks) && evening === 'Evening', `"${asks}", then ${evening}; ${await told()}`)

  // 3. Saved. Nothing is offered any more, and "Don't save" meant it.
  const folder = join(saveRoot, 'Evening song'), file = join(folder, 'Evening song.crucible')
  check('it is saved', (await run(`project.save "${file}"`))?.ok && existsSync(file))
  errors.push(...w.pageErrors); w.ws.close(); await stop(app!)
  await open()
  await sleep(1500)
  check('once saved, or dropped with "Don\'t save", nothing is offered at the next start', !(await title()), await title())

  // 4. A saved song with changes, and the power goes.
  await run(`project.open "${file}"; track.add Late; track.add Later`)
  await sleep(300)
  await crash()
  await open(file)
  const all = await soon(names, (n) => n.split(',').length === 3)
  check('a crash after the last save: the changes come back with the song, and it says so', all === 'Evening,Late,Later' && /unsaved changes came back/.test(await soon(told, (t) => /came back/.test(t))), `${all}; ${await told()}`)
  await w.key('s', 'KeyS', 83, 2)
  await soon(() => page('dirty'), (d) => !d)

  // 5. An earlier version, as a copy.
  await fromMenu('Earlier versions')
  await soon(title, (t) => /Earlier versions/.test(t))
  const kept = await w.js(`document.querySelectorAll('#layer [data-do="open"]').length`)
  await button('Open a copy')
  const old = await soon(names, (n) => n === 'Evening')
  check('an earlier version opens as a copy, not saved yet', kept >= 1 && old === 'Evening' && await page('folder') === null && await page('dirty') === true, `${kept} kept; ${old}; ${await told()}`)
  check('...and the song itself is as it was saved', readFileSync(file, 'utf8').includes('"Later"'))

  // 6. Its folder is renamed in Explorer while it is open.
  await run(`project.open "${file}" --discard; track.add Moved`)
  renameSync(folder, join(saveRoot, 'Evening song, final'))
  await w.key('s', 'KeyS', 83, 2)
  const where = await soon(title, (t) => /^Save project/.test(t))
  const why = await w.js(`document.querySelector('#layer .dialog')?.textContent ?? ''`)
  check('the folder was renamed meanwhile: Save says so and asks where', /^Save project/.test(where) && /Nothing is lost/.test(why) && !existsSync(folder), `"${where}"; the old folder is ${existsSync(folder) ? 'there again' : 'not made again'}`)
  await w.escape()
  check('...and nothing was lost', /Moved/.test(await names()) && await page('dirty') === true)
  await run(`project.save "${join(saveRoot, 'Evening again', 'Evening again.crucible')}"`)

  // 7. A take, and the power goes in the middle of it.
  await run('master.gain -60; plugin.scan')
  await run('track.add Keys; instrument.set Keys "Crucible Test Tone"; project.save')
  const rec = await run('transport.record --from 8 --count-in off')
  await sleep(500)
  for (const k of [60, 64, 67]) { await run(`instrument.note Keys ${k} --seconds 0.3`); await sleep(500) }
  await sleep(1500)
  await crash()
  await open(join(saveRoot, 'Evening again', 'Evening again.crucible'))
  const take = await soon(w.project, (p) => p.clips.some((c: any) => c.content.kind === 'midi'))
  const notes = take.clips.find((c: any) => c.content.kind === 'midi')?.content.notes ?? []
  check('a take that a crash cut off is there again, and it says so', rec?.ok && notes.length === 3 && take.clips.at(-1).start >= 8 * PPQ - 1 && /A take came back/.test(await told()), `${notes.length} of 3 notes; ${await told()}`)

  // 8. A file that is damaged comes in as far as it goes, and it is said.
  const hurt = join(saveRoot, 'cut short.wav'), whole = readFileSync(cdFile)
  writeFileSync(hurt, whole.subarray(0, Math.round(whole.length * 0.6)))
  const n0 = (await w.project()).clips.length, panel = await w.rectOf('#panel')
  await w.drop([hurt], panel.cx, panel.cy)
  const clips = await soon(async () => (await w.project()).clips.length, (n) => n > n0)
  const said = await soon(told, (t) => /damaged or incomplete/.test(t))
  check('a file cut short comes in, and the window says how much is missing', clips === n0 + 1 && /W5041.*damaged or incomplete.*could be read/.test(said), said.slice(-240))

  // 9. An export with a Solo left on: said before, and once after.
  await run('track.solo Evening --state on')
  await w.key('E', 'KeyE', 69, 10)
  await soon(title, (t) => t === 'Export')
  const before = await soon(() => w.js(`document.querySelector('#layer [data-left]:not([hidden])')?.textContent ?? ''`))
  await w.js(`(() => { const f = document.querySelector('#layer [data-file]'); f.value = ${JSON.stringify(join(saveRoot, 'Solo.wav'))}; f.dispatchEvent(new Event('input')) })()`)
  await w.click('#layer [data-go]')
  const after = await soon(told, (t) => /Exported/.test(t), 150)
  const twice = (after.split('Exported').at(-1) ?? '').split('not soloed').length - 1
  check('an export names the tracks that a Solo leaves out, before and after, once each', /Keys.*not soloed|not soloed.*Keys/.test(before) && twice === 1, `before: ${before.trim()} | after: ${after.slice(-260)}`)

  // 9b. The same, and Save as, with a double-click. The name is taken, and after the first click the button
  // says "Replace it"; or it is not, and there is a Cancel.
  const wav = join(saveRoot, 'Theirs.wav'), other = join(saveRoot, 'Other', 'Other.crucible')
  writeFileSync(wav, 'theirs')
  mkdirSync(join(saveRoot, 'Other'))
  copyFileSync(cdFile, other)
  const goTwice = async (open: () => Promise<unknown>, field: string, value: string) => {
    await open()
    await soon(title)
    await w.js(`(() => { const f = document.querySelector('#layer [${field}]'); f.value = ${JSON.stringify(value)}; f.dispatchEvent(new Event('input')) })()`)
    await doubleClick(await w.rectOf('#layer [data-go]'))
    const says = await soon(() => w.js(`document.querySelector('#layer .sub.bad:not([data-left] *)')?.textContent ?? (document.querySelector('#layer .dialog') ? '' : 'done')`), Boolean, 150)
    await sleep(400)
    await w.escape()
    return says
  }
  const byExport = () => w.key('E', 'KeyE', 69, 10), taken = await goTwice(byExport, 'data-file', wav), saved = await goTwice(() => w.key('S', 'KeyS', 83, 10), 'data-name', 'Other')
  check('a double-click on Export or Save does not replace what is there already', /already there/.test(taken) && readFileSync(wav, 'utf8') === 'theirs' && /already there/.test(saved) && readFileSync(other).equals(readFileSync(cdFile)), `Export: ${taken} | Save: ${saved}`)
  await run(`clip.place Evening 2000 "${cdFile}"`) // long enough that it still runs at the second click
  const free = await goTwice(byExport, 'data-file', join(saveRoot, 'Free.wav'))
  check('...and does not stop the export it has just begun', free === 'done' && existsSync(join(saveRoot, 'Free.wav')), free)
  // Space in a plugin's window meanwhile waited for the export, and the song then started by itself.
  await byExport()
  await soon(title)
  await w.js(`(() => { const f = document.querySelector('#layer [data-file]'); f.value = ${JSON.stringify(join(saveRoot, 'Space.wav'))}; f.dispatchEvent(new Event('input')) })()`)
  await w.click('#layer [data-go]')
  const during = await soon(() => w.js(`!!document.querySelector('#layer .dialog.running')`), Boolean)
  await w.js(`window.__TAURI_INTERNALS__.invoke('plugin:event|emit', { event: 'plugin-key', payload: 'Space' })`)
  await soon(async () => !(await title()), Boolean, 300)
  await sleep(800)
  check('Play pressed during an export does not start the song after it', during && existsSync(join(saveRoot, 'Space.wav')) && (await w.status()).playing === false, `an export ran: ${during}`)

  // The gear with a double-click: the second one fell on the dark beside the dialog, and closed it again.
  await w.escape()
  await doubleClick(await w.js(`(({ x, y, width: w, height: h }) => ({ x, y, w, h }))(document.querySelector('#gear').getBoundingClientRect())`))
  await sleep(300)
  check('a double-click on the gear opens Settings, and does not close it again', /Settings/.test(await title()), await title())
  await w.escape()

  // 10. "Delete" in the list of songs never saved, with a double-click, as some click everything: the
  // question comes up right under it, and so does its "Delete it".
  for (const name of ['Rubbish', 'Keeper']) {
    await run(`project.new --discard; project.rename ${name}; track.add ${name}`)
    await sleep(300)
    await crash()
    await open()
    await soon(title, (t) => /never saved/.test(t))
    await w.escape()
  }
  await fromMenu('Songs never saved')
  await soon(title, (t) => /never saved/.test(t))
  const del = (await spot('Delete', 1))!
  await button('Delete')
  await soon(title, (t) => /^Delete/.test(t))
  const sure = (await spot('Delete it'))!
  await w.escape()
  await fromMenu('Songs never saved')
  await soon(title, (t) => /never saved/.test(t))
  await doubleClick(del, sure)
  await sleep(500)
  const deletes = await title()
  check('a double-click on "Delete" asks, and does not answer as well', deletes === 'Delete Rubbish?' && await never() === 'Keeper,Rubbish', `"${deletes}", still there: ${await never()}`)
  if (/^Delete/.test(deletes)) await button('Delete it')
  await soon(never, (n) => n === 'Keeper')
  const left = existsSync(join(`${saveRoot}-data`, 'unsaved')) ? readdirSync(join(`${saveRoot}-data`, 'unsaved')) : []
  check('a song never saved can be deleted from the list', await never() === 'Keeper' && !left.some((d) => { try { return readFileSync(join(`${saveRoot}-data`, 'unsaved', d, 'journal.log'), 'utf8').includes('Rubbish') } catch { return false } }), left.join())
  await w.escape()

  // 10b. A song whose instrument takes its time to load, and clicks that come meanwhile: on another row,
  // and a double-click. The first song was dropped for good, or a question came up out of nowhere.
  const faults = join(`${saveRoot}-plugins`, 'vst3', 'Crucible Test Tone.vst3', 'Contents', 'x86_64-win', 'faults.txt')
  await run('project.new --discard; project.rename Birthday; track.add Birthday; instrument.set Birthday "Crucible Test Tone"')
  await sleep(300)
  await crash()
  writeFileSync(faults, 'initialize:slow=2500')
  await open()
  await soon(title, (t) => /never saved/.test(t))
  const row2 = (await spot('Bring it back', 1))!
  await button('Bring it back')
  await w.clickAt(row2.x + row2.w / 2, row2.y + row2.h / 2)
  const asked = await soon(title, (t) => /Save changes/.test(t), 22)
  if (/Save changes/.test(asked)) await button('Don')
  await soon(names, (n) => n === 'Birthday', 80)
  await sleep(500)
  check('while one song is being brought back, a click on another does nothing', !/Save changes/.test(asked) && !(await title()) && await names() === 'Birthday' && await never() === 'Keeper', `"${asked}", then ${await names()}, still there: ${await never()}`)
  const slowly = join(saveRoot, 'Birthday', 'Birthday.crucible')
  await run(`project.save "${slowly}"; track.gain Birthday -3; project.save`)
  await fromMenu('Earlier versions')
  await soon(title, (t) => /Earlier versions/.test(t))
  await doubleClick((await spot('Open a copy'))!)
  await soon(told, (t) => /Opened a copy/.test(t))
  await sleep(3000)
  check('a double-click on "Open a copy" opens one, and asks nothing afterwards', !(await title()) && await page('folder') === null, await title())
  await run(`project.open "${slowly}" --discard; project.new; project.forget "${(await run('project.unsaved')).data.unsaved[0].folder}"`)
  rmSync(faults)

  // 11. Out of a ZIP file: Explorer unpacks the song into a temporary folder and starts Crucible with it.
  const again = join(saveRoot, 'Evening again', 'Evening again.crucible'), temp = join(`${saveRoot}-temp`, 'Temp1_Songs.zip')
  mkdirSync(temp, { recursive: true })
  copyFileSync(again, join(temp, 'Zipped.crucible'))
  const place = () => w.js(`localStorage.getItem('crucible.place') ?? ''`)
  errors.push(...w.pageErrors); w.ws.close(); await stop(app!)
  await open(join(temp, 'Zipped.crucible'))
  const zipSaid = await soon(told, (t) => /temporary folder/.test(t))
  check('a song out of a ZIP file: the window says so, and nothing is unsaved yet', /temporary folder/.test(zipSaid) && !(await page('dirty')), zipSaid)
  await w.key('s', 'KeyS', 83, 2)
  await soon(title, (t) => /^Save project/.test(t))
  const offeredPlace = await w.js(`document.querySelector('#layer [data-in]')?.value ?? 'no question'`)
  check('...Save asks where to, and does not offer the temporary folder', offeredPlace !== 'no question' && !`${offeredPlace} ${await place()}`.includes('-temp'), `"${offeredPlace}", the last place "${await place()}"`)
  await w.escape()
  await run('track.add "Not in the ZIP"')
  await sleep(300)
  await crash()

  // 12. The next start is a double-click on another song: it opens, and the one left behind is told of.
  await open(again)
  const both = await soon(told, (t) => /never saved/.test(t))
  check('a start with a song tells of another that was never saved, and does not get in the way', /Opened/.test(both) && /A song was never saved/.test(both) && !(await title()), both)
  await fromMenu('Songs never saved')
  await soon(title, (t) => /never saved/.test(t))
  await button('Bring it back')
  const fromThere = await soon(names, (n) => /Not in the ZIP/.test(n))
  check('...what was done to the song out of the ZIP file is brought back', /Evening.*Not in the ZIP/.test(fromThere) && await page('folder') === null, fromThere)

  // It is saved there by name after all, and the power goes: from then on it is a song like any other.
  await run(`project.save "${join(temp, 'Named.crucible')}"; track.add "After that"`)
  await sleep(300)
  await crash()
  await open(join(temp, 'Named.crucible'))
  const named = await soon(names, (n) => /After that/.test(n)), namedSaid = await soon(told, (t) => /temporary folder/.test(t))
  check('a song saved in the temporary folder by name: what a crash leaves of it comes back', /Not in the ZIP.*After that/.test(named) && /came back/.test(namedSaid) && /Save as/.test(namedSaid) && !/ZIP file/.test(namedSaid) && !(await place()).includes('-temp'), `${named}; ${namedSaid}; the last place "${await place()}"`)

  // 13. The file of the song that is open is double-clicked once more, to get back to the window.
  await run(`project.open "${again}" --discard; track.gain Evening -4`)
  const undo = await page('undo'), second = start(again)
  await soon(() => !alive(second.pid))
  const answer = await soon(async () => `${await title()} | ${await told()}`, (t) => /open already|Save changes/.test(t))
  check('the open song double-clicked again stays as it is, with its changes and its undo', /open already/.test(answer) && !/Save changes/.test(answer) && undo && await page('undo') === undo && await page('dirty') === true, answer)
  if (await title()) await w.escape()
  // By another path to it, as a mapped drive or a link is one.
  const link = join(saveRoot, 'A link')
  symlinkSync(dirname(again), link, 'junction')
  await w.js(`document.getElementById('toasts').replaceChildren()`)
  const third = start(join(link, basename(again)))
  await soon(() => !alive(third.pid))
  const linked = await soon(async () => `${await title()} | ${await told()}`, (t) => /open already|Save changes/.test(t))
  check('...also by another path to it', /open already/.test(linked) && !(await title()) && await page('undo') === undo && await page('dirty') === true, linked)
  if (await title()) await w.escape()
  rmdirSync(link)

  // Its folder is dragged onto the window, which is what Explorer shows of a song: the song opens.
  await run('project.save')
  await run('project.new')
  const lanes = await w.rectOf('#timeline')
  await w.drop([dirname(again)], lanes.cx, lanes.cy)
  const byFolder = await soon(() => page('file'), Boolean)
  check("a song's own folder dropped on the window opens the song", String(byFolder).toLowerCase() === again.toLowerCase(), `${byFolder} | ${await told()}`)

  // Its name typed with the ending: the same name, not Song.crucible\Song.crucible.crucible.
  await w.key('S', 'KeyS', 83, 10)
  await soon(title)
  await w.js(`(() => { for (const [f, v] of [['data-name', 'Twice.crucible'], ['data-in', ${JSON.stringify(saveRoot)}]]) { const e = document.querySelector('#layer [' + f + ']'); e.value = v; e.dispatchEvent(new Event('input')) } })()`)
  await button('Save')
  await soon(async () => !(await title()))
  check('a name typed with its ending is the name', existsSync(join(saveRoot, 'Twice', 'Twice.crucible')) && !existsSync(join(saveRoot, 'Twice.crucible')), String(await page('file')))
  await run(`project.open "${again}" --discard; track.gain Evening -4`)

  // 14. The oldest of ten earlier versions, with changes that are saved on the way: that save drops it.
  // And a change made while the list is up, as a knob in a plugin's own window makes one. On a small
  // laptop's screen, where the list is longer than the window and the wheel has to reach its end.
  await w.send('Emulation.setDeviceMetricsOverride', { width: 1366, height: 689, deviceScaleFactor: 0, mobile: false })
  for (let i = 0; i < 11; i++) await run(`track.gain Evening -${i + 5}; project.save`)
  await run('track.gain Evening -20')
  await fromMenu('Earlier versions')
  const first = await soon(title)
  if (/Save changes/.test(first)) { await button('Save'); await soon(title, (t) => /Earlier versions/.test(t)) }
  const versions = await w.js(`document.querySelectorAll('#layer [data-do="open"]').length`)
  const pickOldest = async () => {
    const list = await w.rectOf('#layer .content')
    for (let i = 0; i < 5; i++) await w.wheel(list.cx, list.cy, 120)
    await w.click('#layer [data-do="open"]', versions - 1)
    return await soon(async () => `${await title()} | ${await told()}`, (t) => /Save changes|Opened a copy|could not be opened/.test(t))
  }
  await run('track.gain Evening -21')
  const then = await pickOldest()
  if (/Save changes/.test(then)) await button('Save')
  const listed = await soon(title, (t) => /Earlier versions/.test(t))
  check('a change made while the list is up is asked about, and the list comes again', /Save changes/.test(then) && /Earlier versions/.test(listed) && readFileSync(again, 'utf8').includes('-21.0'), `${then}; then "${listed}"`)
  if (/Earlier versions/.test(listed)) await pickOldest()
  const oldest = await soon(told, (t) => /Opened a copy|could not be opened/.test(t))
  await w.send('Emulation.clearDeviceMetricsOverride')
  check('the oldest earlier version opens, also when the changes are saved first', versions === 10 && /Opened a copy/.test(oldest) && !/could not/.test(oldest) && await page('folder') === null, `${versions} versions; ${oldest.slice(-200)}`)

  // 15. Another song is opened while the waveforms of the first are still being read: 40 seconds each, at
  // another rate than the song's.
  const cd = readFileSync(cdFile), long = Buffer.concat([cd.subarray(0, 44), ...Array(20).fill(cd.subarray(44))])
  long.writeUInt32LE(long.length - 8, 4)
  long.writeUInt32LE(long.length - 44, 40)
  mkdirSync(join(saveRoot, 'Stems'))
  const stems = Array.from({ length: 8 }, (_, i) => join(saveRoot, 'Stems', `stem ${i + 1}.wav`))
  for (const s of stems) writeFileSync(s, long)
  const mix = join(saveRoot, 'Stems', 'Stems.crucible')
  await run(`project.new --discard; track.add Stems; ${stems.map((s, i) => `clip.place Stems ${i} "${s}" --convert`).join('; ')}; project.save "${mix}"; project.new`)
  const lines = () => readFileSync(logFile, 'utf8').split('\n'), peaks = (l: string) => l.includes('> audio.peaks') && l.includes('stem ')
  const before15 = lines().filter(peaks).length
  await run(`project.open "${mix}"`)
  await soon(() => lines().filter(peaks).length > before15, Boolean, 100)
  await run(`project.open "${again}"`)
  await sleep(3000)
  const all15 = lines(), late = all15.slice(all15.findLastIndex((l) => l.includes('> project.open'))).filter(peaks).length
  check('the waveforms of the song before are not read into the next one', all15.filter(peaks).length > before15 && late === 0, `${late} of ${stems.length} were read after the other song was opened`)

  // What Explorer, a power cut and a copy from a CD do to a song whose recording is in its folder. First its
  // folder is renamed while it is open, and it is saved into the folder as that is called now.
  const stage = join(saveRoot, 'Stage'), final = join(saveRoot, 'Stage, final'), song = join(final, 'Stage, final.crucible')
  const type = (field: string, text: string) => w.js(`(() => { const f = document.querySelector('#layer [data-${field}]'); f.value = ${JSON.stringify(text)}; f.dispatchEvent(new Event('input')) })()`)
  const dialogText = () => w.js(`document.querySelector('#layer .dialog')?.textContent ?? ''`)
  const ctrlS = () => w.key('s', 'KeyS', 83, 2)
  mkdirSync(stage)
  copyFileSync(cdFile, join(stage, 'take.wav'))
  await run(`project.new --discard; project.rate 44100; track.add One; clip.place One 0 "${join(stage, 'take.wav')}"; project.save "${stage}"; track.add Two`)
  await sleep(500) // its waveform is read
  renameSync(stage, final)
  await ctrlS()
  await soon(title, (t) => /^Save project/.test(t))
  await type('name', 'Stage, final')
  await type('in', saveRoot)
  await button('Save')
  await soon(title, (t) => !t)
  const lost = await page('missing')
  check('saved into its renamed folder, a song has its recording there', !(await title()) && lost.length === 0 && /"source": "take.wav"/.test(readFileSync(song, 'utf8')) && !existsSync(stage), `missing: ${JSON.stringify(lost)}; ${await dialogText()}`)

  // Its file is empty: the earlier versions are offered, and one of them takes its place.
  await run('track.add Three; project.save; project.new')
  writeFileSync(song, '')
  await w.drop([song], panel.cx, panel.cy)
  const broken = await soon(title, (t) => /could not be opened/.test(t)), brokenText = await dialogText()
  if (broken) await button('Open a copy')
  const older = await soon(names, (n) => n === 'One,Two')
  check('a song whose file is damaged: the window offers its earlier versions', /^Stage, final could not be opened/.test(broken) && /is empty.*1 earlier version/.test(brokenText) && older === 'One,Two', `"${brokenText}", then ${older}; ${await told()}`)
  await ctrlS()
  await soon(title, (t) => /^Save project/.test(t))
  await button('Save')
  await soon(dialogText, (t) => /Replace it, or/.test(t))
  await button('Replace it')
  await soon(title, (t) => !t)
  check('...and saved under the old name, that one is the song again', /"Two"/.test(readFileSync(song, 'utf8')) && (await page('missing')).length === 0 && !(await page('dirty')), await dialogText())

  // Marked read-only.
  chmodSync(song, 0o444)
  await run('track.add Four')
  await ctrlS()
  await soon(title)
  const locked = await dialogText()
  check('a song marked read-only: Save says so and offers another place', /^Save project/.test(await title()) && /marked read-only.*Nothing is lost/.test(locked), `${locked.slice(0, 300)}; ${await told()}`)
  await w.escape()
  chmodSync(song, 0o666)
  await ctrlS()
  check('...and once it is not, Save saves', !(await soon(() => page('dirty'), (d) => !d)) && /"Four"/.test(readFileSync(song, 'utf8')))

  // An export while its recording is somewhere else.
  await run('project.new')
  renameSync(join(final, 'take.wav'), join(final, 'away.wav'))
  await run(`project.open "${song}"`)
  await w.key('E', 'KeyE', 69, 10)
  await soon(title, (t) => t === 'Export')
  await type('file', join(saveRoot, 'Lacking.wav'))
  await w.click('#layer [data-go]')
  const refused = await soon(() => w.js(`document.querySelector('#layer [data-say].bad')?.textContent ?? ''`))
  check('an export with a recording missing says in words why there is none', /^An audio file the project uses is missing.*take\.wav.*E5018/.test(refused) && !existsSync(join(saveRoot, 'Lacking.wav')), refused)
  await w.escape()

  // Save as with copies of 600 recordings: how far it is, and a Cancel that does what it says.
  const many = join(saveRoot, 'Many'), short = Buffer.from(readFileSync(cdFile).subarray(0, 44 + 4410 * 4)), samples = 44 + 8
  short.writeUInt32LE(short.length - 8, 4)
  short.writeUInt32LE(short.length - 44, 40)
  mkdirSync(many)
  const place600: string[] = []
  for (let i = 0; i < 600; i++) {
    short.writeInt16LE(i, samples)
    writeFileSync(join(many, `hit ${i}.wav`), short)
    place600.push(`clip.place Hits ${i} "${join(many, `hit ${i}.wav`)}"`)
  }
  await run(`project.new; project.rate 44100; track.add Hits; ${place600.join('; ')}`)
  await soon(async () => (await w.project()).clips.length, (n) => n === 600, 300)
  await ctrlS()
  await soon(title, (t) => /^Save project/.test(t))
  await type('name', 'Packed')
  await type('in', saveRoot)
  await w.click('#layer [data-copy]')
  await button('Save')
  const far = await soon(() => w.js(`document.querySelector('#layer .pct')?.textContent ?? ''`), (t) => /\d+ of 600/.test(t))
  await w.escape()
  const up = await title()
  await w.click('#layer [data-stop]')
  // (Until the engine has answered, the box still says what it said before.)
  await soon(() => w.js(`!document.querySelector('#layer [data-stop]')`))
  const stopped = await w.js(`document.querySelector('#layer [data-where]')?.textContent ?? ''`)
  check('a Save as that copies says how far it is, and Cancel stops it with nothing left behind', /Copying its audio files: \d+ of 600/.test(far) && /^Save project/.test(up) && /^Stopped\./.test(stopped) && !existsSync(join(saveRoot, 'Packed')) && await page('folder') === null, `"${far}", then "${stopped}"; ${await told()}`)
  await button('Save')
  await soon(title, (t) => !t, 600)
  check('...and Save after that saves it with all of them', !(await title()) && readdirSync(join(saveRoot, 'Packed')).length === 601 && !(await page('dirty')), await dialogText())
  await run('project.new')

  // 16. The page is gone for good, and the copy of the song that Windows' own question saves lacks a sound.
  errors.push(...w.pageErrors); w.ws.close(); await stop(app!)
  const copy = join(saveRoot, 'Rescued', 'Rescued.crucible')
  env.CRUCIBLE_TEST_PICK_COPY = copy
  writeFileSync(faults, 'getState:false')
  await open()
  await run('track.add Keys; instrument.set Keys "Crucible Test Tone"; track.add "Not saved"')
  errors.push(...w.pageErrors); w.ws.close()
  await toBrowser(port, 'Browser.crash').catch(() => {})
  await sleep(800)
  await tool('close-window', '--pid', String(app!.pid))
  await tool('press', 'Crucible', 'yes')
  await sleep(1500)
  const stays = alive(app!.pid), lacks = stays ? await tool('press', 'Crucible', 'no') : 'it ended'
  check('a copy that could not be saved whole is said to be so before the program ends', stays && /not all of it.*E4007/s.test(lacks) && readFileSync(copy, 'utf8').includes('"Not saved"'), lacks.trim().slice(0, 400))
  check('...and "No" ends it then', await soon(() => !alive(app!.pid), Boolean, 150))

  check('no errors in the window\'s own code', errors.length === 0, errors[0]?.slice(0, 300))
} catch (e) { check('the run came to its end', false, String(e).slice(0, 500)) }
if (app) { w!.ws.close(); await stop(app) }
let bad: string[] = []
try { bad = readFileSync(logFile, 'utf8').split('\n').filter((l) => / ERROR E9003 | PANIC | CRASH /.test(l)) } catch { /* no log */ }
check('the log has no crash', bad.length === 0, bad[0]?.slice(0, 200))
await cleanUp()
console.log(`\n${passed} passed, ${failed} failed`)
process.exit(failed ? 1 : 0)
