# 06. Roadmap

Each milestone has pass or fail criteria. A milestone is not done until Dzyan has confirmed the
parts that need hardware or ears. Time estimates are Claude's rough guesses, not commitments.

The order is deliberate: the two riskiest unknowns are tested first with throwaway code, before
anything is built on top of them.

## M0. The Omnisphere test program

**Question it answers:** can a Rust program host Omnisphere on Windows with low latency?
If not, the project as specified is not viable in Rust and Dzyan needs to know that early.

Throwaway code in `spikes/m0-omnisphere`. No Tauri. A plain window or console program.

**Step A, machine-verifiable on the dev workstation:**

- [x] Lists audio output devices. ASIO devices are listed since 2026-11-23: the ASIO feature is on in every build (D-035).
- [x] Lists MIDI input devices.
- [x] Scans the standard VST3 folders and prints each plugin's name, vendor, class ID and type.
- [x] Scanning runs in a separate process, so a plugin that crashes on load does not kill the program.

Done 2026-11-20 as `crucible diag`. Verified on the dev workstation, which has no plugins, so the
"prints each plugin" item is proven only by tests and broken fake bundles.

**Step B code:** `spikes/m0-omnisphere` (`m0-play`). Untested. Checklist:
`docs/test-reports/2026-11-20-M0-stepB-checklist.md`. Known limit: shared-mode audio only, so the
latency item is tested through `--exclusive` (WASAPI exclusive mode). ASIO is compiled in (D-035) and
reachable through `transport.play` and `audio.output`; `m0-play` itself still has no ASIO switch.

**Step B, needs Dzyan and his hardware:**

- [ ] Loads Omnisphere. Loads Keyscape.
- [ ] Opens each plugin's editor in a floating window. The editor is fully usable, including typing in the patch browser.
- [ ] Notes from a MIDI keyboard produce sound through the audio device.
- [ ] Latency feels immediate at a buffer size the machine sustains without dropouts.
- [ ] Sixty minutes of playing and preset switching with no crash and no dropout.
- [ ] Plugin state saves to a file. After a restart it restores and the same patch sounds.
- [ ] Renders ten seconds of a held chord to a WAV file offline.
- [ ] Repeated on all three machines: Lynx through ASIO, Behringer through its driver, laptop through exclusive mode.

**Exit:** all of step B passes on the Lynx machine and at least loads and plays on the other two.
**If it fails:** record exactly what failed in `08-decisions.md` and stop for a decision. Options
then are a lower-level host layer, an out-of-process host, or a C++ plugin-hosting sidecar.

Rough size: days to write, then as long as the test loop with Dzyan takes.

## M1. The Tauri stress prototype

**Question it answers:** can a web-technology interface stay smooth doing DAW things, and do
plugin windows behave inside a Tauri app?

- [x] A Tauri 2 app starts and shows the main-screen mockup from `05-gui-design-brief.md`.
  Done 2026-11-20 (D-025): `app/`, wired to the real engine, demo stand-ins for the rest.
- [ ] A canvas timeline with five thousand synthetic clips scrolls and zooms at sixty frames per second.
  *2026-11-22: 2,253 clips and 40,000 notes draw in 1.35 ms a frame (0.55 ms zoomed out) in
  the browser; edits round-trip in 4 ms. Frame rate itself still needs a visible window.*
- [ ] Thirty-two meters update sixty times a second, driven from the Rust side over the bridge.
- [ ] A playhead moves smoothly, interpolated in the UI from engine timestamps.
- [ ] The M0 plugin host is embedded: a plugin editor floats above the main window. *Built
  2026-11-27 (D-044); machine-checked with the test instrument; no real plugin seen yet.*
- [ ] Keyboard focus moves correctly between the main window and the plugin window. Space bar still plays and stops.
- [ ] Measured on the Lynx machine and on the laptop.
- [ ] Dzyan has looked at the mockup and said what he likes and dislikes.

**Exit:** all pass, and Dzyan approves the visual direction.
**If it fails:** a few days of optimisation. If still failing, switch the front end to egui.
The headless engine design means nothing else is lost.

The canvas and meter parts can be built and measured in an ordinary browser with fake data
before M0 has passed.

## M2. Engine core

- [ ] Workspace and crates as laid out in `02-architecture.md`.
- [x] Transport: play, stop, locate, loop. *Play, stop and locate built 2026-11-23 at Dzyan's
  request, before M0 passed (D-034): `transport.*` commands, the window's play button, playhead
  and meters. Loop: 2026-12-29 (D-065).*
