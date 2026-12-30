# Test steps: his own files, the piano roll, metronome and loop, takes (D-064 to D-067)

About half an hour, on the home desktop, with headphones. Needs the first version after 0.0.14. The four
sections stand on their own, so they can be done on different days.

## Setup

| Item | Value |
|---|---|
| Build | The first after 0.0.14, installed over the one before |
| Machine | Home desktop, UMC202HD (ASIO), headphones, Axiom 61, Keyscape |
| Project | A new one with Keyscape on a track, and a copy of an old song. What this version saves, 0.0.14 cannot open |
| Files | A voice memo from the iPhone, a MIDI file of a song you know, one with several parts |

## What a machine verified (dev laptop)

- The buttons, keys, menu lines and drags below, in the real window, with a test instrument; what the engine wrote
  was compared note by note.
- That a clicked note makes the instrument sound (by its level), and that none of it lands in a running take.
- The metronome and the loop's turn to the sample, and that neither is in an export or on the meters.
- Which sound is in playback and in an export with clips muted and kept, against a second mixer.
- M4A, AIFF, OGG and MIDI files made for the tests, whole and damaged.

Not verified: anything by ear, any ASIO driver, Keyscape, the Axiom, Explorer itself, a memo from a real iPhone.

## Files (D-066)

| # | Step | Expected | Pass / Fail | What actually happened |
|---|---|---|---|---|
| 1 | Drop the iPhone's voice memo (`.m4a`) on the window. (It may ask about the rate) | It sounds as it does on the phone, and from its first moment | | |
| 2 | Drop the MIDI file of the song you know on the Keyscape track | It plays at once, on the beat, with the pedal as it should be | | |
| 3 | Project menu, **New project**. Drop the MIDI file with several parts | A track for each part, the file's tempo in the top bar. The message makes clear why it is silent | | |
| 4 | Export something and click **Show in Explorer** in the message | The folder comes to the **front**, with the file marked | | |
| 5 | Save the song, make and save another, then click the name in the top bar | The first one is listed under Recent, and a click opens it. (The list begins with this version) | | |
| 6 | If you have a stick or a second drive: save a song there, open another, unplug it, click the song in the list | One box says that it is not there. The song that is open is untouched | | |

## Piano roll (D-064)

| # | Step | Expected | Pass / Fail | What actually happened |
|---|---|---|---|---|
| 7 | Record half a minute with both hands. Double-click the new clip | The roll opens with all notes, big enough to work with; a green line along its top | | |
| 8 | Click a few notes, soft and loud ones | Each is heard at once, about as long and as loud as it was played. None hangs | | |
| 9 | Drag over a few notes, then drag one of them up two semitones | All go; you hear the one you hold; the rhythm feels as before | | |
| 10 | Ctrl+Z, then Ctrl+C, click on a free place, Ctrl+V | The copies are there and keep the feel of the playing | | |
| 11 | Select one bar, Ctrl+D twice | It goes on in time, bar after bar, the clip growing with it | | |
| 12 | Ctrl+wheel over a chord, then Shift+wheel. Play the song zoomed in | It zooms where the mouse is and scrolls smoothly; the page turns with the song | | |

Hearing a note at every click: good, or a nuisance while the song plays? Should it have a switch (Q40)?

## Metronome and loop (D-065)

| # | Step | Expected | Pass / Fail | What actually happened |
|---|---|---|---|---|
| 13 | Mark two bars of a recording, cut anywhere, press **L**, then Space. Listen to the turn for a minute | No tick, no gap, in time | | |
| 14 | Loop a held Keyscape chord with a Reverb on the track | The reverb rings over the turn, and the chord is struck cleanly each time | | |
| 15 | While it plays, drag the end of the green band on the ruler, then its middle | It turns where the band ends | | |
| 16 | Press **C** while a recording plays that was made to a click | The click is on the beat | | |
| 17 | Right-click the metronome: Quiet, Normal, Loud | All three are of use with your headphones | | |
| 18 | Press **R** from a stop, and play the first note as early as it happens by itself. Then again, holding a chord from beat 3 of the count into the song | One bar of clicks, then the song. The early note and the chord are in the take, at its start | | |
| 19 | Switch the loop on, then record over its end | The song runs straight on, one clip. After Stop the loop is on again | | |
| 20 | ASIO, buffer 128 or smaller, loop and metronome on, for five minutes | No dropouts in the top bar | | |

## Takes (D-067)

| # | Step | Expected | Pass / Fail | What actually happened |
|---|---|---|---|---|
| 21 | Record a few bars, go back to the start and record again over it. Play | A message says that both sound, and both are heard. "both sound" stands beside the upper one's name | | |
| 22 | Click the upper clip and press **Shift+M** several times **while it plays**, in the middle of long notes; the same with an audio clip | Only the first take is heard while it is grey. It does not click or tear a note off badly. If it does: Keyscape, audio or both? | | |
| 23 | Right-click where the two lie over each other | "Also here" at the bottom names the other one; a click there brings it to the top | | |
| 24 | Right-click the better one, **Keep only this one**. Then Ctrl+Z | Only that one is left where it lies; longer parts of the other on either side are still there. Ctrl+Z brings both back | | |

## What it sounded and felt like

Free text. The twelve points in D-065 (`docs/08-decisions.md`) name where the metronome and the loop could work
otherwise: a number and "no" is enough. Is "both sound" a help, or clutter?

## When a step fails

Press F9 in the window at the moment it goes wrong and type what you noticed. Afterwards:
Settings, Diagnostics, Create report file, and send the file it names.

## Platform notes

Step 4 is about Windows' Explorer, step 20 about ASIO. The rest is the same on macOS and Linux.
