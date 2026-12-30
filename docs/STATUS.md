# STATUS: living handoff

Update this file at the end of every session. Keep it short. Newest log entry on top.

## Where things stand (as of 2026-12-29)

- **Phase:** M0's question (does plugin hosting work with real plugins on Windows?) is answered
  for one plugin: **2026-11-28 Keyscape loaded, played from his Axiom 61 and exported** on his
  home desktop (0.0.4). Nothing is tailored to Omnisphere or Keyscape (his word).
- **Released: 0.0.15** on GitHub (`v0.0.15`, pre-release, 2026-12-30, commit `8e97530`; window test 330 of 330 on the
  release build, download hash matched, SHA-256 `20b7a18a7c3f...`), at his word "Release to github". Six areas, built
  and tested on 2026-12-28 and 29.
  Project format 12: 0.0.14 cannot open what this version saves.
  - **D-062, the window fits every size; interface size.** From his first look at 0.0.14.
  - **D-063, the deep dive:** over a hundred faults that users of other DAWs meet, looked for here and repaired:
    files, drivers, plugins, crashes, the window, the sound itself.
  - **D-064, the piano roll edits a take:** several notes at once, copy and paste, zoom, scroll, notes that are
    heard on a click.
  - **D-065, metronome (C), one bar counted in, loop (L).** The click is only for the ears, never in an export.
  - **D-066, files:** songs opened before, Show in Explorer, M4A, AIFF, OGG and MIDI files.
  - **D-067, takes:** mute a clip (Shift+M), "Keep only this one", and it is said when several clips sound at once.
  - *Needs him:* two sheets on the home desktop, `docs/test-reports/2026-12-29-deep-dive.md` and
    `2026-12-29-new-features.md`; two details of D-063 marked "still need his yes"; the twelve points in D-065;
    Q36 to Q40 (nothing of those is built).
  - The window tests no longer show anything: they run on a desktop of their own (`devtool hidden`),
    in shared mode, 60 dB down (`CRUCIBLE_TEST_QUIET`). `--show` and `--sound` bring both back.
- **Released: 0.0.14** on GitHub (`v0.0.14`, pre-release, 2026-12-23, commit `a5f4d83`; window test
  201 of 201 on the release build, download hash matched): D-061 (smaller menus, Browse everywhere, "try to break it", input and sound
  names), together with D-060. Released at his word "Release 0.0.14".
  - *Verified by machine:* after the review's fixes, diagnostics 8, dsp 18 and engine 133 unit tests
    (audio-io, plugin-host and project last ran before the review, all passing); engine random
    commands seeds 1 to 24 at rest and while playing; window test 200 of 201 (the one failure was the
    test's own assumption, a dropped file at beat 0 while the playhead was at beat 1: the check now
    reads the playhead, not re-run); random hand seed 401, 2 minutes, 700 acts, nothing broke; tsc
    clean for window and tools; privacy scan clean.
  - *Not done, stopped at his word to save usage:* clippy after the review; a re-run of the window
    test with the corrected check; more random-hand seeds; window checks for the W5010 notice and for
    Delete or Cut while the engine is busy.
  - *Needs him:* `docs/test-reports/2026-12-23-hard-to-break.md`, by ear and with the UMC.
- **Released in 0.0.14 (2026-12-23): D-060, a track is a track** (project format 11:
  0.0.13 cannot open its files): any track takes audio files, an input and an instrument; a wrench
  of options on every track (Browse for audio, inputs, instruments remembered from the plugin list);
  no "No input", no lane "Add audio"; errors found behind the scenes go to the console with a count
  on its tab; Settings, Audio: Mode Exclusive / Shared with tooltips. Window test 158 of 158. Test
  sheet: `docs/test-reports/2026-12-05-one-kind-of-track.md`.
- **Released: 0.0.13** on GitHub (`v0.0.13`, pre-release, 2026-12-05, commit `637d887`; window test
  154 of 154, download hash matched), D-059: the top bar, track list and bottom panel
  resize with the mouse and hide (double-click their edge; a click on the strip brings them
  back); "Browse" on audio tracks (each file after the last), "+ Audio" opens the browser at once.
- **Released: 0.0.12** on GitHub (`v0.0.12`, pre-release, 2026-12-05, commit `77ea3b7`; window test
  144 of 144, download hash matched), from his first test of 0.0.11: no headphones button
  (an audio track with an input chosen is heard; "+ Input" adds one hearing input 1); the input
  menu says mono/stereo plainly; Settings, Audio: "Other programs: Quiet while Crucible plays /
  Keep playing" instead of four driver names (D-058); an unplugged device stops playback and is
  reopened when it is back; `input.status` no longer floods the log. Test sheet:
  `docs/test-reports/2026-12-05-input-tracks-and-unplug.md`.
- **Released: 0.0.11** on GitHub (`v0.0.11`, pre-release, 2026-12-04, commit `f2d7629`; window test
  142 of 142, download hash matched): **D-057, hearing an input through a track.** An
  audio track's "In 1" button chooses the input, its headphones button hears it live in both ears
  through the track's effects, fader and pan (`track.source`, `track.listen`, `input.status`).
  Test sheet: `docs/test-reports/2026-12-04-hear-the-guitar.md`. Recording the input is next.
- **Released: 0.0.10** on GitHub (`v0.0.10`, pre-release, 2026-12-04, commit `7a013e3`; window test 138 of 138, download hash matched): 0.0.9 plus D-056,
  instruments playing their clips mixed ahead on several cores, a seamless hand-over when a
  keyboard takes a track mid-song, and the setting Settings, Audio, "Live instruments: One core /
  Several cores" (off by default). He is testing it on the home desktop (UMC202HD, Axiom 61).
  Same sheet, steps 11 to 13 are the new ones.
- **Released: 0.0.9** on GitHub (`v0.0.9`, pre-release, 2026-12-03, commit `3833897`; built from
  the commit, window test 136 of 136, anonymous download hash matched; never installed). The sound-and-code review
  (`docs/reviews/2026-12-03-sound-and-code-review.md`): the rate converter keeps the top octave;
  list A1-A9; audio lands on its exact sample at any tempo and rate (D-050, **project format 10:
  0.0.8 cannot open a project saved by 0.0.9**); impulse responses at another rate converted with
  a yes, level kept, Normalise the same at every rate (D-051); denormals off while mixing (D-052);
  **faders and pan heard while dragged**, one undo step, 5 ms glide (D-053); the master summed in
  64-bit (D-054); **the effects of audio tracks mixed on several cores** in playback and export
  (D-055). Test sheet: `docs/test-reports/2026-12-03-0.0.9-faders-cores-exactness.md`.
- **Released: 0.0.8** on GitHub (`v0.0.8`, pre-release, 2026-11-30; see the session log for
  commit and checks; never installed). D-049: imported audio is used where it is, never copied;
  missing files are red and found by a double-click; Save as can copy the audio in. Project
  format 9 (0.0.7 cannot open it). Test sheet: `docs/test-reports/2026-11-30-0.0.8-linked-audio.md`.
- **Released: 0.0.7** on GitHub (`v0.0.7`, pre-release, 2026-11-29, commit `5c8c04e`; built from
  the commit, window test 125 of 125, anonymous download hash matched; never installed). His
  first 0.0.6 findings fixed: two instruments from one keyboard, notes shown while recording,
  plugin windows that come back, small drag cursors, a Peak that falls back, finer faders, overs
  marked red on the waveform, a larger icon; dev tools in Rust and TypeScript only (D-048).
- **Released: 0.0.6** on GitHub (`v0.0.6`, pre-release, 2026-11-29, commit `ff30407`; built from the
  commit, window test 111 of 111 plus the start-by-file check, installer read with `dark` (the
  `.crucible` association is in it), anonymous download hash matched; never installed).
  **In it (overnight at his word):** a project is one `<Name>.crucible` file with
  its audio beside it (D-046: plugin settings inside the file; journal, peaks and loose settings
  in the per-user folder `projects/<key>/`; old folders open and are tidied on their first save,
  nothing deleted; `.crucible` registered by the installer; the window opens the file it is
  started with). **Record** takes what the keyboards play into a MIDI clip (D-047: the red
  button or R, `transport.record`, `clip.take`, one undo step, sustain pedal in the note
  lengths, what is recorded is what was heard). **Recording sound from an input is not built**
  (D-047 says why; Q19 has the next step). Plus everything listed under "After 0.0.5" below.
- **Released: 0.0.5** on GitHub (`v0.0.5`, pre-release, 2026-11-28, commit `6a6ee45`, anonymous download hash matched), from that test. Saving on a network
  share works again (0.0.4 failed every save after the first there: the journal was deleted while
  held open); a left-click on a track's instrument opens its window, the right-click menu has the
  rest; the log records memory before and after a plugin is destroyed. Findings:
  `docs/test-reports/2026-11-28-home-desktop-findings.md`.
- **After 0.0.5, in 0.0.6 (2026-11-28):** Peak over the ceiling reads with a plus ("+1.6";
  it showed "1.6", which he read as safe) and its tooltip says what the number means; the ruler
  reads minutes and seconds (Q14 answered: "179" was a bar number), grid lines still on beats.
  GUI test checks both; its two instrument-sound checks wait up to 4 s for the device (each failed once, timing).
  **Marking part of a track, fades, MP3 and the export rate (D-045, at his ask):** a drag in a
  clip's body marks part of the track (across tracks too), its name strip still moves it; the
  marked part's menu splits it into its own clip, fades in or out over it, exports it or deletes
  it (`range.split`, `range.delete`, `range.fade`, one undo step each; Del, Ctrl+E, Escape);
  audio clips fade in and out from handles in their top corners (`clip.fade`, file format 7, one
  smooth curve, shown in the waveform); MP3 export with LAME at 320 kbps (`mp3lame-encoder`,
  LGPL, his yes); export at 44.1 to 192 kHz, converted while exporting; a whole-song export lets
  an instrument ring out until it is silent instead of two seconds (W5025 new). Test sheet:
  `docs/test-reports/2026-11-28-marking-fades-mp3.md`.
- **Instruments and MIDI keyboards (D-044, 2026-11-27, released in 0.0.4):** the picker
  finds the VST3 instruments installed (scans by itself, then looks for new ones each time it
  opens; "Add a folder" for others); an instrument track loads one, opens its window floating
  above Crucible's, and the keyboards play it live, mixed in the audio callback; a keyboard
  button per track moves the keyboards between tracks; a track can listen to one keyboard or
  channel; clips' notes play through it and into exports; its settings are saved in the project
  (`plugin-state/`, file format 6) and survive undo; a plugin missing on a PC is marked and its
  settings kept. Tested against a real VST3 plugin built for the tests (`crucible-test-synth`).
  Limits: one lock between a plugin's sound and its settings (a big instrument's save or window
  can cost it a few ms of silence, counted in the log), loading freezes the window briefly, the
  device stays held while an instrument is loaded, no MIDI recording, no VST3 effects, no delay
  compensation.
- **WASAPI exclusive mode works** (timing verified on the dev laptop's Realtek output, 3 ms
  buffer, zero dropouts, silence only). The step-B program can use it with `--exclusive`.
- **Named Crucible** (D-023). **Command layer built** (D-022, decided): every action is a command;
  `crucible` runs them one at a time, chained, from scripts, in a shell, or as JSON. Project
  save/load, undo/redo and crash-journal recovery work.
- **First window built** (D-025): `app/` → `crucible-app.exe`, Tauri 2 + plain TypeScript.
  Dzyan: "GUI looks pretty good." Real engine for project, track, **clip and note** commands
  (D-027: clips moved into the model early so mouse editing is undoable and journaled). Five
  **layout themes** (D-028). **Bundled fonts** Inter and JetBrains Mono (D-026).
- **The window shows only what works** (D-038, 2026-11-25): no demo song, no stand-in buttons
  (loudness, mono, A/B and arm are gone until built; record, loop, metronome and the plugin picker are back). It
  starts empty. Each track header has a volume slider, the same control as the mixer fader.
- **Audio devices are real** (D-038): Settings, Audio lists the outputs and inputs Windows has,
  the rate each runs at, which other programs are using them, and sets output, driver and buffer.
  Plugging in and out is noticed. **Not yet tried with a real device being plugged in.**
- **`node tools/gui-test.ts` tests the real window by machine** (was `tools/gui-test.ps1` until D-048): 34 checks at first, all passing on the dev
  laptop. Run it after every change to the window.
