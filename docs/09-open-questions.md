# 09. Open questions

Section A is for Dzyan. Section B is technical claims nobody has verified yet. Section C is
feature ideas parked so they do not leak into the code.

When something is answered, move the answer into `08-decisions.md` or the relevant doc and
strike it here with the date.

## A. Questions only Dzyan can answer

| # | Question | Why it matters | Blocks |
|---|---|---|---|
| ~~Q1~~ | ~~Exact Lynx and Behringer models?~~ Answered 2026-11-20: not needed, accept whatever drivers are installed. See D-018. | | |
| Q2 | Where does development happen: this workstation, the Lynx machine, or the laptop with the Behringer? | Sets the speed of every hardware test. See `07-hardware-and-testing.md` | M0 step B |
| Q3 | Are the other engineers on Windows or Mac? | Decides how soon the macOS port matters | Planning only |
| ~~Q4~~ | ~~ASIO licence: GPLv3, or sign Steinberg's agreement?~~ **Answered 2026-11-23: GPLv3** (D-036). The SDK is used under its GPLv3 option; nothing to sign. | | |
| ~~Q5~~ | ~~Will the project be open source, and under what licence?~~ **Answered 2026-11-23: yes, GPLv3** (D-036): "this can be totally open software". Making the repo public is still a separate ask. | | |
| Q6 | May a free VST3 instrument be installed on the dev machine for automated tests? Surge XT is the suggestion. | Lets a machine test plugin hosting without Omnisphere | Nice to have for M0 |
| Q7 | Standing approval to commit (and push to `dzykel60687/crucible`) as work proceeds? | Repo created and first pushes made 2026-11-20 at his request. Per-push asks remain until he says otherwise. | Nothing, but saves round trips |
| ~~Q11~~ | ~~Bundle the Inter typeface (OFL)?~~ **Answered 2026-11-21: yes** (D-026). | | |
| ~~Q8~~ | ~~What should the product be called?~~ **Answered 2026-11-20: Crucible** (D-023). | | |
| Q9 | Should the built-in EQ, compressor and reverb from `..\music-editor` be included, or should effects be VST3 only? **Partly answered 2026-11-23:** Dzyan wants a few very refined built-in tools, "not excessive amounts": Reverb, Delay, Echo, with reverb that is accurate and authentic (he named ReaVerb as the bar). Research: `docs/13-reverb-and-delay.md`. EQ and compressor still open. | Scope of M4 | M4 |
| Q10 | Confirm the *Proposed* decisions: D-005, D-013 to D-017, D-030 to D-034. (D-011 was replaced by D-036; the overlapping-clips part of D-031 is decided.) | So they stop being assumptions | Before M2 |
| ~~Q12~~ | ~~Overlapping clips on one track: sum them, or let the later one win?~~ **Answered 2026-11-23: both play** (summed, as built). | | |
| ~~Q13~~ | ~~Files at another sample rate: keep refusing, or convert at import?~~ **Answered 2026-11-25: offer to convert** (D-039). | | |
| Q14 | ~~Ruler in time, in bars, or a switch?~~ **Answered 2026-11-28: time** ("minutes on the staff should also not go to things like 179, remember seconds and minutes don't go past 60"). Built: the ruler reads m:ss at round steps (h:mm:ss past an hour); the grid lines stay on bars and beats for Snap. A bars switch only if he asks | | |
| Q15 | Ctrl+drag drags the view on empty space only, because on a clip it copies (D-043). Make it drag the view everywhere and move copy to another key? | He asked for Ctrl+drag; the middle button already drags from anywhere | Nothing |
| Q16 | Hold converted audio at the file's own rate and convert while playing (D-039, 2026-11-26)? About four times less memory at 192 kHz | His two songs held 1.1 GB | Nothing |
| Q17 | ~~Start instrument and VST3 hosting before M0?~~ **Answered 2026-11-27: build it** ("why can't you build the baseline MIDI and VST stuff yet?"). Built as D-044 | | |
| Q18 | ~~A project as one file?~~ **Answered 2026-11-28: yes** ("project as one crucible file"). Built as D-046: `<Name>.crucible` with `audio/` beside it. Still open from it: DAWproject (open, from Bitwig and PreSonus) for moving songs to other DAWs | | |
| Q19 | Recording. **Keyboard into a MIDI clip: built 2026-11-28 (D-047)** at his word ("add recording functionality"). **Sound from the interface (guitar, microphone): heard live since 2026-12-04 (D-057), not recorded yet.** It needs an input path for shared, exclusive and ASIO, each device's samples kept whole (Q23), and the recording lined up with what was heard, measured with a loopback cable. Next step proposed: a capture test command he runs on the UMC202HD (does the input open beside the output on ASIO; what format and delay does it report; a cable from output 1 to input 1 measures the real round trip), then the feature. Also open: ~~a metronome and count-in~~ (built 2026-12-29, D-065); pitch bend and wheel in clips | He wants to record keyboards, guitar and microphones | Keyboard: built. Sound: next, with his interface |
| Q20 | ~~MP3 export?~~ **Answered 2026-11-28: yes** ("Sure, as long as MP3 exporter is very high quality, compact and efficient"). Built: LAME, 320 kbps, best quality, D-045 | | |
| Q21 | A short fade on every cut edge, so a cut away from silence never clicks? Claude's recommendation: 5 ms, visible, removable. Asked 2026-11-28, not answered. "Keep only this one" (D-067) makes hard cuts too, at the kept clip's two edges | Priority 2 says no hidden processing; a visible fade is not hidden | Nothing |
| Q22 | More fade shapes (fast, slow, S-curve, linear) than the one smooth curve? | One shape covers clicks and song endings | Nothing |
| Q23 | Quality notes from 2026-11-28 (he asked that nothing be lost in recording or export; a Gemini conversation he pasted was checked). For recording (Q19): write the interface's samples untouched at the project rate, show an input meter so the gain knob can be set, and say plainly that a 32-bit float file does not stop clipping at a 24-bit converter (his UMC202HD is 24-bit). He added the same day: the DAW must not assume one sound card; other interfaces may deliver more than 24 bits. Output already writes every device format (16, 24 in three layouts, 32-bit integer, 32- and 64-bit float; `crucible-audio-io/convert.rs`); recording must take whatever the device delivers and keep it whole (32-bit integer devices as 32-bit integer files). The mix itself is 32-bit float: 24 bits of precision at any level, finer than any converter's real resolution; a 64-bit mix is Q24. ~~Gap: an export gave an instrument's last note a fixed 2 s to ring.~~ **Fixed 2026-11-28 at his word ("fix instrument tail"):** a whole-song export plays on until the mix has stayed under -96 dBFS for a second, 60 s at most (W5025 if still sounding then); an explicit end is obeyed as before. Playback still stops at the song's end | His goal: no detail lost at recording or export | Export fixed; recording not built |
| Q24 | A 64-bit float mix (as Reaper's default) instead of 32-bit float? It would carry a 32-bit integer interface's samples whole through the mix; costs memory and some speed; no audible difference is expected | He asked that nothing be assumed about the interface | Nothing |
| Q25 | ~~Link imported files where they are?~~ **Answered 2026-11-29: yes** ("Yes to 1 and 2"). Built as D-049. Asked: link imported files where they are, as Reaper does, instead of copying them into the project's `audio` folder (asked 2026-11-29: "they don't copy it again to an internal folder")? Claude's proposal: link in place; recordings go into the project's folder; Save as offers "Copy all media into the project folder" for moving a project to another PC; a missing file on open is named, with a way to point at it. Cost of linking: a project made from files in one PC's Downloads opens on another PC with those clips missing | He keeps projects on a share and moves between PCs | Nothing |
| Q26 | Mix a whole track in the device's callback when it is heard live (an input, a keyboard) and also plays audio clips, so its effects run as one copy instead of two (D-060's known limit, also D-057's)? Needs the clips' audio in memory, as the callback cannot read files | Linear effects (EQ, reverb, delay) sound the same either way; a saturating effect does not | Nothing |
| Q27 | His own name for an input ("Guitar"), kept per device on this PC and shown wherever the input is? It would answer "what is plugged in" where no driver can | He asked for the physical input's name (2026-12-22); the UMC202HD most likely only says "In 1" and "In 2" (D-061) | Nothing |
| Q28 | Read a patch's name out of an instrument's saved settings, where the plugin does not publish it? Omnisphere and Keyscape most likely keep it there as the maker's own XML. It would be made for one maker, which he ruled out ("Needs to be ... VST agnostic"), unless he wants the exception. First: his check with the command in the test sheet, whether the name is there at all | He asked for "the selected sample on Omnisphere/Keyscape" | Nothing |
| Q29 | A small picture of the instrument's window when the mouse rests on its name: taken when the window closes, so it may be old. Works for every plugin whatever it publishes | The same wish; the one way that suits any plugin | Nothing |
| Q30 | Keep a crash journal for a project that was never saved, and for changes made inside a plugin's own window? The first half is built (2026-12-28): the journal starts with the first change, and a project left behind is offered at the next start. Open: a plugin's settings are kept at each save only | Found while breaking things (D-061): a crash before the first save loses everything | Nothing |
| Q31 | ~~Metronome, one bar of count-in, and a loop over the marked part?~~ **Answered 2026-12-29: yes.** Built as D-065. *Still open:* the twelve points listed there | They are the places where he may want it otherwise | Nothing |
| Q32 | ~~Piano roll: several notes at once, zoom and scroll, notes that are heard?~~ **Answered 2026-12-29: yes.** Built as D-064 | | |
| Q33 | ~~Way back to one's files: recent projects in the project menu; "Show in Explorer" after an export, for the project and for a clip?~~ **Answered 2026-12-29: yes.** Built as D-066 | | |
| Q34 | ~~More files: M4A, AIFF, OGG? And MIDI files, one clip per track?~~ **Answered 2026-12-29: yes** (OGG in so many words). Built as D-066. *Still open:* Opus, which many phone voice messages are, needs one more crate (`symphonia-opus`, MPL-2.0, all Rust, new and by one author): his word and a trial first | Such a file is refused, with the reason | Nothing |
| Q35 | ~~Mute a single clip, and after a second take over a first one offer "keep only this one"?~~ **Answered 2026-12-29: yes.** Built as D-067 | | |
| Q36 | Duplicate a track (with or without its clips), with its effects and its instrument's present sound? | Basic elsewhere; also the way to copy effects | Nothing |
| Q37 | Normalise a quiet clip (its gain, never the file), and a sentence after an export that is far below full level? | "Why is my export so quiet" is on every forum | Nothing |
| Q38 | A volume line on a track (automation of volume only): in or out of version 1? | Expected by many, clutter to some; no document says | Nothing yet |
| Q39 | Play instruments from the computer's keyboard while a switch is on? | R, M, S, B, L and C are shortcuts today | Playing without a MIDI keyboard |
| Q40 | Should the notes that are heard on a click in the piano roll get a switch? | They always sound now, except during a take (D-064). A switch would be one more thing in the bar. Annoying while a song plays, or welcome? | Nothing |

## B. Unverified technical claims

Each of these is written into the design from memory or from one source. Check it the first
time the code touches it. Do not build far on any of them unchecked.

| # | Claim | How to check | If false |
|---|---|---|---|
| T1 | `cpal` can open ASIO devices on Windows through its build feature. | Build it with the ASIO SDK and list devices on a machine with an ASIO driver. | Use a dedicated ASIO binding behind the same trait. |
| T2 | **Verified true 2026-11-20.** cpal 0.18.2 hard-codes WASAPI shared mode. Exclusive mode needs its own module. | Done: read `src/host/wasapi/device.rs`. | |
| T3 | `vst3-host` loads third-party plugins on Windows and can open their editors. **Partly checked 2026-11-20:** it fails cleanly on broken bundles. No real plugin tried yet. | M0 step B checklist. | Fall back to the `vst3` bindings and write the host layer. |
| T4 | Omnisphere and Keyscape work in a host that follows the VST3 spec plainly, with no special handling. | M0. | Record the quirks. Compare against how open-source hosts handle them, without copying code. |
| T5 | Tauri allows native windows to be created and serviced on its main thread alongside the web view. | M1. One public write-up says yes. | Host plugin windows from a helper process. |
| T6 | Tauri 2 can send raw binary payloads and typed commands with generated TypeScript types. | Read the current Tauri 2 docs. | Fall back to JSON with hand-written types. Meters may need batching. |
| T7 | **Answered false 2026-11-21:** `hound` stops at 4 GiB, about 4.1 hours of 24-bit stereo at 48 kHz (`12-known-daw-problems.md` F3). Reading larger ones works since 2026-12-22 (`wav.rs`, RF64); writing does not. | | Write RF64 that falls back to plain WAV below 4 GB, behind one small writer function. |
| T8 | A pure-Rust FLAC encoder is good enough. | Compare output against the reference encoder. | Bind the reference library. |
| T9 | `rubato` matches soxr for conversion quality. | Measure both. `..\music-editor` already uses soxr. | Use soxr. |
| T10 | A Windows-installed WebView2 is present on all three test machines. | Check each. It ships with Windows 11 and with updated Windows 10. | Bundle the installer bootstrapper. |
| T11 | The Lynx card has a working driver for its machine's Windows version. | Dzyan checks Lynx's site once the model is known. | That machine falls back to exclusive mode. |
| T12 | macOS signing and plugin-loading entitlement details in `03-platform-notes.md`. | Check Apple's docs when the port starts. | Update the note. |
| T13 | The exclusive-mode audio thread needs the MMCSS "Pro Audio" priority to stay glitch-free under load. **Set 2026-11-21** (JUCE and Microsoft's sample both do it); `CRUCIBLE_NO_MMCSS=1` turns it off for comparison. No difference on the idle dev laptop. | Checklist step 2b on a loaded music machine. | Keep it either way; it costs nothing. |
| T14 | Omnisphere and Keyscape behave when their audio arrives in exclusive-mode block sizes (3 ms and up). | M0 step B checklist, steps 3 to 9. | Raise the default buffer. |

## C. Parked ideas

Not in scope. Listed so they are not lost and not built by accident.

- Freeze a track to audio to save CPU.
- One aux send for a shared reverb.
- CLAP plugin support.
- MP3 or other lossy export.
- Out-of-process plugin hosting.
- ~~A touch-first layout for the laptop in tablet mode.~~ Built 2026-11-21 as the Touch layout (D-028).
- An MCP server so an AI assistant can drive the DAW. At least one other Rust DAW project does this.

## Platform notes

- Q3 interacts with the ports. A Mac user among the engineers raises the priority of macOS.
  ASIO is Windows-only; its licence question (Q4) is settled by D-036.
- T10 is Windows-only. T12 is macOS-only. Every other item is platform-neutral or already
  scoped to the Windows seam.
