# Test steps: hearing the guitar through a track (D-057)

About five minutes, on the home desktop. Needs 0.0.11.

## Setup

| Item | Value |
|---|---|
| Build | 0.0.11, `Crucible_0.0.11_x64_en-US.msi` (GitHub, pre-release), installed over any older one |
| Machine | Home desktop, UMC202HD, headphones |
| Driver | Settings, Audio: ASIO (the UMC's driver) for the shortest delay |
| Before starting | Guitar in input 1 with the UMC's INST switch on; **Direct Monitor off** on the UMC |

## What a machine verified (dev laptop)

| # | Check | Result |
|---|---|---|
| 1 | One input is heard on both sides, sample for sample as it came in, in the same buffer (the ASIO way); then the track's pan, input 2 and mute work; turned off, nothing is heard and nothing is kept | Pass |
| 2 | Shared mode: the input keeps one steady delay with a different buffer size from the output; starved it is silent and counted; flooded it drops the oldest and counts it | Pass |
| 3 | A 24-bit input comes in and goes out again with the same bits | Pass |
| 4 | Window test, 142 checks: an audio track has "In 1" and a headphones button; the button lights and the engine hears the track; the menu chooses input 2; the button turns it off | Pass |
| 5 | On the laptop the headset's microphone opened in shared mode beside the headset's speaker, matched by name | Seen in the log |

Not verified: an ASIO input on real hardware, anything by ear, the delay you feel.

## Steps

| # | Step | Expected | Pass / Fail | What actually happened |
|---|---|---|---|---|
| 1 | Add an audio track (+ Audio). Click its headphones button | The button lights. You hear the guitar in both ears, in the middle | | |
| 2 | Play a few notes and listen for delay | It feels immediate, as with Direct Monitor. Note the buffer size in Settings, Audio | | |
| 3 | Drag the track's fader and pan while playing guitar | The level and side follow, smoothly | | |
| 4 | Add Reverb or Echo to the track (FX) | The guitar has the effect | | |
| 5 | Import a song on another track, press Play, play along | Song and guitar together; no dropouts in the top bar | | |
| 6 | Turn the headphones button off | The guitar is silent through Crucible | | |
| 7 | Click "In 1" and choose Input 2, with nothing in input 2 | Silence; back to Input 1 and the guitar returns | | |

## When a step fails

Press F9 in the window at the moment it goes wrong and type what you noticed. Afterwards:
Settings, Diagnostics, Create report file, and send the file it names.
