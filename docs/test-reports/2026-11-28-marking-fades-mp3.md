# Test steps: marking part of a track, fades, MP3 and the export rate (after 0.0.5)

For D-045. Short: about ten minutes with one song.

## Setup

| Item | Value |
|---|---|
| Build | The next release after 0.0.5 (not released yet) |
| Machine | Any; the home desktop with a song you know well is best for listening |
| Before starting | One audio track with a song on it |

## What a machine verified (dev laptop)

| # | Check | Result |
|---|---|---|
| 1 | A drag in a clip's body marks part of the track and leaves the clip where it was; a drag on its name strip still moves it | Pass (GUI test) |
| 2 | The marked part's right-click menu: Split into its own clip, Fade in, Fade out, Export it, Delete it; fades it cannot do are greyed with the reason | Pass (GUI test) |
| 3 | Split, Delete and the fades are one undo step each; Delete leaves a gap and moves nothing | Pass (unit and GUI tests) |
| 4 | A fade starts and ends in exact silence, is smooth, and touches nothing between the fades; a split with fades sounds the same | Pass (unit test) |
| 5 | Dragging a clip's top-left corner fades it in | Pass (GUI test) |
| 6 | An MP3 export is 320 kbps and decodes back to exactly the mix's length and level | Pass (unit test) |
| 7 | A 48 kHz project exported at 192 kHz keeps its length exactly, a sine within -100 dB of ideal | Pass (unit test) |
| 8 | Export offers WAV or MP3 and the sample rates; MP3 greys out bit depth and rates above 48 kHz | Pass (GUI test) |
| 9 | A whole-song export lets an instrument ring out until it is silent; one that never stops is cut after a minute with W5025 | Pass (unit test, test instrument) |

Not verified: how fades sound, how the MP3 sounds next to the WAV, the feel of the mouse.

## Steps

| # | Do this | Expect | Result |
|---|---|---|---|
| 1 | Point at a clip's name strip, then at its waveform | The pointer is a hand on the strip, a text cursor on the waveform | |
| 2 | Drag across part of the waveform | That stretch lights up; the clip does not move; the playhead jumps to its start | |
| 3 | Space | It plays from the start of the marked part | |
| 4 | Right-click the marked part, Split into its own clip | It becomes its own clip, selected. Ctrl+Z puts it back | |
| 5 | Mark again, press Del | That stretch is gone, a gap left, nothing moved. Ctrl+Z | |
| 6 | Drag down across two tracks while marking | Both tracks light up | |
| 7 | Drag the small square in a clip's top-left corner to the right | A curve appears, the waveform fades in under it. Play: it fades in smoothly | |
| 8 | Mark from a little before the song's end to past it; right-click, Fade out over it | The song fades out there. Listen | |
| 9 | Escape | The marked part goes away | |
| 10 | Ctrl+Shift+E: MP3, 48 kHz, Export. Then the same as WAV 24-bit | Both files play in Windows' player; the MP3 is about a seventh of the size; compare by ear | |
| 11 | Does anything click where you cut or deleted? | Q21: a short automatic fade on cuts, yes or no | |
| 12 | Keyscape or any patch with a long release (a pad, a long piano ring): end the last clip on a chord, export the whole song | The file runs on until the chord has died away, not two seconds after the last note; the message says how long it rang | |

## Notes from Dzyan

