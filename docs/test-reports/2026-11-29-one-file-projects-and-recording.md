# Test steps: one-file projects and recording the keyboard (0.0.6)

For D-046 and D-047. About fifteen minutes. Do it before `2026-11-28-marking-fades-mp3.md`.

## Setup

| Item | Value |
|---|---|
| Build | 0.0.6, `Crucible_0.0.6_x64_en-US.msi`, installed over 0.0.5 |
| Machine | Home desktop: UMC202HD (ASIO chosen in Settings, Audio), Axiom 61, Keyscape |
| Before starting | **Close Reaper.** Make a copy of one existing project folder on `A:\` first: 0.0.6 changes how a project is stored, and 0.0.5 cannot open what 0.0.6 saves |

## What a machine verified (dev laptop)

| # | Check | Result |
|---|---|---|
| 1 | A saved project is one `<Name>.crucible` file with an `audio` folder; nothing else appears in its folder, also after unsaved changes | Pass (unit and GUI tests) |
| 2 | Plugin settings are inside the file, byte for byte, and come back on open; a missing plugin's settings survive a save | Pass (unit test, test instrument) |
| 3 | Renaming the file renames the project; renaming the project moves the file at the next save | Pass (unit test) |
| 4 | A folder from before 0.0.6 opens, unsaved changes in its old journal included; its first save moves the old files into `before one-file projects`, deleting nothing | Pass (unit test) |
| 5 | Crash recovery still works with the journal out of the project's folder | Pass (unit test) |
| 6 | Started with a project file as its argument, the window opens it | Pass (GUI test) |
| 7 | The installer registers `.crucible` with Crucible and its icon | Read in the installer's tables; **never installed** |
| 8 | Record takes the keys played, with the sustain pedal, to the tick where each sounded; Stop makes one clip, one undo step; played back it is the sound that was heard, sample for sample | Pass (unit test, test instrument) |
| 9 | The Record button starts playback and a take, counts keys, and Stop puts the clip on the timeline | Pass (GUI test) |

Not verified: a double-click in Explorer, the icon, anything with Keyscape, the Axiom's pedal, how a take feels and sounds, saving on the `A:\` share with the new layout.

## Steps

| # | Do this | Expect | Result |
|---|---|---|---|
| 1 | Open the copy of an old project (Open, Browse, pick its `project.json`) | It opens as before | |
| 2 | Ctrl+S, then look at the folder in Explorer | `<Name>.crucible`, `audio`, and `before one-file projects` holding the old files. Nothing else | |
| 3 | Close Crucible. Double-click the `.crucible` file | Crucible starts with that project. The file has Crucible's icon, not a blank one | |
| 4 | New project, add Keyscape, Save as "Test Take" on `A:\`; save twice more | No error on the share; the folder holds only `Test Take.crucible` (no `audio` until audio is imported) | |
| 5 | Press Record (the red button, or R). Play a few bars with the sustain pedal. Press Space | A red band grows while you play; on Stop a clip named "Take 1" appears with your notes | |
| 6 | Home, Space | It plays back as you played it. Listen for timing: does it feel like what you played? Note the driver and buffer shown in the top bar | |
| 7 | Ctrl+Z | The whole take is gone in one step. Ctrl+Shift+Z brings it back | |
| 8 | Record again from the middle of the song, past the end | Recording does not stop at the song's end; the new clip overlaps or follows the first | |
| 9 | Use the pitch wheel while recording | The take says some messages were not recorded (wheel and bend are not kept yet) | |
| 10 | Ctrl+S, close, reopen by double-click | Keyscape comes back with the same sound; the takes are there | |

## Notes from Dzyan

