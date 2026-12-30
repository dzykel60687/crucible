# 08. Decision log

**Decided** means Dzyan made the call. Do not re-argue it. If new evidence appears, append it
under the entry and raise it with him.

**Proposed** means Claude recommends it and Dzyan has not yet confirmed. It can be built on,
but say so when reporting, and ask at the next natural point.

All entries dated 2026-11-19 unless noted.

---

## D-001. Build a DAW even though good ones exist. *Decided.*

Reason: a learning project in Rust and a tool with a clean interface for a small group. Not a
cost saving. Dzyan was explicit that "it already exists" is not a reason to stop.

## D-002. The engine is written in Rust. *Decided.*

Reason: Dzyan wants a practical Rust project. Rust also suits real-time audio.
Cost accepted: Rust plugin hosting on Windows is thin and unproven. The proven route would have
been C++ with JUCE or Tracktion Engine.

## D-003. Windows first, perfected there. Never tied to Windows. *Decided.*

macOS and Linux follow later. Dzyan will not test them for a while. Every doc carries platform
notes and the code keeps OS-specific parts behind seams. Contract: `03-platform-notes.md`.

## D-004. Reference plugins are Omnisphere and Keyscape, plus mainstream VST3. *Decided.*

Consequence: MIDI tracks, MIDI recording and a piano roll are mandatory, because both are
instruments. Not every plugin has to work.
Fact: Spectrasonics ships no Linux build. Linux will use other instruments.

## D-005. VST3 is the only plugin format in version 1. *Proposed.*

Reason: it covers the reference plugins on Windows and macOS. The SDK is MIT-licensed since 3.8.
Deferred: CLAP, which is cheap to add. Not planned: VST2, AU, AAX, LV2.

## D-006. The interface is Tauri 2 with a TypeScript front end. *Decided.*

Ruled out by Dzyan: Electron.
Fallback if the M1 stress test fails: egui.

Evidence gathered before the decision:

| Option | Why not |
|---|---|
| egui | Best for custom drawing and has the most early DAW precedents, but looks are entirely self-built, it is pre-1.0 and breaks on upgrades. Kept as the fallback. |
| Slint | Stable and has paid support, but its own vendor lists missing desktop features: shortcuts, popup windows, multi-window, drag and drop. |
| iced | One release in twelve months. Calls itself experimental. Its own FAQ concedes the documentation is poor. |
| GPUI | The official package has not been released in a year. The community builds on forks. |
| Qt from Rust | Tiny community. A 2025 survey could not build it on Windows. Would make the front end C++. |
| Dioxus | Pre-1.0, no named shipped desktop app found, and it uses the same web engine as Tauri anyway. |

Why Tauri: top of every community measure by a wide margin, stable since 2022, Windows is its
most reliable platform, and web styling gives a modern look with the least effort.

Costs accepted:
- A bridge between the interface and the engine. Meters, playhead and waveforms need deliberate design.
- Two languages.
- Linux is its weakest platform. Linux is also the lowest priority.
- The timeline must be canvas-drawn.

Cautions on record:
- No mature DAW exists on any Rust toolkit, Tauri included.
- Only one public write-up shows a VST3 plugin window working from a Tauri app.
- The author of the Meadowlark DAW rejected egui, iced, Slint and web technology in 2023 and
  wrote his own toolkit.
- Tauri 3 is in alpha. Stay on the stable 2.x line.

## D-007. The engine is headless and the interface is replaceable. *Decided.*

The engine is a library driven by commands. It does not depend on Tauri. This is what makes the
egui fallback in D-006 real, and what lets a machine test the engine.

## D-008. Plugin editors are floating windows, never embedded. *Decided.*

Reason: embedding is the fragile path on every platform and in every toolkit examined.

## D-009. Both ASIO and WASAPI exclusive mode are supported from the start. *Decided.*

Reason: the Lynx machine uses ASIO and the laptop has no ASIO driver. Shared mode is offered
only as a labelled fallback, because it resamples and limits.

## D-010. Projects are portable folders. Device settings are per machine. *Decided.*

Reason: the same project is worked on across three machines with different audio hardware
and different MIDI keyboards.

## D-011. No code is copied or ported from GPL or AGPL projects. *Replaced by D-036, 2026-11-23.*

Reason at the time: it kept the licence choice open while Dzyan had not decided whether the
result would be open source. "If he chooses GPL for the whole project, this can be relaxed."
He did (D-036). Nothing was copied or ported while this stood.
Clean references: Steinberg's own MIT-licensed hosting examples, and the MIT `vst3-host` crate.

## D-012. Order of work: Omnisphere test first, Tauri stress test second, then the engine. *Decided.*

Reason: test the two riskiest unknowns with throwaway code before building on them.
Dzyan agreed to the spike-first plan and to the stress prototype as the GUI go or no-go.

## D-013. Audio is processed as 32-bit float. *Proposed.*

Reason: it is what VST3 plugins universally accept, and its range is far beyond any converter.
A 64-bit mix bus gives no audible benefit. The null test in `04-audio-quality.md` is the proof
that nothing is lost.
Reversible: yes, if a null test ever fails for a reason 64-bit would fix.

## D-014. Export defaults: 24-bit WAV at the project rate, no automatic processing. *Proposed.*

Full table in `04-audio-quality.md`. No lossy formats in version 1. No automatic limiter or
normaliser, ever.

## D-015. Front-end stack: TypeScript, React, Vite, Tailwind, Radix primitives, Canvas 2D. *Proposed.*

Reason: the most widely used combination, so the most examples and the best AI fluency. Radix
and Tailwind give a modern look quickly. Canvas 2D first, WebGL only if M1 demands it.
Reversible: cheaply, until M2 builds real screens.
Alternative worth knowing: Svelte is lighter. A Rust-written front end is possible but less mature.

*Revised 2026-11-20, still Proposed, after D-024 (lean rule):* the first GUI was built with plain
TypeScript, Vite and Canvas 2D, and no React, Tailwind or Radix. The whole UI is about 1,800 lines
with one runtime dependency (`@tauri-apps/api`). The screen is one fixed layout redrawn from
engine state, and canvases do the heavy drawing, so a component framework would add weight
without solving anything here. Revisit only if dialogs and forms multiply past what plain DOM
code handles cleanly.

## D-016. Plugins run in-process in version 1. *Proposed.*

Reason: out-of-process hosting costs latency and a great deal of complexity. The defence against
a plugin crash is frequent autosave and a crash journal. Plugin scanning does run in a separate
process. Revisit after M3.

## D-017. Stereo only. No sends or buses in version 1. *Proposed.*

Reason: priority 1. Routing complexity is a large part of what makes other DAWs intimidating.

## D-018. The DAW accepts whatever audio drivers are installed. *Decided 2026-11-20.*

Dzyan: "whatever Windows drivers are installed or get installed with soundcard hookup should be
accepted." So no per-model support. Order of preference per device: its ASIO driver if one is
installed, else WASAPI exclusive mode, else WASAPI shared mode with a visible warning.
Supersedes the old question about exact Lynx and Behringer models.

## D-019. Plugin scanning probes each plugin in a child copy of our own executable. *Proposed 2026-11-20.*

`crucible.exe probe-plugin <bundle>` loads one plugin and prints one marked JSON line. The parent
kills it after a timeout (default 60 s, because big sample instruments are slow to instantiate).
Rejected: vst3-host's own isolated probe, because it needs a separate `vst3-host-probe.exe`
shipped next to the app. Ours needs nothing extra and is covered by tests that simulate a
crashing, a hanging and a noisy plugin.

## D-020. WASAPI exclusive mode uses the `wasapi` crate, behind our own API. *Proposed 2026-11-20.*

`wasapi` 0.27 is MIT-licensed and maintained by the author of the `rubato` resampler and
CamillaDSP. cpal cannot do exclusive mode (T2). The portable API is `exclusive_capabilities`,
`exclusive_stream_test` and `open_exclusive_output` in `crucible-audio-io`. Format preference: 32-bit
float, then 24-bit in 32, packed 24-bit, 32-bit int, 16-bit. Conversion from the engine's float
clamps and does not dither, which is acceptable for monitoring only.
Verified on the dev laptop's Realtek output: 3 ms buffer, steady timing, zero dropouts.

## D-021. Diagnostics: coded errors, write-through session logs, crash capture. *Proposed 2026-11-20.*

Asked for by Dzyan: "make sure our app is very good at providing error codes and logs that are
easy for you and others to diagnose."

- Every user-visible problem carries a stable code (`E2004`, `W2101`) with a one-line meaning
  and what to try. Codes are grouped by area and map to process exit codes. The list lives in
  `crates/crucible-diagnostics/src/codes.rs`; `docs/11-error-codes.md` is generated from it and a test
  keeps them in step.
- One log file per run in the per-user log folder, written line by line rather than at exit,
  so a crash cannot lose it. The header records build fingerprint, command line, computer, OS,
  CPU and memory. Library messages (vst3-host, wasapi, midir) are captured through the `log`
  facade; vst3-host's step-by-step loading trace is switched on while a plugin loads.
- Native crashes are caught on Windows: the crashing module is named and a minidump written.
- `crucible report` bundles the machine check and recent logs into one file to send.
- Real-time rule kept: the audio thread only bumps counters. Library log records raised on a
  marked audio thread are dropped and counted. The main thread turns counter changes into
  timestamped warnings once a second.

New dependencies, all permissively licensed: `sysinfo` (MIT) for machine facts on all three
systems, `chrono` (MIT or Apache-2.0) for local time, `log` (MIT or Apache-2.0), `windows-sys`
(MIT or Apache-2.0, Windows only) for the crash handler.
Rejected: `tracing` (more than needed today, can replace the bridge later); external crash
reporters such as Sentry or crashpad (send data off the machine, or heavy C++ dependencies).

Verified on the dev laptop with a fake plugin built to crash with an access violation:
the scan survived and named it; `m0-play` logged each loading step, then the crash and module,
and wrote a 180 KB dump.

## D-022. Every user action is a named command; GUI, console and CLI are front ends to the same set. *Decided by Dzyan 2026-11-20.*

Asked by Dzyan: should the DAW be built "CLI first, GUI on top", like Windows or a firewall
that has a shell underneath?

Yes, with one correction: **command-API first, not CLI first.** The engine already takes
typed commands (`02-architecture.md`, "The bridge"). This makes that command set the public,
named surface:

- One registry of commands in the engine: a dotted name (`track.add`, `clip.move`,
  `transport.play`, `project.export`), typed arguments, help text, and whether it is undoable.
- The GUI calls commands by name through the bridge. A button never does work the command
  set cannot do.
- An in-app console runs the same commands as text, and shows the command behind each GUI action.
  Exchange's old management console worked this way with PowerShell cmdlets.
- `crucible` runs the same commands headless against a project file (batch export, tests, scripts).
  Later, optionally, it can attach to the running app over a local pipe restricted to the current user.
- The undo history and crash-recovery journal are lists of these commands, so a journal doubles
  as a replayable script and a bug reproduction.

Not commands: the audio thread (it receives compiled snapshots, never text), a plugin's own
editor window, and the in-between steps of a drag (only the final value is a command).

Rejected: the GUI shelling out to `crucible.exe` and parsing text. It is slow, loses typed errors,
and duplicates state. Also rejected: string commands inside the engine. Text is parsed only at
the console and CLI edge, into the same typed Rust values the GUI sends.

Cost: every feature needs a command definition before its button. That costs a little upfront
and pays back in tests, scripting and diagnosis.

Implemented 2026-11-20 at Dzyan's request, ahead of the rest of M2: the command framework
(`crucible-engine/src/command.rs`), the engine's project and track commands with undo, redo and the
crash journal (`crucible-engine/src/lib.rs`), the project store (`crucible-project`), and the `crucible`
CLI with one-shot, `-c`, `run` script, `shell` and `--json` modes. Not built: transport, audio
graph and plugins in the engine. Those wait for M0 to pass. The attach-to-running-app pipe waits
for the desktop app.

Implementation choices:
- A command is a row: name, typed arguments, help, effect, and a plain function. No macros, traits
  or dynamic dispatch beyond the function pointer.
- Undo stores whole copies of the project model, which is small plain data. No inverse commands
  to get wrong.
- History and the journal store a canonical text form with tracks as stable ids (`#3`), so a
  replay means the same thing after renames and moves.
- Track names may repeat; a name that matches more than one track is refused (E5004) and the
  position or id is used instead.

*Evidence added 2026-11-21, for Dzyan (`12-known-daw-problems.md` P7):* "a plugin's own editor
window" being outside the command set means 30 minutes of tweaking inside Omnisphere is outside
undo, the journal and crash recovery. Proposed fix for M3, not built: the plugin's "state changed"
notifications mark the project dirty, autosave captures plugin state on a timer, and one coarse
`plugin.state` journal entry is written per editor gesture or when the editor closes. The decision
itself stands.

## D-023. The product is called Crucible. *Decided by Dzyan 2026-11-20.*

User-facing text, the `crucible` command-line binary and the per-user folder
(`%LOCALAPPDATA%\Crucible`) use the name.

*Amended by Dzyan 2026-11-20:* he found the leftover `daw` names confusing, so the internals were
renamed too: the repository folder is `crucible` (was `rust-daw`) and the crates are `crucible-*`
(were `daw-*`). The error type keeps the name `DawError`: "DAW" there is the kind of program, not the
old name.
Not checked: trademarks. That only matters if Crucible is ever distributed beyond the small group.

---

## D-024. Build philosophy: small, fast, robust; the GUI must not cost the engine. *Decided by Dzyan 2026-11-20.*

"Think John Carmack style of programming ... We want that philosophy here." Written up as the six
rules and the budget table in `01-vision-and-priorities.md`, and the motion and effects budget in
`05-gui-design-brief.md`. Claude is asked to push back on GUI requests that cost frames or engine
time and to offer a middle ground.

## D-025. The first window is a full clickable mockup on the real engine. *Asked for by Dzyan 2026-11-20.*

He asked for the GUI now, "all the theoretical tabs and buttons ... with smooth, but minimal
animations", to evaluate the look. Built as `app/` (`crucible-app.exe`), ahead of M0 passing.
- Everything the engine can already do is real and goes through commands: tracks, gain, pan,
  mute, solo, rename, move, remove, tempo, time signature, sample rate, master gain, new, open,
  save, undo, redo and history. The console tab runs any command.
- Everything else is a stand-in in `app/src/demo.ts` with a "demo" tag on screen: transport,
  clips, piano-roll notes, meters, loudness, devices, plugins, settings values, export.
- Only what `05-gui-design-brief.md` lists is on screen, nothing extra: top bar, track headers,
  timeline, and Mixer, Piano roll, Clip editor and Console tabs. Settings is one page. Menus are
  one level deep. Claude added the in-app console from D-022 and history in the project menu.
- Motion: 120 ms transform and opacity transitions on state changes only. The draw loop stops
  when nothing moves. Work per playing frame measured at 0.38 ms in Chromium (budget 8 ms), after
  batching waveform drawing into one path. Before that it was 2.1 ms.
- Font: the system font (Segoe UI Variable on Windows) for now. The brief says to bundle one; the
  candidate, Inter, is OFL-licensed, which needs Dzyan's yes under the licence rule.
- The M1 stress items (5,000 clips, 32 meters from Rust, plugin window focus) are still open.
- Measured on the dev laptop, release build: window up and demo song built 0.69 s after launch
  (budget 1 s). `crucible-app.exe` is 9.4 MB. **Memory misses the 150 MB budget:** 391 MB private
  across 7 processes, the app at 29 MB and the rest WebView2's own browser, GPU and renderer
  processes. This is the baseline cost of a web view, not of Crucible's code. To decide at M1: count
  the web view separately in the budget, trim it (WebView2 flags, single renderer), or take it as a
  reason for the egui fallback (D-006).

*Correction 2026-11-23:* the 391 MB was the wrong measure: committed memory (private bytes),
most of it the GPU process reserving driver memory it does not use. What Task Manager shows,
the private working set summed over all seven processes, is **92 MB** at idle with the demo song
(GPU process 26, browser 27, renderer 22, Crucible 5, the rest small), so the budget is met.
Committed memory varies from 200 to 375 MB between runs with the GPU process. Tried: `--disable-gpu`
saves only 9 MB of real memory and loses GPU compositing; `--in-process-gpu` saves 7 MB and puts
GPU crashes in the browser process. Neither is worth it. Measured with
`tools/measure-memory.ps1`. The budget's unit is now written down in `01-vision-and-priorities.md`.

