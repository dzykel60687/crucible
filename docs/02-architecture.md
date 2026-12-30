# 02. Architecture

Status of this document: first draft. Items tagged **(unverified)** are claims from memory or
from a single source. They are listed in `09-open-questions.md` section B and must be checked
when the code first touches them.

## The shape

```
+------------------------------------------------------------+
|  UI: TypeScript in the system web view                     |
|  DOM for chrome, canvas for timeline, piano roll, meters   |
+------------------------------+-----------------------------+
                               |  THE BRIDGE
                               |  commands down, state and events up
+------------------------------+-----------------------------+
|  App shell: Rust, Tauri 2. A thin adapter. No audio logic  |
+------------------------------+-----------------------------+
                               |  plain Rust calls
+------------------------------+-----------------------------+
|  Engine: Rust library. Headless. No Tauri, no OS calls     |
|  transport, tracks, mixing, rendering, undo, project model |
+-----+----------------+----------------+--------------------+
      |                |                |
+-----+------+  +------+-----+  +-------+--------+  +---------------+
| SEAM 1     |  | SEAM 1     |  | Plugin host    |  | Project store |
| audio I/O  |  | MIDI I/O   |  | VST3           |  | files on disk |
|            |  |            |  | SEAM 2 inside: |  |               |
|            |  |            |  | editor windows |  |               |
+------------+  +------------+  +----------------+  +---------------+
```

Two ideas carry the whole design.

**The engine is headless.** It is a library driven by commands and it emits state and events.
It knows nothing about Tauri or the web view. A command-line harness can drive it. This makes
the interface replaceable (egui is the recorded fallback) and makes the engine testable by a
machine with no screen and no ears.
Decided in D-022: every user action is a *named* command in a table, so the GUI, an in-app
console and the `crucible` CLI are three front ends over the same set. Built: `crucible-engine/src/command.rs`.

**The operating system is behind two seams.** Seam 1 is audio and MIDI devices. Seam 2 is
plugin editor windows. Everything else is portable Rust. See `03-platform-notes.md`.

## Workspace layout

```
crucible/
  Cargo.toml                    workspace root
  crates/
    crucible-engine/            headless core. Portable. No OS calls.
    crucible-dsp/               built-in effects (Reverb, IR Reverb, Delay, Echo) and their
                                parameter tables. Plain arithmetic. Portable.
    crucible-audio-io/          SEAM 1. AudioBackend trait plus one module per driver API.
    crucible-midi-io/           SEAM 1. MidiBackend trait.
    crucible-plugin-host/       VST3 hosting and scanning. SEAM 2: editor_window, module_loader, plugin_paths.
    crucible-test-synth/        a tiny VST3 instrument for tests (D-044), which goes wrong on request. Never shipped.
    crucible-project/           file format, save, load, autosave, crash journal. Portable.
    crucible-cli/               the `crucible` binary: command-line front end over every command,
                                plus diagnostics (devices, plugins, report). Shell, scripts, JSON.
    crucible-diagnostics/       error codes, session logs, crash capture, machine facts. Every crate
                                reports through it. Native crash capture is its only OS code.
                                See 11-error-codes.md.
  app/                          the window (crucible-app.exe)
    src-tauri/                  Tauri 2 shell. Adapter only: `exec` runs commands on the engine;
                                `ask` runs beside it what waits for a person or other programs
                                (pickers, plugin scans, the device probe, a report, F9's mark);
                                `progress` reads and stops an export without the engine's lock.
    src/                        TypeScript UI, no framework. Canvas for timeline, piano roll, meters.
                                Nothing is shown that the engine cannot do (D-038). transport.ts is
                                the transport, looping.ts the loop and the metronome, piano.ts the
                                piano roll, takes.ts clips over each other, files.ts songs opened
                                before and MIDI files, devices.ts the audio devices, trail.ts the
                                log trail.
  spikes/
    m0-omnisphere/              throwaway test program. Deleted or archived after M0.
  docs/
```

## Threads

Getting this wrong is the classic way audio software fails, so it is fixed up front.

