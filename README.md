# SDT Player

A small **Rust + egui** GUI player for **SDT / RAW sound banks**, with GTA2
(Grand Theft Auto 2) as the primary target.

Open a `.sdt` sample index; the accompanying `.raw` file holding the actual
audio is found automatically (same folder, same stem; you can point at it
manually). Browse all samples, see what each one is, and use **Play / Pause /
Stop**.

```bash
cargo run --release
# or pre-load a bank:
cargo run --release -- "Documents/GTA2/data/audio/bil.sdt"
```

## macOS app

```bash
./scripts/build-macos-app.sh
```

Builds the release binary, leaves a plain `sdt-player` CLI binary in the
repository root, and assembles a double-clickable **`SDT Player.app`** in
the project folder (ad-hoc signed; no Apple Developer account needed).
Inside the app use **Open SDT…**, or drag an `.sdt` (or `.raw`) file onto
the window. A prebuilt copy of the binary at `target/release/sdt-player`
is also produced by `cargo build --release`. Both `sdt-player` /
`SDT Player.app` artifacts are git-ignored.

## GTA2 sound banks

In GTA2, sound effects are *not* WAV files. The `data/audio/` folder holds
`.sdt` + `.raw` pairs:

| Bank | Contents | Samples |
|------|----------|---------|
| `bil` | area 3 district sounds | 320 |
| `ste` | area 2 district sounds | 320 |
| `wil` | area 1 district sounds | 320 |
| `fstyle` | menu sounds (L/R stereo pairs) | 18 |

(Other `data/audio/Vocals/*.wav` files are plain WAV announcer voices, and
`data/audio/sfx/*.wav` are extracted menu samples; this player targets the
SDT/RAW banks.)

**Quick open:** if `Documents/GTA2/data/audio` exists, buttons for
`bil` / `ste` / `wil` / `fstyle` are shown at the top. On the command line,
pass any `.sdt` path.

Sample names contain nothing in the files; ids are just positions. Display
names for `bil` / `ste` / `wil` (320 shared names) and `fstyle` (18) are
embedded from the `.sdf` lists shipped with **GTA Wave 4** (freeware by
Adrian Grucza); see `names/README.md`. Unknown banks fall back to
`Sample N`.

## File format

Verified against shipped GTA2 files (`bil`, `ste`, `wil`, `fstyle`) and the
GTA Wave readme.

* **SDT**: N records × 24 bytes. Six little-endian `u32` fields per record:
  1. `offset` — byte offset into `.raw`
  2. `size` — byte length in `.raw`
  3. `sample_rate` — Hz
  4. `loop_start` — loop start, bytes from sample start (0 = none)
  5. `loop_end` — loop end, bytes (0 = end of sample / none)
  6. `trailing` — `0xFFFFFFFF` in all stock GTA2 samples
* **RAW**: sample data packed back to back, no headers/padding; mono.
  Entries are packed tightly in shipped banks; size and packing checks are
  reported in the GUI.
* **Encoding**:
  * **Signed 16-bit little-endian PCM** for almost all samples.
  * **Unsigned 8-bit PCM** (silence = 128) for GTA2's "cop radio" samples:
    in `bil` / `ste` / `wil`, ids **69–136** (`COP_RAD_*` / `COP_RADIO_*`;
    `RADIO_STATIC` / `RADIO_AM_NOISE` at 137–138 are 16-bit), all at
    **5500 Hz**. This was confirmed by inspecting waveform smoothness on
    real data and matches GTA Wave's docs. Auto-detection keys on 5500 Hz;
    a per-sample encoding override (Auto / 16-bit / 8-bit unsigned) is in
    the details pane.
* **Auto-detection** of `.raw`: `find_raw()` checks same directory + stem,
  `.raw` / `.RAW`, case-insensitive stem, extension case-insensitive.
  Manual override available.

GTA2 stubs: ids **99, 120, 121** (`COP_RADIO_IS`, `COP_RADIO_SPACER_A/B`)
are 10-byte silent placeholders; in `wil`, id **136** is a stub as well.
Several 5500 Hz samples have odd byte lengths, which rules out 16-bit for
them. A total of ~293 s of audio per district bank.

## Player

* **Play** — start the selected sample from the beginning, or resume after
  Pause. If Play is pressed after Stop/Finish, the current/selected sample
  restarts.
* **Pause** — pause, keeping position. Play resumes.
* **Stop** — stop and reset. Play restarts the sample from the start.
* **Volume** slider, **filter** box, per-sample encoding override,
  transport progress. Sample ids, name, rate, byte size, duration, encoding,
  loop points, offset, and (for stock banks) human-readable names.

Playback outputs mono audio at each sample's own rate through the system
audio device (via [rodio](https://github.com/RustAudio/rodio); resampling
to the device rate is handled there). No audio output device → a clear error
in the status bar; browsing still works.

Empty / placeholder samples report "empty / placeholder sample". Corrupt or
truncated files report which check failed. Nothing inside a loaded bank can
affect anything beyond reading the SDT/RAW files you opened.

## CLI

```text
sdt-player [FILE.sdt]                    open GUI, optionally pre-loading
sdt-player --list FILE.sdt               list samples and exit
sdt-player --render-wav FILE.sdt ID OUT.wav
sdt-player --scan DIR                    show SDT files + accompanying-RAW check
sdt-player --version
sdt-player --help
```

`--render-wav` renders sample ID to a 16-bit WAV (pipeline verification;
note original samples may be 8-bit, output WAV is rendered 16-bit).

## Development

```bash
cargo test        # unit tests (parsing, decode, name tables, WAV)
cargo clippy      # lints
```

## Credits

* Format verification against **GTA2** shipped sound banks.
* Sample name tables from **GTA Wave 4** (freeware, Adrian Grucza).
* Built on [egui/eframe](https://github.com/emilk/egui),
  [rodio](https://github.com/RustAudio/rodio), [rfd](https://github.com/PolyMeilex/rfd).

MIT licensed (this project). Game audio files themselves are not included.
