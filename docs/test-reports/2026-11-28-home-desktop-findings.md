# Findings: 0.0.4 on the home desktop (2026-11-28)

Dzyan's findings and what came of each. Machine: home desktop, UMC202HD (it ran in **shared**
mode, 23.4 ms buffer, in this session), M-Audio Axiom 61, Keyscape. Projects on a network share
(`A:\Production\Audio\Crucible`).

**Worked:** Keyscape loaded (0.2 s), its window opened, notes drawn in a MIDI clip played and
exported, the Axiom was found and played Keyscape. First real plugin and first real keyboard.

| # | Finding (his words, shortened) | What it was | Done |
|---|---|---|---|
| 1 | Where is Record, or its key? Wants to record and export | Not built. Asked: keyboard into MIDI first, or audio too (Q19) | Question |
| 2 | Browse on the share froze about 5 s before the folder listed | Windows' own folder dialog, on its own thread, not holding the engine. First access to a mapped drive wakes the connection. Check: Notepad's Save as on `A:\` | Nothing to fix unless Notepad is fast |
| 3 | Save as on the share: saved, but E5009 "Access is denied" on `journal.log`; then **no save worked at all** | **Bug.** Each save deleted `journal.log` while Crucible still held it open. On a network share the file then stays "delete pending" and cannot be made again, so every later save failed after writing the project. Reproduced on `\\localhost\c$` with 0.0.4 | **Fixed in 0.0.5:** the journal is emptied in place, the old handle let go first, and a journal problem can no longer fail a save that landed (it says W5024 instead). Saves after Save as also empty the old folder's journal. Unit test, and four saves in a row on `\\localhost\c$` |
| 4 | The project's icon is blank | `project.json` belongs to no program in Windows | Part of Q18 |
| 5 | Should a project be one file, like Reaper's `.rpp`? Universal format if possible | Recommendation in Q18: one `.crucible` file (readable JSON) with its own icon, audio in a folder beside it | Waiting on his yes |
| 6 | Left- and right-click on the instrument give different menus. Left-click should open it; the rest on right-click | Agreed | **Done in 0.0.5:** left-click opens the plugin's window; the track's right-click menu has everything else. GUI test checks both |
| 7 | An 8-minute song plus a few notes exported as WAV: 180 MB | Normal: 472 s x 48,000 x 2 channels x 4 bytes (32-bit float) = 181 MB. 24-bit would be 136 MB, 16-bit 91 MB. Lossless costs that | Nothing |
| 8 | 3.3 GB of memory with Keyscape and the song; removing the song did almost nothing; removing Keyscape freed it; about 400 MB left with nothing in the project | The song (MP3) held 173 MB and is let go as soon as its clip goes (measured: 264 MB to 7 MB, with an instrument loaded). About 3 GB was Keyscape's own piano samples. The window with nothing loaded uses about 35 MB, so the 400 MB left is most likely Keyscape not giving everything back when unloaded | 0.0.5 logs the process's memory before and after a plugin is destroyed. Check: the same in Reaper |
| 9 | Every track is loud next to Keyscape's default; headroom for live venues? | Answered in chat: a finished, mastered song is near full scale; Keyscape leaves headroom. Turn the song down, not everything up | Answer |
| 10 | Export peaked +1.97 dBFS | The song plus the notes went over full scale. Fine inside a 32-bit float file; a player clips it, and a 16/24-bit export would clip (W5020) | Answer |
| 11 | Peak read "1.6" with the red light on, after playing only the song (screenshot) | The song alone goes 1.6 dB over the ceiling: a loud master decoded from MP3 often peaks above 0. The readout had no plus sign, so it looked like a safe number | **Fixed after 0.0.5 (uncommitted):** over the ceiling now reads "+1.6"; the tooltip says what the number means. GUI test checks it. His fix for the song: its fader down about 3 dB |
| 12 | Wants MP3 export | Reasonable; needs the LAME encoder (LGPL) | Q20, waiting on his yes |
| 13 | The ruler's numbers (85, 89 ... 179) read as minutes past 60 | They were bar numbers (Q14) | **Fixed after 0.0.5 (uncommitted):** the ruler reads minutes and seconds, h:mm:ss past an hour, as does the position. Grid lines stay on beats for Snap. GUI test checks it |