| Thread | Owns | Rules |
|---|---|---|
| **Main** | The OS event loop, which Tauri owns (the CLI runs its own for headless export). Plugin editor windows. **Every VST3 call except `process` and `setProcessing`:** creation, `setupProcessing`, `setActive`, bus layout, state get and set, latency queries, all controller calls. | Never blocks on the audio thread: a plugin that is at a block of sound is waited for two seconds at most (2026-12-28). The engine posts plugin work to a main-thread job queue that the front end drains (`12-known-daw-problems.md` P3). |
| **Audio** | The driver callback. Runs the render graph. Calls each plugin's `process`. | The real-time rule, below. |
| **Input** (built 2026-12-04, D-057) | Only while a track listens to its input: the input's callback turns the driver's samples into floats and leaves them in a lock-free queue (`crucible-audio-io` `input.rs`), which the audio callback reads into the listening tracks. With ASIO it is the same driver call as the output's, just before it; otherwise a shared-mode stream of its own. | The real-time rule. Never waits: a full queue drops the new samples and counts them. |
| **Engine control** | Applies commands, edits the project model, builds new graph snapshots. | Hands snapshots to the audio thread by atomic swap. Never calls into a plugin itself: it asks the main thread. |
| **Feeder** (built 2026-11-23, D-034) | Playback of everything that is not being played live: runs `audio::render`, clip files and effects included, and since D-056 the instruments of tracks the keyboards do not play, about 40 ms ahead of the listener into a lock-free queue. | Audio priority, but not the callback: it may read disks and take bursts. The callback only copies from its queue, and begins (at Play, after a jump or a dropout) with a whole request of the driver's. Tracks played live (M3) will be rendered in the callback instead. Turns back at a loop's end and leaves a mark in the queue (D-065). Stop waits two seconds for it at most; stuck in a file or a plugin, it is left to itself. |
| **Mixing crew** (built 2026-12-03, D-055, D-056) | The instruments and effects of the tracks the feeder or an export is mixing, one track per thread at a time: the processors less two, seven at most. With the setting "Live instruments: Several cores", the callback has one too, for the instruments played live. | Audio priority for playback, normal for an export. The callback waits for its crew only when the person turned that on: the one exception to the real-time rule. Hold `NoDenormals` (D-052), as every thread that mixes does while it mixes. The mix is the same samples with or without them. |
| **Disk** | Record writer, clip stream reader, waveform peak builder. | Talk to the audio thread only through ring buffers. |
| **Device keeper** (2026-12-28) | The window program's: four times a second it tells the engine whether Crucible is in front and calls `Engine::tend`, which looks after the audio device and the MIDI keyboards, has a running take written down and stops the song at its end, also while the window is minimised and asks nothing. | Only tries for the engine's lock, never waits for it. |
| **One per driver call** (2026-12-28) | Opening, holding and letting go of a stream, listing the devices, opening and closing a MIDI port: each on a thread of its own (`patience.rs`, `crucible-midi-io`). | Whoever holds the engine waits a few seconds at most, then goes on without that driver; the thread ends when the driver answers. |
| **Scanner process** | A separate executable that loads plugins to read their metadata. | If a plugin crashes during a scan, only the scanner dies. |

Host callbacks from plugins (`restartComponent`, `setDirty`, parameter edits) arrive on any thread,
including the audio thread and in the middle of a state load. They only set a flag or push to a
lock-free queue and return; the main thread acts on them later (`12-known-daw-problems.md` P4).
Corrected 2026-11-21 after that research; the earlier table left plugin lifecycle calls unassigned.

### The loop, the click and the count-in (D-065)

**The queue turns back.** The feeder mixes about 40 ms ahead into the queue, so a loop has to turn there and not
in the callback. When the feeder reaches the loop's end it writes on from the loop's start and leaves a *mark*
(`laps.rs`, `Marks`): at this place of the queue the song goes back to that frame. The callback reads the queue
in *runs* (`Run`): stretches in which the song's position simply counts on, cut at the marks, at the end of a
count-in and where the queue is empty. Everything timed by the song goes run by run: the live instruments, the
take, the click. Live tracks therefore turn at the same sample as the mixed ones. Every change of the loop goes
through one function, `Session::set_lap`: if what is queued no longer fits, it is dropped and mixed again from
where the listener is, with the usual 5 ms fade; loop and jump travel in one message.

The callback looks up the queue's *end* first, then the jumps, then the marks, and takes nothing beyond that end;
the feeder writes them the other way round (`Shared::jump`, `Marks::push`, then the sound). So whatever sound is
taken, the jump or mark it belongs to is known. Until 2026-12-29 the end was looked up last: a jump made in that
instant gave its first sound out as the old place's, and the playhead and the live instruments were off by as
much until the next jump.

