# Test steps: input tracks, the plain driver choice, unplugging (D-057 changes, D-058)

About five minutes, on the home desktop. Needs 0.0.12.

## Setup

| Item | Value |
|---|---|
| Build | 0.0.12, `Crucible_0.0.12_x64_en-US.msi` (GitHub, pre-release), installed over 0.0.11 |
| Machine | Home desktop, UMC202HD, headphones, guitar in input 1 (INST on), **Direct Monitor off** |
| Project | A new one at 48 kHz (the default) |

## What a machine verified (dev laptop)

| # | Check | Result |
|---|---|---|
| 1 | "+ Input" adds an audio track that hears input 1 at once, with no other click; "No input" stops it; undo brings it back; an instrument track takes no input | Pass |
| 2 | An input is heard in both ears sample for sample with no delay (the ASIO way); a steady delay in shared mode | Pass |
| 3 | Window test, 144 checks: the add buttons are Audio, Input, Instrument; the input menu offers No input, each input (mono: both ears) and pairs (stereo); Settings, Audio offers "Quiet while Crucible plays" or "Keep playing" | Pass |
| 4 | An unplugged device's error is said in words, the raw error kept | Pass |

Not verified: unplugging a real device, an ASIO input, anything by ear.

## Steps

| # | Step | Expected | Pass / Fail | What actually happened |
|---|---|---|---|---|
| 1 | Settings, Audio: Device = the UMC, Other programs = **Quiet while Crucible plays**, Buffer 64 or 128 | The line under it says it uses the UMC ASIO Driver | | |
| 2 | Click **+ Input** | A track "Input 1" with a lit "In 1" button. You hear the guitar in both ears at once, at 48 kHz, no other click | | |
| 3 | Play a few notes | It feels immediate, like Direct Monitor | | |
| 4 | Click "In 1" and choose "Inputs 1-2 (stereo: 1 left, 2 right)" | The guitar in the left ear only (nothing is in input 2). Back to "Input 1": both ears | | |
| 5 | Choose "No input" | The guitar is silent through Crucible | | |
| 6 | Choose Input 1 again, press Play, then pull the UMC's USB cable | Playback stops by itself with a message saying the device went away. No stuck play button | | |
| 7 | Plug it back in, wait a few seconds | The guitar is heard again without touching anything; Play works | | |

## When a step fails

Press F9 in the window at the moment it goes wrong and type what you noticed. Afterwards:
Settings, Diagnostics, Create report file, and send the file it names.