- [ ] Audio tracks: import, play, record, with latency-compensated recording. *Import built
  2026-11-22, playback 2026-11-23 (D-034). Files are used where they are (D-049), other rates converted on
  request (D-039); AIFF, M4A, OGG and MIDI files since 2026-12-29 (D-066). Recording sound not yet (Q19).*
- [ ] Mixing: gain, pan, mute, solo, master. *Built in the offline render 2026-11-22 and tested
  (D-030 pan law); live playback calls the same `render` since 2026-11-23 and matches the export bit for bit.*
- [x] Metronome and tempo. *2026-12-29, with one bar of count-in (D-065).*
- [ ] Offline render to WAV through the same render path as playback. *Offline half built
  2026-11-22: `project.export`, 16/24/32f, streaming, 420x real time on the dev laptop. Playback
  must call the same `render`.*
- [ ] Project save, load, autosave and crash journal. *Save, load and crash journal done 2026-11-20 (D-022); autosave not yet.*
- [ ] All machine-checkable tests in `04-audio-quality.md` pass.
- [ ] The command-line harness can do everything above with no UI. *Command layer and `crucible` CLI built 2026-11-20; grows with each feature.*

## M3. MIDI and instruments

- [ ] MIDI tracks, recording from all inputs, playback. *Built 2026-11-27 (D-044): clips' notes
  play through the track's instrument, keyboards play it live (all of them, or one keyboard or
  channel per track). What is played is recorded into a clip since 2026-11-28 (D-047), after a bar of count-in
  since 2026-12-29 (D-065). Not yet: pitch bend and wheel.*
- [ ] VST3 instruments in the render graph, with state saved in the project. *Built 2026-11-27
  at Dzyan's request, before M0 (D-044). Not yet heard with a real plugin.*
- [x] A basic piano roll: add, move, resize, delete notes, velocity. *Several notes at once, copy and paste, zoom,
  scroll and hearing a note since 2026-12-29 (D-064).*
- [ ] Plugin delay compensation.
- [ ] Missing-plugin placeholders that preserve state. *Built 2026-11-27 (D-044).*
- [ ] A project made on one machine opens correctly on the other two.

## M4. Editing and effects

- [ ] Clip editing: split, trim, move, fade, crossfade. (Split, trim, move, fades and marking part of a track: done, D-027, D-045. Muting a clip and keeping one of several takes: D-067. Crossfade: not yet.)
- [ ] Undo and redo across everything. *Built into the command layer from the start (2026-11-20); covers every edit command.*
- [ ] VST3 effects as inserts on tracks and master.
- [ ] Built-in essentials reused from `..\music-editor`, if Dzyan wants them. *Reverb, IR Reverb,
  Delay and Echo built 2026-11-23 (D-033) as track inserts, offline export only until playback
  exists. EQ and compressor still open (Q9).*

## M5. Quality and translation tools

- [ ] Loudness and true-peak meters, headroom readout, latching clip light.
- [ ] Mono button. Reference A/B.
- [ ] Export dialog with the defaults and warnings in `04-audio-quality.md`. WAV and FLAC.

## M6. Hardening

- [ ] Crash recovery proven by killing the app mid-session.
- [ ] A long-session soak test on each machine.
- [ ] An installer.
- [ ] A plugin compatibility table.
- [ ] First hand-off to another engineer.

## Later, in no fixed order

- macOS port. Linux port. See `03-platform-notes.md`.
- CLAP plugin format.
- Freeze track to audio.
- One aux send.
- Lossy export.
- Out-of-process plugin hosting.

## What can be done without Dzyan present

For unattended sessions. Anything not on this list waits for him.

- Workspace scaffolding and anything that only needs to compile.
- M0 step A.
- The engine's offline render path and every test in `04-audio-quality.md`.
- The project file format, with save and load tests.
- Waveform peak generation.
- The front-end canvas work, measured in a browser with fake data.
- Writing his test checklists.

## Platform notes

- M0 through M6 are Windows work. Each milestone's code still follows the seam rules.
- From M2 on, add a compile check of the portable crates for macOS and Linux targets.
- The macOS port is the natural second platform because the reference plugins run there.
- Do not start a port until M6 is done on Windows. That is Dzyan's stated order.
