# Test steps: small menus, Browse everywhere, hard to break, names on the tracks (D-061)

About ten minutes, on the home desktop. Needs 0.0.14.
Do `2026-12-05-one-kind-of-track.md` first: it covers the wrench and the inputs.

## Setup

| Item | Value |
|---|---|
| Build | 0.0.14, installed over the one before |
| Machine | Home desktop, UMC202HD, headphones, guitar in input 1, Axiom 61, Keyscape |
| Project | A copy of one you do not mind losing, with a few clips and Keyscape on a track |

## What a machine verified (dev laptop)

| # | Check | Result |
|---|---|---|
| 1 | Unit tests after the review's fixes (diagnostics, dsp, engine) | 159 of 159 |
| 2 | Engine random commands, seeds 1 to 24, at rest and while playing | Pass |
| 3 | Window test (`tools/gui-test.ts`) | 200 of 201; the failure was the test's own (fixed, not re-run) |
| 4 | Random hand on the window (`tools/gui-chaos.ts`), seed 401, 2 minutes | 700 acts, nothing broke |

Not verified: anything by ear, any ASIO driver's input names, Keyscape or Omnisphere, a real
interface being unplugged in the middle of an export or a take.

## Steps

| # | Step | Expected | Pass / Fail | What actually happened |
|---|---|---|---|---|
| 1 | Open the wrench menu, the project menu, a right-click menu | Small enough now? | | |
| 2 | **Save as** and **Export**: click **Browse** in each | Windows' own window each time. Save as: the folder you choose comes back into "Save in". Export: the folder and the file name come back | | |
| 3 | Click **In 1** on a track and play the guitar | The bar beside Input 1 moves. Then type `input.status` in the Console and **write down the line "The driver calls its inputs: ..."**. ("mono: both ears" in the menu is Crucible's own text: the driver gave only a number) | | |
| 4 | Look at the Keyscape track, then choose another patch in Keyscape and press **Ctrl+S** | Does the patch's name stand after "Keyscape" on the track? Most likely not: then run the command below (it reads what Ctrl+S saved) | | |
| 4b | Pull the UMC's USB cable out while a key is held, wait, plug it back in | No note hangs; within a few seconds the instrument and the guitar are heard again by themselves | | |
| 5 | Drag a clip about while the song plays; press **Space** in the middle of it; press **Escape** before letting go | It stops and starts; Escape puts the clip back; no click or stuck note | By machine 2026-12-28: pass. Clicks: his ears | |
| 6 | Hold **Space** for two seconds; press **Ctrl+D** a few times fast; Ctrl+Z all of it | Starts once; copies end to end; undo takes them back one by one | By machine 2026-12-28: pass | |
| 7 | Export a long song as MP3, then **Cancel** half-way; export again over an old file | A percentage; no file left; it asks before replacing | By machine 2026-12-28: pass | |
| 8 | Record from the Axiom; meanwhile click the ruler and change the tempo | The take goes on; it says "Not while recording"; Stop makes a clip where you played | By machine 2026-12-28: pass, with the test instrument | |
| 9 | Double-click the project's file while it is open in Crucible | Crucible's window comes to the front and says it is open already (0.0.14: a second window says so) | By machine 2026-12-28: pass | |
| 10 | Whatever you can think of to break it | F9 when something is odd | | |

For step 4, in PowerShell (it only reads):

```powershell
Get-ChildItem "$env:LOCALAPPDATA\Crucible\projects\*\plugin-state\*.vststate" | ForEach-Object { $_.FullName; $t = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($_.FullName)); [regex]::Matches($t, '<ENTRYDESCR[^>]{0,300}').Value }
```

If the patch's name is in what it prints, Crucible could show it, but only with code made for that
one maker (Q28). Without it there is nothing to read.

## When a step fails

Press F9 in the window at the moment it goes wrong and type what you noticed. Afterwards:
Settings, Diagnostics, Create report file, and send the file it names.