## D-026. Bundled typefaces: Inter and JetBrains Mono. *Decided by Dzyan 2026-11-21.*

"yes bundle interface types." Inter for the interface, JetBrains Mono for numbers in the console
and readouts. Both SIL Open Font License 1.1, which allows bundling in any app; licences sit beside
the files in `app/src/fonts`. Only the Latin and Latin Extended subsets are bundled (189 KB in
all); other scripts fall back to the system font. Vendored as files, not as an npm package, so
there is nothing to update and nothing extra in the build.

## D-027. Clips and notes live in the engine now; every mouse edit is one command. *Asked for by Dzyan 2026-11-21.*

He asked for intuitive mouse work: dragging, moving, copy and paste, clicking. Faking that in the
UI would have left undo, the crash journal and the CLI blind to it, so clips and notes moved into
the project model ahead of the rest of M2 (transport and audio still wait for M0).
- Model: `Clip { track, start, length, offset, gain_db, content }`, content audio (a source file
  name) or MIDI notes. Positions are integer ticks, 960 per beat (9,600,000 since D-050), so edits never drift. Format 2;
  format-1 projects open with no clips.
- Commands: `clip.add/remove/move/copy/trim/split/rename/gain/quantize/list/notes`,
  `note.add/remove/edit`, `edit.copy/cut/paste`, `project.demo`. A command naming several clips
  (`#3,#5`) is one undo step. The clipboard lives in the engine so the CLI and the window share
  it; `edit.copy` is journaled so a paste survives a crash (tested).
- Mouse model (`app/src/timeline.ts` header): click selects, Shift adds, Ctrl toggles; drag
  moves in time and across tracks; Ctrl+drag copies; dragging a clip edge trims; dragging empty
  space draws a selection box; a plain click there moves the playhead; double-click empty space
  on an instrument track makes a 1-bar MIDI clip. Snapping follows the grid control above the
  track list; Alt drags free. Drags preview locally and send one command on release.
- Keys: Ctrl+C/X/V, Ctrl+D duplicate, Ctrl+E split at the playhead (export moved to
  Ctrl+Shift+E), Del deletes clips, Ctrl+Del removes the track, arrows nudge.
- Piano roll: drag notes to move, drag the end to resize, velocity lane, Draw tool, double-click
  to delete, quantize. All `note.*` commands. (Since D-064 for several notes at once. The Draw tool stays; a
  double-click on empty space writes a note without it.)
- Audio waveforms are still made up (no import yet) and say so on screen.

## D-028. Layout themes. *Asked for by Dzyan 2026-11-21.*

"Give user a way to switch between a few different GUI setups ... some people just prefer
different layouts." Five layouts: Studio (default), Compact (laptop), Touch (bigger targets),
Side editor (editors on the right, full-height timeline) and Mixing (mixer takes most of the
screen). Chosen in Settings, Appearance, or with Ctrl+Shift+L; remembered per computer.
The lean rule shaped it: a layout is data, a name on the page that the stylesheet turns into
sizes and grid areas. Every layout runs the same views and code, so a new layout costs a few
lines of CSS and cannot break behaviour. Free-form docking and floating panels were not built:
they multiply states to test and are the clutter this project exists to avoid. A layout preference
is per-machine UI state, not a project command; it becomes a `prefs.*` command when the settings
file exists.

## D-029. Green accent and the mark (an anvil since 2026-11-25). *Decided by Dzyan 2026-11-21, 2026-11-25, 2026-11-26.*

"Instead of orange let's go with green, be a little subtle and seamless about it ... make a
musical/crucible like logo." Accent `#45c08f` (jade) at first, and no orange anywhere: track
colours are cool and muted so the accent and the red record and clip warnings stand out.
**Since 2026-11-26 the green is Excel's `#21a366`** (Dzyan: "our green is too pale, need
something closer to Excel green"), hover `#33c481` (Excel's light green). Excel's darker brand
greens (`#107c41`, `#217346`) were not taken: as text on the dark background they fall below
4.5:1 contrast; `#21a366` gives 5.6:1, and the dark button text on it 5.8:1.
The mark was a crucible with a sound wave cut through its body. **Since 2026-11-25 it is an
anvil** (Dzyan: "Logo should also be an anvil instead of the vase"). The first try, side on
with a thin wave, "looks like a T"; the second, from above with notes, did not read either. The
third follows a reference picture he sent: the classic anvil side on (long horn, step block, face
plate with an overhanging heel, deep waist curves, two feet and an arch), its edges drawn as thin
lines, and a sound wave on the side. `app/icon.py` (standard-library Python) draws the app icon
and prints the SVG for `app/src/icons.ts`, from one set of shapes. Accent swatches in Settings
start with the green; the others stay as choices.

**Since 2026-11-26 the logo is number 3 of three rounds of drawings (25 in all):** the same anvil,
analyser bars rising off its face like sparks, and two beamed eighth notes cut into its body
(Dzyan: "Let's make 3 logo for now"). He saved five alternatives in case it changes:
5 (the anvil in a ring of analyser bars), 6 (on a piano keyboard), 13 (on a music staff),
15 (in front of an audio waveform) and 17 (in front of tall analyser bars). They are in
`docs/logo-options/` (`options.py` draws them, `index.html` shows them), under the numbers he
picked by. He rejected: the pot or crucible shapes, flames, hammers, a C monogram, the anvil as
a note, and rings of sound around it.

## D-030. Pan law: balance, centre is unity. *Proposed by Claude 2026-11-22.*

`04-audio-quality.md` rule 3 says a track at 0 dB and centre pan passes samples unchanged, so
the pan law cannot attenuate the centre. Chosen: balance. Centre multiplies both channels by
exactly 1.0; turning right fades the left channel with a cosine (half right: left at -3 dB) to
silence at hard right, and the mirror for left. Nothing is ever boosted. A mono file feeds both
sides. Tested in `crucible-engine/src/audio.rs` (`gain_and_pan_laws`).
Rejected: constant-power -3 dB centre (breaks rule 3 and the null test), -4.5 and -6 dB centre
laws (same). If Dzyan wants a constant-power option for mono sources later, it is a per-track
setting, never a hidden default.

## D-031. Audio clips keep real time; files are copied in; other rates are refused. *Proposed by Claude 2026-11-22.*

**Superseded in part by D-049 (2026-11-29, Dzyan's yes):** files are no longer copied in (D-039 had already stopped converting them); they are used where they are.

Built overnight because Dzyan asked to test making WAV and MP3 files, mixing and exporting, and
because the roadmap's unattended list allows the offline render path and peak generation.
- An audio clip records its file's length in frames and its rate (project format 3). Its start,
  length and offset stay in ticks like every clip, so editing code is shared. `project.tempo`
  re-expresses audio windows at the new tempo: a clip stays on its beat and keeps its sound and
  duration. `project.rate` is refused while audio at another rate is used.
- `audio.import` copies a WAV byte for byte into `audio/`, or decodes MP3 and FLAC once into a
  32-bit float WAV there. The same file imported twice reuses the copy; a different file with the
  same name gets "name 2". A file at another rate is refused (E5017): no resampler yet, and rule 1
  forbids a silent one. Waveform peaks are computed at import and cached in `audio/peaks/`.
- `clip.place` puts an imported file on a track: an ordinary journaled edit, so crash recovery
  replays it (the copy is already in the folder).
- Overlapping clips on one track are summed, not "last one wins". **Decided by Dzyan
  2026-11-23** (Q12: they "should both play"). Test: `overlapping_clips_on_one_track_both_play`.
- Export renders offline, streaming each file in 4096-frame blocks: memory stays flat (6 MB for
  two 10-minute tracks). `render` takes each clip's samples through a callback, so real-time
  playback can reuse it with buffers a disk thread fills (one render path, rule 5).
Rejected: storing audio windows in frames (two units in every edit command), loading files whole
(321 MB for one 10-minute file, measured), resampling at import with an unreviewed converter.

## D-032. The window gets change lists, not the whole project, after each command. *Proposed by Claude 2026-11-22.*

Measured: on a 2,000-clip, 40,000-note project every edit cost 86 ms in the engine plus about
200 ms through the dev bridge, because the whole 2.7 MB model went back as JSON each time, and
undo snapshots grew memory by about 1 MB per edit (349 MB after 300 edits).
- Each clip is held behind an `Arc` and edited copy-on-write (`Project::clip_mut`). Copying the
  project for an undo step copies pointers. 300 edits: 14 MB.
- The engine keeps the project it last sent and a revision number (seeded from the clock, so a
  restarted engine never reuses one). The front end sends the revision it holds; the engine
  replies with only the clips whose pointer changed, the id order, and the small rest. Anything
  unexpected gets the full state. Edit round trip: 0.5 ms in the engine, about 4 ms through the
  dev bridge.
- The front end sends commands one at a time, in order. The window's `exec` now runs off the
  main thread (`#[tauri::command(async)]`), so a slow command no longer freezes painting, and
  without the queue two quick clicks could have been applied out of order (seen in the browser).

## D-033. Built-in Reverb, IR Reverb, Delay and Echo. *Asked for by Dzyan 2026-11-23; CPU budget Decided, other choices Proposed.*

"I do want some very effective/refined tools (not excessive amounts though) like Reverb, Delay,
Echo ... do deep digging on what exactly makes accurate, authentic reverb ... and try to replicate
that here." Research: `13-reverb-and-delay.md`. Built as its section 9 recommends, in a new crate
`crucible-dsp` (plain arithmetic, no OS code):
- **Reverb**: diffuser (4 steps over 16 channels) into a 16-line FDN with Householder feedback,
  Jot's per-line absorption (a second-order shelf at 3 kHz: the first-order one shortened the 1 kHz
  decay by 12%, measured), 4 slowly modulated lines, seeded early reflections. Room, Hall, Plate.
  Decay is limited by Size (mode-density rule).
- **IR Reverb**: zero-latency partitioned convolution (64 taps direct, then FFT blocks of 64,
  1,024 and 8,192), mono, stereo and 4-channel true-stereo files. Normalise on: trim the silence
  before the sound and match energy; off: the file exactly as recorded (the ReaVerb null test).
  Length below 100% fades the tail; at 100% the IR is untouched.
- **Delay** and **Echo**: one engine; Clean (sample-exact) and Tape (wow, flutter, darker loop,
  soft saturation, feedback past 100% stays bounded). Tempo sync, ping-pong.
- Effects are per-track inserts before gain and pan, stored in the project (format 4) and edited
  only by `fx.*` commands, so they undo, journal and work from the CLI. The window draws each
  editor from the same parameter table the engine validates against. Exports run on for the tails.
- Coefficients and oscillators use Crucible's own `exp`, `ln`, `sin` (`crucible-dsp/src/math.rs`),
  so the algorithmic effects, and now also every gain and pan, render the same bits on every
  machine; the platform maths library may take different paths per CPU.

The open choices in doc 13 section 9, as built (each is his to change):
1. All four effects built. 2. Size changes restart the tail (moot until automation exists).
3. IR files at another rate are refused, like audio (Q13). 4. IR Reverb exports may differ in the
last bit between machines (RustFFT picks SIMD code per CPU); algorithmic effects do not.
5. No impulse responses ship; `dist/test-audio/ir-synthetic-hall.wav` is a generated test file.

Measured (release, laptop, 48 kHz, 128-frame blocks): Reverb 2.0% of one core (doc 13 proposed
1%), Delay 0.08%, Echo 0.28% (proposed 0.2%), IR Reverb with a 3 s true-stereo IR 1.7% (proposed
2%), but its worst block 35% of a 128-frame callback (proposed 25%) because the 8,192 block's FFT
lands in one callback. Offline export does not care. For live playback (M2) that work moves to a
helper thread or is spread over callbacks. Proposed: accept 2% for Reverb.

**Decided by Dzyan 2026-11-23:** "I'm fine with Reverb and other effects using more CPU and Memory
if it makes it higher quality." So the 2% for Reverb stands, and quality decides over CPU from
here on. Nothing was changed blind on that licence: the candidates that trade CPU for quality
(modulating all 16 lines instead of 4, oversampling the tape saturation) wait for his first
listen, because only ears can say whether they help. Also 2026-11-23: effects go idle on the same
sample whatever the block size (`filter.rs` `Idle`), and the convolver rejoins the same block grid
after idling, so playback and export match bit for bit; before, the two differed below -150 dBFS.

## D-034. Live playback renders ahead on a feeder thread. *Asked for by Dzyan 2026-11-23; design Proposed.*

"It needs to work while testing/recording tracks, not just on export." Built before M0 passed on
the music machines, at his request, like D-022 was. It depends on nothing M0 tests (no plugins);
the device layer under it is the exclusive-mode stream verified on 2026-11-20.

Design (`crucible-engine/src/play.rs`):
- A **feeder thread** runs the same `audio::render` an export runs, about 40 ms ahead of the
  listener (or three device buffers, if that is more), into a lock-free queue. It reads the clip
  files and runs every effect. It runs at audio priority (MMCSS on Windows).
- The **audio callback** only copies from the queue to the device. Nothing in it allocates, locks
  or waits; a test counts its allocations.
- An edit builds a new mixer on the command's thread and sends it over. The feeder moves the
  running effects into it (`Mixer::inherit`): an unchanged effect moves whole, a changed one is
  built fresh and adopts the old one's delay lines and filter history (`Effect::adopt`), so
  reverb and echo tails survive knob moves. A changed room size or impulse response starts empty.
- Commands: `transport.play`, `transport.stop`, `transport.seek`, `transport.status`, and
  `audio.output` (driver, device, buffer; kept per machine beside the logs, never in a project).

Why not render inside the callback, as `02-architecture.md` first said: the callback would then
have to read disks through per-clip ring buffers, and IR Reverb's largest FFT (35% of a 128-frame
callback, D-033) would need its own helper thread. Rendering ahead removes both problems and
keeps one render path, so **what is heard is what an export writes, bit for bit** (tested).

Cost: an edit is heard about 40 ms plus the device buffer later. That is fine for mixing and
wrong for playing an instrument, so **live-played tracks (instruments in M3, input monitoring)
will be rendered inside the callback** and summed with the feeder's output. REAPER does the same
and calls it anticipative FX processing. The device's own latency is unaffected either way.

Rejected: loading every audio file into memory (a 30-track song would hold gigabytes); rendering
everything in the callback now (above).

Measured on the dev laptop (release build, demo song: 4 tracks, Reverb, Echo, IR Reverb): through
the Realtek output in exclusive mode at a 144-frame (3 ms) buffer, 36.6 s, 0 dropouts, mixing 6% of
one core; shared mode the same. Opening the device takes place on Play and it is released on Stop.

Not built: loop playback, record, metronome, scrubbing sound, a device picker in Settings (the
`audio.output` command does it for now), holding the device open between stop and play. (Record: D-047. Loop and
metronome: D-065.)

## D-035. ASIO is compiled into every build. *Decided by Dzyan 2026-11-23.*

"We definitely want ASIO working regardless." He approved downloading the Steinberg ASIO SDK,
LLVM and WiX the same day. The ASIO path is cpal's `asio` feature, on by default in
`crucible-audio-io`. Since D-036 the SDK's host files are in the repo (`third-party/asiosdk`), so the only
thing a build machine needs besides Rust is LLVM's `libclang.dll`, kept beside the repo in
`..\crucible-sdk` (`.cargo/config.toml` points at both). Machines that run Crucible need nothing extra.

Driver choice stays D-018's order: ASIO if a driver is installed, else exclusive, else shared with
a note. One output function covers all three (`output.rs`).

**Licence, settled 2026-11-23 (D-036):** Crucible is GPLv3, so the SDK is used under its GPLv3
option. No agreement with Steinberg is needed, for private or shared builds.

Not verified: any ASIO stream. The dev laptop has no ASIO driver, so only "ASIO: 0 devices" and
the no-driver error were seen. The Lynx machine is the first real test.

Found on the way and fixed: device output scaled floats by 2^23 - 1 while import divides by 2^23,
so a 24-bit file played at unity gain lost its last bit on loud samples. Output now uses the same
power of two as import and export, and a test checks every 16-bit value and a sweep of 24-bit
values come back exactly.

