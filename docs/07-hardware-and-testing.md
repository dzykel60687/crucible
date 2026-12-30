# 07. Hardware and testing

## The four machines

| Machine | Role | Audio | Driver path | Notes |
|---|---|---|---|---|
| **Dev workstation** | Where the code is written today | Realtek built-in, Jabra headset, Thunderbolt dock | None suitable | Lenovo laptop. No ASIO interface, no MIDI keyboard, no VST3 plugins. Cannot run any hardware test. Test builds are copied from `dist/` to the music machines. |
| **Lynx machine** | Reference. Record and judge here. | Lynx PCI card, model not yet given | Lynx's own ASIO driver | Confirm Lynx still publishes a driver for that card on its Windows version. |
| **Behringer machine** (his home desktop) | Where he tests today | Behringer UMC202HD 192k, M-Audio Axiom 61 keyboard | The UMC's own ASIO driver ("UMC ASIO Driver") | Keyscape installed (2026-11-27); he will add free instruments. Plugins are not tailored to any one instrument (his word, 2026-11-27). |
| **Laptop** | Arranging on the go | ASUS Vivobook S 16 Flip TN3604YA. Ryzen, 32 GB. Realtek ALC294, confirmed from the hardware ID `VEN_10EC&DEV_0294`. | No ASIO. WASAPI exclusive mode. | Ships with Dolby Atmos and speaker-flattering processing. Not for judging a mix. Plug the Behringer in for anything played or judged by ear. A Bluetooth speaker is paired with it. Never monitor through Bluetooth. Touchscreen. |

All test machines run Windows 10 or 11. Each has a different generic MIDI keyboard.
Exact interface models do not matter: the DAW uses whatever drivers are installed (D-018).

## What three machines force into the design

- Two Windows audio paths from the start: ASIO and WASAPI exclusive mode.
- Device and buffer settings are stored per machine, never in the project.
- MIDI records from all connected inputs by default. Nothing binds to a keyboard's name unless
  the person chooses one for a track (D-044, `track.input`).
- Audio files sit inside the project folder and are referenced by relative path.
- Plugins are identified by class ID, not by path.
- Omnisphere and Keyscape must be installed with the same sound library on every machine.
  The project stores their settings, not their sounds.

## The open workflow question

The dev workstation cannot test audio, MIDI or plugins. Until that changes, every hardware test
needs a build carried to another machine and a report carried back. That loop sets the pace of
the whole project.

Options, for Dzyan to choose:

| Option | Loop speed | Cost |
|---|---|---|
| Develop directly on the Lynx machine | Fastest. Claude builds and Dzyan tests in the same session. | Needs Rust, Node and Claude Code installed there. |
| Develop here, copy builds across | Slow. One round trip per bug. | Nothing to install on the music machines. |
| Develop here, test on the laptop with the Behringer plugged in | Middle. The laptop can sit next to this workstation. | Covers two of the three driver paths, not the Lynx. |

Recorded as blocker 2 in `STATUS.md`.

## What a machine can verify and what it cannot

A coding session has no ears, no eyes on a plugin window, and no licensed plugins.

**Verifiable by machine, with no one present:**

- Code compiles. Unit tests pass.
- Every offline-render test in `04-audio-quality.md`: null test, determinism, gain and pan law.
- The audio callback does not allocate.
- Project files save, load and survive a simulated crash.
- Devices and plugins are enumerated correctly on the machine it runs on.
- A free VST3 instrument loads, processes audio and returns its state, once one is installed.
- The front end renders and holds its frame rate in a browser with fake data.
- The real window under a hand's clicks, drags and keys: `node tools/gui-test.ts` (every GUI bug
  found gets a check there). It plays a few seconds through the default device.
- The real window in chaos (D-061): `node tools/gui-chaos.ts`, a minute of random clicks, drags,
  keys, dropped files, play, stop, export, save and open, by a seed; at -60 dB, so it can run while
  the computer is used. `--seed N --minutes M` chooses the same acts again, or makes it longer;
  what they find on the screen can differ, so the log of what was done tells a run. When something
  breaks it keeps the log and the list of what was done in `target/gui-chaos-<seed>.log`.
  `--slow` adds a slow PC: answers late and in another order, and one command in 200 refused.
  `--bad-plugin` adds an instrument that is slow, refuses, resizes its window or calls the host all the
  time, as the seed says or as given: `--bad-plugin "storm getState:slow=300"`.
- The parts the window depends on, ended one after the other: `node tools/gui-kill.ts` (the page's
  process, the graphics process, the browser, a page that hangs, a bug in a command; and the start:
  one window per person, also while the first one hangs or is still opening a song, and where it was
  the last time). Three minutes.
- The window in other hands: `node tools/gui-hands.ts` (five keyboards, a mouse's wheel as Windows
  sends it, a touchpad, a finger, the keyboard alone, a contrast theme, another screen, answers that
  are rare). Two minutes.