**An instrument changes hands by its place in the queue, not by a frame** (`HandOver`): in a loop the same frame
comes by again and again. The feeder says after which place of the queue it has let the plugin go, and at which
frame of the song; the callback takes over there.

**The last 5 ms before the turn** (`Seam` in `audio.rs`) are the loop's end fading out and what lies before its
start fading in, clip by clip and before the effects; so the first sample of the next lap follows on from its own
past.

**The click** (`click.rs`) is made in the callback after `Strip` and the meters, from two short sounds computed
when the device opens. It is not in `audio::render`, so an export cannot have it.

**The count-in** is a number of frames in `Shared.hold` which the callback counts down before it takes anything
from the queue (`What::Count`): it cannot be late, whatever the feeder does. Keys sound meanwhile; the take notes
them in `early` and settles at the end of the count which of them belong to it. The feeder mixes nothing until a
quarter of a second of the count is left (`Shared::too_early`): what is muted, deleted or turned down in the count
is not heard, and no instrument has been given a note if Stop comes. Meanwhile it opens and reads the files of the
first blocks.

### The real-time rule

Inside the audio callback there is no memory allocation, no mutex, no logging, no file or
network access, no waiting on another thread, and no call whose duration is unbounded.

How it is enforced:

- Commands reach the audio thread through a lock-free single-producer single-consumer queue.
- The audio thread reports meters, playhead position and overruns through another such queue or through atomics.
- The render graph is an immutable snapshot. Editing builds a new snapshot off-thread and swaps a pointer.
- Old snapshots are freed on another thread, never on the audio thread.
- Debug builds wrap the callback in an allocation detector so a stray allocation fails a test.
- An overrun counter is always visible in the UI. An overrun is a bug, not a statistic.

One public spike (see `10-references.md`, the Tauri DAW blog) holds the plugin in a mutex and
uses a non-blocking try-lock in the callback. That is acceptable for the M0 throwaway program
only. The engine does not do it.

## The bridge

The web view and the Rust side are separate worlds that exchange messages. This is the main
engineering cost of choosing Tauri, so what crosses and how often is fixed here.

| Data | Direction | Rate | Form |
|---|---|---|---|
| User actions: play, record, move clip, change gain | UI to engine | On demand | Typed command, JSON |
| Project state: tracks, clips, plugin lists | Engine to UI | After every command | Whole state once, then only changed clips, by revision number (D-032) |
| Meters | Engine to UI | At most 60 per second | Small binary payload, all meters in one message |
| Playhead | Engine to UI | About 30 per second | Position plus timestamp. The UI interpolates every frame. |
| Waveform peaks | Engine to UI | Once per file, and again when the file changed on disk or the project or its rate is another | `audio.peaks`: loudest sample per 256 frames, one byte each, base64. Computed at import, cached in `cache/peaks/`. One resolution is enough so far (0.4 s and 150 KB for 10 minutes) |
| Audio samples | Never crosses | | Audio stays in the engine |

Rules:

- The engine is the single source of truth. The UI holds a read-only mirror.
- Commands go one at a time, in the order issued (`app/src/engine.ts`). The window runs them off
  its main thread, so a slow command never freezes painting. Beside that queue go only the system's
  pickers, `plugin.scan` and `plugin.folder`, `audio.devices --probe`, `audio.import`, `audio.peaks`
  (one after the other), `report` and `mark` (`ask`), and an export's progress and Cancel (`progress`):
  none of them may wait for the command before. So any other command can overtake them, opening another
  project too: what `audio.import` and `audio.peaks` have read by then is dropped (`Engine::wants`), and
  waveforms still waiting for their turn are not asked for (`wave.ts`).
- Undo and redo live in the engine, as a command history over the project model.
- Command and event types are defined once in Rust and the TypeScript types are generated from
  them, so the two sides cannot drift. **(unverified: the exact tooling)**
- The timeline, piano roll and meters are drawn on a canvas. They are never built from page
  elements. A few thousand clips as page elements will crawl.
- High-rate updates bypass the UI framework and write straight to the canvas.

## Audio path