- **Audio files and offline export work** (D-031, built overnight 2026-11-22 at Dzyan's request):
  `audio.import` (files are used where they are since D-049; formats: D-066), `clip.place`, real
  waveforms (`audio.peaks`, cached in `cache/peaks/`), `project.export` (16/24/32f WAV, gain, balance pan D-030, mute, solo,
  master), all from the window too (Ctrl+I, drop files on the window, Ctrl+Shift+E). The
  04-audio-quality machine tests pass.
- **Live playback works, effects included** (D-034, 2026-11-23, at Dzyan's request before M0
  passed): `transport.play/stop/seek/status`, the window's Play, playhead and meters. A feeder
  thread renders about 40 ms ahead; the callback only copies. Playback equals the export bit for
  bit (tested); edits during playback keep reverb and echo tails. Ran with 0 dropouts on the dev
  laptop (exclusive, 3 ms buffer). Record came with D-047, loop and metronome with D-065.
- **ASIO is compiled in** (D-035, decided): cpal's `asio` feature. The SDK's host files are in the repo
  (`third-party/asiosdk`); LLVM's `libclang.dll` sits beside the repo in `..\crucible-sdk`. One `open_output` picks ASIO, else exclusive, else shared (D-018).
  **No ASIO stream has ever run**: this laptop has no ASIO driver. The Lynx is the first test.
- **0.0.4** on GitHub (`v0.0.4`, pre-release, 2026-11-27, commit `9fd3ce3`): per-machine
  installer in Program Files, unsigned, never goes online (D-041). Anonymous download hash matched.
  Never installed on any PC by Claude. 0.0.3 (per user, `%LOCALAPPDATA%\Programs\Crucible`) was
  rejected by Dzyan 2026-11-26 and must be uninstalled by hand first.
- **0.0.4 (2026-11-26 and 27):** instruments and keyboards (above), plus from his second session,
  with two whole songs at 192 kHz, and a failed install:
  - Installer: per machine again, `C:\Program Files\Crucible`, asks for admin; the log is in a
    `logs` folder there that Users may write (D-037, part three). A 0.0.3 install is removed by
    hand first.
  - Work first, save later (D-042): an unsaved project takes files; New, Open and closing ask
    Save / Don't save / Cancel; Save as has a name, a folder and Browse; Import and the "Add
    audio" button on an empty audio track open Explorer's file picker; **Save as now takes the
    audio along** (it never did); saving and importing no longer stop playback.
  - Timeline (D-043): wheel and scroll bar through time, Ctrl+wheel out to the whole song,
    Ctrl+drag (empty space) or middle button drags the view; the song has an end where playback
    stops, with a tab to drag it out (`project.end`, file format 5); position reads `m:ss.t`.
  - Effects (D-043): an FX button on each track; the editor has a slider, a typed value and the
    range for every number, and nothing runs off the side.
  - Memory (D-039): sound no clip uses is let go (his two songs held 1.1 GB after removal).
  - The GUI test's command watching never worked (Tauri's `invoke` is read-only); it now reads
    the session log. 69 checks, 81 unit tests pass. Carries the new logo and green.
- **0.0.3 (2026-11-25, from his home-desktop test with a Behringer UMC202HD):** imported files stay
  as they are, MP3/FLAC and other rates play from memory (D-039); conversion offered instead of
  refused; ASIO finds the interface under its driver's name (D-040); MIDI keyboards listed; Ctrl+C
  copies selected text; the log records everything while testing, a line every second; the logo
  is an anvil (side on, after his reference picture); nothing goes online (D-041).
- **Since 0.0.3, on `main` (2026-11-26):** the logo is his pick, the anvil with spectrum sparks
  and a note (D-029); the accent is Excel's green `#21a366`. In the 0.0.4 installer.
- **Built-in effects** (D-033, 2026-11-23): Reverb (Room/Hall/Plate), IR Reverb (zero-latency
  convolution with his IR files), Delay and Echo, as track inserts edited by `fx.*` commands and
  from the mixer slots. Machine-tested (`crucible-dsp`); not yet heard. CPU budget: quality
  wins over CPU (decided).
- **Edits are fast on big projects** (D-032): change lists instead of the whole model, copy-on-write
  clips, commands queued in order and run off the window's main thread.
- **Licence: GPL-3.0-or-later** (D-036, decided 2026-11-23): "totally open software". `LICENSE` at
  the root, installed as `LICENSE.txt`. All 269 third-party crates in the Windows build are GPLv3-compatible (counted 2026-11-26); their
  notices are in `THIRD-PARTY-NOTICES.txt` (`devtool notices` regenerates it). The
  ASIO SDK is used under its GPLv3 option, so nothing needs signing.
- **Git:** **public** repo (since 2026-11-23, at his word) `github.com/dzykel60687/crucible`, branch `main`, commits under
  `dzykel60687@users.noreply.github.com` (set in this repo only, not globally).
- **Build philosophy recorded** (D-024): small, fast, robust; budgets in `01-vision-and-priorities.md`;
  GUI motion rules and the pushback rule in `05-gui-design-brief.md`.
- **Diagnostics in place** (D-021, `docs/11-error-codes.md`): coded errors with help text, a
  crash-proof log per run, native crash capture with module name and minidump. Crash path verified
  with a fake crashing plugin.
- **The log is a full record of a session** (D-037): every command with its outcome and timing,
  playback health and every dropout with its cause, the devices and their changes, what was
  clicked and shown in the window, his own marks (F9), the commit of the build. It is **one file**,
  `crucible-app.log`, started afresh each run, the run before kept as `.previous.log`: in
  `C:\Program Files\Crucible\logs` for the installed program (0.0.4 on), beside the program for a build. **Settings, Diagnostics, Create report file** writes one file to the Desktop.
  Not yet used to diagnose a real problem from another PC.
- **Built and staged:** `dist/m0/crucible.exe` and `dist/m0/m0-play.exe`, release builds with the C
  runtime linked in, so they copy to any Windows PC. Their `.pdb` files sit beside them so crash
  and panic stacks name source lines. `dist/` is not in git; rebuild with the
  commands below.
- **Dzyan's next step:** run `docs/test-reports/2026-11-20-M0-stepB-checklist.md` on the Lynx machine.

## Blockers that need Dzyan

