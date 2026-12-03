# Review 2026-12-03: sound transparency, real-time safety, Carmack principles

Asked by Dzyan after a long discussion of sample rates and quality: check that nothing in import,
mixing, playback or export changes the audio, and that the code follows Carmack's principles
(inlined straight-line code, functional style, static analysis, plain data, measured budgets,
loud failures, determinism). Three parts: the signal path (Claude, by reading and measuring), the
audio threads and the code quality (two read-only agents, their main claims checked in the code).

## Fixed in this review (committed with list A, 2026-12-03)

| # | What | Evidence |
|---|---|---|
| F1 | The rate converter dulled the top octave going down a lot: 192 to 48 kHz lost 2 dB at 18 kHz, 6.4 at 19, 15 at 20; 96 to 48 lost 0.04 dB at 20 kHz and 50 dB at 23. Cause: `rubato::Fft::new` splits each chunk into 256-frame FFTs for a live stream's low delay. Now `new_custom` with one FFT per chunk, for import and export (`audio.rs` `resampler`) | Measured before and after: now flat to 0.001 dB up to 23 kHz for 44.1/48/96/192 in both directions, error and leftovers about -150 dB. Tests `conversion_is_flat_to_20_khz_and_removes_what_will_not_fit` and `export_from_192_khz_keeps_the_top_octave` fail on the old setting (-47.6 dB and -1.7 dB) and pass on the new |

## Checked and clean (signal path)

- WAV 8/16/24/32-bit integer and 32-bit float in, divided by a power of two: 16 and 24-bit come
  back bit-exact at the device and in a 16/24-bit export (existing null tests).
- FLAC through symphonia: integers divided by 2^(n-1), so exact. MP3: gapless (LAME tag trimmed),
  exact length (test).
- Unity: 0 dB is exactly 1.0, centre pan is (1, 1), mono goes to both sides at full level, a
  bypassed effect is not built at all. No hidden gain, limiter, clipper or normaliser anywhere
  between the clips and the device.
- Device: no resampling inside Crucible; a rate the device does not offer is refused; shared mode
  is labelled. Integer formats are exact; NaN and infinity become silence at the device.
- Export: dither only at 16-bit (TPDF, seeded, after any rate conversion, can be switched off);
  24-bit and 32-bit float exact; clipped samples counted and named (W5020), never limited.
- Clip MIDI notes reach instruments at their exact sample within a block.

## Found: needs a fix (no design question). All fixed 2026-12-03, same commit

| # | What | Where | Fix and proof |
|---|---|---|---|
| A1 | A NaN from a plugin latches in Delay (its idle test is never true for NaN) and silences the whole mix with no error; meters read 0 because `max` ignores NaN | `plugin-host/instance.rs:407`, `dsp/delay.rs:147`, `play.rs:291` | Plugin output: non-numbers zeroed, counted, logged once as W4015 (`rack.rs`). Mix: each track zeroed before its effects and at the sum (`audio.rs` `render`, `finite`). Test `a_sample_that_is_not_a_number_does_not_silence_the_mix` fails without it |
| A2 | No panic containment on audio threads: with ASIO a panic aborts the program; in exclusive mode the sound stops and nothing is reported until Stop | `wasapi_exclusive.rs:432`, asio-sys callback | `audio-io` `guarded` wraps every output callback (cpal, ASIO, exclusive): a panic is caught, reported as E2009 (stream stopped), and silence follows. Test `a_panicking_callback_is_caught_reported_and_silenced` |
| A3 | Export trusts a linked file as it is now: a file replaced by one at another rate is silently converted (breaks "no silent resampling"); a shorter one is silently cut | `audio.rs` `mixer_for` | A file whose rate changed, or that got shorter than when it was placed, is refused with E5028, for playback and export alike. Test `a_file_changed_since_it_was_placed_is_refused` |
| A4 | A failed Save as leaves the project renamed, dirty, and (with copy-audio) pointing at the copies | `lib.rs` `project_save` | `project_save` keeps a copy and puts it back if the save fails. Test `a_failed_save_as_changes_nothing` fails without it |
| A5 | `same_bytes` treats a read error as "identical", so Save as could reuse a different file | `audio.rs` `same_bytes` | A read error now means "not the same" |
| A6 | Lock-free queues and the seek hand-off use Relaxed where Release/Acquire is needed: fine on Intel, wrong on ARM (the macOS port) | `play.rs:113,129,593`, `rack.rs:159,174` | Release on publish, Acquire on read, in `Ring`, `Keys` and the seek. Not testable on Intel (Intel orders them anyway) |
| A7 | The allocation tests do not count frees, so "the audio thread never frees" is untested | `engine lib.rs:58`, `dsp tests.rs:18` | Both counters now count frees too; every existing zero-allocation test still reads 0 |
| A8 | Crash-recovery failures ignored with `let _ =` | `lib.rs:480, 712` | Re-journalling after a partial recovery, reopening the journal, and moving an old-layout journal now warn (W5024 / W5010) instead of failing silently |
| A9 | A quoted value starting with `--` (a track named "--intro") is read as an option | `command.rs:203` | The tokenizer marks quoted words (`command::Token`); a quoted word is always a value. Logs and replies re-quote them so the line reads back the same. Test `a_quoted_value_is_never_an_option` |

## Found: needs Dzyan's decision