- **Processing format:** 32-bit float, stereo, at the project sample rate. Proposed, see decision D-013.
- **One render function.** Live playback and offline export run the same graph code. Export is
  that function called in a loop writing to a file. This is what makes export results trustworthy.
  Built for audio clips (2026-11-22, `crucible-engine/src/audio.rs`): `render` mixes one block
  and gets each clip's samples through a callback. Export's callback reads the files, streaming;
  playback's will read buffers a disk thread keeps full, because the audio thread may not touch
  files. Gain, balance pan (D-030), mute, solo and master are applied; MIDI is silent until M3.
- **Sample rate:** each project has one rate. The device is opened at that rate. If a device
  cannot do it, the engine converts at the device boundary only and shows a visible warning.
- **Buffer size:** a per-machine setting, never stored in the project.
- **Latency compensation:** plugins report their delay. The engine delays the other tracks to
  match. Recording is offset by the driver's reported input and output latency.

Graph for version 1, deliberately fixed and simple:

```
audio clips  ----+
                 +--> track inserts --> gain, pan, mute, solo --+
instrument  -----+                                              +--> master inserts --> output
  ^                                                             |
  MIDI clips and live MIDI                    other tracks -----+
```

No sends or buses in version 1.

## Plugin hosting

- **Format:** VST3 only for version 1.
- **First candidate library:** `vst3-host`, an MIT Rust crate. Its own docs say third-party
  plugins are exercised mainly on macOS, that Windows is tested only with a bundled test synth,
  and that its crash-isolation helper has not been run on Windows. So M0 is the real test.
- **Fallback:** the lower-level `vst3` bindings crate with our own host layer, written against
  Steinberg's SDK. The SDK has been MIT-licensed since version 3.8 and includes hosting examples.
- **Plugin identity:** a project stores each plugin's class ID, name, vendor and version. Never
  a file path. Each machine resolves the ID through its own scan cache.
- **Plugin state:** both state blobs, component and controller, are saved as binary files in the
  project folder. A missing plugin loads as a placeholder that keeps its blobs untouched.
- **Editor windows:** always floating top-level native windows owned by the main window. Never
  embedded in the web view. Created and serviced on the main thread.
- **Offline render:** plugins are told the render is offline so sample-based instruments load
  everything before producing sound.
- **Scanning:** each bundle is probed by a child copy of our own executable with a timeout. See D-019.
- **Processor and editor split:** vst3-host's convenient playback path locks the plugin inside
  the audio callback, and its lock-free runner takes the plugin away from the editor. The engine
  must keep the processor side on the audio thread and the editor side on the main thread
  separately. Design this before M2. The M0 spike uses the locking path and accepts the risk.
- **Built 2026-11-27 (D-044):** the catalog and scan (`catalog.rs`), one plugin in two halves
  (`instance.rs`: control on the main thread, sound on the audio thread, one lock between them,
  as vst3-host keeps them), instruments mixed in the device callback (`play.rs`, `Stage`), the
  device kept open while an instrument is loaded, keyboards through `crucible-midi-io::connect`.
  The processor and editor split above is still to do; until then the lock's cost is counted.
- **Crash safety, version 1:** plugins run in-process. A plugin crash can take the app down, so
  the defence is frequent autosave plus the crash journal in the project store. Out-of-process
  hosting is revisited after M3. It costs latency and a great deal of complexity. A plugin that took
  Crucible down is left out the next time (E4020, 2026-12-28), so the project always opens.
- **A plugin that hangs in its sound** (2026-12-28) keeps the audio thread it was called on, and the lock,
  for good. The main thread waits for one that is at a block for two seconds, then says that it is busy; a
  sampler that loads a big sound can be. After ten seconds in one block it counts as hung: saving,
  exporting, removing and closing say so (`HANGS` in `instance.rs`) and go on without it, with the settings
  that were last saved. Removing and exporting cannot be asked for again as saving can, so they wait those
  ten seconds, on the engine's thread (`wait_out`). While the main thread wants a plugin the audio half
  keeps out (`KeepOut`), so one that is merely too slow can still be saved and its window closed.
  Whether a plugin's window is open is noted (`Instance::shown`), so `instrument.status`, asked ten times
  a second, never waits for the main thread: a message box that a plugin has open there held up Stop.
- **A plugin's file stays loaded** until the program ends (`module_loader.rs`, 2026-12-28): threads of its
  own may outlive it. What it holds in memory is given back when it is taken down; its file can only be
  replaced by an installer once Crucible is closed.

Known facts about the reference plugins:

- Omnisphere and Keyscape load multi-gigabyte sample libraries on their own threads.
- Their saved state refers to sounds in the Spectrasonics library folder. The same library must
  be installed on every machine, or recall will fail no matter what the DAW does.
- Authorisation is handled by Spectrasonics inside the plugin. The host is not involved.

## Project store

A project is one file (D-046, 2026-11-28). Its audio files are used where they are, never copied
in (D-049, 2026-11-29), as Reaper does.

```
MySong/
  MySong.crucible       the project: human-readable JSON with a format number, and each plugin's
                        settings inside it (base64). The file's name is the project's name.
```

A clip, and an IR Reverb, name their file by its full path. In the project file a file inside
the project's folder is written relative to it with `/` (`takes/take 1.wav`), so the folder
copied whole opens whole on another PC; any other file is written in full. A file is in that folder
whichever way it was reached: other capitals, a link, a share with and without a letter. A missing file is
named on open (E5018), drawn red and silent, refused by an export, and found again with
`audio.locate` (a double-click on the clip): the other missing files that moved along with it are
found by their place, never by name alone. So are those that went along when the project's folder was
renamed while it was open, at the save into it and when a crash is recovered there: same place in the
folder, same length and rate. Save as with `--copy-audio` copies the files into
the project's folder and uses the copies, for taking a project to another PC; it says how far it is and
can be stopped between two files, and then nothing was saved. A file in the system's
temporary folder (dragged out of an archive or a mail) is copied at import, as it will be gone; one
that is refused is not. A copy made for the question about its rate stays if the answer is no.

Working files are out of sight in the per-user folder, `projects/<key of the file's path>/`:
`journal.log` (commands since the last save, and a take that is running, for crash recovery),
`peaks/` (waveform outlines, rebuilt when missing) and `versions/` (what the project's file held
before its last ten saves, and one a day for two weeks: `project.versions`, which also lists those of a
project whose file is damaged or gone; the window offers them then). Closed with nothing unsaved, the
journal is emptied: an edit and its undo are no crash. Its first line
says which version of the project's file it was begun for, also when there is no change in it. By that a
project that was moved or renamed in Explorer, or has another drive letter, finds its journal and its
older versions again. Nobody can tell a moved project from a copy whose original is out of reach, so
unless both paths lead to the same file the journal is copied, not moved, and it is said where the changes
were made. Losing that folder loses nothing that was saved.

The plugins' settings are held in memory between the file and the plugins; those a plugin refuses, or of
one that is not installed, are saved again as they are.

A project that was never saved has a folder of its own under `unsaved/` (D-042), made with its first
change: its journal, the project it began as if that was not an empty one, and files it brought along.
A crash, or Windows restarting, leaves it there, and `project.unsaved` offers it at the next start. Opened
with `project.recover`, it still stays there until it is saved or dropped. The first save brings the files
in it along, also those that only undo, redo or the clipboard still use, and then the folder goes.

A project opened out of the system's temporary folder (a double-click inside a ZIP file or a mail) is such a
project too: a copy, not saved yet, so Save asks where to and a crash loses nothing. A save into that
folder, when somebody names it, is made and said; from then on that file opens like any other, with what a
crash left and its older versions, and it is said again (`crucible_project::is_known`: it has a journal).

Before format 8 the folder held `project.json`, `journal.log`, `plugin-state/` and `cache/`.
Such a folder still opens; its first save writes the one file and moves the old files into
`before one-file projects/` there. Nothing is deleted.

- Saving is atomic: write a temporary file, flush it to disk, then rename it over the old one. What
  another program holds for a moment (a sync program, a virus scanner) is waited for, two seconds at
  most. All writes that somebody would miss go through `crucible_diagnostics::files`, where the tests
  make each of them fail in turn.
- Files are read beside the engine where it can take long (`Engine::ahead`: outlines and imports), so
  that Play and Stop never wait for a file that is only online.
- Nothing machine-specific goes in here. No device names, buffer sizes, plugin paths or window positions.
  The one exception, accepted with D-049: an audio file outside the project's folder is named by
  its full path on this PC (Save as with copying makes a project free of them).
- Machine settings live in the per-user application data folder, and so does the list of songs opened before
  (`recent.json`, `recent.rs`). That list is kept only for the window: the command line and the tests have none.
- The project format is 12 since 2026-12-29: a clip may say `mute` (D-067). A file from before opens as ever; an
  older Crucible refuses a newer file rather than play a clip that should be silent.
