// The parts the window depends on, ended one after the other under a running song: the process that
// draws the page, the one for the graphics card, the browser as a whole, a page that hangs, a command
// with a bug in it. What has to hold each time: the window is back with the same song, or a question
// is there; the X closes the program; nothing unsaved is lost without having been asked about. And
// the start: one window per person, where it was the last time.
//
//   node tools/gui-kill.ts                          # tests target/release/crucible-app.exe
//
// Under three minutes. Only processes this run has started are ended. Exit code 0: every check passed.
//
// PLATFORM: Windows, as gui-window.ts.
import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import type { ChildProcess } from 'node:child_process'
import { alive, attach, repo, setUp, sleep, toBrowser } from './gui-window.ts'

const exe = resolve(process.argv.slice(2).find((a) => !a.startsWith('--')) ?? join(repo, 'target', 'release', 'crucible-app.exe'))
const port = process.env.CRUCIBLE_TEST_PORT ?? '9335'
const { saveRoot, env, logFile, tool, start, stop, cleanUp } = setUp(exe, port, 'gui-kill')
env.CRUCIBLE_TEST_PANIC = '1'
const copy = join(saveRoot, 'Rescued', 'Rescued.crucible')
env.CRUCIBLE_TEST_PICK_COPY = copy
let failed = 0, passed = 0
const check = (name: string, ok: unknown, detail = '') => { if (ok) passed++; else failed++; console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  (${detail})` : ''}`) }
const log = () => { try { return readFileSync(logFile, 'utf8') } catch { return '' } }
const soon = async <T>(f: () => Promise<T> | T, ok: (v: T) => boolean = Boolean, seconds = 15) => { const t = Date.now(); let v = await f(); while (!ok(v) && Date.now() - t < seconds * 1000) { await sleep(150); v = await f() } return v }
const over = <T>(work: Promise<T>, seconds: number): Promise<T | null> => Promise.race([work, sleep(seconds * 1000).then(() => null)])
const ended = (app: ChildProcess, seconds: number) => soon(() => !alive(app.pid), Boolean, seconds)

let app: ChildProcess | null = null
type Win = NonNullable<Awaited<ReturnType<typeof attach>>>
async function open(...args: string[]): Promise<Win> {
  if (app) await stop(app)
  // Songs that the start before left unsaved are not what is tested here, and would be offered.
  rmSync(join(`${saveRoot}-data`, 'unsaved'), { recursive: true, force: true })
  app = start(...args)
  const win = await attach(port)
  if (!win) throw new Error('the window did not open its debugging port')
  await sleep(700)
  return win
}
const names = (win: Win) => over(win.js(`window.__crucible?.state().project.tracks.map((t) => t.name).join() ?? ''`).catch(() => ''), 4)
const toasts = (win: Win) => over(win.js(`[...document.querySelectorAll('#toasts .toast')].map((t) => t.textContent).join(' | ')`).catch(() => ''), 4)
const run = (win: Win, line: string, seconds = 10) => over(win.js(`window.__crucible.run(${JSON.stringify(line)}, { quiet: true, handles: 'all' }).then((r) => r.at(-1) ?? null)`).catch(() => null), seconds)
const SONG = 'project.demo; master.gain -60; track.add "Not saved"; transport.play --from 0'
const closeAsked = () => tool('close-window', '--pid', String(app!.pid))
/** The page again after it was lost: the debugging port shows it once it is there. */
async function again(): Promise<Win | null> { await sleep(500); return over(attach(port), 25) }