| # | What | Recommendation |
|---|---|---|
| D1 | Audio clip positions, trims and lengths are musical ticks (960 per beat): 25 samples at 120 BPM, 150 at 20 BPM. Tempo changes re-round them and can cut a few samples off a clip's end. Recorded takes need exact sample placement | **Done 2026-12-03 (D-050)**, differently: ticks 10,000 times finer so every frame has its own, and tempo changes go through whole frames. Tests `a_clip_lands_on_its_exact_frame_at_any_tempo_and_rate` and `tempo_changes_never_lose_a_frame_of_audio` fail at 960 |
| D2 | IR Reverb refuses an impulse response at another rate, and project.rate does not check them: 48 to 96 kHz with a 48 kHz IR stops Play | **Done 2026-12-03 (D-051)**: converted with the same yes, level kept (6.03 dB louder without the correction). GUI test checks the question |
| D3 | Streaming reads only 40 ms ahead; every edit while playing reopens and re-seeks every file. Likely dropouts from a network share or spinning disk | 0.5-1 s read-ahead per streamed clip, readers kept across edits |
| D4 | No flush-to-zero on render threads (effects tails can run into slow denormals) | **Done 2026-12-03 (D-052)**: held by `render` itself for every block, and by the mixing threads. Cost stated: float samples below 1.2e-38 play as zero. Test fails without it |
| D5 | IR Reverb does its largest FFT block in one sample's work, inside the callback on instrument tracks | Spread it across the block or use a helper thread |
| D6 | Lint rules live only in STATUS ("warning-free"); no `[workspace.lints]`, no `cargo fmt` (80 lines over 180 characters); `tools/gui-test.ts` is never type-checked (95 strict errors) | Lints in `Cargo.toml`, a devtool `check`; rustfmt is a whole-repo reformat, his call |
| D7 | Budgets (1 ms edit, 8 ms frame) are never measured; each edit and each 20 Hz status poll deep-compares the whole project | **Edits done 2026-12-03** (`budget.rs`, run by hand in a release build): 200 tracks, 5,000 clips, 100,000 notes: edit 0.5 ms, undo 0.6 ms, status 0.001 ms, all within 1 ms; mixing speed with one thread and several. **Still open:** the window's 8 ms frame budget (needs a 5,000-clip project in the window test) and idle CPU |
| D8 | Dropping a file onto the timeline runs four commands from TypeScript: two undo steps, not possible from the CLI (D-022) | One engine command |
| D9 (found 2026-12-03) | IR Reverb's Normalise (on by default) evens out energy counted per sample, so the same IR is about 3 dB louder in a 96 kHz project than in a 48 kHz one, converted or native. The Web Audio standard's normalisation corrects for the rate | **Done 2026-12-03 (D-051)**: energy counted per second, reference 48 kHz. Test fails by 3.03 dB without it |
| D10 (found 2026-12-03, `12-known-daw-problems.md` R9) | Faders and pan knobs change the sound only on release, in one step: you cannot mix by ear while dragging, and a large jump can click | **Done 2026-12-03 (D-053)** for faders and pan knobs: heard while dragged with no mixer built, 5 ms glide, one undo step. Effect sliders still send on release |
| D11 (found 2026-12-03) | The mix is 32-bit float throughout; REAPER mixes in 64-bit. Inaudible (no listening evidence either way; errors sit far below 24-bit's floor), but it is the one measurable precision point where REAPER is ahead | **Done 2026-12-03 (D-054)**: the master is summed in 64-bit and rounded once. Clips, effects and plugins stay 32-bit |
| D12 (found 2026-12-03, R6) | One mixing thread renders every track: the main efficiency gap against REAPER, which renders ahead on all cores | **Partly done 2026-12-03 (D-055)**: audio tracks' effects on several cores in playback and export, bit-identical on any number of threads; 32 tracks with Reverb and Echo export 2.9 times faster. Instruments: see D13. The comparison with REAPER on his machine is still to do |
| D13 (from D12, 2026-12-03) | Instruments, and their effects, are still mixed on the device callback's one thread: the callback may not wait for another thread (the real-time rule) | His call between (a) the callback hands tracks to the mixing threads and waits, as Ardour does: an exception to that rule; (b) instruments not being played from a keyboard are mixed ahead by the feeder, as REAPER's anticipative processing does: the rule stays, plugins change threads when the keyboard button is switched. Recommendation: (b), after a test on Keyscape |

## Lower (cleanliness)

Global mutable state (`CLOSING`, plugin-window registries, the shell's statics); `&self` methods
that reset counters; `Values::get` returns 0 for a misspelt parameter; `bits` compared as a string
per sample in export; `if cfg!(test)` in production code; small forwarders and split `impl`
blocks; types in `engine.ts` copied by hand from Rust; the window shell parses some commands by
hand. Pedantic clippy: 979, mostly numeric casts. `anyhow` could go in favour of `DawError`.
Found 2026-12-03: IR Reverb's help (`crucible-dsp` KINDS) says "WAV or FLAC", but impulse responses
are read with `hound`, WAV only; the window's picker now says WAV. `PPQ` is copied by hand into
`app/src/engine.ts` and `tools/gui-test.ts`.

## Already matching the principles

One command table shared by window, CLI and journal; whole-model undo with rollback; loud
validation on load; Crucible's own maths for gain, pan and fades so every machine agrees; seeded
dither; playback equals export bit for bit (tested); allocation-free render and callback (tested);
old mixers freed off the audio thread; each dependency has a stated reason; clippy clean at default
level with two `allow`s; strict TypeScript in the window.