## D-036. Crucible is free software under the GNU GPL, version 3 or later. *Decided by Dzyan 2026-11-23.*

"GPLv3, this can be totally open software, I don't care about trying to 'own' it." Answers Q4
and Q5.

- **Licence:** `GPL-3.0-or-later` in `Cargo.toml` and `app/package.json`. The GPLv3 text is
  `LICENSE` at the repo root and is installed beside the program as `LICENSE.txt`. "Or later" is
  Claude's reading of "GPLv3" (it is the FSF's own default wording); it can be changed to
  version 3 only at any time before the first public release.
- **ASIO:** the SDK is used under its GPLv3 option (the SDK's `LICENSE.txt` offers "the Steinberg
  ASIO License, or alternatively ... the General Public License (GPL) Version 3"). Nothing to
  sign. "ASIO" is still Steinberg's trademark: Crucible uses the word only to name the driver
  type and does not use the logo.
- **Dependencies checked the same day** (`cargo metadata` for the Windows build): 286 third-party
  crates, 261 of them linked into the programs. Every licence is one the FSF lists as compatible
  with GPLv3: MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0, Unicode-3.0, or a choice that includes
  one of those. The bundled fonts are OFL and ship as separate files. The VST3 SDK is MIT.
- **Closed plugins:** hosting them (Omnisphere, Keyscape) is unchanged. Other GPL hosts do the
  same, and the licence binds people who receive Crucible, not its author.
- **Replaces D-011.** Code from GPLv3-compatible projects (GPLv3, GPLv2-or-later, LGPL) may now
  be ported when that is the better engineering. Each use is named in `10-references.md` with
  its source and licence, and the file keeps the original notice. Still not allowed: AGPL code
  (Zrythm, JUCE 8), GPLv2-only code, code with no licence. Check the project's licence at the
  time, not from memory. Dependencies outside the permissive list are still raised first.
  Nothing has been ported, and the lean rule argues for keeping it rare.

**Published 2026-11-23**, at his word the same evening: "Go ahead and push it along with
installer to public repo." Done first:

1. `THIRD-PARTY-NOTICES.txt`: every third-party crate linked into the programs (261), the ASIO
   SDK, the fonts and the JavaScript API package, with their licence texts. Generated by
   `tools/third-party-notices.ps1`, committed, and installed beside the program. Re-run the
   script after any dependency change.
2. The ASIO SDK's host part is in the repo: `third-party/asiosdk`, 11 files, unchanged, under
   the SDK's GPLv3 option, and the build uses them. The repo at a release tag is therefore the
   whole source of that installer (GPLv3 section 6).
   Left out on purpose: `combase.cpp`, `combase.h`, `dllentry.cpp` and `wxdebug.h`. They sit in
   the SDK but are Microsoft sample code ("All Rights Reserved") without Steinberg's licence
   notice. They are for writing drivers; `asio-sys` used to compile them because it compiles
   every file in the folder. They are no longer compiled at all.
3. Checked before publishing: every file and every commit for employer names, e-mail addresses,
   the machine name, keys and tokens. None found.
4. Then: commit, push, release `v0.0.1` (marked pre-release) with the installer attached, and
   the repository's visibility set to public.

Older commits say `license = "MIT"` in `Cargo.toml` and have no licence file. They stay readable
in the history; Dzyan is their only author.

## D-037. The session log is a full record of a session, and the window makes the report. *Asked for by Dzyan 2026-11-23; the design is Claude's, Proposed.*

His words: testing on another PC, "I need to be able to provide a log file of basically
everything I was doing, what was happening behind the scenes, and send it to you", and from it
alone "you should be able to parse ... what needs to be done". Before this the log held command
text, coded errors and crashes, and nothing else: not what a command answered, not which device
playback opened, no dropouts, nothing from the window.

What a log holds now (`docs/11-error-codes.md` lists every line type):

1. **Every command with its outcome**: how long it took and what it answered. One helper
   (`crucible-engine/src/trail.rs`) used by the command line and the window alike.
2. **Playback**: the device, driver, format and buffer opened; a health line every ten seconds;
   each dropout when it happens, with its cause and the position in the song; late wake-ups;
   each edit taken over during playback; the totals at the end. The audio thread still only
   counts (real-time rule); the lines are written from the command thread when the window asks
   for the play position, twenty times a second.
3. **The window**: clicks, double-clicks, right-clicks, drags, keys, dropped files, every
   message shown, resizes, freezes, its own errors (code E9003), focus changes. They travel as
   `log.ui` commands, because the window has no file access (D-022), and are written before the
   command they caused. Never recorded: text typed into fields, mouse movement.
4. **The person's own notes**: F9 in the window, `mark` anywhere. The moment is logged at the
   key press; the words follow with "noticed N s before this line".
5. **Which build**: the commit in every header and in `crucible version`, beside the fingerprint.
6. **A watchdog**: a warning when a command has run for 5, 30, 120 and 600 seconds, so a hang
   names its command.

The report: Settings, Diagnostics, Create report file (or `report` in the Console tab) writes one
file to the Desktop. The window first copies the project and the play state into its log
(`log.snapshot`), then starts `crucible.exe report`, which owns the machine check. One
implementation, two ways in.

Costs, measured or bounded: nothing per frame in the window (lines are batched, at most one
engine call per 400 ms, plus a two-per-second timer for freeze detection); about 40 log lines
per minute of playback; a log of a long session stays under a megabyte. A machine that cannot
keep up writes one dropout line a second at most.

Rejected:
- A second, structured log (JSON lines) beside the text one. Two files to keep in step; the text
  lines already have fixed shapes and fixed tags.
- A network upload. Crucible makes no connections; the person sends the file.
- Logging from the audio thread or the mixing thread. A slow disk would cause the very dropout
  being logged.
- Recording what is typed into fields, or every mouse move. Privacy and volume.

**Where the log is, decided by Dzyan 2026-11-25:** one file "in the root application directory",
live while the program runs, and "if the app restarts, it should just write over that same log
file". Built that way: `crucible-app.log` beside the program, started afresh each run; the 200
dated files in a hidden folder are gone. Two things added to his words, both Claude's: the run
before is kept once as `.previous.log` (otherwise restarting after a crash erases the log of the
crash), and where Windows will not let the program write beside itself (an install under Program
Files) the file goes to `%LOCALAPPDATA%\Crucible`. A per-user installer would put program and
log together in a folder he can write; that is his to ask for.

**Log everything while testing, decided by Dzyan 2026-11-25** ("Can't we just have it log everything
while the program runs? ... this is while we're testing it"). Until Crucible is released for real
the log records everything it can (`everything()` in `crucible-diagnostics`; `CRUCIBLE_LOG=normal`
gives the quieter log): a line every second while the window is open (`ALIVE`: what the engine is
doing, playback that second, memory, processor), every command's whole answer, every step of
opening a device, every device notice from Windows, what the mixing thread does, every press, key,
wheel burst, field focus and popup in the window, and how fast it draws. Library detail that only
repeats this (thousands of format checks) is left out. About 1 MB per hour idle.

**Where the log is, part two (2026-11-25):** "Log file should always be churning and available in
the root directory of application." Installed under Program Files, the program cannot write its own
folder, so the log had gone to `%LOCALAPPDATA%\Crucible`. From 0.0.3 the installer installs per
person, in `%LOCALAPPDATA%\Programs\Crucible`, needing no administrator rights, and the log sits
beside the program there. `app/src-tauri/wix/main.wxs` is Tauri's own WiX template with that
change; an older per-machine install must be removed by hand first (Windows Installer will not
upgrade across the two).

**Part three, decided by Dzyan 2026-11-26:** "I don't like installer trying to install to user
space." From 0.0.4 the installer is per machine again, in `C:\Program Files\Crucible`, and asks
for admin. Program Files cannot be written by a program running as a normal user, so the log
cannot sit right beside an installed program. He asked how other programs do it (most write
elsewhere; services run with rights of their own; Steam opens its whole folder to everyone, which
has been used to take PCs over) and took the middle way: the installer makes one folder,
`C:\Program Files\Crucible\logs`, that anyone using the PC may write (SYSTEM and Administrators
full control, Users modify, set with `MsiLockPermissionsEx` in `main.wxs`), and the log is
`logs\crucible-app.log` there. The program files stay protected. The program looks in its own
folder first (a build still logs beside itself), then `logs`, then `%LOCALAPPDATA%\Crucible`
(`log_dirs` in `crucible-diagnostics`). Cost, accepted: every Windows user of that PC shares the
one log and can read it. Rejected: making all of `Program Files\Crucible` writable, which lets
any program replace `crucible-app.exe`. A 0.0.3 install (per user) is removed by hand first.
Not verified by machine: the access rights on a real install (the permission text was checked on
a test folder; Claude does not install on the build laptop).

Verified by machine on 2026-11-23 (`docs/test-reports/2026-11-23-devlaptop-logging-and-report.md`).
Not verified: a real problem diagnosed from a log sent from another PC.

## D-038. The window shows only what works, and the devices it shows are real. *Asked for by Dzyan 2026-11-25; the details are Claude's, Proposed.*

His first real use found Stop dead and the mixer faders "shaking up and down" during playback,
and he asked for the demo content out, devices reported accurately, a way round programs
"stealing" the sound driver or at least detection of it, and volume sliders by the tracks.

**Why Stop died and the faders shook.** Both came from one fault. While playing, the window
rebuilt its whole page every time the dropout count changed. A rebuilt fader spent one frame at
the top before being placed, and a rebuilt button is a new element: a click whose press and
release straddle the rebuild is thrown away by the browser. On his PC the count was changing all
the time, so the faders flickered and Stop never registered. Fixed at three levels:

1. Nothing is rebuilt for a number. Dropouts, position and levels are written into the existing
   elements; the play button's icon is replaced only when its state changes.
2. The page is never rebuilt while a mouse button is held. The rebuild waits for the release
   (`store.ts`). This protects every button and every drag, not just Stop.
3. A fader's place comes from a CSS variable, so it is right in its first frame.

**Why the count was changing all the time** is not known for certain: he tested on another PC
and its log was not sent. The likely cause was found and fixed: the playback queue was sized from
the buffer the driver reported in its first callback, and shared-mode and some ASIO drivers ask
for more later; every such request then ran the queue dry. The queue now sizes itself from what
the driver really takes (`play.rs`, `Shared::want`), and the log says when that differs.

**What left the window** until the engine can do it: the demo song at start-up; record, loop and
metronome buttons; arm buttons; the loudness readout, mono and A/B buttons; made-up plugin names
and the plugin picker; the MIDI and Plugins pages of Settings; made-up waveforms. A control that
does nothing reads as a broken program. `project.demo` remains as a command: tests use it. (Since D-047 there is a
record button again, since D-065 loop and metronome.)

**Devices** (`crucible-audio-io/src/wasapi_endpoints.rs`, `crucible-engine/src/devices.rs`,
`app/src/devices.ts`):
- `audio.devices` lists every output and input Windows has, the default, and the rate, bit depth
  and channels Windows runs each at. `--probe` adds the rates each accepts in exclusive mode and
  the ASIO drivers. Settings, Audio shows all of it and sets the output, driver and buffer.
- Plugging in and unplugging: Windows tells the engine (an endpoint notification callback); the
  window asks the engine every two seconds whether anything was reported and lists again only
  then. A change shows as a message and a log line.
- The top bar names the output that will be used and its rate; while playing, what the driver
  really gave.

**"Stealing" the driver.** What can and cannot be done:
- Exclusive mode and most ASIO drivers give one program the device. That is what makes them
  bit-exact and low-latency, and it is why a browser goes silent beside REAPER on ASIO. A program
  cannot share a device another program holds this way: the driver refuses.
- Crucible's own behaviour: it holds the device only between Play and Stop. The **Shared** driver
  in Settings lets every other program keep playing, at the cost of Windows mixing and, when
  rates differ, converting the sound. D-018's order (ASIO, exclusive, shared) is unchanged; whether
  Shared should be the default is his call (it trades priority 2, transparent sound, for
  convenience).
- Detection: before opening an output Crucible lists the programs that have sound on it. If they
  will be silenced it says so when playback starts, and "device in use" errors name them.
  Limit: a program holding a device through ASIO is invisible, because ASIO goes round Windows.

**Volume by the tracks.** Each track header has a slider: the mixer's fader lying down, the same
travel and the same command. Faders at the same level now sit at the same height on every strip.
Named "Volume" in the window; the command stays `track.gain`.

**The GUI is tested by machine before he sees it** (`tools/gui-test.ps1`): the real window,
clicked through its debugging port with real mouse events held about 90 ms. Every button must do
something; every popup must open on screen with nothing squashed; nothing may move during
playback, also while dropouts are forced by freezing the mixing thread; Stop must stop on the
first click. Earlier tests clicked instantly and only while stopped, which is how both faults got
through. Every GUI bug found from now on gets a check there.

Not verified: plugging a real device in and out; the "in use by" names (nothing else was playing
on this laptop during the tests); anything on the PC where the faults were seen.

## D-039. Imported files stay as they are; other formats and rates play from memory, converted only when agreed. *Asked for by Dzyan 2026-11-25.*

**Superseded in part by D-049 (2026-11-29, Dzyan's yes):** files are no longer copied into the project at all; they are used where they are. Everything else here stands.

His first session at home with a Behringer UMC202HD: importing a 4-minute song took 7 to 8 seconds,
the project's audio folder filled with 80 to 200 MB WAV files ("a big no-no, shouldn't they be kept
in Memory? Need to keep them highest quality"), files at another rate were refused, and he wants
the option to convert instead.

Why it was slow and big: import decoded every MP3 and FLAC into a 32-bit float WAV in the project
folder, five to ten times the size of the file, on his project drive. Writing and reading that back
was the 7 to 8 seconds.

Now (`crucible-engine/src/audio.rs`):
- **The file is kept as it is.** Import copies it byte for byte, in its own format, into the
  project's `audio` folder: an MP3 stays an MP3. The project folder stays self-contained, so it
  still opens the same on every machine (priority 5).
- **What plays from where.** A WAV at the project's rate streams from disk, as before. Anything else
  (MP3, FLAC, a file at another rate) is decoded, and converted to the project's rate if needed,
  once, into memory, and plays from there. Exactly what plays is what exports. (Since D-066 AIFF streams as WAV
  does; M4A and OGG play from memory.)
- **Memory:** about 23 MB per stereo minute at 48 kHz, 92 MB at 192 kHz. The import message, the
  log and the convert question say how much.
- **Conversion is asked for, never silent.** A file at another rate is refused (E5017) unless the
  person agrees: the window asks "Convert to 48 kHz?" (or offers to set an empty project to the
  file's rate); commands take `--convert`. `project.rate` does the same for audio already placed.
  A converted clip says so in the clip editor.
- **The converter:** rubato's FFT resampler (MIT or Apache-2.0) in 64-bit floating point, one
  channel at a time. Tested: a converted sine is within -100 dB of a perfect one; length is the
  exact ratio. Like IR Reverb, its last bit may differ between processors (FFT code picks
  instructions by CPU).

Pushback recorded with him: converting a 48 kHz file up to 192 kHz adds no detail and costs four
times the memory. The reason the window pushed him toward 192 kHz was a wrong message in
Settings (it said Windows would convert, which is not true with ASIO); fixed. Keep the project at
the songs' rate; ASIO sets the interface to it.

Not verified: his 4-minute songs on his drive (this laptop: a 16 s MP3 imports in 39 ms).

**2026-11-26, his second session:** a 4-minute and a 9-minute MP3 in a project set to 192 kHz held
377 MB and 751 MB, and Task Manager showed 1.1 GB, still held after both clips were removed ("gotta
make sure our program isn't leaking memory like that"). Not a leak: it is this design at four
times the songs' rate, and the sound was kept until another project was opened so that undoing a
removal was instant. Changed: **sound that no clip uses any more is let go at once**
(`release_unused` in `audio.rs`, an `AUDIO` log line says how much); an undone removal reads its
file again when it next plays. **Proposed, not built:** hold the sound at the file's own rate and
convert it while it plays, in the mixing thread (never the audio callback). His two songs would
then hold about 270 MB instead of 1.1 GB at 192 kHz; the cost is converter work during playback
and a second look at the bit-for-bit playback-equals-export test. Needs his yes.

## D-040. ASIO finds the interface by its other name; MIDI keyboards are listed. *Found by Dzyan 2026-11-25.*

- His UMC202HD is "OUT 1-2 (BEHRINGER UMC 202HD 192k)" to Windows and has another name to its
  ASIO driver, so choosing it in Settings and then ASIO failed with E2002. Outputs and drivers are
  now matched by their distinctive words (`closest_name` in `crucible-audio-io`; "UMC" matches
  "UMC ASIO Driver"); with ASIO chosen and only one ASIO driver installed, that one is used. The
  Settings list shows ASIO drivers when ASIO is chosen. Automatic now picks ASIO whenever the chosen
  output has an ASIO driver.
- The Settings rate message depends on the driver: with ASIO, the driver is set to the project's
  rate and Windows' own setting does not apply.
- MIDI inputs (his M-Audio Axiom 61) are listed in Settings and noticed when plugged in or out.
  Playing an instrument from them comes with plugin hosting.
- Ctrl+C, Ctrl+X and Ctrl+A act on clips only when no text is selected, so text can be copied out
  of the Console.

## D-041. Crucible never goes online; a newer installer is the update. *Decided by Dzyan 2026-11-25.*

He first asked for the installer to work as an updater too ("we will likely be updating many many
times"). Claude built an updater inside the program that asked GitHub for new releases. Before it
shipped he decided: "i don't want this app or installer trying to go online, needs to be self
contained." So:

- **Neither the program nor its installer makes any network connection.** The in-program updater
  was removed before any release had it. The installer no longer downloads Microsoft's WebView2
  runtime when it is missing (`webviewInstallMode: skip` in `tauri.conf.json`): Windows 11 and
  up-to-date Windows 10 already carry it. On a PC without it the window cannot open; the fix is
  Microsoft's WebView2 runtime installer, run by hand.
- **Updating = running the newer installer.** It replaces the older version in place (Windows
  Installer major upgrade: same upgrade code, higher version number; `MajorUpgrade` in
  `app/src-tauri/wix/main.wxs`). Projects, settings and per-machine audio choices are kept. The
  exception is 0.0.3, the one per-user install (D-037, part three): going to or from it, uninstall
  the old one once.
- Rejected: the in-program updater (network); a "check for updates" button (network); embedding
  WebView2's offline installer (about 130 MB more per installer, and a download when building).

Not verified by machine: an in-place upgrade from one installed version to the next (Claude does
not install on the build laptop). It is the installer's standard upgrade path, configured as above.

## D-042. Work first, save later; folders and files are chosen in Explorer. *Asked for by Dzyan 2026-11-26; the design is Claude's, Proposed.*

**Superseded in part by D-049 (2026-11-29, Dzyan's yes):** imports no longer need the unsaved project's own folder, as nothing is copied; that folder stays for files the project makes itself (recorded takes).

He dragged a song into a new project and was told to save first: "most programs let you play
around, and only prompt for saving when you try to close or exit". And: saving "should be option
to Browse like other programs", importing "should not make you import as path", an empty audio
track should offer to add audio.

Why it asked: imported files are copied into the project's `audio` folder (D-039), and a project
never saved had no folder.

Now:
- **A project never saved has a folder of its own** until the first save:
  `%LOCALAPPDATA%\Crucible\unsaved\<process>-<n>`, made on the first import
  (`crucible-engine/src/scratch.rs`). Import, IR files, playback and export work as in a saved
  project. Saving copies its audio to the folder chosen and removes it; so do New, Open, "Don't
  save" and closing. A lock file marks a folder in use: one left by a crash is removed the next
  time an unsaved project needs one, one that belongs to another running Crucible is kept.
- **Save takes the audio along.** Saving to another folder (the first save, Save as) copies the
  `audio` folder. Before this, Save as wrote only `project.json` and the copy opened with every
  clip missing: a fault since audio import existed, found while building this.
- **New, Open and closing the window ask** Save, Don't save or Cancel when there are unsaved
  changes. Closing used to lose them without a word; New used to fail with an error.
- **Browse.** Save as is a name and a "Save in" folder with a Browse button; Open has one too;
  Import (Ctrl+I, the menus, the "Add audio" button on an empty audio track, an IR Reverb's file)
  goes straight to the file picker. The pickers are the system's own, through the `rfd` crate
  (MIT), as two commands the window shell answers, `ui.pick_folder` and `ui.pick_files`, so they
  are in the log like everything else (D-022, D-037). The folder last used is remembered on that
  computer.
- **Saving and importing no longer stop playback.** Only New and Open do.

Cost: a file imported before the first save is copied twice (into the unsaved folder, then into
the project). Not built: crash recovery for a project never saved (the journal still starts at
the first save); today such a folder holds only copies of files that exist elsewhere. **When
recording arrives, an unsaved project's folder will hold the only copy of a take, and must then
be offered back after a crash, not removed.**

Rejected: pointing clips at the files where they are until the first save (two kinds of clip,
and the IR Reverb and the journal need a folder anyway); Tauri's dialog plugin (a layer over the
same `rfd`, plus a JavaScript package and page permissions).

Verified by machine: unit tests (an unsaved project's audio goes along on save, Save as makes a
whole copy, discard removes the folder, a folder in use is kept and a left one removed); GUI test
(import into an unsaved project from the "Add audio" button, Save with Browse, the audio in the
saved folder, the real Explorer picker appearing, the close question, "Don't save").

## D-043. Getting around the timeline, the song's end, effects from the track. *Asked for by Dzyan 2026-11-26; the details are Claude's, Proposed.*

From his first session with whole songs (4 and 9 minutes, at 192 kHz):

- **Scrolling.** The second song ran off the screen and nothing obvious reached it (Shift+wheel
  did, unannounced). Now: the wheel moves through the tracks when they do not all fit and through
  time when they do; Shift+wheel always through time; a scroll bar along the bottom; Ctrl+wheel
  zooms out until the whole song is on screen (it stopped at 3 pixels per beat, too far in for a
  long song); the middle button drags the view from anywhere. **Ctrl+drag drags the view on empty
  space only**: on a clip, Ctrl+drag already copies the clip (D-027). He asked for Ctrl+drag; if
  he wants it everywhere, copy needs another key. His call.
- **The song has an end** ("the wall"). Playback stops there instead of running on in silence:
  after the last clip of any kind, plus what the effects still ring out. A tab on the ruler drags
  the end further out (`project.end`, saved in the project, file format 5); new or longer clips
  push it out by themselves; nearer than the last clip means "at the last sound" again. Past the
  end the timeline is dimmed. Play with the playhead at the end starts over. A whole-song export
  runs to the end he set. The line is drawn at the last clip; with a reverb or echo, playback
  rings on a little past it.
- **The position reads minutes:seconds.tenths** and nothing else ("arbitrary position numbers are
  not useful"). The ruler counted bars until 2026-11-28; it reads minutes and seconds since (Q14,
  answered), with the grid lines still on bars and beats.
- **FX on the track itself**, where the pan readout was (pan stays on the mixer strip): the
  track's effects, and adding one.
- **The effect editor**: every number is a slider with its value beside it, to drag or type, and
  its range shown; nothing opens a second popup; a choice with more than four options is a list,
  so nothing runs off the side (Echo's Sync did). A number changes in place: the control in hand
  is never replaced. The command still runs when the slider is let go, not while it moves (live
  changes with undo grouping are a listed follow-up).
- **Sound no clip uses is let go** (D-039, appended there).

Verified by machine: GUI test checks for each of these (69 in all). Not verified: how any of it
feels in the hand, and anything audible.

## D-044. Instruments and MIDI keyboards, built before M0. *Asked for by Dzyan 2026-11-27; the design is Claude's, Proposed.*

He asked why the basic MIDI and VST parts could not be built yet: plug in a keyboard and have it
found and put on any track; browse for and add a VST3 instrument on any instrument track; find
the instruments installed on the PC by itself. And: the test machine is the home desktop (UMC202HD,
Keyscape only for now), he will try other free instruments too, so nothing is to be tailored to
Omnisphere or Keyscape. That answers Q17: build it now. M0 was the gate because the plugin host
library (vst3-host) had never been run with a real plugin on Windows; that risk is still there,
and now his first test of instruments is also the M0 test.

**What was built:**

- **Plugin list** (`crucible-plugin-host/src/catalog.rs`): the standard VST3 folders, plus any
  folder he adds ("Add a folder" in the picker, `plugin.folder`), are searched; each new or
  changed plugin is asked what it is in a child process with a time limit (a plugin that crashes
  or hangs costs only its own row); the answers are kept in `plugins.json` in the per-user folder.
  The picker scans by itself the first time and then looks for new plugins every time it opens
  (unchanged plugins are not asked again, so this is quick). Commands: `plugin.list`,
  `plugin.scan`, `plugin.folder`.
- **An instrument on a track** (`crucible-engine/src/rack.rs`): `instrument.set <track> <name or
  class id or .vst3 path>`, `instrument.clear`, `instrument.show`/`hide` (its own window),
  `instrument.status`, `instrument.note` (a test key). The project stores the plugin's class id,
  name, vendor and version (never a path) and, on save, its settings as a file in
  `plugin-state/`. File format 6. The loaded plugins follow the project after every command, so
  undo, redo, open and crash recovery need nothing of their own: undoing "remove instrument"
  brings the plugin back with the settings it had. A plugin not installed on this machine shows
  as "not installed" on the track, and its saved settings are kept untouched through saves.
- **Keyboards** (`crucible-midi-io::connect`): every keyboard connected is opened while at least
  one instrument is loaded (and let go when none is, so other programs can have it); plugging in
  and out is noticed within two seconds. The keyboards play the tracks whose keyboard button is
  lit: the newest instrument at first, one click moves them to another track, Ctrl+click plays
  several at once. This is where he is working, like the play position: not saved in the project.
  `track.input <track> <keyboard> --channel n` makes a track listen to one keyboard, or one MIDI
  channel, or both; that is saved. The default stays as `07-hardware-and-testing.md` asks: every
  keyboard, every channel, no name bound.
- **The sound** (`play.rs`): instrument tracks are mixed inside the audio device's own callback,
  so a key is heard in the next device buffer (3.3 ms on the dev laptop), not 40 ms later as the
  rest of playback is. The device stays open while an instrument is loaded, Play and Stop or not.
  Notes in MIDI clips play at their exact sample; the window's piano roll is how they are written
  for now. Export tells each plugin it is an offline render and waits for it, and the instruments'
  live sound pauses while the export runs. The test proves the live playing of clip notes equals
  the export sample for sample.
- **Its window floats above Crucible's** (owner window on Windows, seam 2: `editor_window.rs`).
- **Main thread**: VST3 wants load, settings and windows on one thread, the one that runs the
  windows. The window program hands those calls to Tauri's main thread and waits; the command
  line program runs them where it is.
- **A test instrument** (`crates/crucible-test-synth`): a real VST3 plugin (sine tones, one
  setting, a sustain-pedal mapping, a small window), built with the workspace and never shipped
  or installed. It exists because this laptop has no plugins and none may be installed without
  his yes. Every test above runs against it, through the same loader and window code as any
  plugin.

**Costs and limits, said plainly:**

- **One lock between the plugin's sound and its settings.** vst3-host keeps a plugin's audio side
  and its settings and window side in one object. The audio thread tries for it for 0.15 ms and
  otherwise gives that one block up as silence (keys in it are kept for the next block since a
  fix on 2026-11-27; before, they could be lost and leave a note stuck). Reading or restoring a
  big instrument's settings (Keyscape's, at save) or opening its window can therefore cost that
  instrument a few milliseconds of silence, or as long as it takes over them (a test instrument that
  takes 600 ms: half a second). Each such block is counted and goes into the log. After more than 50 ms
  the notes that are over by then are not struck late; held ones, and those under the pedal, are (D-063).
  The fix is a host layer of our own over the lower-level `vst3` bindings that keeps the two
  sides apart (`02-architecture.md`, "Processor and editor split"): days of work, worth doing if
  he hears it.
- **Loading an instrument freezes the window** for as long as the plugin takes to load, because
  VST3 requires the main thread. Most instruments load their samples afterwards on their own
  threads, so this should be a second or two (unverified for Keyscape). A Stop pressed meanwhile
  works when it is done, and the window says so (D-063).
- **Exclusive and ASIO drivers**: with an instrument loaded, Crucible holds the audio device all
  the time, as other DAWs do; other programs go quiet on that output until the instrument is
  removed or Crucible closes. The Shared driver avoids that at some latency.
- **A Windows keyboard can be open in one program at a time** (WinMM). With Reaper open and
  holding the Axiom, Crucible cannot open it; the keyboard button's tooltip and the "Keyboard
  and channel" dialog say which keyboard could not be opened and why.
- **Plugins run inside Crucible.** A plugin that crashes while playing takes Crucible with it;
  the crash journal keeps the edits, and the log names the plugin's file. Scanning is isolated.
- **Not built:** recording what is played into a clip (M3), VST3 effects (M4), plugin delay
  compensation (M3), automation, program changes (VST3 has no program-change event; presets are
  the plugin's own business, in its window).

Verified by machine (dev laptop, test instrument): 88 unit tests, 88 GUI checks (19 new: picker,
scan, search, load, its window opening, floating and being closed, a key heard through the audio
device and stopping, the keyboard button, the keyboard dialog, remove and undo, an export with
notes at the exact level, playing live again afterwards). Seen once in six GUI runs: a key after
an export was silent; not seen again in five runs after the lost-keys fix; cause not proven.
Not verified: any real plugin (Keyscape or a free one), a real keyboard, anything audible.

**2026-11-28, his first test with Keyscape and the Axiom:** Keyscape loaded, drew and exported
notes, and the Axiom was found and played it. One change at his word: a click means one thing. A
left-click on a track's instrument opens the plugin's window and nothing else; everything else
(its window, a test note, keyboard and channel, change, remove) is in the track's right-click
menu, on the instrument or anywhere on the track, instead of a second menu of its own.

*Addendum, 2026-11-29 (his second test, two Keyscapes):* a click on a track's keyboard button
adds or removes that track and leaves the others as they are, so one keyboard can play several
instruments; Ctrl+click is "this track only" (it was the other way round). Loading an instrument
still gives it the keyboards alone. A plugin's window has no minimise button of its own: it went
to a stub at the bottom of the screen that a click on the instrument did not bring back; now it
hides and returns with Crucible's window, and a click on the instrument restores and raises it.

## D-045. Marking part of a track, fades, MP3 export and the export rate. *Asked for by Dzyan 2026-11-28; MP3 with LAME Decided by him; the mouse design is Claude's, Proposed.*

He asked for "basic functions": mark part of a track by dragging over it, cut it, and fade in and
out; then MP3 export ("most players want that due to size"; "sure, as long as MP3 exporter is
very high quality, compact and efficient") and an export at 192 kHz as well as 48 kHz.

- **One drag, two jobs, told apart by where it starts.** A drag on a clip's name strip moves it
  (Ctrl copies), as before; a drag in its body marks part of the track, across tracks if the
  pointer goes up or down. A plain click in the body selects the clip and puts the playhead
  there. Like a window: move it by its title bar. He was asked and did not choose; this was the
  recommendation (other options: top half marks and bottom half moves; a Mark tool; drag on the
  ruler). Easy to change.
- **The marked part** is window state (`ui.range`), not project data: tracks and a start and end
  in beats, snapped like everything else (Alt is free). Its menu: Split into its own clip, Fade in
  over it, Fade out over it, Export it, Delete it. Del deletes it, Ctrl+E splits it, Escape lets go.
  (Since D-065 also "Loop it", or L.)
  Each is one engine command and one undo step: `range.split`, `range.delete` (leaves a gap,
  moves nothing), `range.fade <in|out>`.
- **Fades** are part of an audio clip (`fade_in`, `fade_out` in ticks, file format 7), set by
  `clip.fade` or by dragging a handle in either top corner. One shape: a raised cosine, smooth at
  both ends, computed with the deterministic maths so every machine fades alike. The waveform
  shows the faded level. A split keeps the outer fades and adds none at the cut; a trim shortens
  them to fit; a tempo change keeps their length in time. MIDI clips have none.
- **No automatic fades at cuts.** Asked (5 ms, visible) and not answered; a cut away from silence
  can click until a fade is drawn. Q21.
- **MP3 export:** LAME through `mp3lame-encoder` (LGPL-3.0; LAME's C source compiled in, no
  install, offline), 320 kbps, its best quality setting, joint stereo, with the LAME tag so a
  player trims the encoder's padding (the test decodes it back to exactly the mix's length). MP3
  holds 48 kHz at most: a project at a higher rate is written at 48 kHz unless told 44.1.
- **Export rate:** 44.1, 48, 88.2, 96, 176.4 or 192 kHz, `--rate`. Another rate than the project's
  is converted while exporting, streamed through rubato's FFT resampler in 64-bit (as on import),
  start-up delay trimmed, length exact. Explicit in the dialog, so not a silent resample. Told
  him plainly: a 192 kHz export of a 48 kHz project holds nothing more, in a file four times the
  size; and that 48 kHz (96 at most) is Claude's advice for his projects, with Keyscape and
  Omnisphere played live.

**Addendum, the same day ("fix instrument tail"):** a whole-song export no longer cuts an
instrument that is still ringing two seconds after its last note (a held pedal, a long release).
It plays on until the mix has stayed under -96 dBFS, the smallest step of a 16-bit file, for one
second, and for 60 seconds at most; one still sounding then is cut with W5025. An export with an
explicit end, a marked part or selected clips ends where it was told. A short release exports
exactly as before, so playback still equals the export. Playback itself still stops at the song's
end. Tested with the test instrument's bottom octave, which now rings on after release.

Rejected: a menu of fade shapes (one good shape first; Q22); a separate Range tool
button (one more control in the top bar); VBR MP3 (320 kbps CBR is what "best MP3" means to
the people he sends files to; V0 is smaller and could be a choice later).

## D-046. A project is one `.crucible` file with its audio beside it. *Decided by Dzyan 2026-11-28 ("project as one crucible file"); the details are Claude's recommendation from Q18.*

**Superseded in part by D-049 (2026-11-29, Dzyan's yes):** audio is no longer kept in `audio/` beside the file; imports are used where they are, and the project file names them (relative inside its folder, in full outside).

He saw a folder of loose files (`project.json`, a journal, caches) with a blank icon and asked
for one project file, as Reaper has its `.rpp`.

- **The file is the project:** `<Name>.crucible`, readable JSON (format 8), with every plugin's
  settings inside it as base64. Its name is the project's name: renaming the file in the file
  manager renames the project, and renaming the project moves the file at the next save.
- **Audio stays beside it** in `audio/`, not inside: every save would otherwise rewrite
  gigabytes, and a crash or a dropped share mid-save could take the whole song.
- **Nothing else in the folder.** The crash journal, the waveform cache and the plugins'
  settings as loose files live in the per-user folder, `projects/<key>/`, keyed by the file's
  full path (so a copy made in the file manager never shares them). A journal on the local disk
  also ends the class of fault 0.0.4 had on his network share.
- **Opening:** by the file (the Open dialog shows `.crucible` files), by a double-click (the
  installer registers the extension with Crucible's icon; the window opens the file it is
  started with), or by the folder from a command line.
- **Old projects still open.** A folder from before format 8 is read as it is; the first save
  writes the one file and moves `project.json`, its journal, `plugin-state` and `cache` into
  `before one-file projects/` in the same folder. Nothing is deleted. 0.0.5 and older cannot
  read format 8; the moved files are the way back.
- **Save as** still makes a folder per project, `<place>/<Name>/<Name>.crucible`, so two
  projects' audio never mix. A folder holding several project files opens the one named.

Not done: a second window when a project file is double-clicked while Crucible is running (it
starts a second Crucible, which cannot have the same sound device); clearing out working folders
of projects that no longer exist; DAWproject export (Q18) for moving songs to other DAWs.

## D-047. Recording what the keyboards play. *Asked for by Dzyan 2026-11-28 ("add recording functionality", going to bed); the scope and design are Claude's, Proposed.*

He asked for recording twice that day (first: "where is record?", with Keyscape and the Axiom).
Asked whether to start with the keyboard or with sound from the interface too, he did not
choose. Built: the keyboard. Not built: sound from an input. Reasons below.

- **Record** (the red button beside Play, or R) plays from the playhead and takes every key
  that reaches the instruments. Stop, or Record again, ends the take.
- **The take becomes one MIDI clip** on each instrument track that heard notes, from where
  Record was pressed to where it stopped. It goes in through `clip.take`, a command like any
  other: one undo step, one line in the crash journal. Recording past the song's end is how a
  new part is added; playback does not stop at the end while a take runs.
- **What is recorded is what was heard.** A key sounds at the start of the driver buffer it
  arrives in, and its note is put at that place in the song, to the nearest tick (about half a
  millisecond at 120 BPM). The test plays a take back and compares it with what sounded while
  recording: identical, sample for sample. With a large buffer (shared mode, 10 to 20 ms) keys
  are that coarse both live and in the take; with ASIO at a small buffer they are fine.
- **The sustain pedal is recorded into the notes' lengths:** a key let go while the pedal is
  down lasts until the pedal comes up. Clips hold notes only, so pitch bend, the mod wheel and
  aftertouch are not recorded; the take says how many such messages it left out. A piano's
  pedal resonance, if the plugin models it, is not reproduced by longer notes.
- **Real-time rule:** the audio callback writes each key and its place into a fixed queue
  (`record.rs`, `Tap`): no allocation, no lock, no waiting. The engine empties it 20 times a
  second and at Stop.

**Not built: recording sound from an input (guitar, microphone).** It needs an input path in
the device seam (`crucible-audio-io` has outputs only): shared, exclusive and ASIO capture,
each device's sample format kept whole, a disk-writing thread, and the recorded sound lined up
with what was heard (output delay plus input delay, measured with a loopback cable, not
guessed). None of that can be run on the dev laptop against a real interface, ASIO least of
all, and he had said the same day that preserving quality during recording matters most. A
first version written blind would have put untested timing into his recordings and touched
the device code his live playing depends on. It is the next piece of work, with his interface
in the loop: first a small capture test he runs on the UMC202HD, then the feature (Q19).

Also not built: a metronome and a count-in; recording over a loop; punching in over part of
an existing clip; an input level meter (comes with sound recording). (Since D-065 there are a metronome and a
count-in. The loop rests during a take, so nothing is recorded lap on lap.)

## D-048. Rust and TypeScript only, development tools included. *Decided by Dzyan 2026-11-29.*

He saw GitHub's language bar list JavaScript, PowerShell, Python and HTML beside Rust and
TypeScript: "We don't want this program ever depending on node, python or weird libraries. As
few languages as we can manage, seems like Rust and Typescript were all we should have needed."

Checked first. The installed program never depended on them: the 0.0.6 installer holds two
programs, the licence and the notices, and needs only Windows (WebView2 is part of it). The other
languages were development tools: the GUI test (JavaScript, 740 lines) and its launcher and two
Win32 helpers (PowerShell), the notices generator (PowerShell), the icon drawer and the
logo-options page (Python, HTML).

- **`tools/devtool`** (Rust, a workspace member, never shipped): `icon` draws every app icon size
  from the shapes and prints the top-bar SVG (identical, byte for byte, to the Python's);
  `notices` writes THIRD-PARTY-NOTICES.txt (the same 271 crates and 163 texts), now from the
  shipped programs only; `close-window`, `freeze-thread` and `memory` are the GUI test's and the
  memory budget's Win32 calls. Its libraries were already in the build.
- **`tools/gui-test.ts`**: the GUI test and its launcher in one TypeScript file, which Node 24
  runs directly (`node tools/gui-test.ts`). Same checks, plus the session log scan and the
  start-by-file check that the launcher did.
- Removed: the five PowerShell files, the two JavaScript files, `app/icon.py`, `app/app-icon.png`,
  `docs/logo-options/options.py` and its `index.html` (the logo is chosen; the SVGs stay).
- Left: `app/index.html` (the page the window loads; a web window needs one) and the CSS.
- Node stays as a build tool for the window (TypeScript must be compiled), never at run time.
- CLAUDE.md rule 12 keeps it so.

What GitHub will show after this: Rust, TypeScript, CSS and a sliver of HTML.

---

## D-049. Audio files are used where they are, never copied in. *Decided by Dzyan 2026-11-29 ("Yes", answering Q25); the details are Claude's.*

He asked why projects have `audio` folders: "I don't think reaper or others do that. When you load
a file, I believe those programs just reference the file that is in that folder path, they don't
copy it again to an internal folder." Every import was copied into the project's `audio` folder
(D-039), so a project folder was self-contained but doubled every file on disk.

- **Import links the file where it is.** Nothing is copied or written. A clip, and an IR Reverb,
  name the file by its full path. Format 9.
- **In the project file,** a file inside the project's folder is written relative to it, with
  `/` (`takes/take 1.wav`), so a folder copied whole to another PC opens whole; any other file is
  written in full (`D:\Samples\kick.wav`). In memory and in commands a file is always its full
  path. Format 8 files (names in `audio/`) open as before.
- **A missing file does not stop anything.** Opening says which files are missing (E5018); their
  clips are red with "File missing: name. Double-click to find it."; playback plays the rest;
  an export refuses and names the file. Each file is looked for once per opening, so a network
  share that is down stalls the engine once, not on every redraw. (Since D-061 also at Play, export
  and import, so a file changed outside Crucible is followed.)
- **Finding it:** a double-click on the red clip (or its right-click menu) opens the picker;
  `audio.locate` points the project at the new place, as one undo step. It must be the same
  recording, same length and rate (E5027 otherwise). The other missing files are then looked for
  in that same folder, as files usually move together.
- **Taking a project to another PC:** Save as has "Copy its audio files into the project's
  folder" (`project.save <folder> --copy-audio`). The copies go beside the `.crucible` file; a
  name already taken by another file gets " 2"; the project then uses the copies.
- **Recordings** (the next step of D-047) will be written into the project's folder; a project
  never saved keeps them in its own folder until the first save, which copies them along.
- **The cost, accepted with the yes:** a project made from files in one PC's Downloads opens on
  another PC with those clips missing until found or copied in; a different drive letter for the
  same share does the same. Moving or deleting a file outside Crucible breaks the projects that
  use it, as in Reaper.
- Peak caches are now named by the file and a key of its full path, so two `take.wav` in
  different folders never share one.

## D-050. Ticks fine enough that every sample has its own. *Decided by Dzyan 2026-12-03 ("Do D1 and D2 then if you recommend those", review D1); the method is Claude's.*

The 2026-12-03 review (D1) found that positions were whole ticks at 960 per beat: 25 frames at
120 BPM and 48 kHz, 150 at 20 BPM, 600 at 20 BPM and 192 kHz. A clip could not sit on an exact
frame, which recorded takes need, and each tempo change re-rounded audio windows to that grid.

- **`PPQ` is now 9,600,000** (960 × 10,000; it still divides by 2, 3, 4, 5, 6, 8, 10, 12, 15
  and 16). At the slowest tempo (20 BPM) and highest rate (192 kHz) a frame is more than 16
  ticks, so a clip placed at a frame plays at exactly that frame. Format 10; an older file's ticks
  are multiplied by 10,000 when read, so it opens with everything where it was.
- **Tempo changes go through whole frames.** `project.tempo` reads each audio window (offset,
  length, fades) back as the exact frame count it stood for, then writes it at the new tempo.
  Nothing is lost however often the tempo changes (test: nine changes from 20 to 999 BPM and back,
  every frame kept, export identical). Audio clips still stay on their beat, as before.
- **Rejected: audio positions in samples, MIDI in ticks** (the review's first wording). Two units
  in one `start` field would run through every clip command, the clipboard, the marked-part
  commands and about 25 places in the window, with nothing to stop one being read as the other.
  Ardour 7 met the same problem with a time type that carries its unit; one fine unit is simpler
  here and as exact at the frame.
- `clip.take` carries `--ppq`, so a crash journal written before format 10 (in 960ths) replays a
  take where it was played. The window's `PPQ` (`app/src/engine.ts`) and the GUI test's must match.
- Also fixed on the way: `project.tempo` measured a converted file's length at the file's own
  rate, so a 44.1 kHz file in a 48 kHz project lost its last 8 % on a tempo change.

## D-051. Impulse responses at another rate are converted with a yes, as clips are. *Decided by Dzyan 2026-12-03 (review D2); the details are Claude's.*

IR Reverb refused an impulse response at another rate than the project's, and `project.rate` did
not look at them: a 48 kHz project with a 48 kHz IR changed to 96 kHz stopped Play.

- `fx.file` refuses an IR at another rate (E5017) unless `--convert`; the window asks with the same
  question as for a clip. `project.rate` lists impulse responses with the clips and needs the same
  `--convert`. The yes is kept as the effect's `rate` (the file's rate), so a file whose rate later
  changes is refused (E5028), as a clip is. An IR chosen before format 10 has no rate kept: at
  another rate it is refused until chosen again.
- The converted IR is scaled by `file rate / project rate`. A convolution sums one product per IR
  sample, so the same reverb at twice the rate would be 6 dB louder without it (measured: 6.03 dB
  without, under 0.05 dB with; test `an_impulse_response_at_another_rate_sounds_the_same_converted`).
- Found on the way, review D9, then done 2026-12-03 with his word ("Let's do D9"; no projects to
  keep yet): Normalise (on by default) counted the energy it evens out per sample, so the same IR
  was 3.03 dB louder at 96 kHz than at 48, converted or not. It now counts energy per second,
  referenced to 48 kHz (`NORMALISE_RATE` in `crucible-dsp` `convolve.rs`): unchanged at 48 kHz,
  the same level at every other rate. Web Audio's ConvolverNode corrects for the rate the same
  way. The same test now runs with Normalise on and off; on, it fails by 3.03 dB without the fix.

## D-052. Denormals are zero while mixing. *Decided by Dzyan 2026-12-03 ("Go", review D4); the details are Claude's.*

A number below about 1.2e-38 is handled by the processor on a slow path. A reverb or filter tail
decaying towards silence passes through that range, and so can a plugin's, so the load jumps
just as the music goes quiet (`12-known-daw-problems.md` P11).

- `render` holds `crucible_dsp::denormal::NoDenormals` for each block: flush-to-zero and
  denormals-are-zero on x86-64, flush-to-zero on 64-bit ARM, the pair JUCE's `ScopedNoDenormals`
  sets. The same function mixes for the feeder, the device's callback and an export, so all
  three still give the same samples. The mixing crew's threads (D-055) hold it for life. The
  thread's own setting is put back after each block: a driver's thread is left as it was found.
- The cost, stated: a sample below about 1.2e-38 (−758 dBFS) in a 32-bit float file plays as
  zero. A 16 or 24-bit file never holds one. Everything else is untouched (test
  `denormals_are_flushed_while_mixing_and_only_then`, which fails without the guard).
- A processor switch, not an operating-system one: no seam crate involved.

## D-053. A fader is heard while it is dragged; the drag is one undo step. *Decided by Dzyan 2026-12-03 ("Go", review D10); the details are Claude's.*

Faders and pan knobs sent one command on release, so the sound did not follow the hand, and the
new gain arrived in one step that could click (`12-known-daw-problems.md` R9). Extends D-022,
where a drag's final value was the only command.

- While dragging, the window sends the same command with `--drag` (`track.gain`, `track.pan`,
  `master.gain`): at most one on its way, always the newest value. The engine applies each at
  once. All of a drag is one undo step, and the history, the journal and the log get one line,
  from the command that ends the drag (the same one without `--drag`) or, if the window never
  sends it, from whatever command comes next. Dragged away and back: no undo step.
- A gain or pan change no longer builds a new mixer: each strip's gain sits in a shared cell
  (`audio::Level`) that the engine writes and `render` reads once a block. No file is reopened.
- A changed gain is reached over 5 ms in a straight line, never in one step; also when a new
  mixer takes over after any other edit, and when an instrument track is muted. An export's
  gains never move, so its samples are unchanged.
- Not done: effect sliders (a changed setting rebuilds the effect; STATUS next step 2), mute and
  solo of audio tracks (the track leaves the mixer at once), automation (none exists).
- Tests: `a_fader_drag_is_one_undo_step_and_one_journal_line`,
  `a_dragged_fader_is_heard_at_once_without_a_new_mixer`, and in the window test a fader dragged
  during playback: the level drops with the button still down and no mixer is built.

## D-054. The master is summed in 64-bit. *Decided by Dzyan 2026-12-03 ("Go", review D11); the details are Claude's.*

Each track's samples times its gain, and the sum of all tracks, are kept in 64-bit and rounded
to 32-bit once per sample. The product of two 32-bit floats is exact in 64 bits, so one track at
any gain gives the same bits as before; with several tracks the rounding error of adding them
one at a time is gone (test `the_master_is_summed_in_64_bit`: four tracks whose 32-bit sum loses
three of them).

- What it is not: clips, effects and plugins still work in 32-bit, as Live does. REAPER carries
  64-bit through its whole mixer. No listening evidence says either is audible
  (`12-known-daw-problems.md`, cross-check).
- Playback mixes the audio tracks and the instruments separately and adds the two in 32-bit, as
  before; an export sums everything in one 64-bit pass.

## D-055. Tracks' effects are mixed on several cores; the device's callback stays alone. *Decided by Dzyan 2026-12-03 ("Go", review D12); the details, and the part left open, are Claude's.*

One thread mixed every track (`12-known-daw-problems.md` R6).

- `render` now works in three steps: each track's clips or instrument into its buffer (the
  calling thread: it owns the files, and a plugin is only ever called from the thread that
  mixes); each track's effects; then gain, pan and the master in the project's track order.
  The middle step is shared out to a crew of threads (`crew.rs`) when the mixer's owner has one
  and at least two tracks have effects: playback's feeder (at audio priority) and an export do.
  A crew is the processors less two, seven at most, plus the caller.
- The result never depends on the threads: an export with 0, 1, 2 and 5 extra threads is the
  same file bit for bit (test `an_export_is_the_same_samples_on_any_number_of_threads`), and
  playback still equals the export.
- Measured on the dev laptop (12 logical processors), 32 tracks each with Reverb and Echo: one
  thread exports 1.4 times faster than the song plays, the crew 4.1 times (2.9 times the speed).
  `cargo test --release -p crucible-engine budgets -- --ignored --nocapture`.
- **Left as it was, on purpose (until D-056 the same day):** the device's callback has no crew, so instruments played live,
  and their effects, are still mixed on its one thread; and in an export an instrument's plugin
  and effects stay on the exporting thread. Two ways further, both his call (review D13):
  (a) the callback hands tracks to the crew and waits for them, as Ardour's process graph does (R6): an exception to the real-time rule's "never waits on another thread";
  (b) instruments that are not being played from a keyboard are mixed ahead by the feeder, as
  REAPER's anticipative processing does: the rule stays, but a plugin then changes threads when
  its track's keyboard button is switched, which needs Keyscape and Omnisphere to agree.
- A panic in an effect on a crew thread ends the block with E9002 instead of hanging the mix.

## D-056. Instruments on several cores: computed early by default, live ones spread as a setting. *Decided by Dzyan 2026-12-03 ("this should be a setting in the program. With B as the default"); the details are Claude's.*

Review D13, from D-055. Two parts, which work together, not instead of each other:

- **Always, per track (option b):** an instrument track playing back its clips, not being played
  from a keyboard, is mixed ahead by the feeder and its crew, like audio tracks (REAPER's
  anticipative processing). Its notes are written in clips, so nothing is lost by computing them
  early; a key pressed on a live track is never delayed by it. Changes to such a track (a fader)
  reach the ears about 40 ms later, as on audio tracks today.
- **A setting, off by default (option a):** the tracks being played live (keyboard button lit; later,
  armed inputs with monitoring) are spread over cores by the device's callback, which then waits
  for its helpers: an exception to the real-time rule, taken only when the person turns it on.
  For several people playing virtual instruments at once, when one core is not enough.
- His understanding, confirmed: one instrument recorded over pre-recorded parts needs only the
  default; a live session with several players on virtual instruments may need the setting.
  Recording microphones or guitars costs little processor time unless each input goes through
  heavy live effects.
- **Built 2026-12-03** (his word: "Build D-056 now with the setting option. Commit and push"):
  - At Play the split is taken: the tracks the keyboards play stay with the callback, every
    other instrument goes to the feeder (`audio::Split`, `mixer_for`). The callback gives those
    up and is waited for (two of its rounds) before the feeder starts, so no plugin is ever
    played by both. The feeder's crew shares out instruments and effects alike.
  - A track given to the keyboards mid-song moves to the callback at the frame where the feeder
    let go of it (the first block it mixed without it, written into a shared cell): the callback
    is silent on that track until the listener reaches that frame, then plays on from there,
    taking the notes the clips hold there as already struck. Keys pressed on that track in that
    moment (at most the queue's length, about 40 ms on a real device) are not heard. The other
    way, a track taken off the keyboards stays with the callback until Stop: moving a plugin
    back would leave a gap. After a jump (a seek) the callback starts at the new place.
  - At Stop the feeder lets go of every note its instruments hold, then the callback has every
    instrument again. An export pauses the feeder's instruments as it does the callback's.
  - The setting: `audio.output --spread on|off`, Settings, Audio, "Live instruments: One core /
    Several cores", per machine, off by default. On, the callback has a crew of its own and waits
    for it. Takes effect when playback next starts (the device is reopened).
  - Tests: `an_instrument_moves_to_the_keyboards_mid_song_without_a_seam` (the whole song, with a
    hand-over in the middle of a held note, equals the export bit for bit; fails if the callback
    takes over at once), `stop_lets_go_of_notes_on_either_side_of_a_hand_over` (fails without
    the feeder's let-go, and without the held notes at the hand-over),
    `live_instruments_on_several_cores_sound_the_same`, `the_live_cores_setting_is_part_of_the_output_choice`;
    the window test checks the setting both ways.
  - Not verified: any real plugin on a thread other than the callback's. Keyscape and Omnisphere
    are the test (`docs/test-reports/2026-12-03-0.0.9-faders-cores-exactness.md` grows a step).

---

## D-057. Hearing an input through a track: a guitar in both ears. *Asked for by Dzyan 2026-12-04 ("Problem is it's monitor and only coming through left ear ... can you implement that now?"); the design is Claude's, Proposed.*

His guitar is on input 1 of the UMC202HD. The interface's Direct Monitor and Windows' "Listen to
this device" both put input 1 on the left only, because the interface's input pair is a stereo
pair. A DAW puts a single input in the middle. This is the first half of Q19 (recording sound):
hearing the input. Recording it is the next step and uses the same input path.

- **Per track, two settings.** `track.source <track> 1|2|1-2` (saved with the project, an edit;
  empty means input 1, so older projects and older builds are unchanged: the field is ignored by
  0.0.10 and before). `track.listen <track> on|off` (this session only, like the keyboard button).
  Audio tracks only. The window: an "In 1" button (its menu: Input 1, Input 2, Inputs 1-2) and a
  headphones button on each audio track; the same lines in the track's right-click menu.
- **One input is heard in the middle**, exactly as a mono file is: the same samples on both sides,
  then the track's effects, fader and pan (balance law, so full level on both sides at centre). A
  pair is left and right.
- **Mixed in the device's own callback**, as instruments played live are (D-044): a live strip
  whose source is the input. Never ahead by the feeder: what comes in cannot be mixed early.
- **The inputs are the output's device.** ASIO: the same driver's inputs, opened just before its
  output so that in every driver call the input's callback runs first (cpal runs a driver's
  callbacks in the order they were added; read in `asio-sys` 0.4.0 and cpal 0.18.2, 2026-12-04).
  What comes in goes out in the same buffer: no delay of Crucible's own beyond the driver's.
  Exclusive or shared output: the shared-mode input whose name matches the output's ("IN 1-2
  (BEHRINGER UMC 202HD 192k)" beside "OUT 1-2 ..."), never another device's (a laptop microphone
  must not stand in for an interface). That path keeps one and a half of the input's buffers in
  hand, so in shared mode the input is heard later than with ASIO; the reply and the log say so.
- **The samples are the driver's, untouched**: integers scaled by the same power of two as output
  and import, so a 24-bit input reaches the mix with exactly its 24 bits and goes out again bit
  for bit (`convert::read_interleaved`, test). Windows may still convert a shared-mode input.
- **Opened only when a track listens.** Opening an input on Windows shows the microphone-in-use
  sign, so the device is opened with its inputs only while some track listens, and again without
  them when none does. While the song plays, a track that starts listening on a device opened
  without its inputs restarts playback from the same place with them: a gap of a fraction of a
  second, once (ASIO cannot add inputs to a running driver). During a take, not until Stop.
- **Nothing kept that nobody hears**: while no track listens, what comes in is thrown away at
  once. Starved (the input stopped), the track plays silence and the stage counts it; flooded
  (the input's clock ahead of the output's, or the callback held up), the oldest is dropped so the
  delay does not grow, and that is counted too (`input.status`).
- **Turn the interface's Direct Monitor off while listening**, or the guitar is heard twice: dry
  on the left from the interface, and through Crucible in both ears. The button's tooltip says so.
- Not built: recording the input; an input meter of its own (the track's meter shows its level
  after the fader); an input device other than the output's; latency figures in the window.
- Tests: `a_guitar_on_input_1_is_heard_in_both_ears_at_once` (sample for sample, no delay, then
  pan, input 2, mute, off), `a_shared_mode_input_keeps_one_steady_delay` (fails without the
  cushion), `what_comes_in_goes_out_with_the_same_bits`, the queue's two, the window test's three.
- Not verified: an ASIO input on real hardware (the dev laptop has no ASIO interface; its headset
  microphone opened in shared mode beside the headset's speaker, matched by name); by ear.
- **Changed 2026-12-05 after his first test** (0.0.11 on the home desktop: the guitar was heard
  well, but only once the project was at 96 kHz; the UMC unplugged while playing left Play stuck):
  - **No switch to press.** His words: "I shouldn't have to click a headphone button or anything
    to hear it either. DAW should just detect input if you select it in dropdown. It should also be
    an option besides Audio, Instrument, as Input." `track.listen` and the headphones button are
    gone: an audio track with an input chosen is heard (`track.source <track> 1|2|1-2|none`, empty
    is none). "+ Input" (`track.add --input 1`) adds an audio track that hears input 1 at once; it
    is still an audio track, so a recording will land on it. The input button reads "No input",
    "In 1" or "In 1-2" and its menu says what each means ("mono: both ears", "stereo: 1 left, 2
    right"): he had read Input 1 in both ears as "stereo" and the pair 1-2, guitar on the left
    only, as "mono".
  - **96 kHz only:** his saved output choice was the Shared driver (with the UMC's ASIO driver as
    the device name), and Windows runs the UMC's input at 96 kHz in shared mode. Crucible does not
    convert silently, so at 48 kHz it refused the input. The refusal now says how to fix it (ASIO,
    or the input's rate in Windows' Recording settings), and D-058 makes the driver choice plain.
  - **Unplugged:** a device that stops by itself (Windows' AUDCLNT_E_DEVICE_INVALIDATED, said in
    words with the raw error kept) now stops playback, keeps a take, and is let go, never reused:
    before, playback stayed on the dead device and Play reused it, bouncing between 0:00.0 and
    0:00.1. When Windows next reports a device change, the instruments and inputs open it again
    by themselves (`play::heal`, from the status commands the window asks for). Not tested by
    unplugging on a machine here.
  - `input.status` was written to the log ten times a second (35,000 lines in his session); it is
    now quiet like `instrument.status`.

## D-058. The driver in the window: two plain choices. *Asked for by Dzyan 2026-12-05 ("why is there 'Automatic, ASIO, Exclusive, Shared'? Too many confusing options"); the wording is Claude's.*

Settings, Audio shows the device (as Windows names it) and one choice, "Other programs": **Quiet
while Crucible plays** (the default: the device's ASIO driver if it has one, found by name, else
Windows' exclusive mode; the lowest delay and bit-exact, D-018) or **Keep playing** (Windows'
shared mode: other programs keep their sound, Windows mixes and converts, more delay, inputs only
at the rate Windows set). The line under it names the ASIO driver it will use. The four drivers
stay in the console (`audio.output --driver asio|exclusive|shared|auto`) for diagnosing; a choice
of ASIO or Exclusive made there shows as "Quiet". His machine had Shared saved, which is why his
first test needed 96 kHz.
- **Changed 2026-12-05 (his word: "too on the nose. just add nice tooltips when hovering over the modes"):** the row is "Mode" with **Exclusive** and **Shared**; what each means is in its tooltip. The line under it names the ASIO driver only when Exclusive will use one.

## D-059. Frames you can resize and hide; "Browse" on audio tracks. *Asked for by Dzyan 2026-12-05 ("You should be able to resize top navbar, and left sidebar, and bottom with mouse, and also hide them. And Audio shouldn't have 'No input' it should just have 'Browse'. And also, when clicking +Audio, the first thing it should do is open up browse window. Subsequent browse selections on that track should always put the file in front of the previous."); the details are Claude's.*

- **Frames** (`app/src/frames.ts`): the top bar, the track list and the bottom panel each have a
  grip on their inner edge. Drag: resize (the top bar scales what is in it, 0.6x to 2x, so a
  taller bar has bigger buttons; the track list 170 px to 60% of the window; the panel down to
  120 px). Double-click: hide. A hidden top bar or track list leaves a 7 px strip; a click on it
  brings the frame back. A hidden bottom panel keeps its tabs (they, or B, bring it back), as
  before. Sizes are remembered per machine and reset when the layout changes. Layout only: no
  engine work, nothing per frame.
- **"Browse"** replaces "No input" on an audio track with no input: it opens the system's file
  browser and puts the file after the track's last clip; several files go one after another. An
  input is chosen from the track's right-click menu, or with "+ Input". "+ Audio" opens the file
  browser at once (cancelled, the empty track stays). The timeline's "Add audio" on an empty
  track does the same. "In front of the previous" was read as "after it, in time".
- The add buttons wrap onto two rows when the track list is narrow, instead of squashing
  "Instrument" (seen in his screenshot).
- Tests: the window test drags each grip, hides and shows each frame, and checks "+ Audio" and
  Browse place two files end to end (154 checks).
- **Changed by D-060 the same day:** the header's Browse button and the lane's "Add audio" are gone; Browse is in every track's options (its wrench and right-click menu).


## D-060. A track is a track. *Decided by Dzyan 2026-12-05 ("I think we should revise this. Any 'Track' should be able to be Audio, Input, Instrument, etc. Don't need to be weird categories, unless you think this will create bugs. A track is a track, adjustable."); the details are Claude's.*

There are no audio tracks and instrument tracks any more, as in REAPER. Any track holds audio
clips and MIDI clips, may hear one of the interface's inputs (D-057) and may have an instrument
(D-044), all at once if wanted.

- **Project format 11**: a track has no `kind`. An older file's `kind` is read and forgotten;
  0.0.13 and older cannot open a format 11 file. The checks that refused audio on an instrument
  track, MIDI on an audio track, an instrument or an input on the wrong kind are gone.
  `track.add --kind` still works but only names the track; `clip.add` always makes a MIDI clip.
  Which tracks the keyboards play, record into and load plugins for is decided by whether the
  track has an instrument.
- **The track's options**: a wrench on every track, and the same lines in its right-click menu
  (one level, headed groups, no submenus: 05-gui-design-brief.md): Browse for audio (after the
  last clip), Input (each input, each pair; the current one ticked), Remove input, Instrument (the
  instruments this PC has, last used first, up to eight; the track's own ticked, a click opens its
  window), More instruments (the picker: all, search, scan, add a folder), a test note, keyboard
  and channel, Remove instrument. The header shows only what the track has: its input button,
  its instrument and keyboard buttons, then the wrench.
- **The instruments list is remembered**: the engine's plugin list (kept between runs, D-044)
  is read when the window starts; the first time a track's options open in a run, a scan looks
  for instruments installed since (only new files are probed). The first scan of a PC is never
  started from the menu: it can take minutes, so "More instruments" does it, saying so.
- **No "No input"** in the input lists (his word: "No input should not be option. Can mute.").
  The options have "Remove input" for a track that should stop being an input track.
- **Gone**: the lane's "+ Add audio" (his word: "We can forget the 'Add audio' on staff") and
  the header's Browse button. The project menu's "Import audio" is now "Browse for audio"
  (Ctrl+I): onto the selected track after its last clip, or a new track. A double-click on an
  empty lane starts a MIDI clip on a track with an instrument. A clip may be dragged to any track.
  (Since D-066 the line is "Browse for audio or MIDI".)
- **The three add buttons stay** as shortcuts: + Audio (a track, then the file browser), + Input
  (a track hearing input 1), + Instrument (a track, then the picker). They make the same track.
- **Errors found behind the scenes go into the console** (his word: "These errors should go
  into the Console"): an input or instrument that cannot be heard is a red console line, a count
  on the Console tab until it is looked at, and a red input button whose tooltip says why. No
  message over the window. What his own clicks run still answers with a message.
- **Known limit, not new**: a track whose input or keyboard is heard live and that also plays
  audio clips runs its effects as two copies (one in the device's callback, one in the feeder),
  as an input track with clips already did under D-057. EQ, reverb and delay sound the same;
  a saturating effect would not. Fixed when the whole track can be mixed in the callback (Q26).
- Tests: engine `a_track_is_a_track` (an audio clip, a MIDI clip and an input on one track, saved,
  opened, exported), project `an_old_track_kind_is_ignored`; the window test opens the wrench,
  browses from it, loads an instrument from its list onto an input track, removes the input,
  checks the input menu has no "No input", the Settings modes and their tooltips, and that an
  input that cannot be heard goes to the console (158 checks).

## D-061. Made to be broken: what random use changed; names for inputs and sounds; smaller menus. *Asked for by Dzyan 2026-12-22 ("Sizing of some menu items as a little large ... make sure ... all 'pic location/file name' allows tapping into windows file explorer ... try to break stuff, like exporting/importing, dragging stuff around whilst clicking play, stop. Try to create chaos and see how it handles it. And can the program cleanly reasonably detect the physical input name on an input, and potentially the selected sample on Omnisphere/Keyscape? Needs to be hardware and VST agnostic"); the details are Claude's.*

**Menus.** A line is 24 px high instead of 32, its text 12 px; the list of pages in Settings and the
three add buttons under the tracks are 28 instead of 34. The Touch layout keeps its large ones.

**Files and folders.** Save as, Open, Export, import, impulse responses, a missing file and plugin
folders all have Browse, which opens Windows' own window (`ui.pick_*`). Export was the one that did not.

**What random use changed.** Everything found was fixed; these are the ones that decide something:

- **Nothing is written over silently.** An export, and a project saved somewhere new, refuse a name
  that is taken (E5029) unless told `--replace`. The window asks, or Windows' own window already has.
- **A project is open in one Crucible at a time** (E5031). A second window on the same file used to
  recover the first one's work as its own and save over it. The command-line program counts as well.
  That lock holds on one computer, for one spelling of the path. Another computer on a share is
  noticed when it has saved: Save then asks before it replaces that version (E5032), and a crash
  journal begun on the older version is not replayed into the newer one (W5010; it is kept aside).
- **A take holds the song still.** Jumping, another tempo or sample rate, another project and an
  export are refused while recording (E5030): the take is timed by the song's position.
- **A file that cannot be used silences its own clip, not the song.** The window says which one.
- **Audio files are looked at again** at Play, export and import, missing ones included: one changed,
  removed or put back outside Crucible is drawn and played as it is now. Play waits 400 ms at most for
  the looks (a slow share answers at the next one); an export waits up to a minute, as it reads every
  file anyway. Only edits and redraws go by the last look (D-049).
- **Another tempo keeps the beat** the song is at. It kept the second, so the song jumped to another bar.
- **An export says how far it is and can be stopped**; nothing is left behind then. Play stops first,
  as the export takes the instruments.
- **Import never piles files up.** Several lots run one after the other; a track that is gone or
  taken gets a new one beside it; what could not be imported is named with the reason.
- **Any drag is taken back with Escape**, and ends however the button comes up (`drag.ts`). What
  was selected, marked and in view before the press is back too, and a level to the last digit. A
  playhead dragged while the song plays has already sent the song there: it plays on from where it was
  before the press.
- **A held key acts once** (Space, R, M, S, Delete). Undo, redo, the arrows and zoom repeat, one at a time.
- **Delete in the piano roll means the note**, never the clip that holds it. (Since D-064 also right after a clip
  was opened with a double-click: opening the roll gives it the keys.)
- **What is behind a dialog is out of reach**, for the keyboard too; the web view's own keys and
  menu (F5, Ctrl+R, print, back) are off.
- **WAV files are read by Crucible's own reader** (`wav.rs`; `hound` still writes them): files cut
  short, odd-sized chunks, 24-bit in 32-bit containers, RF64, and headers that lie about their length.
- **Delay's note values are not cut at 2 s**: up to 12, a whole note at 20 BPM. Its tail, which an
  export plays out, is no longer cut at 30 s: an echo that dies away gets up to five minutes, one that
  feeds back at 100 % or more (it never stops) 30 s.
- **Another project waits for nothing of the last one.** While it opens the page is out of reach, and
  a key, an edit, a question or an instrument still on its way for the old project is dropped.
- **An audio device that goes away and comes back** (pulled out, switched off, its driver reset in its
  own panel) is opened again by itself while the song is stopped: at once when Windows reports the
  change, in a second when it does not. Inputs that would not open (taken by another program, another
  rate) are tried again the same way, and at Play. Keys, pedals and a clip's notes that were down are
  let go on the instrument then; they sounded for ever before.
- **Inputs are heard only from the interface they were chosen on.** With the system's default output,
  pulling the interface out leaves the laptop's speakers playing, but its microphone is not opened in
  the interface's place: beside the speakers it howls. Choosing the input again hears it. When the
  interface is back, so is everything.
- **Everything playback has to do without is named**, each file once, in the console, with one message.
- **An export begins with the song**: what an instrument still sounded of before it rings out unheard.
- **F9 marks the moment** also while an export or a big instrument keeps the engine busy; the mark
  then says with what. Closing the window gives up after a few seconds on a plugin or driver that hangs.

**Names, without opening anything.** Only what the driver or the plugin itself publishes, by its
standard: nothing is made for one interface or one plugin.

- **Inputs:** an ASIO driver's own name for each input stands beside it in the input menu, with a
  small bar for how loud it is just now, which shows where the guitar is. Windows' own drivers have
  no names for single inputs, and nothing can tell what is plugged in.
- **Sounds:** the text of the plugin's program parameter (VST3's `kIsProgramChange`) stands after
  the instrument's name on its track. A plugin without one, or whose text says nothing ("Program 1"),
  shows its name only. Keyscape and Omnisphere most likely say nothing this way: to be seen on his PC.
  What is left to try for those is in Q28 and Q29.

**Tests.** `chaos.rs` runs random commands on the engine, at rest and while it plays and records:
after each the project must make sense and the window's copy of it be right; at the end undoing all
of it, a crash, and saving and opening must each give the same project. `tools/gui-chaos.ts` is a
random hand on the real window: clicks, drags with keys pressed on the way, dropped files good and
broken, play, record, stop, export, save, open and window sizes, by a seed. Each act takes its dice
from the seed and its own number, so a run with the same seed chooses the same acts; what they find on
the screen can still differ, so the log, which lists every act, is what tells a run.
After every act nothing may have failed in the page; every so often what the window holds must equal
what the engine holds. What it finds becomes a check in `gui-test.ts`. The engine's tests no longer
open the sound device of the machine they run on. A review by agents of the whole change (2026-12-23:
56 findings, all real) was fixed in the same change, each GUI one with a check in `gui-test.ts`.

## D-062. The window fits every size it can have; interface size. *Asked for by Dzyan 2026-12-28, from 0.0.14 on his home desktop ("everything seems a little big. Window resizing needs to better based on display. Settings icon is hidden, and the audio device is really big"); the details are Claude's.*

What he saw: a top bar pulled to twice its height (D-059 let it, and remembers it) no longer fitted
a full HD window. The project's name was squeezed to an empty box, and Settings lay outside.

- **The top bar always fits** (`fitTop`, frames.ts). It is made 1.4 times its size at most, and a
  bigger size remembered from before is forgotten. In a narrower window a taller bar gives that up
  first, then the output's name goes (its light and tooltip stay), then all of it gets smaller. Near
  its own size it snaps to it.
- **The output is called by the device's own name**: "BEHRINGER UMC 202HD 192k", not "OUT 1-2
  (BEHRINGER UMC 202HD 192k)". The tooltip has all of it.
- **Smallest window 800 x 520** instead of 1024 x 640, so that it can stand on half a full HD
  screen. The timeline keeps 240 px of width and two tracks of height, however wide or tall the track
  list and the bottom panel were made.
- **Settings, Appearance, Interface size:** 80, 90, 100, 110 or 125 %, on top of Windows' own
  scale; the web view's zoom, remembered on this computer. Not automatic: a window that changes the
  size of its text while its edge is dragged is worse than one that does not.

The window test makes the real window five sizes and maximises it, and shows it sizes from 800 x 520
to 4K and the five layouts. At each, every control in view must be inside the window, lie under the
pointer, and notice it; menus and Settings must open and fit.

## D-063. The deep dive: what other DAWs' users meet, looked for here and cured. *Asked for by Dzyan 2026-12-28 ("dive deep on forums of various DAWs to find very common high level bugs or missing features ... think outside the box ... robustly hammer out ... interact with file explorer, drivers, etc. without any problems or awkward bugs"); the details are Claude's.*

Five searches of forums, bug trackers and release notes, five audits of the code, each claim checked by
somebody else (82 of 84 held), five areas repaired side by side, each reviewed. Then the seams between the five
were read again: 24 more, repaired and reviewed the same way. Last, three fresh readers used the whole as a
person does: 27 more, four of which could lose work. What was decided on the way:

**Sound**
- A place in the song is a frame: the nearest one, half way between two the later one. A clip sounds
  from the frame of its start to that of its end, so a cut is inaudible at any tempo and rate. (About
  one cut in four doubled or skipped a sample, and ticked.)
- Notes are chased: where the song starts inside a note (Play, a jump, part of an export, a cut, a
  clip's left edge) it is struck there, from its attack. A key struck again ends its earlier note, also
  across clips; quantize shortens notes to match.
- Plugins hear the song's own tempo, time signature and place, and whether it runs. (They were told
  120 BPM and running, always.) An arpeggiator that follows the host therefore waits for Play.
- A damaged stretch of a file is silent and what follows stays in its place (W5041). An export names
  muted and unsoloed tracks, before the button and after; a missing or failing instrument gets W5040.
  The file is written all the same.
- Stop and jumps fade what was queued over 5 ms. Play begins at once, and exports have no fade.
- After Play, a jump or a dropout the song begins with a whole request of the driver's (one request later at
  most), so a chord on its first beat is struck once. A dropout holds the clips' notes and does not strike
  them again.

**Work is not lost**
- The crash journal starts with the first change, also in a song that was never saved. What a crash or a
  Windows restart leaves behind is offered at the next start, never opened by itself. A take is written
  down every second. (First half of Q30; changes in a plugin's own window are still open.)
- Every save keeps what the file held before: the last ten, and one a day for two weeks, in the per-user
  folder, so a synced folder does not grow. "Earlier versions" opens one as a copy, never over the song.
- Save never makes a folder that nobody has just named (E5033), and Save as never removes the file it
  came from. A file in use is waited for, two seconds at most; a finished export that cannot have its
  name is kept beside it (W5034).
- Audio out of the temporary folder (dragged from an archive or a mail) is copied in: an exception to
  D-049, because nobody chose that place. The first save also brings what only Undo or the clipboard use.
- A song opened out of a ZIP file or a mail is a new one that is not saved yet: Save asks where to, and what a
  crash leaves of it is offered at the next start. One that somebody saved in the temporary folder by name
  opens like any other, with a warning each time.
- A recording is in the song's folder by whatever path it was reached (capitals, a link, a share with a letter
  and without), and is stored relative to it. If the folder is renamed while the song is open, its recordings
  are taken from where they are now, at the save into it and after a crash: same place in the folder, same
  length and rate, and at a save only where the song's own file is too.
- A song file that cannot be read leads to its earlier versions, opened as copies. A save that cannot write
  the file (read-only, a full disk) leads to Save as, with the reason. Save as with copies shows how far it is,
  and can be stopped between two files; then nothing was saved.
- Closed with nothing unsaved, a song leaves nothing to recover. "Don't save" drops what was there when the
  question was asked; what is changed after it (in a plugin's own window) is asked about again.

**Devices.** Changes D-018, D-044 and D-058.
- "System default" uses an ASIO driver only if it belongs to Windows' default output.
- A driver is waited for 3 s (5 s to open ASIO); then Crucible goes on without it. One that opens and
  never asks for sound is a fault with a name (E2021). Retries come after 1, 2, 4, 8 and then every 15 s.
- Stopped, with no take, and with neither Crucible nor a plugin's window in front for 3 s, an exclusive or
  ASIO device is let go, so that other programs are heard; it is back when Crucible is, or a key is
  played. After a song the 3 s begin when it has rung out, half a minute after its end at the latest. An
  export of more than 3 s lets the device go too. *Two details still need his yes:* after a key the device
  stays a minute, and a guitar louder than -40 dBFS keeps it too.
- Which output and which ASIO driver a choice means is said by the engine (`audio.devices`, `means`), by the
  rule that opens them. The window has no rule of its own.
- Stop waits 2 s for the mixing thread at most (a file on a share that has gone). One that is left behind
  plays nothing when it comes back.
- The computer stays awake, and Crucible at full speed, while a song plays, records or is exported.

**Plugins**
- One that takes Crucible down while it loads, in its first five seconds or while its settings are read
  is left out the next time, its settings kept (E4020), until the person tries it again ("Scan again" is not
  that). This replaces the planned `--safe` start.
- One that is at a block of sound is waited for 2 s, then called busy. After 10 s in one block it counts as
  hung: the song goes on, and saving, exporting, removing and closing do without it and say so; what was last
  saved of its settings stays. Taking an instrument off waits those 10 s, the last chance to read its settings.
  If it hung in the device's callback the device stays taken until Crucible is started again, and the message
  names the instrument, not another program.
- Play does nothing while an export runs, also Space in a plugin's window: it waited for the export, and the
  song then started by itself.
- Another project or another sample rate stops the song before the instruments are taken down, not after the
  next ones have loaded.
- Settings that a plugin refuses stay in the project until the person changes that plugin.
- A plugin's file stays loaded until Crucible ends, because plugins leave threads behind. An installer
  can therefore replace one only when Crucible is closed.
- Space, Ctrl+S and Ctrl+Z reach the song from a plugin's window when the plugin does not use them.
- Closed, Crucible ends within 14 s whatever hangs, and the log names it (E4023).

**The window**
- One window per person: a second start hands its file to the first one, which asks about unsaved work. If it is
  the song that is open, by whatever path, the window only comes to the front.
- A folder dropped on the window that holds one song means that song, as Save makes such a folder for each.
- A page that has died is loaded again and takes up the song where the engine has it. If that does not
  help, Windows' own question offers to save a copy. A bug in a command is an answer (E9002), not silence.
- The second click of a double-click never answers a question, presses "Replace it", stops what the first one
  began or closes what it opened: what came up under the pointer has not been read yet. While a song from the
  lists of earlier versions and of songs never saved opens, the list takes no other click.
- Letters work on every keyboard layout, a touchpad's swipe is not forty notches of a wheel, and an
  effect's settings leave Play in reach.

**Known limits**, for which only a patched host library or a separate process would help: a plugin's first
crash still ends Crucible; settings over 64 MB cannot be saved (E4022); a plugin that is busy for longer
than about 10 ms leaves a gap in its own sound; one that first hangs inside an export holds that export until
Crucible is closed.

**Tests that find classes of faults.** `oracle.rs`: a second, slow mixer written from these documents,
against which random songs are compared sample by sample, and edits that must not change the sound.
`fuzz.rs`: damaged files and garbled commands. `disk.rs`: every write failing once, somebody working in
Explorer meanwhile. `play/manners.rs` and the stand-ins: drivers and keyboards that misbehave by a seed.
`faults.rs` in two crates: a plugin that goes wrong in 45 ways. `tools/gui-kill.ts`, `gui-hands.ts`,
`gui-big.ts`, `gui-files.ts`, `gui-exit.ts` and `gui-life.ts`: the parts under the window killed, other people's
hands, a big song, Windows' own file windows, closing with a plugin that hangs, and a song's life from its
first save to a crash and back. `gui-chaos.ts --bad-plugin` gives the random hand an instrument that misbehaves.
All of them run out of sight.

What people miss most and Crucible does not have is asked in Q31 to Q39. (Q31 to Q35 were answered the next day:
D-064 to D-067.)

## D-064. The piano roll edits a take: several notes at once, zoom and scroll, notes that are heard. *Approved by Dzyan 2026-12-29 ("Yes to those 'pick features', go ahead and add those"; Q32); the details are Claude's, Proposed.*

His yes covered Q31 to Q35, which are D-064 to D-067. All four are tried in one sheet,
`docs/test-reports/2026-12-29-new-features.md`.

Until now one note at a time and no zoom, so a real take could hardly be edited. The most wanted item in all
five searches of D-063.

- **Several notes:** a drag over empty space, Shift+click, Ctrl+click, Ctrl+A. What is done to one of the
  selected notes is done to all: move, Ctrl+drag to copy, longer or shorter at the right end, louder or softer
  at the stems, Del, Ctrl+C, X, V, D, arrows (Shift: a bar, an octave), Quantize. One command and one undo
  step each. They stop together at the clip's edges and at the end of the keys. A note that is heard stays
  heard, however short it is made: at least 1/64 beat of it inside the clip.
- **A double-click on empty space writes a note, one on a note deletes it.** The Draw tool of D-027 stays
  beside it: there one press writes, and a drag makes the note longer.
- **A move keeps the feel.** It goes in whole grid steps from where the notes were; a note played 10 ms late
  stays 10 ms late, also when it is only dragged up a semitone (it jumped onto the line before). So does a
  paste. Only Quantize puts notes on the grid.
- **The grid is the song's.** Lines and snapping count from bar 1, no longer from the clip's left edge.
- **Copies.** Ctrl+V puts them at the playhead, "Paste here" in the right-click menu into the cell under the
  pointer. While the song stands, a click on empty space puts the playhead there, always inside the clip. Ctrl+D
  puts a copy right behind: less than a beat goes on by grid steps, up to a bar by beats, more by whole bars. A
  paste or Ctrl+D past the clip's end makes the clip longer, to the end of the bar and in the same undo step.
  Where that would reach into the next clip, or uncover notes a trim has hidden, it is refused with the reason.
  One clipboard for clips and notes: the last copy counts.
- **What is held stays in its clip,** whatever is selected meanwhile (an import that comes to its end selects
  what it made).
- **What a trim has hidden is out of reach:** not selected, not deleted, and the status line says how many
  such notes there are.
- **Who has the keys is seen:** a line in the accent colour along the top of the roll. Opening the roll
  (double-click on a clip, the tab, `2`) gives it the keys, a click in the timeline takes them back. While it has
  them Del, cut and the arrows never touch a clip. Ctrl+Del removes the track only if no note is selected.
- **A note is heard** when it is clicked, written, dragged to another pitch or moved with Up and Down, through
  its track's own instrument, 0.15 to 1 s; one note, never the chord. The drawn keys play too. Silent while a
  take is recorded, or it would be in the take. No switch (Q40).
- **Zoom and scroll** as in the timeline: Ctrl+wheel or two fingers, Shift+wheel, a scroll bar, `+` and `-`, a
  drag with the middle button or Ctrl on empty space. Ctrl+wheel over the keys makes the rows taller. Remembered
  for each clip until another song opens, not saved in it. While the song plays the page turns with it.
- **In the engine** notes are named by their number in the clip (`notes.move #7 1-12,15 --by 1`; `all`: every
  note heard): `notes.move`, `notes.resize`, `notes.velocity`, `notes.remove`, `notes.paste`, and `--notes` on
  `edit.copy`, `edit.cut` and `clip.quantize`. Neither the project file nor the audio callback changes for it.

Measured on the dev laptop, at low priority: a frame while 5,000 notes are dragged 5.8 ms (budget 8); a clip of
100,000 notes drawn whole 11 ms (budget 16); moving 5,000 notes, there and back from the window, about 25 ms.

Not built: dragging the left end of a note, splitting and joining, controller lanes, triplets and 1/32, scales,
step input, dragging notes from one clip to another (cut and paste does it), typing a velocity.

## D-065. Metronome, one bar counted in, and a loop. *Approved by Dzyan 2026-12-29 (D-064; Q31); the details are Claude's, Proposed.*

Two buttons beside Record, and two keys: **Loop (L)** and **Metronome (C)**. Nothing else came into the top bar.

- **The click is only for the ears.** It is added after the meters have measured and after the master: never in
  an export, on Peak, the clip light or a meter, nor through an effect. One click on every beat of the time
  signature's lower number (6/8 has six), the first of each bar higher. Quiet, Normal and Loud are -18, -12 and
  -6 dB; `transport.metronome --level` takes -30 to 0.
- **Record from a stop counts one bar in**, on the song's own grid, also with the metronome off. The Record button
  shows 4, 3, 2, 1; the song is silent and the playhead stands. Stop in the count leaves nothing: no clip, no undo
  step, no message. A key up to 150 ms early (never more than half a beat), or still down when the song begins, is
  recorded at the start, the early one as long as it was held; what was played and let go before that is not. An
  edit in the count holds from the song's first sample; only in the last quarter second does it come as late as any
  edit while playing. Record while the song plays takes from there at once. `transport.record --count-in on|off`
  overrides the setting for one take.
- **The loop has a place of its own; the marked part only sets it.** So clips can be edited while it runs. L
  with a new mark puts it there, L again switches it off, L without a mark brings it back; the first time in a
  song it goes over the selected clips, or all of it. "Loop it" in the marked part's menu is the same as L, with
  a tick while that part loops. The song turns back to the sample, without a gap; reverb and echo ring on. It
  lies as a band along the ruler's upper edge: drag an end or the middle (Alt: off the grid). 50 ms is the
  shortest.
- **The last 5 ms before the turn are crossed over** with what lies before the loop's start, so a cut anywhere
  does not tick. Beside the click it is the one new thing in which playback is not the export bit for bit
  (`docs/04-audio-quality.md`).
- **Neither is part of the song.** The loop is not saved, not undone, and gone with another project. The click's
  loudness and the count-in are remembered on this computer (`metronome.json`); the metronome is off at every
  start.

Where he may see it differently, each one a small change:

1. The count-in is on from the start.
2. The metronome is off at every start of the program.
3. The loop is not saved with the song. Cubase, Live and REAPER save theirs.
4. While a take runs the loop rests: one take, one clip, nothing recorded over. It is on again after Stop.
5. L with a new mark moves the loop instead of switching it off.
6. Switched on behind the playing song, the loop pulls the song back at once.
7. The 5 ms crossed over at the turn. Q21 (a fade at every cut edge) is still open; this one is only ever heard
   in a loop.
8. What is let go more than 150 ms before the take is not recorded.
9. The count is shown on the Record button only.
10. 6/8 has six clicks, not two.
11. The keys, L and C.
12. At 800 px the project's name shrinks to about 26 px to make room, and of "17 dropouts" only the number is
    shown. What changes while the song plays has its room from the start: the buttons slid under the pointer,
    and a second click on Play hit Record.

Tests (`click.rs`, `play/loops.rs`): the click on every beat to the sample, at four tempos, five time signatures and
three rates, whatever the driver asks for at once; a loop against the export laid lap after lap, bit for bit outside
the last 5 ms, at rest and for random songs, loops and jumps; notes let go at the turn and struck again, an
instrument changing hands over it; the count to the sample from anywhere in a bar; early keys, their limit to the
frame at three rates and at fast tempos; a keyboard moved in the count and right after it; edits and faders in the
count; Stop in it with an instrument that rings; the meters at rest in it; a crash in it; a loop past the end of the
song, over deleted clips and a file that goes away; jumps and turns made in the middle of a callback; the callback
allocates nothing with all of it on.

## D-066. The way back to one's files; M4A, AIFF, OGG and MIDI files. *Approved by Dzyan 2026-12-29 (D-064; Q33, Q34; "And we should be able to add Ogg files as well"); the details are Claude's, Proposed.*

**Songs opened before**
- The project menu lists the last five (three in a low window), the Open box twelve with folder, date and an x
  that takes a line off. The song that is open is not among them. Beside each stands its folder (the one
  around it, if the folder has the song's own name, as the save box makes it); two of one name in folders of one
  name are told apart by the drive, or on one drive by the folder above.
- A song is on it once it was opened or saved in the window. Not on it: a song never saved, a copy, an earlier
  version, one in the temporary folder, and whatever the command line opens. The list is one small file of
  this computer, `recent.json`, and nothing of it is in a song.
- The menu looks nothing up, so a dead share does not hold it up. A click does, for 3 seconds at most, and
  *before* unsaved changes are asked about: that question ends a take. If the song is not there, one box says so
  (moved, drive not plugged in, or no answer) and offers what can be done: look for it, its earlier versions,
  or take it off the list.

**Show in Explorer** opens the folder with the file marked, never the file: for the song (project menu), for the
file of an audio clip (right-click), and as a button in the message after an export, which then stays 10 s. If
the file is gone, the nearest folder that is there opens, and that is said.

**M4A, AIFF, OGG**
- By symphonia's own parts for them, no other crate. AIFF is read by Crucible itself and plays from disk, bit for
  bit, as WAV does; M4A (AAC, Apple Lossless) and OGG (Vorbis) are decoded into memory, as MP3 is: 23 MB per
  stereo minute at 48 kHz.
- What a file is, its content says, not its name. An MP4 or MOV gives its sound if it is dropped or picked by
  itself; a dropped folder leaves videos alone.
- An encoder puts silence in front. Crucible cuts what the file says (edit list, iTunes' own note, OGG's clock)
  and guesses nothing.
- *Refused, with the reason:* HE-AAC, because without its second half it would play dull and nobody would know
  why; Opus (many phone voice messages in .ogg), because symphonia has no decoder for it; copy-protected songs;
  AIFF with old compression; any file that claims less than 1,000 or more than 1,000,000 samples a second.
- *A damaged spot* in an M4A or OGG costs that spot only: it is silent, what follows is in its place, and the import
  says so. (If the last page of an OGG stands behind it, that can be 10 ms off.) An OGG whose download stopped comes
  in as far as it goes.

**MIDI files**
- Dropped or browsed like audio, no question asked. Each track with notes gets a track and a clip of its own; a
  file with only one track (type 0) is split by channel. One single part goes on the track it was dropped on, if
  there is room. Several parts begin at the beat they were dropped on, or at the song's start if browsed for.
- Notes stay on their beats. The file's tempo and time signature are taken only by an untouched song: no clips,
  still 120 BPM and 4/4. Otherwise the song keeps its own, and the message says so. Tempo changes are not kept:
  one tempo per song.
- The sustain pedal becomes longer notes, as in a recording. A track without notes that holds the pedal holds the
  notes of its channel on all other tracks. A pedal that stands among notes holds only those: many programs
  write every track on channel 1. (So a piano file with a track for each hand and the pedal in only one of them
  has it in that hand only.)
- Pitch bends are left out, and that is said. Volume, pan and program numbers are left out too; only the console
  says that.
- New tracks get no instrument by themselves; the message says that they are silent and where to choose one.
- In a mixed drop MIDI comes first, as it may set the tempo. All of a drop is one undo step, also if the song takes a
  file's sample rate in the middle of it. The notes are in the song: the .mid is not needed again.
- At most 16 MB, 65,535 tracks and 200,000 notes from one file. If it holds fewer tracks than it says, that is
  said (W5041).

Not built: Opus (`symphonia-opus` 0.1.3, first published 2026-11-12, by one author, was not tried), tempo
changes, writing MIDI files.

## D-067. Mute a clip; keep only this one. *Approved by Dzyan 2026-12-29 (D-064; Q35); the details are Claude's, Proposed.*

Clips over each other on one track all sound (Q12). A second take over a first one therefore played with
it, nothing said so, and a clip wholly under another could not be reached with the mouse.

- **Mute a clip:** Shift+M or its right-click menu (`clip.mute`). It stays where it is, grey with a dashed
  edge and "muted" beside its name; playback and exports go without it. If only some of the selected clips
  are muted, the first press mutes the others too, the next unmutes all. It cuts at once, as the track's Mute
  does: no glide. The song's end stays where it is.
- **Keep only this one** (`clip.keep`) *deletes* what others on the track have between its start and its end,
  and does not mute them; what sticks out on either side stays. One undo step, no audio file is touched. Muted
  clips go too, but only clips of the same kind: a guide recording under a MIDI part is no other take.
  Leftovers under 30 ms, and MIDI leftovers without a note, go without a word. The kept clip is unmuted. While
  its own file is missing the line cannot be chosen: the others would be all there is to hear. If the cut goes
  through a fade the answer says so, but not if nothing is left of that end.
- **It is said that several sound.** After Stop: "Take 2 lies over Take 1, and both sound. Right-click it to keep only
  that one." (If a clip there is selected it lies on top, and a right-click would mean that one: then the message says
  to click an empty place first.) On the timeline "both sound" (or "all 3 sound") stands beside the upper one's name
  as long as it is so. Only for clips of one kind that share at least half of the shorter one, so a crossfade is left
  alone, and only if both are really heard: not on a muted track or beside a soloed one, nor with no instrument or no
  file.
- **What lies under is reached:** the menu's end lists "Also here", every other clip under the pointer, unless
  several are selected: the menu is then about those. The selected clips are drawn on top and muted ones at the
  bottom, and what is seen is what is clicked. That is drawing only; it is not saved and changes no sound.
- **The new take is not selected after Stop.** That would take a marked part away and change the clip in the
  piano roll under his hands.
- **No Mute button in the editors**, only a tag "Muted" while the clip is; a click on it unmutes.
- **An export names the tracks with muted clips** ("Not in it: Vox (muted clips)"), before the button and after.
- **Project format 12.** 0.0.14 cannot open songs saved from here on, also if nothing in them is muted.
- A message of more than 100 characters stays 6 s instead of 3, everywhere.

Not built: comping lanes and folders of takes, "hear only this one", muting single notes.

## Facts that decisions rest on, with dates

Verified on 2026-11-19 unless noted. Sources in `10-references.md`.

- The VST3 SDK is MIT-licensed from version 3.8, released October 2025.
- The ASIO SDK is available under GPLv3 or Steinberg's proprietary licence.
- Reaper is closed source. Ardour, Zrythm and Tracktion Engine are open and GPL.
- VST3 is cross-platform: Windows, macOS, and Linux since 2017. Each plugin is compiled per system.
- Spectrasonics supports Windows and macOS only.
- The `vst3-host` crate is MIT. Its docs say third-party plugins are exercised mainly on macOS.
- Tauri's latest stable was 2.12.7 on 2026-11-18. Tauri uses WebView2 on Windows.
- cpal 0.18.2 opens WASAPI in shared mode only (read in its source, 2026-11-20).
- vst3-host 0.11.1 splits a driver block larger than the plugin's maximum block into chunks
  itself, so a driver that grants a bigger buffer than requested is safe (read in its source).
- The dev laptop's Realtek output accepts 16-bit and 24-in-32 at 48 kHz exclusively, not float,
  with a 3 ms minimum period (measured 2026-11-20).
- vst3-host 0.11.1 does not run a Windows message loop. The host app must pump messages on the
  thread that opened the editor (read in its source, 2026-11-20).
- vst3-host's `play_with_backend` locks the plugin mutex inside the audio callback. Its
  `RealtimePluginRunner` is lock-free but owns the plugin, so the editor cannot reach it. The
  real engine needs its own split between processor and editor (read in its source, 2026-11-20).
- vst3-host 0.11.1 counts note presses per channel and key but never drops a note, and it applies
  a controller a plugin maps (the sustain pedal) as a parameter change itself (read in its source,
  2026-11-27). Its `PluginWindow` registers the class `VST3PluginWindow` and makes top-level
  windows with no owner (read 2026-11-27; `editor_window.rs` gives them one).