| # | Blocker | His action |
|---|---|---|
| 00 | **Review 2026-12-03** (`docs/reviews/2026-12-03-sound-and-code-review.md`; list A, D1, D2, D4, D9-D12 done, released in 0.0.9) | **D-056 released in 0.0.10: try it with Keyscape (and Omnisphere on the Lynx), steps 11 to 13 of the sheet.** D3, D5, D6, D8: later, his word. D7's rest: the window's frame budget |
| 00i | **D-062 to D-067** (released as 0.0.15, 2026-12-30) | On the home desktop: `docs/test-reports/2026-12-29-deep-dive.md` and `2026-12-29-new-features.md`. Two yes/no in D-063, "Devices"; the twelve points in D-065; Q36 to Q40 |
| 00h | **D-060, one kind of track, and D-061, hard to break** (released in 0.0.14) | Install 0.0.14; then `docs/test-reports/2026-12-05-one-kind-of-track.md` and `2026-12-23-hard-to-break.md` |
| 00g | **Input tracks, the plain driver choice, unplugging** (0.0.12; his 0.0.11 test is done: heard well, but 96 kHz only because Shared was saved) | `docs/test-reports/2026-12-05-input-tracks-and-unplug.md` |
| 00a | **Test 0.0.10** (install it; it holds 0.0.9 and 0.0.8) | `docs/test-reports/2026-12-03-0.0.9-faders-cores-exactness.md`; then the same project in Crucible and REAPER on the home desktop, dropouts at 64 and 128 samples |
| 0 | **Test 0.0.8** (install it; it holds 0.0.7) | `docs/test-reports/2026-11-29-0.0.7-his-findings.md`, then `2026-11-30-0.0.8-linked-audio.md`; then the 0.0.6 sheets `2026-11-29-one-file-projects-and-recording.md` and `2026-11-28-marking-fades-mp3.md` |
| 0b | **Sound recording (guitar, microphone)** | Hearing it live: built (D-057), to test with his guitar on the UMC, ASIO. Recording it: next; the loopback cable test (output 1 to input 1) measures the delay to line takes up |
| 1 | **0.0.5 on his share** | He said 2026-11-28 "network test is done", without the result: did both saves on `A:\` work? |
| 2 | **Home desktop: 2026-11-26 changes, ASIO on the UMC202HD, then instruments with Keyscape, free instruments and the Axiom** | Close Reaper. `docs/test-reports/2026-11-26-second-session-changes.md`, `2026-11-25-home-desktop-umc202hd.md`, then `2026-11-27-instruments-and-keyboard.md`; then Settings, Diagnostics, Create report file, and send it |
| 2a | **Choices** (Q15, Q16, Q21, Q22, Q24; the drag design and the recording design of D-045 and D-047 are Proposed) | Ctrl+drag everywhere or empty space only; convert audio while playing (4x less memory); a 5 ms fade on every cut (Q21); more fade shapes (Q22); a 64-bit mix (Q24) |
| 2b | **One check from 2026-11-28** | Keyscape alone in Reaper: how much memory, and how much stays after removing it? (`C:\localhost` removed by him; the network check done) |
| 3 | **The export that "plays no sound"** | Does `Crucible.wav` play in Reaper, or with Reaper closed? Its peak was +1.15 dBFS, so the file is not silent |
| 4 | **Listen: playback and effects** | `docs/test-reports/2026-11-23-devlaptop-live-playback-and-asio.md` steps 1 to 5 |
| 5 | **Lynx machine: ASIO, and Omnisphere when it is there** | Same report steps 6 and 7; then the instruments sheet there. The old `m0-play` checklist is optional now |
| 6 | **Default driver: keep ASIO, exclusive, shared; or Shared first?** | Shared never silences other programs but is not bit-exact (D-038) |
| 7 | **"GPLv3 or later", or version 3 only?** | Claude chose "or later" (D-036) |
| 8 | **Proposed decisions** | D-030 to D-034, D-037, D-038; Q7 standing approval to commit and push |
| 9 | **Rewrite the git history?** | An old wording he may want gone (asked 2026-11-23). Needs a force-push. Yes or no |
| 10 | **Remove 0.0.1 and 0.0.2 from the releases page?** | They have the Stop fault and the import bloat. Yes or no |

Also open, lower: develop on the Lynx machine long term (Q2); a free VST3 instrument on the dev
machine (Q6); GUI feel of mouse editing, the five layouts and the piano roll.

## Next actions, in order

1. Wait for Dzyan's results with real plugins and the Axiom (blockers 1 and 2). Fix what fails.
   Record results in `07-hardware-and-testing.md` (the plugin table) and the outcome of claims
   T3/T4 in `09-open-questions.md`. If he hears the lock's gaps, start the processor/editor split
   (D-044).
1a. **Recording sound from an input** (Q19, D-047): the input path in `crucible-audio-io`
   (shared, exclusive, ASIO; each format kept whole), a capture test command for his UMC202HD
   with a loopback cable, then arm, input meter, disk writer and placement by measured delay.
   Then: pitch bend and wheel in clips; plugin delay compensation; VST3 effects as inserts (M4).
2. Playback follow-ups that need no hardware: send effect-slider drags as they move
   (today one command on release; faders and pan do since 0.0.9, D-053: the same `--drag` and
   `liveDrag` would serve, but a changed setting rebuilds the effect); hold the device open between stop and play.
   From 2026-11-26, each waiting on his answer or a later milestone: hold converted audio at the
   file's own rate and convert while playing (Q16, about four times less memory at 192 kHz); a
   ruler in minutes and seconds (Q14); draw the song's end where the effects' tails end, not at the last clip.
3. After his first listen: the quality-for-CPU candidates in D-033 (modulate all 16 reverb lines,
   oversample the tape saturation), judged by ear.
4. Record (audio input, latency-compensated): M2's remaining transport work.
5. Input monitoring renders inside the callback, as instruments now do (D-044).

6. For every later release, in this order: bump `version` in `Cargo.toml`,
   `app/src-tauri/tauri.conf.json`, `app/package.json` and `app/package-lock.json`; re-run
   `devtool notices` (`cargo run --release -p crucible-devtool -- notices`) if dependencies changed; scan for employer and personal data;
   **commit**; build (so the log headers name the commit); run `node tools/gui-test.ts` on the build;
   tag `v<version>`, push; create the GitHub release with the `.msi`; check the anonymous download.
   Crucible never checks for updates itself (D-041): a newer installer replaces the older version.
7. Logging follow-ups (D-037): record and MIDI input will need their own `AUDIO`-style lines;
   `crucible report` should say the power plan and whether the laptop is on battery.
8. A plugin in a process of its own, so that its first crash no longer ends Crucible (D-063, "Known limits"):
   large, only if real plugins turn out to need it.
9. Controls that left the window come back with their engine side: arm, loudness, mono, reference A/B,
   MIDI settings.

Instruments are in the engine (D-044) though no real plugin has been tried. Every new feature
starts as a command row in a table, then gets its GUI.

## How to build and test

**Build machine needs** (D-035), besides Rust and Node.js: LLVM's `libclang.dll`, by default in
`..\crucible-sdk\llvm\LLVM\bin` beside the repo (not in git; any LLVM install works). The ASIO SDK's host files
are in the repo, `third-party/asiosdk`. `.cargo/config.toml` points at both; the `CPAL_ASIO_DIR`
and `LIBCLANG_PATH` environment variables override. Without libclang the build fails in
`asio-sys`. The downloaded zips are kept in `..\crucible-sdk\downloads`.

Installer (WiX is fetched by Tauri on first use; per machine, except 0.0.3 which was per user): `cargo build --release -p crucible-cli`, then
`cd app && npx tauri build --config src-tauri/tauri.bundle.json` writes
`target/release/bundle/msi/Crucible_<version>_x64_en-US.msi`. It installs `crucible-app.exe`, and the
`crucible.exe` command-line tool in a `tools` folder, to Program Files, adds a Start menu entry and an uninstaller, and
installs WebView2 only if Windows lacks it. Bump `version` in `app/src-tauri/tauri.conf.json` for
every installer you hand out, or Windows will not upgrade the old one in place. Unsigned for now:
SmartScreen says "unknown publisher" (More info, Run anyway).


```bash
cargo build --release          # binaries land in target/release
cargo test                     # unit tests, including scanner crash/timeout simulation
cargo clippy --all-targets     # must stay warning-free
cargo test --release -p crucible-engine budgets -- --ignored --nocapture   # the budgets, measured (D7); by hand, on a quiet machine
```

Stage for Dzyan: copy `crucible.exe`, `crucible.pdb`, `m0-play.exe` and `m0_play.pdb` from
`target/release` into `dist/m0/`.

The window (`app/`, needs `npm install` once):

```bash
cd app && npx tauri dev                 # live-reloading window
cd app && npx tauri build --no-bundle   # target/release/crucible-app.exe
cd app && npm run dev                   # UI in a browser at :1420, driving target/debug/crucible.exe
```

In a browser, the dev-only Vite bridge (`app/vite.config.ts`) runs `crucible --json shell`, so the UI
talks to the real engine. `window.__crucible.perf` holds measured frame cost (in every build).

Test audio: `dist/test-audio/make_test_audio.py` (stems, a 44.1 kHz file, a 10-minute file) and
`to-mp3.ps1` (Windows' own MP3 encoder). `build-demo-project.crucible` there rebuilds the demo
project and its exports: `..\m0\crucible.exe run build-demo-project.crucible`.

Play from the command line: `crucible --project <folder> -c "transport.play --wait"` (add
`--driver shared` to leave the device free for other programs). `audio.output` shows or sets this
machine's driver, device and buffer.

Try the engine without hardware: `target/debug/crucible.exe -c "project.new Demo; track.add Piano; track.list"`,
or `crucible shell`. Add `--json` for machine-readable output.

After adding an error code: `cargo run -p crucible-cli -- codes --markdown` and paste the table into
`docs/11-error-codes.md` (the `every_code_is_documented` test fails until you do).

## Code map

| Path | What | Verified how |
|---|---|---|
| `crates/crucible-audio-io` | SEAM 1. `wasapi_endpoints.rs`: the device list with rates and users, plug detection. Lists audio devices in full via cpal (`audio.probe`). Exclusive mode via `wasapi`: capability probe, timing test, output stream. `output.rs`: one `open_output` for ASIO and shared mode (cpal) and exclusive. `input.rs`: the inputs. `asio_names.rs`: what an ASIO driver calls its inputs (D-061). `stand_in.rs`: a device made of nothing, for the tests, well or badly behaved. `patience.rs`: how long a driver is waited for. `windows_power.rs`: the computer stays awake while it plays. `convert.rs` float-to-device conversion (bit-exact with import) | Ran on dev workstation. Conversion unit-tested. Exclusive and shared streams played the demo song with 0 dropouts. **ASIO stream never run** (no driver here) |
| `crates/crucible-midi-io` | SEAM 1. Lists MIDI inputs and opens them (`connect`) via midir; `arrivals_windows.rs`: told when one is plugged in; `stand_in.rs`: keyboards for the tests | Ran; this machine has none |
| `crates/crucible-plugin-host` | Finds `.vst3` bundles, probes each in a child process with a timeout. `catalog.rs`: the plugin list kept between runs, scans only what is new. `instance.rs`: one loaded plugin as a control half and an audio half (D-044), and how long a busy one is waited for. `suspects.rs`: which plugin took Crucible down (E4020). `module_loader.rs`, `plugin_paths` and `editor_window` are SEAM 2 | Unit tests incl. simulated crash/hang; the test instrument loaded, played, saved, restored, made busy |
| `crates/crucible-test-synth` | A real VST3 instrument for tests only (sine per key, one setting, sustain pedal, a window). Never shipped | Through the host tests and the GUI test |
| `crates/crucible-diagnostics` | Error codes (`codes.rs`), session log (`session.rs`), the build's commit (`build.rs`), machine facts (`system.rs`), Windows crash handler and minidumps, a file shown in Explorer (`platform_windows.rs`, the crate's only OS code) | Unit tests, including a child process that really crashes. End-to-end with a fake crashing VST3 (see session log) |
| `crates/crucible-project` | Project model as plain data; atomic save; load with validation; crash journal | Unit tests: round trip, foreign folder refused, newer format refused, damaged file refused, journal |
| `crates/crucible-engine` | `command.rs`: command tables, parser, canonical text form. `lib.rs`: project and track commands, undo, redo, history, journal replay, `sync` change lists. `clips.rs`: clip, note, clipboard commands. `audio.rs`: import, place, peaks, mixer, `render`, export. `wav.rs`: reading WAV and AIFF, RF64 and headers that lie included (D-061). `fx.rs`: effect commands. `play.rs`: live playback (feeder thread, queue, callback), `transport.*`, `audio.output`, the `AUDIO` log lines. `trail.rs`: command outcomes in the log, `mark`, `log.ui`, `log.snapshot` (D-037). `click.rs`: the metronome and the bar before a take, `laps.rs`: the loop, marks and runs of the queue (D-065). `notes.rs`: commands for several notes, by number (D-064). `takes.rs`: mute a clip, keep only one (D-067). `formats.rs`: which files are taken and who reads them, `mp4.rs`: what an M4A says about itself, `ogg.rs`: the good pages of an OGG, `smf.rs`: MIDI files, `recent.rs`: songs opened before (D-066). `devices.rs`: `audio.devices`, `audio.changes` (D-038). `rack.rs`: instruments and keyboards (D-044): `plugin.*`, `instrument.*`, `track.live`, `track.input`; `play.rs` `Stage` mixes them in the device callback. `record.rs`: takes. `listen.rs`: inputs heard live (D-057). `again.rs`: devices let go and opened again. `scratch.rs`: songs never saved. Tests only (D-063): `chaos.rs`, `oracle.rs`, `fuzz.rs`, `disk.rs`, `keeping.rs`, `faults.rs`, `play/manners.rs`, `play/loops.rs` | 393 unit tests, CLI, browser, real devices |
| `crates/crucible-dsp` | Built-in effects: `reverb.rs` (FDN), `convolve.rs` (IR Reverb), `delay.rs` (Delay/Echo), `filter.rs`, `math.rs` (deterministic exp/ln/sin), parameter tables in `lib.rs` | 15 unit tests (decay per band, convolution against direct, timing, no allocation, determinism, block-size independence including going idle, tail hand-over); CPU bench with `--ignored` |
| `crates/crucible-cli` | The `crucible` binary. Host commands (help, version, codes, logs, report, diag, audio.devices, audio.test, midi.inputs, plugin.scan, run) joined with the engine's. Modes: one command, `-c`, `run`, `shell`, `--json`, `--project` | Ran on dev workstation, including each error path |
| `app/src-tauri` | The window `crucible-app.exe`: Tauri 2 shell, one `exec` command, help for engine commands, the `report` command (starts `crucible.exe report`), a watchdog for slow commands, window events into the log. `door.rs`: one window per person. `page.rs`: what happens when the page dies (D-063). `show.rs`: Show in Explorer, and whether a file is there at all (D-066) | Built release; driven through WebView2's debugging port with real clicks and keys |
| `app/src` | UI: `main.ts` (top bar, headers, keys, import), `timeline.ts`, `panels.ts` (mixer, clip editor, console), `piano.ts` (the piano roll), `looping.ts` (loop and metronome), `takes.ts` (clips over each other), `files.ts` (songs opened before, MIDI files), `dialogs.ts` (export, settings), `effects.ts` (effect picker and editor), `instruments.ts`, `inputs.ts`, `drag.ts` (whatever follows the pointer, and Escape), `store.ts`, `engine.ts` (the bridge, change-list merge, command queue), `devices.ts` (the device list, plug notices, the Audio page of Settings), `trail.ts` (clicks, keys, messages and errors into the log, D-037), `transport.ts` (play, stop, seek, playhead and meters from `transport.status`), `wave.ts` (waveforms), `layout.ts`, `demo.ts` (stand-ins) | Driven in the browser pane against the real engine |
| `spikes/m0-omnisphere` | THROWAWAY `m0-play`: load a plugin, editor window, live MIDI, shared or `--exclusive` output, state save/restore, offline render | Error paths only. **No real plugin yet** |

## Standing approvals

**Standing, from 2026-12-03:** his word "If and when I ever say 'commit', I also mean push." So
whenever he says commit, commit and push to origin (privacy scan first). This does not cover tags or
releases: those still need his word (a version number or "release"). One-off, 2026-12-23: release
`v0.0.14` ("Release 0.0.14"). One-off, 2026-12-05: release
`v0.0.13` ("Yes, release 0.0.13"). One-off, 2026-12-05: release
`v0.0.12` ("Yes, release 0.0.12", answering the question). One-off, 2026-12-04: release
D-057 as `v0.0.11` ("Release 0.11"). One-off, 2026-12-04: release
D-056 as `v0.0.10` ("Release D-056 as 0.0.10, im going to test it now on main PC with UMC and
Axiom"). One-off, 2026-11-30: commit, push and release `v0.0.8`
("Push the linked files changes as 0.0.8"). One-off, 2026-11-29: commit, push and release `v0.0.7`
("Yes to 1 and 2", answering "Release these as 0.0.7 now, before I start input recording: yes or
no?"; 2 was Q25, a design yes, not a commit). One-off, 2026-11-28 (night): "project as one crucible file. and add
recording functionality. then commit and push. going to bed now", answering a list whose first
line was "Commit, push and release 0.0.6: yes or no?"; read as the yes to release `v0.0.6`, as
"push" was on 2026-11-27 and 28. One-off, 2026-11-28: commit, push and release `v0.0.5`
("Go ahead and push", answering "Commit, push and release 0.0.5 (share save fix, clicks): yes or
no?"). One-off, 2026-11-27: commit, push and release `v0.0.4`
("Go ahead and push", answering "Commit, push and release 0.0.4: yes or no?"). One-off, 2026-11-26: commit and push the logo and the green
("Go ahead and push afterwards"; no release). One-off, 2026-11-25: commit, push and release `v0.0.2`
("go and push this and installer up to Git"). One-off, 2026-11-23: commit, push, make the repo public and
publish release `v0.0.1` with the installer ("Go ahead and push it along with installer to public
repo"). Downloads approved 2026-11-23: the ASIO SDK, LLVM and WiX
(done, see `10-references.md`); anything else still needs his yes. 2026-11-20 Dzyan asked to push the project to his personal repo; that covered the
first push and that session's GUI and rename work. 2026-11-22 "go ahead and push for now" covered
the 2026-11-21 batch (mouse editing, layouts, fonts, green, research). Ask before later pushes.

## Environment facts (dev workstation, checked 2026-11-19/20)

| Item | State |
|---|---|
| Machine | Lenovo laptop (Dzyan's work machine), Windows 11 Pro for Workstations, build 26200 |
| CPU / RAM | Xeon W-11855M, 64 GB |
| Rust | 1.100.0 stable, MSVC target. Installed by Dzyan 2026-11-19 |
| Git / Node / npm | 2.53 / 24.14 / 11.9 |
| MSVC build tools | Visual Studio Build Tools 2026, C++ toolset present |
| WebView2 runtime | 157.x |
| CMake | not installed |
| LLVM 23.1.6 | unpacked (not installed) in `..\crucible-sdk\llvm`, 2026-11-23 |
| ASIO SDK 2.3.4 | host part in the repo (`third-party/asiosdk`); the full SDK is unpacked in `..\crucible-sdk\asio`, unused by the build |
| WiX 3.14.1 | in `%LOCALAPPDATA%\tauri`, fetched by Tauri 2026-11-23 |
| VST3 plugins | none installed (the test instrument is built in `target`, laid out in a temp folder by the tests) |
| Audio | Realtek built-in, Jabra headset (default), Thunderbolt dock. No ASIO |
| MIDI | none |

Related: `..\music-editor` is Dzyan's own MIT Rust audio editor with reusable DSP and loudness code.

## Session log

### 2026-12-29: D-064 to D-067, five of the nine features asked for (Claude Opus 5.6)

His word: "Yes to those 'pick features', go ahead and add those. And we should be able to add Ogg files as well"
(Q31 to Q35, and OGG). Built in four copies side by side, then joined.
- **Piano roll** (D-064): `notes.rs`; the roll out of `panels.ts` into `piano.ts`. The review found a note that
  vanished when made shorter, two quick Ctrl+clicks that deleted one, Ctrl+D leaving empty bars, and a long
  tip that made the page wider than a small window. All repaired.
- **Metronome, count-in, loop** (D-065): `click.rs`, `laps.rs`, `play/loops.rs`. On the way an old fault: after a
  jump made in the middle of a callback the playhead and the live instruments were off by a moment until the
  next jump.
- **Files** (D-066): `recent.rs`, `formats.rs`, `mp4.rs`, `ogg.rs`, `smf.rs`, AIFF in `wav.rs`; `show.rs` in the shell,
  `files.ts` in the window. The review found a pedal on a MIDI track of its own that was lost, and an OGG cut
  out of a longer one that began with silence; both repaired. An MP3 with a big cover picture is read now.
- **Takes** (D-067): `takes.rs` and `takes.ts`. The second mixer knows muted clips; what "Keep only this one"
  leaves is worked out a second way in random heaps of clips.
- **After the join** four fresh readers looked where the areas meet, and a sceptic checked each list: 21 faults, all
  repaired. The worst: a second click on Play hit Record in a narrow window, as Peak pushed the buttons along; the
  message after a second take led to the wrong clip; a clip muted in the count was heard when the song began; a
  file with a nonsense sample rate ended the program. Three more readers then looked at the repairs alone and found
  11 small faults in those, repaired too.
- The random songs and the random hand now also edit notes, loop, mute, keep, and drop MIDI and OGG files.
- **Verified by machine**, all four together: 517 unit tests; the real window: `gui-test.ts` 330,
  `gui-hands.ts` 68, `gui-life.ts` 47, `gui-files.ts` 30, `gui-kill.ts` 26, `gui-big.ts` 11, `gui-exit.ts` all; 60 new
  seeds of the random songs, 3,000 random damaged files, and the random hand with 13 seeds. It found two faults,
  both repaired: an error the roll wrote in the log, and in the smallest window at 110% and 125% the buffer sizes in
  Settings stood out of their box. The window tests now have a clipboard of their own: they used the person's.
- **Known:** pasting text while another program keeps the clipboard shut for more than six seconds loads the page
  again (E9010). The song and what plays stay; an open box is gone. Met only with the computer locked.
- Five more parts of symphonia (MPL-2.0) are in the build; `THIRD-PARTY-NOTICES.txt` names them.
- **Not verified:** anything by ear, any ASIO driver, Keyscape, the Axiom, Explorer itself, a memo from a real
  iPhone, HE-AAC from a real encoder. The sheet for him: `docs/test-reports/2026-12-29-new-features.md`.

### 2026-12-28 and 29: D-063, the deep dive (Claude Opus 5.6)

His ask: most tests that need inputs and plugins must wait for another PC; meanwhile search the forums of
other DAWs for common faults and missing features, think outside the box, and make it behave well with
Explorer, drivers and so on. Then: "your app is being a little intrusive" (test windows flashing up).
- How: five searches (REAPER, Ableton, Cubase, FL, Ardour and others), five audits of the code against what
  they found, 84 claims of which 82 held when somebody else checked them. Repaired in five copies side by
  side, each reviewed, joined; the places where the parts meet read again, 24 more, repaired the same way in
  three copies; joined; a last look by three fresh readers who used the program as a person does: 27 more, four
  of which could lose work. All are repaired but what "Left" names.
- What would have cost him most: a note was silent when Play began inside it; plugins were told 120 BPM
  whatever the song said; one cut in four ticked; a crash before the first save lost the song; a plugin that
  crashes at loading crashed every start; "System default" could take an ASIO driver of another device; a
  driver that hangs froze the window; a chord on the first beat could be struck twice.
- Test windows are out of sight now, in shared mode and 60 dB down.
- What the last look found worst: "Copy its audio files" could copy nothing without a word; a damaged song file
  hid its own earlier versions; a second click in "Songs never saved" could delete a song for good.
- What the random runs found after that: Space in a plugin's window during an export started the song when the
  export was over; one damaged line in a crash journal could count as done and as failed at once.
- **Verified by machine:** 366 unit tests; the real window: `gui-test.ts` 211, `gui-hands.ts` 61, `gui-life.ts`
  47, `gui-files.ts` 28, `gui-kill.ts` 26, `gui-big.ts` 8, `gui-exit.ts` all; random hands with a dozen seeds
  (plain, `--slow`, `--bad-plugin`); a hundred new seeds of the engine's random songs; the editing budgets kept.
- Left, all small: Cancel in Save as waits for the one file that is being copied; folder and song file both
  renamed while the song is open are not recognised (the recordings turn red, a double-click finds them);
  a Stop while an instrument loads works when it has loaded, and says so.
- **Not verified:** anything by ear, any ASIO driver, exclusive mode, a real keyboard, sleep and wake, any
  real plugin, files only online in OneDrive, a disk that is really full. The sheet for him:
  `docs/test-reports/2026-12-29-deep-dive.md`.

### 2026-12-28: D-062, his first look at 0.0.14; test-sheet steps done by machine (Claude Opus 5.6)

His notes ("Haven't tested much, mostly aesthetics"): an empty box beside the logo, everything a
little big, Settings out of sight, the output's name too big. And: test what can be tested without
him, and try every window size.
- Cause: the top bar, dragged to twice its height, did not fit a full HD window. Now it always
  does (D-062); smaller smallest window; Interface size in Settings; the output by its device's
  name; Peak in line with its neighbours; clip names clear of the fade handle.
- Test sheets: the steps that need no ears, UMC or Keyscape were done on the real window by a
  script and are marked in the sheets: dragging, Space and Escape during playback; faders, pan and
  master during playback without a dropout; one undo per drag; tempo there and back; a take left
  alone (E5030); an impulse response at another rate; the wrench against the right-click menu;
  Browse from the project menu; every output of the laptop, shared and exclusive; eight tracks with
  Reverb and Echo at 3.3 ms with no dropout; the same project opened twice (E5031).
- The window's frame budget (D7's rest), measured: 0.8 ms of work a frame while playing at
  1920 x 1009, worst 2.4 ms (budget 8 ms), 59 frames a second.
- Clippy after the 2026-12-23 review: clean, whole workspace.
- Also found on the way: messages no longer swallow clicks on what lies under them; Compact's mixer
  faders have their travel back; there, a track with an input and an instrument has two lines.
- **Verified by machine:** window test 211 of 211 (10 new: five sizes of the real window, maximised,
  the tallest top bar, all layouts, 800 x 520 to 4K, Interface size); a random hand, seed 501, 1
  minute, now with an 800 x 520 window too; tsc and clippy clean. One run lost three slider checks to
  the real mouse crossing the test's window: keep it off while the test runs.
- **Not verified:** by him, on his screen.

### 2026-12-22 and 23: D-061, made to be broken; names on the tracks; smaller menus (Claude Opus 5.5, with Opus 5.6 and Fable 5.2)

His ask: smaller menus; Browse (Windows' own window) wherever a place or a name is asked for; "try
to break stuff ... create chaos"; the input's and the instrument's sound name on the track,
"hardware and VST agnostic". He approved commit and push (no tag, no release) for when it is done.
- Engine: `chaos.rs` (random commands at rest and while playing, recording, unplugging; crash,
  undo-all, save and open must agree), `wav.rs` (own WAV reader), `stand_in.rs` (tests never open
  the machine's device), `asio_names.rs` (an ASIO driver's input names); E5029 (no silent
  overwrite), E5031 (one Crucible per project), E5032 (saved by another computer meanwhile), E5030
  (a take holds the song still), W5010 (a crash journal for an older version is kept aside).
- A review by agents of the whole change: 56 findings in files, playback, rules and window, all
  real, all fixed. The ones that decide something are in D-061: a lost device is opened again by
  itself and held notes and pedals are let go; inputs only from the interface they were chosen on;
  every missing file named; an export begins with the song; echo tails up to five minutes; the page
  out of reach while another project opens; F9 during an export; Escape restores selection, mark,
  view and exact levels.
- Window: menus 24 px lines; Browse in Export (`ui.pick_save`); `drag.ts` for every drag; sound
  and input names on the track; problems of playback into the console, each named.
- **Verified by machine:** as in "Where things stand" above.
- Second random hand (seed 402, 2 minutes): nothing broke.
- **Released** at his word "Release 0.0.14": commit `a5f4d83`, tag `v0.0.14`,
  `Crucible_0.0.14_x64_en-US.msi` (8.6 MB), SHA-256
  `fe3a9fe2c21cb338b32452d7be9f900fbf8d3ef591888b51a821c61f9f036717`; the build's log names the
  commit; window test 201 of 201 on it (the corrected drop check included); the anonymous
  download has the same hash.
- **Not verified:** by him, by ear, with the UMC or Keyscape; clippy after the review.

### 2026-12-05, evening: D-060, one kind of track; errors into the console (Claude Opus 5.5)

His first notes on 0.0.13 ("A few things, will add as I test"): no "No input" (mute instead);
the input errors into the Console; Settings' mode names too on the nose (tooltips instead); and
"A track is a track, adjustable": any track takes audio, an input and an instrument, a wrench
of options on every track, no "Add audio" in the lane, the instruments list remembered.
- Engine: `TrackKind` removed, project format 11 (D-060). The kind checks are gone; the rack,
  recording and keyboards go by `t.instrument`; `track.add --kind` only names; `clip.add` is MIDI.
- Window: wrench and right-click share `trackOptions` (headed groups, `Item.head`/`on`, no
  submenus per the brief); remembered instruments (`plugin.list` at start, one quiet `plugin.scan`
  per run when options first open); `note()` puts behind-the-scenes errors in the console with a
  count on its tab; Settings: Mode, Exclusive / Shared, tooltips (D-058 changed).
- Known limit written down: live track + audio clips runs effects as two copies (Q26).
- The 0.0.13 release commit left `Cargo.lock`'s version bump out; it goes in with this work.
- **Verified by machine:** 136 unit tests (2 new), clippy and tsc clean, window test 158 of 158 on
  the first full run (new: wrench list, Browse from it, instrument from it on an input track,
  Remove input, no "No input", modes and tooltips, input trouble into the console); screenshots
  of the headers, both wrench menus, the red input with the console count, and Settings.
- **Not verified:** by him; Keyscape in the wrench list; by ear. Not committed (no word yet).

### 2026-12-05, later: D-059, frames and Browse (Claude Opus 5.5)

His word, with a screenshot of 0.0.12: resize and hide the top bar, the track list and the bottom
panel; "Browse" instead of "No input"; "+ Audio" opens the browser first; each browse goes after
the previous file. Read "in front of" as "after, in time"; said so.
- `app/src/frames.ts` (grips, remembered sizes), `.add-track` wraps, Browse and `importFiles(...,
  after)`. Window only: no engine change.
- **Verified by machine:** window test 154 of 154, first run (10 new: grips, hiding, Browse twice
  end to end); tsc clean; screenshots of the normal, wide-list and hidden states looked right.
- **Not verified:** by him.
- **Released:** his answer "Yes, release 0.0.13". Commit `637d887`, tag `v0.0.13`,
  `Crucible_0.0.13_x64_en-US.msi` (8.3 MB) built from it; the build's log names the commit; window
  test 154 of 154 on that build, first run; the anonymous download's SHA-256 equals the local
  file's (`becb9a68...a7bd77a`).

### 2026-12-05, earlier: his first test of the guitar input, and the changes it asked for (Claude Opus 5.5)

His report (0.0.11, home desktop): the guitar was heard and sounded good, but only with the
project at 96 kHz; Input 1 is both ears, Inputs 1-2 the left only; pulling the UMC out while
playing gave E2009 and a Play stuck between 0:00.0 and 0:00.1; "I shouldn't have to click a
headphone button"; an "Input" choice beside Audio and Instrument; "Too many confusing options"
for the driver. From his log: his saved choice was the Shared driver with "UMC ASIO Driver" as the
device, and Windows runs the UMC's input at 96 kHz in shared mode; after the unplug, Stop parked
the dead device and Play reused it; `input.status` wrote 35,000 log lines.
- Done: D-057 changed (no `track.listen`; `track.source ... none`; `track.add --input`; "+ Input";
  the input menu's words), D-058 (two choices in Settings, Audio), `play::drop_dead` and `heal`
  (a device that stopped is let go and reopened on the next device change; a take is kept), the
  unplug and shared-rate messages in words, `input.status` quiet.
- **Verified by machine:** all unit tests (2 new: an input track from the start, the unplug
  words); clippy and tsc clean; window test 144 of 144 on the rerun (the first run after the
  build missed the forced dropouts again, the known first-run flake; it happens only on the first
  run after building the window).
- **Not verified:** unplugging a real device; an ASIO input; by ear.
- **Released:** his answer "Yes, release 0.0.12". Commit `77ea3b7`, tag `v0.0.12`,
  `Crucible_0.0.12_x64_en-US.msi` (8.3 MB) built from it; the build's log names the commit; window
  test 144 of 144 on that build, first run; the anonymous download's SHA-256 equals the local
  file's (`7c29e244...2277261`).

### 2026-12-04, last: released 0.0.11 (Claude Opus 5.5)

His word: "Release 0.11", read as 0.0.11. Version 0.0.11 in the four files; no dependency
changed. The D-057 test sheet names 0.0.11.
- **Released:** commit `f2d7629`, tag `v0.0.11`, `Crucible_0.0.11_x64_en-US.msi` (8.3 MB) built from
  it; the build's log names the commit; window test 142 of 142 on that build, first run; the
  anonymous download's SHA-256 equals the local file's (`7fb2a78b...2bc551f`).

### 2026-12-04, later: D-057, hearing the guitar through a track (Claude Opus 5.5)

His words: the UMC's Direct Monitor and Windows' "Listen to this device" put input 1 in the left
ear only; "I heard a DAW is how you can hear it through both. So can you implement that now?"
- `crucible-audio-io` `input.rs`: the inputs into a lock-free queue (`Capture`); ASIO inputs
  opened on the output's driver just before it (same driver call, input first), otherwise the
  shared-mode input matched to the output by name. `convert::read_interleaved`.
- Engine: `listen.rs` (`track.listen`, `track.source`, `input.status`); `Track.sound_in` (saved,
  ignored by older builds, no format change); the live mixer gets a strip per listening track;
  the stage reads the queue per block (no cushion with ASIO, 1.5 input buffers otherwise; short
  and trimmed counted). The device opens with its inputs only while a track listens; a track that
  starts listening mid-song restarts playback from the same place with them.
- Window: "In 1" and headphones buttons on audio tracks, the same in the right-click menu.
- **Verified by machine:** all unit tests (6 new), clippy and tsc clean, window test 142 of 142
  (3 new). On the dev laptop the headset's microphone opened beside its speaker, by name.
- **Not verified:** an ASIO input on real hardware; anything by ear.
- Committed and pushed, not released: his answer was "Commit and push only" (asked: release as 0.0.11?).

### 2026-12-04, last: released 0.0.10 (Claude Opus 5.5)

His word: "Release D-056 as 0.0.10, im going to test it now on main PC with UMC and Axiom".
- Version 0.0.10 in the four files; no dependency changed, so no new notices. The 0.0.9 test
  sheet now names 0.0.10 (steps 1 to 10 hold for both, 11 to 13 are D-056).
- **Released:** commit `7a013e3`, tag `v0.0.10`, `Crucible_0.0.10_x64_en-US.msi` (8.2 MB) built from
  it; the build's log names the commit; window test 138 of 138 on that build, first run (the
  test helpers were built beforehand, which fits the guess about the first-run flake); the
  anonymous download's SHA-256 equals the local file's (`f1e70de1...a2ff14d`).

### 2026-12-03, last: D-056 built (Claude Opus 5.5)

His word: "Build D-056 now with the setting option. Commit and push", after "this should be a
setting in the program. With B as the default" (and he asked, rightly, how something not yet
played can be computed early: only notes already in clips are; keys never wait).
- Instruments playing their clips go to the feeder and its crew; the tracks the keyboards play
  stay with the callback. A track lit mid-song is handed over at the exact frame the feeder let
  go, held notes and all; a track unlit mid-song stays with the callback until Stop. Stop: the
  feeder lets go of its notes, the callback has every instrument again. An export pauses the
  feeder's instruments too. `audio.output --spread on|off` and Settings, Audio, "Live
  instruments" give the callback a crew of its own (off by default).
- **Verified by machine:** 126 unit tests (4 new; the hand-over test is the whole song equal to
  the export bit for bit, and each new test was seen to fail without the code it covers); a
  flaky bound in the hand-over test was mine (a test pulls faster than real time, so the feeder
  runs further ahead than 40 ms) and is now exact; clippy and tsc clean; window test 138 of 138 (2 new: the setting both ways). The first run after the build failed
  the forced-dropouts check (0 dropouts) and passed on the rerun (22): the same first-run-after-
  a-build flake noted under list A; likely the freshly built helper starting late, not proven.
- Side effect, kept: an instrument mixed ahead counts its 2 s release towards where playback
  stops, as audio tracks' effect tails already did; one played live does not.
- **Not verified:** any real plugin played from the feeder's or a crew's thread instead of the
  callback's. If Keyscape or Omnisphere objects, the fallback is the old behaviour: every
  instrument in the callback (a one-line change in `Player::start`).

### 2026-12-03, last: review D4, D7, D10, D11, D12; released 0.0.9 (Claude Opus 5.5, finished by Claude Fable 5.2)

His word: "Go, we'll do D3,D5,D6,D8 later. Afterwards, commit and release as 0.0.9", answering
"Say go for D4, D10, D7, D12 (my order); D11 (64-bit mixing) yes or no?". Taken as yes to all
five; D11 was the one he did not name, said so in the report.
- **D4, D-052:** `crucible-dsp` `denormal.rs`; `render` holds the guard for every block.
- **D10, D-053:** `--drag` on `track.gain`, `track.pan`, `master.gain`; `Engine::run` gathers a
  drag into one undo step and one journal line (`end_drag`); `audio::Level` carries a gain to the
  running mixers with no mixer built (`play::set_levels`); a 5 ms glide in `render`; `liveDrag`
  in `store.ts`. `transport.status` now reports `edits_taken_over`.
- **D11, D-054:** the master in 64-bit, rounded once.
- **D12, D-055:** `crew.rs`; `render` in three steps; the feeder and an export have a crew, the
  callback never. Instruments stay on one thread: D13 is his to decide.
- **D7:** `budget.rs` (ignored test, release build): edits 0.5 ms, undo 0.6 ms, drag step
  0.07 ms, status 0.001 ms on 200 tracks / 5,000 clips / 100,000 notes; the mix test above.
  The frame budget and idle CPU are still unmeasured.
- **Verified by machine:** 122 unit tests (new: denormals, 64-bit sum, any number of threads,
  the drag as one undo step and one journal line, the dragged fader without a new mixer, the
  crew's two); the denormal test was seen to fail without the guard; clippy and tsc clean;
  window test 136 of 136 (new: mid-drag value at the engine, one undo, one log line; during
  playback the level drops with the button down and no mixer is built).
- **Not verified:** by ear; any real plugin; his interface; the load on his machines. A crew at
  audio priority has only run on the dev laptop.
- **Released:** commit `3833897`, tag `v0.0.9`, `Crucible_0.0.9_x64_en-US.msi` (8.2 MB) built from
  it; the build's log names the commit; window test 136 of 136 on that build; the anonymous
  download's SHA-256 equals the local file's (`7908f45c...012ae2`).
- **Fragile, said plainly:** the crew is new threading code in the playback path (the claim
  word, the lifetime of the job pointer: read `crew.rs` before touching it). Audio tracks
  muted or soloed still cut at once. With a crew the feeder wakes one thread per extra track
  with effects, per block; what that costs on a small project is unmeasured.

### 2026-12-03, last: review D9; engineers' complaints cross-checked (Claude Opus 5.5)

His word: "I don't [care] about existing projects right now ... everything is test so far. Let's do D9
and commit". Normalise counted energy per sample; now per second, referenced to 48 kHz
(`convolve.rs` `NORMALISE_RATE`, D-051). Unchanged at 48 kHz. **Verified by machine:** the IR
level test runs with Normalise off and on; on, it failed by 3.03 dB before the fix and passes
within 0.05 dB after; all unit tests and clippy clean. No window change. **Not verified:** by ear.

He also asked: common complaints from engineers about other DAWs, are we catching them, and are we
more transparent and efficient than REAPER ("That's the bar"). A research agent read Steinberg,
Ableton, KVR, Ardour and SOS pages; the 26 complaints are mapped in `12-known-daw-problems.md`
(new R9 to R12, E5, cross-check table). Gaps: one mixing thread (R6, D12), no delay compensation
(P5), no flush-to-zero (D4), faders heard only on release (R9, D10). Answer given: as transparent
as REAPER in the arithmetic (both exact; REAPER 64-bit, us 32-bit, D11), stricter defaults; not
yet as efficient (single thread, budgets unmeasured). No code changed for this part.

### 2026-12-03, last: review D1 and D2 (Claude Opus 5.5)

His word: "Do D1 and D2 then if you recommend those. Then commit and push. If and when I ever say
'commit', I also mean push." (Now a standing approval, above.)
- **D1, D-050:** `PPQ` 960 to 9,600,000; format 10, older files scaled on reading; `project.tempo`
  goes through whole frames, and measures a converted file at the project's rate (it used the
  file's own rate: a 44.1 kHz file in a 48 kHz project lost 8 % on a tempo change). `clip.take
  --ppq` keeps old crash journals right. Done differently from the review's wording (samples for
  audio, ticks for MIDI): two units in every clip command and 25 window places was the riskier
  change for the same exactness; reasons in D-050.
- **D2, D-051:** `fx.file --convert`, `project.rate` asks about IRs too, the effect keeps the yes
  as `rate`, a converted IR is scaled by file rate / project rate. The window asks with the clip
  question. Found on the way, not changed: D9 (Normalise depends on the rate, ~3 dB per octave).
- **Verified by machine:** 114 unit tests (6 new: frame-exact placement at three rate/tempo
  pairs, nine tempo changes keep every frame, format 9 opens unchanged, old-journal takes, exact
  `frames_at`, IR level within 0.05 dB). The two D1 tests were run with `PPQ` back at 960 and fail
  (click at frame 12,600 instead of 12,346); the IR test fails by 6.03 dB without the level
  correction. Clippy and tsc clean. Window test 130/130 (2 new checks: the IR convert question).
- **Not verified:** by ear or on his hardware. Old projects opening is tested on a hand-made
  format-9 file, not on one of his.

### 2026-12-03, later: fixing list A (Claude Opus 5.5)

His word: "Fix list A now, then commit" (commit only, no push, no release).
- **Done, one commit with the converter fix (F1):** all of A1-A9; what each fix is and its test
  are in the review file's list A table. New codes W4015 (plugin gave NaN) and E5028 (file changed
  since placed); `docs/11-error-codes.md` regenerated. A9 added `command::Token` (word + quoted):
  every front end now passes tokens, and logged command lines re-quote quoted words.
- **Verified by machine:** 108 unit tests (5 new for list A; the A1 and A4 tests were seen failing
  without their fix), clippy clean, tsc clean, window test 128/128 on three runs (the first run after the
  build had 1 failure that was not captured; treat as a flake to watch).
- **Not verified:** anything by ear or on his hardware. A2 (panic caught) is tested on the
  wrapper, not on a real ASIO or exclusive stream. A6 matters only on ARM.
- Not released: the next version bump carries this.

### 2026-12-03: sound and code review (Claude Opus 5.5)

- His ask: a full check that nothing alters the audio, and of the code against Carmack's
  principles (he pasted a sample-rate discussion with another AI: no instructions in it).
  Findings in `docs/reviews/2026-12-03-sound-and-code-review.md`.
- **Fixed, not committed:** the rate converter lost up to 15 dB at 20 kHz going from 192 to
  48 kHz (rubato `Fft::new` splits chunks for low delay); now one FFT per chunk, flat to 23 kHz.
  Two new tests fail on the old setting. 103 unit tests, clippy clean. No window change.
- Waiting on him: fix list A1-A9 (NaN latch, panic containment, export trusting changed files,
  failed Save as, queue ordering, and smaller ones) and decisions D1-D8 (audio positions in
  samples before input recording; IR conversion; read-ahead; flush-to-zero; lints).
- Lesson: a `git stash` round-trip lost the working fix for a moment (restored from the stash).
  Compare against old code with a scratch copy, not stash.

### 2026-11-30: 0.0.8 released, linked audio (Claude Opus 5.5)

- At his word ("Push the linked files changes as 0.0.8"): D-049 released as `v0.0.8`.
- Found before release: playback looked for each missing file again on every Play, so a share
  that had gone away would have stalled every Play. The "was it there" answers moved from
  `Engine::found` into `Sources` (shared with the mixers); playback and the IR Reverb trust them,
  an export looks again. Test: a file put back is not looked for by playback until reopened.
- Verified by machine: 101 unit tests, clippy clean; commit `4986e14`, built from it (log header
  names it), window test 128 of 128 on that build, tag `v0.0.8` pushed, pre-release with the
  `.msi`, anonymous download hash matched (`146fe464…`). This STATUS edit is after the commit,
  not committed. Not verified: his share, his files, anything by hand.
- Test sheet: `docs/test-reports/2026-11-30-0.0.8-linked-audio.md` (6 steps).

### 2026-11-29, evening: 0.0.7 released; audio used where it is (Claude Opus 5.5)

- **0.0.7 released** (see the entry below).
- **D-049, imports are linked, not copied** (Q25 answered yes). Project format 9: a clip and an
  IR Reverb name their file by full path; in the `.crucible` file a file inside the project's
  folder is relative with `/`, anything else in full; format 8 (names in `audio/`) still opens.
  `audio.import` checks the file and copies nothing; `clip.place` and `fx.file` take a path.
  Missing files: named on open (E5018 in the reply, a toast in the window), drawn red with
  "File missing: name. Double-click to find it.", silent in playback, refused by an export.
  `audio.locate <missing> <file>` (a double-click or the clip's menu) re-points it, one undo
  step, same length and rate only (new E5027), then finds the other missing files in that same
  folder. Each file is looked for once per opening (`Sources::there`; until 2026-11-30 not in playback), so a dead share stalls
  once. Save as has "Copy its audio files into the project's folder" (`--copy-audio`): copies
  beside the `.crucible`, " 2" for a name already taken, the project uses them. Peak caches are
  keyed by full path. The mixer and effect builder no longer take a project folder at all.
  The unsaved project's own folder (D-042) is now made only for files a project makes itself;
  nothing does yet (recording sound will), so `Engine::work_folder` is unused for now.
- Verified by machine: unit tests (project crate: relative inside, full outside, a moved
  folder opens whole, format 8; engine: linked, Save as copying, missing on open, export
  refusal, playback skipping, locate refusing a different file, neighbours found, undo), clippy,
  tsc, 101 unit tests, and the window test (128 of 128; new: audio left where it is, a moved
  file named on open and drawn red, a double-click on it finds the file). Not verified: his
  share, his files, anything by hand.
- Released as 0.0.8 on 2026-11-30 (entry above).
- Next: recording sound from the interface's inputs (UMC or Lynx by default).

### 2026-11-29, day: two languages only, his first 0.0.6 findings (Claude Opus 5.5)

He is testing 0.0.6 on the home desktop. Old projects are throwaway until he says otherwise.

- **D-048, Rust and TypeScript only** (his ask, from GitHub's language bar). Checked: the
  installer only ever held two programs and two text files. The dev tools moved: `tools/devtool`
  (Rust, never shipped: `icon`, `notices`, `close-window`, `window`, `freeze-thread`, `memory`),
  `tools/gui-test.ts` (the test and its launcher, run by `node tools/gui-test.ts`). Removed the
  PowerShell, JavaScript and Python files, `app/app-icon.png` and the logo-options generator.
  CLAUDE.md rule 12. `devtool icon` reproduces the top-bar SVG byte for byte; `devtool notices`
  the same 271 crates, now counted from the shipped programs only.
- **Icon** fills its slot: the dark square that a dark taskbar hid is gone (`devtool icon`).
- **Two instruments on one keyboard**: a click on a track's keyboard button adds or removes that
  track, the others stay; Ctrl+click is "this track only" (was the other way round, D-044).
- **Notes show while recording**: `transport.status` carries the take so far per track
  (`record::so_far`), drawn in the red band.
- **Plugin windows**: no minimise button of their own (they go and come back with Crucible's
  window); a click on the instrument restores and raises a window that is open but minimised
  or behind (`editor_window::bring_forward`). His Keyscape windows had become stubs.
- **Drag cursors**: small double arrows (`--cur-x`, `--cur-y` in style.css) instead of the
  system's large ones on sliders, faders, knobs, numbers and clip edges.
- **Peak** is the loudest moment of the last 1.5 s, so it follows the music and falls back by
  itself; the red light stays on after any over until clicked (it held the loudest since Play).
- **Faders**: relative and slow (the whole travel is 600 px of mouse movement, Shift ten times
  finer), tenths of a dB, 0.0 dB catches within half a dB, the wheel steps 0.5 dB and sends one
  command when it stops, a click on the dB number types an exact value (`faderDrag`).
- **Overs marked on the waveform**: red where that track alone goes over full scale at its clip,
  track and master volume. Waveform outlines now reach +6 dBFS (byte 127.5 = full scale, cache
  files `.pk2`), so a hot MP3 is still seen when turned down. The sum of tracks and effects is not
  predicted; the Peak readout catches that.
- Found by the GUI test on the way: a status reply that arrived after Stop lit Record again
  (fixed); `devtool close-window --pid` first closed every window of the process, the web view's
  included (now the main window only, as .NET's CloseMainWindow did).
- Loading an instrument still gives it the keyboards alone (D-044); its button adds the others back.
- Verified by machine: 125 window checks, 100 unit tests, clippy. Not verified: anything by
  hand or ear.
- **Released as 0.0.7** at his "Yes to 1 and 2" (1 = "release these as 0.0.7 now"): commit
  `5c8c04e`, tag `v0.0.7`, built from the commit, window test 125 of 125 on that build,
  anonymous download hash matched. Test sheet: `docs/test-reports/2026-11-29-0.0.7-his-findings.md`.
- **D-049, audio used where it is** (2 = Q25 yes). Built after the release, not committed: see
  the next entry.

### 2026-11-29, overnight: one-file projects and recording (Claude Fable 5.2)

His words going to bed: "project as one crucible file. and add recording functionality. then
commit and push." Earlier that evening: "fix instrument tail", default 48 kHz, never force a
rate, never assume one sound card.

- **D-046, one-file projects.** `crucible-project`: `load` returns the project, its file and the
  plugin settings found in it; `write` puts them in as base64 (hand-written, no dependency);
  `side_dir` is the working folder in the per-user folder, keyed by an FNV hash of the file's
  path; `retire_old_layout` moves an old folder's files aside. Engine: `file` and `side()`
  beside `folder`; `project.open` takes a file or a folder, `project.save` a folder or a
  `.crucible` path. `CRUCIBLE_DATA_DIR` moves the per-user folder (tests: `target/crucible-data`
  through `.cargo/config.toml`; the GUI test: its own temp folder). Window: Open shows project
  files; `ui.startup_file` hands over the file the program was started with. Installer:
  `fileAssociations` in `tauri.conf.json`, the ProgId given the product's icon in `main.wxs`.
- **D-047, recording the keyboards.** `record.rs`: `Tap` (the audio thread's queue), `Take`,
  `notes` (keys and pedal into notes), `finish` (one `clip.take` per track that heard notes,
  run as a nested command so the take is undoable and journaled). `play.rs`:
  `transport.record`; Stop finishes the take; `transport.status` empties the tap and does not
  stop at the song's end while a take runs. `rack.rs`: `Route::hears` shared by live playing
  and recording. Window: the red Record button, R, a red band that grows on the tracks the
  keyboards play.
- **Decided in his absence, flagged to him:** sound from an input is not in 0.0.6 (D-047:
  no input path yet, nothing of it testable here, ASIO least of all, and timing must be measured
  on his interface, not guessed). "commit and push" was read as release too.
- Verified by machine: 100 unit tests, clippy, the window test on the build from the commit
  (111 checks and the start-by-file check). Released as `v0.0.6`, commit `ff30407`, hash matched.
  The installer was read, not installed. Not verified: Explorer's
  double-click and icon, Keyscape, the Axiom's pedal, the share, anything by ear.

### 2026-11-28, his first test with Keyscape and the Axiom (Claude Opus 5.5)

0.0.4 released at his word ("Go ahead and push", commit `9fd3ce3`, tag `v0.0.4`). On his home
desktop Keyscape loaded, played from the Axiom and exported. His findings, evaluated at his word
("You can fix now"): `docs/test-reports/2026-11-28-home-desktop-findings.md`.

- **Saving on a network share** (his projects live on `A:\`): every save after the first failed
  with E5009, Access is denied, on `journal.log`, though each had written `project.json`. Cause:
  the save deleted the journal while Crucible's own handle held it; on SMB the file then stays
  delete-pending and cannot be made again. Reproduced on `\\localhost\c$` with 0.0.4. Fixed:
  `Journal::start` empties it in place after letting the old handle go; `clear_journal` empties
  instead of deleting; nothing after `store::write` can fail a save (W5024 new, "saved, but crash
  recovery is off"); Save as empties the old folder's journal. Unit test; four saves in a row on
  the share.
- **One click, one meaning:** left-click on the instrument opens its window; everything else is
  in the track's right-click menu (`instItems`). GUI test checks both (right-click helper added).
- **Memory:** measured with an MP3 the length of his song and the test instrument: 264 MB with
  it, 7 MB after its clip goes, instrument loaded or not. The window empty: about 35 MB. His
  3.3 GB was mostly Keyscape's samples; the 400 MB left after removing it points at Keyscape. The
  log now says the process's memory before and after a plugin is destroyed.
- Answered, not changed: 180 MB export (that is 32-bit float WAV), the 5 s folder dialog
  (Windows' own), gain staging. Asked: Q18 (project as one file), Q19 (recording).
- A stray `C:\localhost\` folder was made by a mistyped test path (two test files of Claude's);
  the tool would not remove a folder at the root of C:, so Dzyan was asked to.
- Verified by machine: 89 unit tests, clippy, the window test on the 0.0.5 build. Not verified:
  the fix on his share (`A:\`), the click change by his hand.
- 0.0.5 released at his word ("Go ahead and push"): commit `6a6ee45`, tag `v0.0.5`, built from the commit, window test 89/89, anonymous download hash matched. Explained in chat at his ask:
  a fader's 0.0 dB means "unchanged", the meter reads the level; bit depth vs sample rate vs MP3
  bitrate; why the mix runs in 32-bit float; clipping does not change file size.
- Then his screenshot: the song alone peaked "1.6" with the red light on. The readout had no
  plus sign; fixed (uncommitted), with a GUI check. He asked for MP3 export (Q20: LAME, LGPL,
  needs his yes), questioned 48 kHz (answered: a 48 kHz rate holds sound up to 24 kHz; hearing
  ends near 20 kHz; one rate from recording to export), and asked how to decide left and right.
- Then "basic functions": mark part of a track by dragging, cut it, fade in and out; and MP3
  ("Sure, as long as MP3 exporter is very high quality, compact and efficient") and 192 and 48 kHz
  exports. Built as D-045. Asked how a drag tells moving from marking and whether cuts get a 5 ms
  fade; he answered neither, so the recommendation (name strip moves, body marks) was built and
  automatic fades were left out (Q21). Told him plainly that 48 kHz (96 at most) suits his
  projects, that 32-bit float is for files still being worked on, 24-bit for finished ones, MP3
  for sharing. Verified by machine: 93 unit tests (4 new: fades, marked parts, MP3 decodes back
  to the exact length, rate conversion within -100 dB), clippy, the window test with 13 new
  checks (104 in all). Notices regenerated (LAME added). Not verified: anything by ear, the mouse by hand.
- He pasted a Gemini conversation on sample rates and bit depth; checked it (right in its
  conclusion; wrong that a 32-bit float file saves a clipped 24-bit recording, and on three
  smaller points; Gemini then agreed). His rules from it: default 48 kHz, never limit or force a
  rate, never assume one sound card (Q23, Q24). "Fix instrument tail": done (D-045 addendum,
  94 unit tests). He removed `C:\localhost` and said the network test is done.

### 2026-11-27, instruments and MIDI keyboards before M0 (Claude Opus 5.5 and Fable 5.2)

He asked why the basic MIDI and VST parts could not be built yet: plug in the keyboard and use it
on any track; browse for and add VST instruments, found on the PC by themselves. Mid-turn: the
test PC is the home desktop with the UMC and only Keyscape; he will try free instruments; do not
tailor it to Omnisphere or Keyscape. Built as D-044 (Q17 answered).

- **Test instrument** `crates/crucible-test-synth` (real VST3, `vst3` crate), so hosting is tested
  by machine on a laptop with no plugins.
- **Host**: `catalog.rs` (scan, kept list, new-only rescans, extra folders), `instance.rs`
  (control half on the main thread, audio half that tries 0.15 ms for the plugin then gives the
  block up, keeping its keys: a first version dropped them, found while chasing one flaky GUI
  run), `editor_window.rs` (owner window).
- **Engine**: `rack.rs` (plugins follow the project after every command; settings kept across
  removal for undo; save writes `plugin-state/`; keyboards opened while an instrument is loaded;
  `track.live`, `track.input`), project format 6 (`Track::instrument`, `input`, `input_channel`).
  `play.rs` reworked: the device and its callback (`Rig`, `Stage`) outlive Play and Stop while an
  instrument is loaded; the callback adds the instruments, mixed there from their own mixer,
  to the feeder's queue; mixers and queues are handed over and freed without the audio thread
  waiting or freeing. `audio.rs`: `mixer_for(Part)`, instrument strips, export pauses them and
  switches plugins to offline.
- **Shells**: the window gives the engine Tauri's main thread, its window handle, a scan child
  (`crucible-app --probe-plugin`) and a 30 Hz look-in for plugin windows; `plugin.scan` runs
  outside the engine lock. The CLI's own `plugin.scan` was replaced by the engine's.
- **Window**: `instruments.ts` (picker with search, Scan again, Add a folder; instrument menu;
  keyboard and channel dialog; status ten times a second, meters while stopped); each instrument
  track shows its plugin and a keyboard button.
- Verified by machine: 88 unit tests, clippy clean, 88 GUI checks (19 new) on the release build,
  four clean runs in a row; the CLI scans, loads and exports with the test instrument.
  One GUI run in six had a silent key after an export, before the lost-keys fix; not seen since;
  cause not proven.
- Not verified: Keyscape, any free plugin, the Axiom, anything audible.
- Released at his word ("Go ahead and push"): commit `9fd3ce3`, tag `v0.0.4`, pre-release with
  the `.msi`; rebuilt from the commit, 88 GUI checks on that build, anonymous download hash
  matched. This STATUS update came after the commit and rides with the next one.

### 2026-11-26, his second session: installer, saving, getting around, effects, memory: 0.0.4 (Claude Opus 5.5, then Fable 5.2)

He installed 0.0.3 (it failed in Program Files), then worked with a 4-minute and a 9-minute MP3
at 192 kHz in a build of `main`, and sent thirteen messages of findings while this was built.

- **Installer** (D-037 part three): per machine again (`InstallScope="perMachine"`,
  `ProgramFiles64Folder\Crucible`, files as their own key paths), plus a `logs` folder Users may
  write (`MsiLockPermissionsEx`, InstallerVersion 500); `log_dirs` looks there. Version 0.0.4.
- **Engine**: `scratch.rs` (an unsaved project's folder, D-042); `project.save` copies the audio
  when the folder is new and re-points the sound and waveforms held in memory; `project.end` and
  the song's end in playback (`transport.status` stops there and says `ended`), file format 5;
  `release_unused` lets go of sound no clip uses; only New and Open stop playback now.
- **Window shell**: `ui.pick_folder` and `ui.pick_files` (the `rfd` crate), answered outside the
  engine lock; the page may close its own window (`core:window:allow-destroy`) after asking.
- **Window**: `saveAs`, `openProject`, `newProject`, `confirmUnsaved` in `dialogs.ts`; the effect
  editor rewritten in `effects.ts`; timeline scroll bar, pan, zoom-to-fit, end tab, "Add audio"
  button in `timeline.ts`; FX button and `m:ss.t` position in `main.ts`.
- **GUI test**: its command watching had never worked (it replaced Tauri's `invoke`, which is
  read-only), so "Ctrl+C leaves the clips alone" had tested nothing. It reads the session log
  now, with a check that it sees commands. The pickers are answered through two environment
  variables the test sets; one check asks for the real picker and closes it
  (`tools/close-window.ps1`). 30 new checks, 69 in all.
- Verified by machine: 81 unit tests, 69 GUI checks, clippy clean; the MSI's tables; the
  permission text on a test folder; screenshots of the new dialogs looked at.
- Not verified: installing it (Claude does not install on the build laptop), so the `logs`
  folder's rights on a real install; anything audible; how the new gestures feel.
- Told him plainly: there is no VST button because instruments are not hosted yet (M0 gate);
  MIDI device and channel assignment is not built either; the 1.1 GB was the design, not a leak.
- Not committed or released: waiting for his yes.

### 2026-11-26, the new logo and Excel green (Claude Opus 5.5)

- **He picked number 3 as the logo** (the anvil with spectrum sparks and a note cut into it) and
  saved 5, 6, 13, 15 and 17 as alternatives (D-029); the rest were dropped from
  `docs/logo-options/`. `app/icon.py` now draws number 3: the app icons, and the top-bar logo
  (34 x 26 px). Release build: 39 GUI checks pass. Committed and pushed at his word; no release,
  so 0.0.3 as installed still has the old logo and green until the next installer.

- Of the 12 options he kept only "Spectrum sparks"; asked for it with a music symbol on the anvil,
  ten more, and a green "closer to Excel green". Gallery rebuilt: 1 current, 2 his pick, 3 his
  pick with two beamed notes cut into the body, 4 to 13 new (waveform, radial spectrum, piano
  keys, forging a wave, headphones, EQ curve, solid tile, one-line ring-out, VU meter, staff).
  The rejected round-1 marks were dropped from the folder.
- Accent is now `#21a366` (Excel's green), hover `#33c481` (D-029): style.css, the Settings
  swatches, `app/icon.py` and the regenerated app icons. Release build: 39 GUI checks pass.
  Not committed (with the options folder).
