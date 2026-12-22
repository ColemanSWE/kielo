# Pitch Correct

A vocal editor plugin (VST3 / CLAP) written in Rust with [nih-plug](https://github.com/robbert-vdh/nih-plug).
It turns a sung vocal into notes on a piano roll. You drag them, draw over them, stretch them and split them, and
hear the result in time with your song. It's meant for one voice at a time, without reverb, delay or backing.

## Using it

1. Put the plugin on the vocal's mixer track, before the other effects.
2. Press **Capture**, then play the song from just before the vocal. Stop when it's over. The vocal appears as
   notes at its place in the song. Capturing again only replaces the part you play.
3. Edit. While the song plays, the edited vocal replaces the live one. **Original** compares the two.

You can also press **Open** to load a WAV file at the playhead, and **Save WAV** to export the result.

| Tool          | What it does                                                                                  |
| ------------- | --------------------------------------------------------------------------------------------- |
| 1 **Move**    | Drag a note up or down for pitch, sideways for timing, by its ends to stretch it. Double-click for the nearest scale note |
| 2 **Draw**    | Draw the pitch you want over the notes. Alt-drag rubs it out                                   |
| 3 **Vibrato** | Drag up for more of the fast wobble, down for less                                             |
| 4 **Drift**   | Drag down to steady the slow wander in pitch                                                   |
| 5 **Formant** | Drag up for a smaller, brighter voice, down for a bigger, darker one                           |
| 6 **Gain**    | Drag up or down to change the volume                                                           |
| 7 **Split**   | Click a note to cut it in two                                                                  |

The panel on the right has the same settings as numbers for the selected notes, plus Mute, Join and Reset. Below
them, **Correct** pulls all or just the selected notes to the scale: **Strength** is how far, **Steady** is how much
drift it takes out. Set the **Key** first, or press **Find key** for a guess. A minor song may come up as its
relative major, which has the same notes.

| Keys                          |                                            |
| ----------------------------- | ------------------------------------------ |
| Space                         | Listen without the DAW playing             |
| Ctrl+Z / Ctrl+Y               | Undo / redo                                |
| Up / Down                     | A semitone (Shift: octave, Alt: 10 cents)  |
| M / J                         | Mute / join                                |
| Ctrl+A / Esc                  | Select all / none                          |
| F                             | Fit the vocal in the window                |
| Wheel, Shift+wheel            | Scroll up and down, sideways               |
| Ctrl+wheel, Alt+wheel         | Zoom time, zoom pitch                      |
| Middle-drag                   | Move the view                              |

## Good to know

- The captured vocal belongs to a place in the song. If you move the clip in the playlist or change the tempo,
  capture it again.
- The recording is saved inside the project, losslessly compressed: 14 MB for a minute of the stereo vocal I tried.
- The plugin adds no latency.

## How it works

1. **Analysis** ([src/analysis](src/analysis)). The pitch is tracked every 5 ms, choosing the most likely path
   through the candidates. The curve is then cut into notes where it settles on a new pitch or the voice dips.
2. **Editing** ([src/model.rs](src/model.rs)). Edits are settings on notes. The recording itself never changes.
3. **Rendering** ([src/render.rs](src/render.rs)). TD-PSOLA, which leaves the formants where they were. It runs on a
   background thread, and only the phrase you edited is redone. Unedited parts come out as they went in.
4. **Playback** ([src/engine.rs](src/engine.rs)). The audio thread plays the finished render at the song position. It
   never allocates or waits, except when bouncing offline, where it waits for the last edits to finish.

## Building

```sh
cargo xtask bundle pitch_correct --release      # -> target/bundled/Pitch Correct.{clap,vst3}
cargo test                                      # analysis, rendering, fake host and editor tests
cargo test --release --test no_alloc            # the audio thread doesn't allocate
cargo run --features standalone --bin pitch_correct_standalone -- --backend dummy
cargo run --release --example offline -- in.wav out.wav 9 1 1 0.5
```

The offline example corrects a WAV file to a key (0-11, C = 0) and scale (0 chromatic, 1 major, 2 minor, then as in the menu), with a strength and
steadiness from 0 to 1. It prints the notes and how much of the result landed on pitch.

Set `PITCH_CORRECT_OPEN=vocal.wav` to start the standalone with a file loaded. In debug builds,
`PITCH_CORRECT_PREVIEW=1` adds some sample edits for screenshots.

The UI typeface is [Plus Jakarta Sans](https://github.com/tokotype/PlusJakartaSans), bundled under the SIL Open Font
License 1.1 (`assets/fonts/OFL.txt`).
