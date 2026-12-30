# Test steps: one kind of track, the wrench, errors in the console (D-060, D-058 change)

About five minutes, on the home desktop. Needs 0.0.14.

## Setup

| Item | Value |
|---|---|
| Build | 0.0.14, installed over the one before |
| Machine | Home desktop, UMC202HD, headphones, guitar in input 1 (INST on), Axiom 61, **Direct Monitor off** |
| Project | A new one at 48 kHz (the default) |

Projects saved by this build cannot be opened by 0.0.13 or older (project format 11).

## What a machine verified (dev laptop)

| # | Check | Result |
|---|---|---|
| 1 | One track holds an audio clip and a MIDI clip and hears an input; saved, opened and exported the same; an older project's track kinds are read and forgotten | Pass |
| 2 | Window test, 158 checks: every track's wrench offers Browse for audio, the inputs and the instruments as one list; Browse from it puts files end to end; an instrument picked from the wrench loads on an input track that keeps hearing its input; the input menu has no "No input"; "Remove input" leaves a plain track; Settings, Audio shows Mode: Exclusive / Shared with tooltips | Pass |
| 3 | An input that cannot be heard puts one red line in the console and a count on the Console tab, turns the input button red, and shows no message over the window | Pass |

Not verified: anything by ear, Keyscape or Omnisphere in the wrench's list, the UMC's ASIO input.

## Steps

| # | Step | Expected | Pass / Fail | What actually happened |
|---|---|---|---|---|
| 1 | Settings, Audio: hover **Exclusive** and **Shared** | Each says what it means. Choose Exclusive; the line under it names the UMC ASIO Driver | By machine 2026-12-28: pass, but for the UMC's name | |
| 2 | Click **+ Input** | A track hearing input 1 ("In 1"), guitar in both ears. No "+ Add audio" in its lane | | |
| 3 | Click "In 1" | Input 1, Input 2, Inputs 1-2, each with a small level bar; the current one ticked; no "No input" | | |
| 4 | Click the track's **wrench** | Browse for audio, Input, Remove input, Instrument: the first eight, those used last on top (Keyscape among them, or behind More instruments) | | |
| 5 | In the wrench, pick **Keyscape** (or More instruments, then Keyscape) | Keyscape loads on the same track and its window opens; the track shows "Keyscape" and a keyboard button; the guitar is still heard; the Axiom plays Keyscape | | |
| 6 | Wrench, **Browse for audio**, pick a file; do it again | Each file lands after the last clip on that track | | |
| 7 | Settings, Audio: choose **Shared**, then switch the Device to your speakers and back | No error boxes over the window. If an input cannot be heard, the "In 1" button turns red and the Console tab shows a red count; the Console says why | By machine 2026-12-28: pass on the laptop's 3 outputs; the UMC: his | |
| 8 | Wrench, **Remove input**; then right-click the track | The guitar stops; the right-click menu has the same lines as the wrench plus Rename, Move, Effects, Remove track | By machine 2026-12-28: pass | |
| 9 | Project menu (the name, top left): **Browse for audio…** | Adds a file to the selected track after its last clip | By machine 2026-12-28: pass | |

## When a step fails

Press F9 in the window at the moment it goes wrong and type what you noticed. Afterwards:
Settings, Diagnostics, Create report file, and send the file it names.
