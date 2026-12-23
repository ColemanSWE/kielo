# Kielo

![Kielo's window: white notes on a leaf-green piano roll, turning red where they're off pitch](docs/screenshot.png)

A vocal editor plugin (VST3 / CLAP) written in Rust with [nih-plug](https://github.com/robbert-vdh/nih-plug).
It turns a sung vocal into notes on a piano roll. You drag them, draw over them, stretch them and split them, and
hear the result in time with your song. It's meant for one voice at a time, without reverb, delay or backing.

## Download

Grab the latest build for your platform. Each zip holds the VST3 and CLAP versions; see
[Installing](#installing) for where they go.

- [Windows](https://github.com/ColemanSWE/kielo/releases/latest/download/Kielo-windows.zip)
- [macOS](https://github.com/ColemanSWE/kielo/releases/latest/download/Kielo-macos.zip) (Apple Silicon and Intel)
- [Linux](https://github.com/ColemanSWE/kielo/releases/latest/download/Kielo-linux.zip)

Older versions are on the [releases page](https://github.com/ColemanSWE/kielo/releases).

## Using it

1. Put the plugin on the vocal's mixer track, before the other effects.
2. Press **Capture**, then play the song from just before the vocal. Stop when it's over. The vocal appears as
   notes at its place in the song. Capturing again only replaces the part you play.
3. Edit. While the song plays, the edited vocal replaces the live one. **Original** compares the two.

You can also press **Open** to load a WAV file at the playhead, and save the result as a **WAV**, or its notes as **MIDI**
to double the vocal with an instrument. Put the MIDI file at the very start of the song and it lines up.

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

**Quantize** moves all or just the selected notes to the beat, by the same **Strength**. It's the vowel that lands on
the beat, with the consonant before it, as singers do it. Quick notes that share a beat keep their spacing.

**Sibilants** turns the "s", "sh" and "ch" sounds in a note up or down. They're the grey parts of the notes. They keep
their length when you stretch a note, and Formant leaves them alone.

**Copy** takes the selected notes with their sound and edits, and **Paste** puts them at the playhead, in place of
what's there. The first vowel lands on the playhead.

| Keys                          |                                            |
| ----------------------------- | ------------------------------------------ |
| Space                         | Listen without the DAW playing             |
| Ctrl+Z / Ctrl+Y               | Undo / redo                                |
| Up / Down                     | A semitone (Shift: octave, Alt: 10 cents)  |
| M / J                         | Mute / join                                |
| Q                             | Quantize                                   |
| Ctrl+C / Ctrl+V               | Copy / paste at the playhead               |
| Ctrl+A / Esc                  | Select all / none                          |
| F                             | Fit the vocal in the window                |
| Wheel, Shift+wheel            | Scroll up and down, sideways               |
| Ctrl+wheel, Alt+wheel         | Zoom time, zoom pitch                      |
| Middle-drag                   | Move the view                              |

## Good to know

- The captured vocal belongs to a place in the song. If you move the clip in the playlist or change the tempo,
  capture it again.
- The recording is saved inside the project, losslessly compressed: 14 MB for a minute of the stereo vocal I tried.
- Pasted notes are recordings too, so they add to that.
- Quantize and MIDI go by the song's current tempo. They don't follow tempo changes within the song.
- The plugin adds no latency.

## How it works

1. **Analysis** ([src/analysis](src/analysis)). The pitch is tracked every 5 ms, choosing the most likely path
   through the candidates. The curve is then cut into notes where it settles on a new pitch or the voice dips.
2. **Editing** ([src/model.rs](src/model.rs)). Edits are settings on notes. The recording itself never changes.
3. **Rendering** ([src/render.rs](src/render.rs)). TD-PSOLA, which leaves the formants where they were. It runs on a
   background thread, and only the phrase you edited is redone. Unedited parts come out as they went in.
4. **Playback** ([src/engine.rs](src/engine.rs)). The audio thread plays the finished render at the song position. It
   never allocates or waits, except when bouncing offline, where it waits for the last edits to finish.

## Installing

Unzip the download (or take the bundles from `target/bundled/` if you built them), copy them into your plugin
folders, then rescan plugins in your DAW.

| Platform | VST3 | CLAP |
|---|---|---|
| Windows | `C:\Program Files\Common Files\VST3\` | `C:\Program Files\Common Files\CLAP\` |
| macOS | `~/Library/Audio/Plug-Ins/VST3/` | `~/Library/Audio/Plug-Ins/CLAP/` |
| Linux | `~/.vst3/` | `~/.clap/` |

On macOS the bundles aren't code-signed. If you download a build rather than compiling it yourself, macOS may refuse
to load it; clear the quarantine flag first:

```sh
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/VST3/Kielo.vst3 ~/Library/Audio/Plug-Ins/CLAP/Kielo.clap
```

Kielo is VST3 and CLAP only, with no AU or AAX, so it won't load in Logic Pro or Pro Tools.

**Tested on:** macOS and Windows with FL Studio. Linux builds are checked by CI but haven't been tried in a host
yet; reports are welcome.

## Building

You need a recent stable [Rust toolchain](https://rustup.rs).

```sh
cargo xtask bundle kielo --release            # -> target/bundled/Kielo.{clap,vst3}
cargo xtask bundle-universal kielo --release  # macOS: one bundle for Apple Silicon and Intel
cargo test                                    # analysis, rendering, fake host and editor tests
cargo test --release --test no_alloc          # the audio thread doesn't allocate
cargo run --features standalone --bin kielo_standalone -- --backend dummy
cargo run --release --example offline -- in.wav out.wav 9 1 1 0.5
```

The universal macOS build needs both targets first: `rustup target add aarch64-apple-darwin x86_64-apple-darwin`.

**Linux** also needs these development packages (Debian/Ubuntu names):

```sh
sudo apt install libasound2-dev libgl-dev libjack-dev libx11-xcb-dev libxcb1-dev \
  libxcb-dri2-0-dev libxcb-icccm4-dev libxcursor-dev libxkbcommon-dev \
  libxcb-shape0-dev libxcb-xfixes0-dev libwayland-dev
```

Every push builds and tests all three platforms on GitHub Actions. Pushing a `v*` tag that matches the version in
`Cargo.toml` (for example `v0.1.0`) also publishes a release with the zips linked above.

The offline example corrects a WAV file to a key (0-11, C = 0) and scale (0 chromatic, 1 major, 2 minor, then as in the menu), with a strength and
steadiness from 0 to 1. It prints the notes and how much of the result landed on pitch.

Set `KIELO_OPEN=vocal.wav` to start the standalone with a file loaded. In debug builds,
`KIELO_PREVIEW=1` adds some sample edits for screenshots.

`cargo test --lib shots -- --ignored` draws pictures of the editor to `target/shots`, without opening a window.

## The look

*Kielo* is Finnish for lily of the valley. Notes are its white bells, and ripen through amber to its red berries the
further they are from the scale. A small leaf marks the ones you've edited. The bell beside the selected note's name
leans the way the note is off, and hangs straight when it's in tune.

The typefaces are [Plus Jakarta Sans](https://github.com/tokotype/PlusJakartaSans) and
[Instrument Serif](https://github.com/Instrument/instrument-serif), bundled under the SIL Open Font License 1.1
(`assets/fonts/OFL.txt` and `assets/fonts/InstrumentSerif-OFL.txt`).

## License

Kielo is free software under the GNU General Public License v3.0 or later; see [LICENSE](LICENSE).