try {
  // 1. A bug in one command.
  {
    const win = await open()
    await run(win, SONG)
    const bug = await run(win, 'test.panic', 6)
    check('a bug in a command comes back as an answer', bug?.code === 'E9002', JSON.stringify(bug))
    const next = await run(win, 'track.add "After it"', 6)
    check('...and the next command runs', next?.ok === true, JSON.stringify(next)?.slice(0, 120))
    win.ws.close()
  }

  // 2. The graphics process: the canvases lose what was drawn on them.
  {
    const win = await open()
    await run(win, SONG.replace('; transport.play --from 0', ''))
    // How many different colours are in a line through the first track's clips.
    const colours = () => win.js(`(() => { const c = document.getElementById('timeline'), d = c.getContext('2d').getImageData(0, Math.round(60 * devicePixelRatio), c.width, 1).data, s = new Set(); for (let i = 0; i < d.length; i += 4) s.add(d[i] * 65536 + d[i + 1] * 256 + d[i + 2]); return s.size })()`)
    const before = await soon(colours, (n) => n > 3, 8)
    await toBrowser(port, 'Browser.crashGpuProcess')
    await sleep(500)
    const lost = await colours(), after = await soon(colours, (n) => n === before, 10)
    check('the graphics process ends: the timeline is drawn again without a click', before > 3 && after === before, `${before} colours, ${lost}, then ${after}`)
    win.ws.close()
  }

  // 3. The page's process ends while the song plays.
  {
    const win = await open()
    await run(win, SONG)
    const was = await names(win)
    void win.send('Page.crash')
    win.ws.close()
    const t0 = Date.now(), back = await again()
    const now = back && await soon(() => names(back), (n) => n === was)
    check('the page\'s process ends: the window comes back with the same song', now === was, `${now ?? 'no page'}, after ${((Date.now() - t0) / 1000).toFixed(1)} s`)
    const s = back && await over(back.status(), 5)
    check('...which plays on, and the window shows it', s?.playing && await back!.js(`window.__crucible.tp.playing`), JSON.stringify(s)?.slice(0, 80))
    const told = back && await soon(() => toasts(back), (t) => /loaded again/.test(t ?? ''), 5)
    check('...and says what happened', /loaded again/.test(told ?? ''), told ?? '')
    back?.ws.close()
  }

  // 4. A page that hangs. It cannot be loaded again from outside, so the person is asked.
  {
    const song = join(saveRoot, 'Kept', 'Kept.crucible')
    let win = await open()
    await run(win, `track.add Kept; project.save "${song}"; ${SONG.replace('project.demo; ', '')}`)
    void win.js('for (;;) {}').catch(() => {})
    await sleep(300)
    win.ws.close()
    const t0 = Date.now(), said = await tool('press', 'Crucible', 'no')
    check('a page that hangs: the system\'s own window offers to save a copy, by itself', /pressed no: .*still there/.test(said) && Date.now() - t0 < 40_000, `after ${((Date.now() - t0) / 1000).toFixed(0)} s`)
    check('...and "No" ends the program', await ended(app!, 15))
    win = await open(song)
    const kept = await soon(() => names(win), (n) => /Kept/.test(n ?? ''))
    check('...without the changes, also at the next opening', kept === 'Kept', `tracks: ${kept}`)
    win.ws.close()
  }

  // 5. The browser as a whole: nothing can be drawn any more, and the song is still there.
  {
    const win = await open()
    await run(win, SONG)
    win.ws.close()
    await toBrowser(port, 'Browser.crash').catch(() => {})
    await sleep(800)
    await closeAsked()
    const said = await tool('press', 'Crucible', 'cancel')
    await sleep(500)
    check('the browser ends: the window\'s X asks, with the system\'s own window, whether to save a copy', /pressed cancel: .*still there.*not saved/.test(said) && alive(app!.pid), said.trim().slice(0, 160))
    await closeAsked()
    await tool('press', 'Crucible', 'yes')
    const gone = await ended(app!, 20)
    const kept = existsSync(copy) ? readFileSync(copy, 'utf8') : ''
    check('...the copy holds everything, and the program ends', gone && kept.includes('"Not saved"'), gone ? copy : 'still running')
  }
  {
    const win = await open()
    win.ws.close()
    await toBrowser(port, 'Browser.crash').catch(() => {})
    await sleep(500)
    await closeAsked()
    check('with nothing to save it closes without a question', await ended(app!, 12))
  }

  // Busy is not gone. A page that takes its time, and a main thread that loads one big instrument after
  // the other (the page's answer comes through it): the page's own question comes, and only that.
  {
    const gone = /does not answer the window's X/
    let win = await open()
    await run(win, SONG)
    await run(win, 'transport.stop')
    void win.js('(() => { const t = Date.now(); while (Date.now() - t < 4500); })()').catch(() => {})
    await sleep(200)
    await closeAsked()
    const asks = () => over(win.js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`).catch(() => ''), 4)
    const slow = await soon(asks, (t) => /Save changes/.test(t ?? ''))
    check('the X while the page is busy: only the page asks', /Save changes/.test(slow ?? '') && !gone.test(log()), `"${slow}"`)
    win.ws.close()
    if (gone.test(log())) app!.kill() // two questions at once: neither is waited for

    // The X has to come between the two, or nothing is tested: on a busy PC now and then it does not.
    let loaded: string | null = '', waited = 0
    for (let i = 0; i < 4 && waited < 6; i++) {
      win = await open()
      await run(win, SONG)
      await run(win, 'transport.stop')
      await run(win, 'test.hold 3 8', 0.2)
      await closeAsked()
      loaded = await soon(asks, (t) => /Save changes/.test(t ?? ''), 25)
      const at = (what: RegExp) => +(log().split('\n').find((l) => what.test(l))?.match(/\+([\d.]+)s/)?.[1] ?? 0)
      // The page's question is there long before the program hears of it.
      waited = await soon<number>(() => at(/popup opened: Save changes/), Boolean, 15) - at(/asked the window to close/)
      win.ws.close()
      if (gone.test(log())) app!.kill()
    }
    check('...and while instruments are loaded: the same', waited >= 6 && /Save changes/.test(loaded ?? '') && !gone.test(log()), `"${loaded}", ${waited.toFixed(1)} s after the X`)
  }

  // A plugin's own window is told to close before the one it belongs to goes.
  {
    const win = await open()
    await run(win, 'plugin.scan', 30)
    const shown = await run(win, 'track.add Keys; instrument.set Keys "Crucible Test Tone"; instrument.show Keys', 30)
    const saved = await run(win, `project.save "${join(saveRoot, 'Keys', 'Keys.crucible')}"`, 30) // so that nothing is asked
    await sleep(300)
    await closeAsked()
    const gone = await ended(app!, 12), l = log(), hidden = l.search(/ > instrument\.hide/), released = l.search(/the program is closing/)
    check('closing with a plugin\'s window open closes that one first', shown?.ok && saved?.ok && gone && hidden > 0 && hidden < released, `${shown?.message ?? ''} hidden at ${hidden}, closing at ${released}`)
    win.ws.close()
  }

  // 6. Started again while it is open: one window, which gets the file.
  {
    const song = join(saveRoot, 'Other song', 'Other song.crucible')
    let win = await open()
    await run(win, `track.add Other; project.save "${song}"; project.new --discard; track.add "Not saved"`)
    const pid = app!.pid, second = start(song)
    const quick = await soon(() => !alive(second.pid), Boolean, 6)
    const asked = await soon(() => win.js(`document.querySelector('#layer .dialog h2')?.textContent ?? ''`), (t) => /Save changes/.test(t), 6)
    check('a second start ends, and the window that is open asks about its unsaved changes', quick && alive(pid) && /Save changes/.test(asked), `"${asked}"${quick ? '' : ', the second one still runs'}`)
    if (!quick) second.kill()
    else {
      await win.js(`[...document.querySelectorAll('#layer footer button')].find((b) => /^Don/.test(b.textContent))?.click()`)
      check('...and then opens the file', (await soon(() => names(win), (n) => n === 'Other')) === 'Other')
      check('...with the log of the first start unbroken', /Not saved/.test(log()) && /started Crucible again/.test(log()))
      const third = start()
      check('a second start without a file ends as well, and changes nothing', await soon(() => !alive(third.pid), Boolean, 6) && (await names(win)) === 'Other')
    }
    // One that hangs, or loads for long: the second one asks. If it comes free after all, it has the file.
    await run(win, 'project.new --discard')
    await run(win, 'test.hold 8', 0.2) // its answer comes when that is over
    const fourth = start(song), t0 = Date.now()
    await sleep(3000)
    const waits = alive(fourth.pid)
    const free = await soon(() => names(win), (n) => n === 'Other', 20), after = ((Date.now() - t0) / 1000).toFixed(1)
    const said = waits ? await tool('press', 'Crucible', 'yes') : 'it ended without a word'
    check('a second start while the first one hangs waits, and asks', waits && /does not answer/.test(said), said.trim().slice(0, 140))
    check('...the first one takes the file once it is free, and then there is no second one', free === 'Other' && await soon(() => !alive(fourth.pid), Boolean, 6), `${free}, after ${after} s`)
    if (alive(fourth.pid)) fourth.kill()
    win.ws.close()

    // The second start's file is not lost while the first one's is still opening.
    const first = join(saveRoot, 'First song', 'First song.crucible')
    win = await open()
    await run(win, `track.add First; project.save "${first}"`)
    win.ws.close()
    env.CRUCIBLE_TEST_SLOW_OPEN = '1'
    win = await open(first)
    delete env.CRUCIBLE_TEST_SLOW_OPEN
    await soon(() => /project\.open/.test(log()), Boolean, 10)
    start(song)
    const both = await soon(() => names(win), (n) => n === 'Other', 15)
    check('a second start while the first song is still opening: its song comes after that one', both === 'Other', `tracks: ${both}`)
    win.ws.close()

    // 7. Where the window was. The desktop of the tests has the screens of the real one.
    win = await open()
    await tool('size-window', '--pid', String(app!.pid), '1000', '640')
    await sleep(1500)
    const was = (await tool('place', '--pid', String(app!.pid))).trim()
    await win.js(`(() => { const c = window.__crucible; c.ui.snap = 1; document.getElementById('gear').click() })()`)
    await sleep(300)
    await win.js(`document.querySelectorAll('.settings nav button')[2].click()`)
    await win.js(`document.querySelector('[data-accent="#5aa2ff"]').click()`)
    await win.js(`document.querySelector('[data-x="reduceMotion"]').click()`)
    await win.escape()
    win.ws.close()
    win = await open()
    const now = (await tool('place', '--pid', String(app!.pid))).trim()
    check('the window comes back where it was and as large', now === was && was.endsWith('1000 640'), `${was}, then ${now}`)
    const look = await win.js(`[getComputedStyle(document.documentElement).getPropertyValue('--accent').trim(), getComputedStyle(document.documentElement).getPropertyValue('--t').trim()]`)
    check('...in the colour that was chosen, and without motion', look[0] === '#5aa2ff' && look[1] === '0ms', look.join(', '))
    await tool('size-window', '--pid', String(app!.pid), 'maximize')
    await sleep(1500)
    win.ws.close()
    win = await open()
    check('...or filling the screen', /maximized/.test(await tool('place', '--pid', String(app!.pid))), (await tool('place', '--pid', String(app!.pid))).trim())
    win.ws.close()
    await stop(app!)
    writeFileSync(join(`${saveRoot}-data`, 'window.json'), JSON.stringify({ x: -30000, y: -30000, w: 900, h: 600, full: false }))
    win = await open()
    const [x, y] = (await tool('place', '--pid', String(app!.pid))).split(' ').map(Number)
    check('a place on a screen that is gone is not used', x > -20000 && y > -20000, `${x}, ${y}`)
    win.ws.close()
  }
} catch (e) { check('the run came to its end', false, String(e).slice(0, 400)) }
if (app) await stop(app)
await cleanUp()
console.log(`\n${passed} passed, ${failed} failed`)
process.exit(failed ? 1 : 0)