- A big song and a long day: `node tools/gui-big.ts` (300 tracks and 5,000 clips against 10 and 200,
  with time budgets; everything that opens and closes 400 times, after which nothing may have grown).
- The program ends, whatever a plugin does while it is taken down: `node tools/gui-exit.ts`, seven
  faults, the real window closed and the project opened again after each (about three minutes).
- Windows' own file windows: `node tools/gui-files.ts` (awkward names, several files at once, a file that is
  there already, a drive that goes away, the program killed in a song without a name). About a minute.
- A song's life: `node tools/gui-life.ts` (never saved, a crash, brought back, its folder renamed, its file
  damaged or read-only, an earlier version, out of a ZIP, copied with its recordings, double-clicks).
  About two minutes.
- All `tools/gui-*.ts` run out of sight, on a desktop of their own, and 60 dB down; `--show` and `--sound`
  bring both back. Not two `gui-test.ts` at once, and nothing big beside it: it measures dropouts.
  Explorer would open on the person's own desktop, so what "Show in Explorer" would mark is only written
  down (`CRUCIBLE_TEST_SHOW`).
- Plugins that behave badly (2026-12-28): `faults.rs` in `crucible-engine` and in `crucible-plugin-host`,
  part of `cargo test`. The test instrument goes wrong as a file beside it says, and what ends or hangs
  a program happens in a child of the test program. `CRUCIBLE_FAULT=setState` runs only those rows of the
  engine's table. Windows open on a hidden desktop.
- The engine under random commands: `chaos.rs`, part of `cargo test` (`CRUCIBLE_CHAOS=<runs>` for more,
  `<from>-<to>` for some of the seeds). With the same variable: `oracle.rs`, where random songs must
  sound, sample by sample, as a second mixer says, and edits must change only what they should; and
  `fuzz.rs`, damaged files and garbled commands. A failure names its seed.
  The tests never open a sound device (`stand_in.rs` plays its part), nor a MIDI keyboard.
- Drivers and keyboards that misbehave (2026-12-28). The two stand-ins (`crucible-audio-io` and
  `crucible-midi-io`, `stand_in.rs`) take a list of faults (`Manners`) or make one from a seed: buffers
  of 0 to 8,192 frames, in bursts, late, at the wrong pace; a driver that opens one time in three,
  hangs in opening or stopping, falls silent or dies; inputs on another clock, one or 18 of them;
  keyboards that vanish, come back under the same id, are held by another program, or flood. Each
  fault alone is a test in `crates/crucible-engine/src/play/manners.rs`; all of them together run in
  `chaos.rs`. The waits are the real ones: tests put the engine's clock forward (`Again::ahead`).
- Which ASIO driver and which input belong to an output, on some sixteen machines by the names of
  their devices: `crates/crucible-audio-io/tests/machines.txt`. A new machine is one more block.

**Needs Dzyan:**

- Anything involving Omnisphere or Keyscape.
- Whether sound actually comes out, and whether it is clean.
- Latency by feel.
- Whether a plugin's editor looks and behaves right.
- Clicks, dropouts and drift during a long session.
- Whether the interface looks good.

Every session report keeps these two lists separate. See rule 3 in `CLAUDE.md`.

## How a hardware test is run

1. The session writes a checklist to `test-reports/` from `TEMPLATE.md`, naming the build to use.
2. Dzyan runs it on the named machine and fills in the results, or dictates them.
3. The filled-in report stays in the repo as the record.
4. A failure includes what he saw and heard, the buffer size, the device, and any log file the program wrote.

The program should write a plain-text diagnostic log on every run: devices found, driver in
use, sample rate, buffer size, plugins loaded, overruns counted. That log is the main way a
session learns what happened on a machine it cannot see.

## Plugin compatibility table

Filled in as plugins are tested. Empty until M0.

| Plugin | Version | Machine | Loads | Editor | Plays | State recall | Offline render | Notes |
|---|---|---|---|---|---|---|---|---|
| Omnisphere | | | | | | | | |
| Keyscape | | | | | | | | |

## Translation checks for finished music

Not software tests. These are the listening checks the DAW's tools are built to support.

1. Mix on the most neutral setup: the Lynx machine with studio monitors or reference
   headphones, all enhancement off.
2. Check on ordinary headphones and on basic powered speakers.
3. Press mono. Fix anything that disappears.
4. Compare with a commercial reference at matched loudness.
5. For live use, leave headroom and do not pre-limit.

## Platform notes

- The machine table is Windows-only today. Add rows when a Mac or Linux machine joins.
- The diagnostic log format should be identical on every platform so reports compare cleanly.
- On macOS the driver-path column disappears, since the built-in audio system is used.
- The reference plugins cannot be tested on Linux. A Linux test matrix needs its own reference
  instruments, for example Pianoteq, u-he synths or Surge XT.