- Imported audio is used where it is, never copied or changed (D-049). WAV and AIFF at the project's
  rate stream from disk; MP3, FLAC, M4A, OGG and other rates play from memory (D-039, D-066). `formats.rs` holds
  which endings there are, and says by a file's first bytes who reads it: `wav.rs` or symphonia, with `mp4.rs`
  for what an M4A says about itself and `ogg.rs`, which checks every page of an OGG and hands on the good ones.
- MIDI files are read once (`smf.rs`) and become ordinary clips; the song does not name the file.

## Candidate crates

All are candidates. Before adopting any, check its licence, last release date and Windows support.
Record the outcome in `08-decisions.md`.

| Need | Candidate | Notes |
|---|---|---|
| Audio devices | `cpal` 0.18 | ASIO support is behind a build feature that needs the ASIO SDK and LLVM. Its WASAPI path is shared mode only (verified 2026-11-20). In use for device listing. |
| WASAPI exclusive mode | `wasapi` | Needed, since cpal cannot do exclusive mode. Lives behind our own trait. **(unverified: licence and maintenance)** |
| MIDI devices | `midir` | Cross-platform. |
| VST3 hosting | `vst3-host`, then `vst3` | See above. |
| Lock-free queues | `rtrb` | For audio-thread messaging. |
| Allocation detector | `assert_no_alloc` | Debug builds only. |
| WAV write | `hound` | Stops at 4 GB per file (T7). Reading is Crucible's own since D-061: `crucible-engine/src/wav.rs` |
| Decoding other formats | `symphonia` | For import: MP3, FLAC, M4A (AAC, Apple Lossless), OGG Vorbis. |
| FLAC encoding | `flacenc` or a libFLAC binding | **(unverified: which is better maintained)** |
| Sample-rate conversion | `rubato` | `..\music-editor` uses soxr instead. Compare quality before choosing. |
| Loudness metering | `ebur128` | Already used in `..\music-editor`. |
| Built-in effects | reuse `..\music-editor\src\dsp` | Dzyan's own MIT code: EQ, dynamics, reverb, delay. |
| Type generation for the bridge | `tauri-specta` or `ts-rs` | **(unverified)** |

Front end, proposed in decision D-015: TypeScript, React, Vite, Tailwind, Radix primitives for
menus and dialogs, a small state store, and the Canvas 2D API. WebGL only if the M1 stress test demands it.

## Known hard problems

These are where the time will go. None is a surprise.

| Problem | Why it is hard | Plan |
|---|---|---|
| Plugin windows and the main thread | Windows must be created and pumped on the main thread, which Tauri owns. A public write-up reports crashes on every attempt until this was done right. | Use Tauri's run-on-main-thread hook. Service plugin windows from the main event loop. Prove it in M0 and again in M1. |
| Creating windows from a command handler | Tauri's docs say creating a window from a synchronous command deadlocks on Windows. | Create windows only from async commands or from the main-thread hook. |
| Keyboard focus | When a plugin window has focus, the space bar should still start and stop playback. | Keys that reach the plugin's outer window go to the page (built 2026-12-28; docs/12, P14). Test with Omnisphere's patch browser, which wants typing. |
| Plugins that deviate from the spec | Closed binaries, no source. | Test against the reference plugins early and often. Keep a compatibility table in `07-hardware-and-testing.md`. |
| Glitch-free audio under load | Sample-streaming instruments spike CPU and disk. | Overrun counter, per-machine buffer size, and a "freeze track to audio" feature later. |
| Canvas timeline speed | Depends entirely on how it is coded. | M1 stress prototype with thousands of clips before any real UI is built. |
| Three audio drivers | ASIO, exclusive mode and three different devices. | One trait, one test checklist per machine. |
| Machine-untestable behaviour | A model cannot hear or see the plugin. | See the testing strategy in `07-hardware-and-testing.md`. |

## Platform notes

- Everything in "Engine", "The bridge", "Project store" and the front end is platform-neutral by design.
- Audio and MIDI device code is Windows-specific today and sits in the two seam crates.
- VST3 hosting is mostly portable. Three parts are not: locating plugin folders, loading the
  plugin module, and the editor window. All three sit in `crucible-plugin-host` behind small functions.
- Path handling: always use relative paths with forward slashes inside `project.json`. Never
  store a drive letter. File names must be valid on all three systems.
- The full ledger is `03-platform-notes.md`.