- Then round 3 at his ask ("experiment with passthrough and behind ... or different style of
  anvil"): 14 to 25, a wave through the anvil, a waveform, keys, spectrum, record or striped sun
  behind it, an anvil cut by waves, a bold geometric anvil (three ways), an outline anvil, an
  8-bit anvil.

### 2026-11-25 (evening), his home-desktop test: storage, conversion, ASIO name, MIDI, log (Claude Opus 5.5)

- Dzyan tested 0.0.2 at home (Behringer UMC202HD, M-Audio Axiom 61, Reaper alongside) and sent:
  log everything while testing; log in the program's folder; offer to convert to 192 kHz instead
  of refusing; a 4-minute import takes 7 to 8 s; imports become 200 MB WAVs ("shouldn't they be
  kept in Memory?"); an exported WAV "plays no sound"; E2002 with ASIO; Ctrl+C blocks copying
  text; the MIDI keyboard is not detected; where are VST3 and instruments.
- Done: D-039 (files kept as they are, memory for MP3/FLAC/other rates, rubato conversion when
  agreed, `--convert`, window questions), D-040 (ASIO name matching, rate message per driver,
  MIDI list, Ctrl+C), log everything (`ALIVE` every second, device-opening steps, Windows device
  notices, window presses, wheel, focus, popups, drawing), per-user installer (WiX template).
  Version 0.0.3. 78 unit tests, 39 GUI checks pass.
- Found while there: the window's Settings told him Windows would convert at 192 kHz even with
  ASIO, which is false; that is what pushed him toward a 192 kHz project.
- Not verified: anything on his desktop. The silent export: its log line says peak +1.15 dBFS, so
  the samples are there; most likely Reaper held the interface through ASIO, so Windows' player
  could not use it. Asked him to check.
- VST3 and instruments: not in the window yet; they follow M0 (the plugin-hosting test with
  `m0-play`).
- The logo is an anvil now (his word, same evening; D-029). The first two tries (side on, then from
  above) did not read well to him.
- He asked for the installer to work as an updater; Claude built an in-program updater (GitHub,
  signed); he then decided nothing may go online (D-041). The updater was removed before release,
  and the installer no longer downloads WebView2. A newer installer upgrades in place.
- The logo was redrawn a third time after his reference picture: side on, the classic anvil with
  its edge lines (horn, step block, face plate, waist, arch), and a wave on the side.
- Released as `v0.0.3` (commit `4325ec2`), at his word ("push it yourself after you're done").
  Anonymous download hash matched. Then, at his ask, 12 logo options in `docs/logo-options/`
  (`options.py` draws them; `index.html` shows each as icon, top-bar size and on light). Not committed.

### 2026-11-25, Stop and fader faults, real devices, one log file, GUI test (Claude Fable 5.2)

- Dzyan, after his first real use on another PC: Stop did not work and the mixer faders shook
  during playback; "Can you not test GUI changes ... These are the kind of basic things I want
  you to catch"; remove the demo content; show devices and their sample rate accurately; defeat
  or at least detect programs taking the sound driver; volume sliders by the tracks; one log file
  in the program's folder, written live, overwritten on restart. D-038, and D-037's addition.
- Reproduced both faults in the real window by forcing dropouts: the page was rebuilt on every
  dropout count. Fixed at the root (no rebuild for a number; no rebuild while a mouse button is
  held; fader place from CSS). Likely cause of the dropout count on his PC fixed too: the queue
  now sizes itself from what the driver really asks for.
- `tools/gui-test.ps1`: 34 checks on the real window with human-length clicks. It found, before
  he could: the device lists in Settings collapsed to nothing; the master fader 3 px out of line.
- Out: demo song, stand-in buttons, fake plugins and devices (`demo.ts` deleted). In: real device
  list, plug detection, "in use by", header volume sliders, `audio.devices`, `audio.changes`,
  `log.path`; the old full listing is now `audio.probe`.
- Log: `crucible-app.log` beside the program. `%LOCALAPPDATA%\Crucible\logs` is no longer
  written; its old files are left alone.
- Committed, pushed and released as `v0.0.2` the same day at his word. Report:
  `docs/test-reports/2026-11-25-devlaptop-gui-devices-log.md`.

### 2026-11-23 (night), logs that tell the whole session (Claude Fable 5.2)

- Dzyan: design "very solid log and output files": from another PC he must be able to send one
  file showing "basically everything I was doing, what was happening behind the scenes", enough
  to work out what to fix. "Is that in place?" It was not: the log had command text, errors and
  crashes only. D-037 records the design; `docs/11-error-codes.md` the line types and the
  three-step procedure (F9, Create report file, send).
- Built: command outcomes and timing (`trail.rs`), `mark`, `log.ui`, `log.snapshot`, playback
  lines and dropout causes (`play.rs`), the window's trail (`app/src/trail.ts`), F9, the report
  button, the window's `report` command and watchdog, the commit in log headers (`build.rs`),
  `report --out`, marks and problems kept when a long log is cut, three new codes (W1005, E1006,
  E9003). Version 0.0.2.
- Found on the way: the window's log never said which device playback opened or whether it
  dropped out; `crucible report` run from Program Files had nowhere to write but the log folder;
  the one-shot playback health line said "silent" whatever was playing (fixed before release).
- Tested: the real window through WebView2's debugging port (real clicks, keys, F9, a deliberate
  error, the report, closing while playing); dropouts injected by freezing the mixing thread.
  Report: `docs/test-reports/2026-11-23-devlaptop-logging-and-report.md`.
- This laptop's Desktop is inside OneDrive, so a report made with the button here is synced.
  `report --out <folder>` in the Console tab writes elsewhere.
- Not committed. `dist/` holds the 0.0.2 build; its headers say "commit 62b5c38, plus
  uncommitted changes", which is true. Rebuild after the commit for the release.

### 2026-11-23 (evening), licence and overlapping clips (Claude Fable 5.2)

- Dzyan: "GPLv3, this can be totally open software, I don't care about trying to 'own' it"
  (D-036; answers Q4 and Q5; replaces D-011). Overlapping clips "should both play" (Q12; as
  built; new test). "Yes to #10" (the GUI-feel checklist line): nothing to act on; those
  features are built and wait for him to try them.
- Added `LICENSE` (GPLv3 text from Git for Windows' own copy, nothing downloaded), set
  `GPL-3.0-or-later` in `Cargo.toml` and `app/package.json`, README section, `LICENSE.txt` in the
  installer. Rewrote the licence rule in `CLAUDE.md`.
- Checked every dependency licence against GPLv3: all compatible.
- Fixed: `audio.devices` and `diag` still printed "ASIO is not compiled into this build"; the
  note now follows the build. `dist/m0/README.txt` said the same and is corrected.
- Later the same evening, Dzyan: "Go ahead and push it along with installer to public repo."
  Before publishing: `THIRD-PARTY-NOTICES.txt` and its generator; the ASIO SDK's host files
  vendored into `third-party/asiosdk` and the build switched to them (four Microsoft sample
  files in the SDK carry no Steinberg licence, so they are left out and no longer compiled);
  every file and commit checked for employer names, e-mail addresses, the machine name and
  secrets (none). Then: commit, push, release `v0.0.1` (pre-release) with the installer, repo
  made public.
- Rebuilt and restaged `dist/`.

### 2026-11-23 (later), downloads, ASIO, live playback, installer (Claude Opus 5.5, then Fable 5.2)

- Dzyan: download the ASIO SDK, LLVM and WiX; "we definitely want ASIO working regardless" (D-035);
  fine with effects using more CPU and memory for quality (D-033 budget decided); effects must
  work while playing and recording, not only on export (D-034); how big is the installed program;
  keep the reply checklist very compact (`CLAUDE.md`).
- Downloaded to `..\crucible-sdk`: ASIO SDK 2.3.4 from Steinberg, LLVM 23.1.6 from the LLVM
  project's GitHub release (hash matched winget's manifest; unpacked with `msiexec /a`, not
  installed). WiX came through Tauri. Nothing was installed system-wide.
- ASIO: feature on by default, `output.rs` with one `open_output` for all three drivers. The
  laptop has no ASIO driver, so no ASIO stream has run.
- Live playback: `play.rs` (feeder thread, lock-free queue, callback), `transport.*` and
  `audio.output` commands, `Effect::adopt` and `Mixer::inherit` so edits keep tails, the window's
  Play, playhead, meters and seek (`transport.ts`; the fake transport in `demo.ts` is gone).
- Bugs found by the new tests and fixed: effects decided when to go idle per block, so small and
  large blocks differed below -150 dBFS; the convolver's block grid shifted after idling; device
  output lost the last bit of loud 24-bit samples (scale 2^23 - 1 instead of 2^23).
- MSI built: 6.0 MB, installs 16 MB. Demo exports regenerated. `dist/` restaged.
- Verified by machine only; report `docs/test-reports/2026-11-23-devlaptop-live-playback-and-asio.md`.
  Everything since `5845a0b` is uncommitted.

### 2026-11-23, refinements, installer prep, reverb research (Claude Opus 5.5)

- Dzyan: iron out known inefficiencies and memory issues; make an MSI; end every reply with his
  to-do list (now in `CLAUDE.md`); explain the Steinberg SDK again; wants refined Reverb, Delay and
  Echo, "very good" reverb (Q9 partly answered).
- **Memory budget is met.** The 391 MB in D-025 was committed memory, inflated by the GPU process.
  Task Manager's measure, summed over all WebView2 processes, is 92 MB (`tools/measure-memory.ps1`).
- Bulk edits measured at 5,000 clips / 100,000 notes: single edits 2 to 3 ms; moving all 5,000
  clips 0.3 s (every moved clip resends its notes). Recorded, not reworked: rare, and the fix
  (notes behind their own pointer) can wait for a real project that needs it.
- "No allocation" test added and passing: all 04-audio-quality machine tests now pass.
- Installer configured (MSI via Tauri's bundler, WiX on the build machine only). Building it waits
  for his yes to download WiX (blocker 8). Nothing is needed on users' machines beyond WebView2,
  which Windows 11 has.
- Reverb and delay research done (`docs/13-reverb-and-delay.md`, background agent) and built at
  his request (D-033): new crate `crucible-dsp`, `fx.*` commands, per-track mixer, export tails,
  mixer slots and an editor drawn from the parameter table. 14 DSP tests plus an engine test.
  Bugs the tests caught on the way: the IR was always faded (13 dB off), a first-order damping
  shelf shortened mid decay by 12%, idle detection cut echoes, trimming moved IR timing. CPU cut
  by removing integer divisions from delay-line reads (2.9% to 2.0% for Reverb).
- Found while building: the installer config would have copied the release `crucible.exe` over
  the debug one on every build. Installer-only settings now live in `tauri.bundle.json`.
- Demo exports regenerated, now including `overnight-mix-with-effects-24bit.wav`.

### 2026-11-22, overnight test pass, audio import and export (Claude Opus 5.5)

- Dzyan: "go ahead and push for now", then asked for an unattended test of the app (WAV and MP3
  files, mixing, exporting, the GUI, latency). The 2026-11-21 batch was committed and pushed
  (`5845a0b`). Everything below is **uncommitted**: ask before committing or pushing.
- Full report: `docs/test-reports/2026-11-22-overnight-devlaptop-gui-and-audio.md`. Nine bugs
  found and fixed, among them: mute and solo could not be turned off from the window; commands
  could reach the engine out of order; every edit sent the whole project (86 ms engine, about
  280 ms through the bridge at 2,000 clips; now 0.5 and 4 ms, D-032); paste after box select
  went to the wrong track; piano-roll rows 4.7 px tall; the window's log had no end line.
- Built, because the roadmap's unattended list allows the offline render path and peaks, and
  testing "mixing, exporting" needed them: audio import/place/peaks/export (D-031, D-030),
  streaming (6 MB peak memory with two 10-minute files), MP3 and FLAC import via `symphonia`.
  Project format is now 3. New codes E5015 to E5019, W5020.
- Found and recorded: MP3s without a gapless tag import 25 ms late (`12-known-daw-problems.md` F7).
- Verified by machine only. Not heard: Dzyan listens to `dist/test-audio/exports/`.
- Staged: `dist/m0`, `dist/app`, `dist/test-audio` (stems, MP3, a 10-minute file, a demo project,
  three exports, the scripts that made them).

### 2026-11-21, mouse editing, layouts, fonts (Claude Opus 5.5)

- Dzyan renamed the folder to `crucible` himself. Launch config updated.
- Fonts bundled (D-026). Clips and notes added to the project model, format 2, with 20 commands
  (D-027). Timeline and piano roll rewritten around them. Layout themes (D-028).
- Verified in the browser pane against the real engine: drag-move snaps and is one undo step,
  Ctrl+drag copies, edge trim, box select, Ctrl+C/V paste at the playhead, Ctrl+E split, Del and
  undo, piano-roll note drag/draw/delete, all five layouts render. Frame work 0.34 ms. Engine tests
  12, including copy/paste surviving a crash. The test tool could not hold Ctrl during a real
  drag, so Ctrl+drag was checked with synthetic events.
- Research on problems other DAWs keep solving: `docs/12-known-daw-problems.md` (background agent).
- Research done (`docs/12-known-daw-problems.md`, 58 problems, sources opened). Acted on now:
  MMCSS "Pro Audio" on exclusive audio threads (T13), checklist steps for sustain, mod wheel,
  pitch bend and stuck notes, 02 threads table corrected (all VST3 lifecycle calls on the main
  thread), evidence appended to D-022 (plugin-window edits) and 04 (determinism), T7 answered.
  The top-15 list in that doc is the to-do list for M2 and M3.
- Dzyan asked for green instead of orange and a musical crucible logo: D-029.
- Committed and pushed 2026-11-22 at his request.

### 2026-11-20, first window, repo, rename (Claude Opus 5.5)

- Dzyan asked to push to a work container registry. Declined: personal project, and not a
  container workload. He then chose his personal GitHub: created private `dzykel60687/crucible` with his
  cached Git credential, pushed `main`. Repo-local commit email is the GitHub noreply address.
- Built the window (D-025): `app/src-tauri` (one `exec` command into the engine) and `app/src`
  (plain TypeScript, Canvas 2D). New engine command `project.state` returns the whole model for
  front ends. Dev bridge lets a browser drive the real engine.
- Verified in the browser pane against the real engine: renders, mute/add track/undo/redo/delete
  /tab keys run engine commands, settings and project menu open, no console errors. Frame work
  0.38 ms while playing. Actual frame rate could not be judged (the pane was throttled in the
  background); Dzyan judges smoothness on his screens.
- Dzyan asked to clear out the old `daw` names: crates are now `crucible-*`, docs and test paths
  updated, D-023 amended. `DawError` kept (DAW = the kind of program). Renaming the folder
  `rust-daw` → `crucible` failed because the folder was in use; Dzyan renames it when nothing has it
  open. Docs already use `crucible`. Also update `Development\.claude\launch.json` (crucible-ui).

### 2026-11-20, command layer and name (Claude Opus 5.5)

- Dzyan named the product **Crucible** (D-023), asked for the command layer now (D-022, now
  Decided), and set the build philosophy: small, fast, robust, "John Carmack style", and to be
  caught when GUI wishes cost the engine (D-024). Written into `01`, `05`, `CLAUDE.md` rule 11.
- Built `crucible-project` (model, atomic save, validated load, journal), `crucible-engine` (command tables,
  parser, canonical form, 21 commands, snapshot undo/redo, journal replay), and rewrote the CLI
  as `crucible` with one-shot, `-c`, `run`, `shell`, `--json`, `--project`. The early command names
  became `audio.devices`, `audio.test`, `midi.inputs`, `plugin.scan`. New error area E5xxx, exit 13.
- Log folder moved to `%LOCALAPPDATA%\Crucible\logs`. Release builds now keep line tables in the PDB.
- Verified here by driving `crucible`: chained edits and save, `--project` auto-save, JSON output,
  mid-chain error stops with E5003 and exit 13, typo suggests the right name, and crash recovery
  (shell exited without saving; reopening replayed 3 journaled edits; undo worked after).
- Not done: autosave, the in-app console (needs the GUI), attach-to-running-app pipe.

### 2026-11-20, diagnostics session (Claude Opus 5.5)

- Dzyan asked for error codes and logs that are easy to diagnose, and what ASIO and the
  Steinberg SDK are. Answered ASIO in chat; nothing changed about Q4.
- New crate `crucible-diagnostics` (D-021). Codes E1xxx-E9xxx and W-warnings with help text,
  grouped exit codes, `docs/11-error-codes.md` generated by `crucible codes --markdown` and checked by a test.
- Logs are now written line by line to the per-user log folder (now `%LOCALAPPDATA%\Crucible\logs`). **Before this, `m0-play`
  wrote its log only on a clean exit, so a plugin crash would have left no log at all.**
- Crash handler: names the crashing module, writes a `.dmp`. The probe child prints the same to
  stderr, so `crucible plugin.scan` shows which file crashed.
- vst3-host's loading steps are logged while a plugin loads (via the `log` facade bridge).
- `m0-play` now: prints dropouts (W2101) live once a second, logs late wake-ups, notices a
  stream that died (E2009 etc.), writes a heartbeat with memory use every minute, has an
  `m <text>` marker command.
- WASAPI HRESULTs map to codes; the number is always kept. A driver that stops signalling is now
  checked, so an unplugged device ends with E2009 instead of silent timeouts.
- Verified here: bad option (E1001, exit 2), unknown device (E2002, exit 10), device in use by a
  second program (E2004), unknown plugin (E4001, exit 12), and a fake VST3 built to crash with an
  access violation. Its source is in the session scratchpad and is not kept in the repo. It crashed
  the scanner's child (`CRASHED E4004`, module named) and `m0-play` (log showed loading steps up to
  `GetPluginFactory`, then `CRASH E9001` with the module, plus a 180 KB dump).
- Checklist updated: send `crucible report` output instead of collecting log files by hand.
- Release builds restaged in `dist/m0`. Nothing committed (no repo).
- Dzyan asked about a CLI/shell under the app. Recorded as D-022 (Proposed): command-API first,
  with the GUI, an in-app console and the CLI as front ends. Applies from M2. Needs his yes.

### 2026-11-20, first coding session (Claude Opus 5.5)

- Rust confirmed installed. Created the Cargo workspace with the six crates from `02-architecture.md`.
- **M0 step A done:** `crucible diag` lists devices, MIDI and plugins and writes a log. Verified here.
- Plugin scanning runs each plugin in a child process of `crucible.exe` itself, not vst3-host's
  separate probe binary. Decision D-019.
- **Verified T2:** cpal 0.18.2 opens WASAPI in shared mode only. Exclusive mode needs its own module.
- Dzyan said not to worry about driver models: the DAW accepts whatever drivers are installed. D-018.
- **M0 step B code written** in `spikes/m0-omnisphere`. Uses vst3-host's playback path, which locks
  the plugin inside the audio callback. Acceptable for the spike only; noted in the checklist.
- Found: vst3-host does not pump Windows messages. The spike runs its own Win32 pump on the main thread.
- Added static C runtime linking for Windows so test builds copy to other PCs.
- Added **WASAPI exclusive mode** in `crucible-audio-io` using the `wasapi` crate (D-020): capability
  report in `audio.devices`/`diag`, `audio.test`, and an output stream the spike uses with
  `--exclusive`. Verified timing on the Realtek output here (silence only). Not yet MMCSS-boosted.
- Wrote Dzyan's step-B checklist, including exclusive-mode steps. No git repo created, nothing committed.

### 2026-11-19, design session (Claude Fable 5.2)

- Researched feasibility, VST3 licensing, Rust plugin hosting and GUI toolkits. Sources in `10-references.md`.
- Dzyan chose Tauri. Electron ruled out. egui is the fallback.
- Created this folder and the first-draft design docs.
