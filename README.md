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
embedded in `names/samples.txt`; see `names/README.md`. Unknown banks fall
back to `Sample N`.

## File format

Verified against shipped GTA2 files (`bil`, `ste`, `wil`, `fstyle`) and
the documented GTA2 sound format.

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
    real data and matches the documented format. Auto-detection keys on 5500 Hz;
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
* **Navigation** — `◀` / `▶` buttons, or `←` / `→` (`↑` / `↓`) keys,
  step through samples (wrapping); navigation respects the current filter.
* **Volume** slider; transport progress.
* **Filter** box; **Clear** button next to it resets the filter.
* **Locked header**: the sample table's header row stays put while the body
  scrolls. Per-sample encoding override in the details pane.
* Columns: id, name, rate, byte size, duration, encoding, loop points,
  offset, play; plus `(stub)` / `(empty)` markers. Sample ids, name, rate,
  byte size, duration, encoding, loop points, offset, and (for stock banks)
  human-readable names.

### Export

* **Export selected…** — render the selected sample.
* **Export all…** — render every sample in the bank to a folder.
* **WAV** — 16-bit mono PCM at the sample's native rate (no extra tools).
* **MP3** — requires **FFmpeg with `libmp3lame`** in `PATH` (common
  locations are checked; WAV export needs nothing extra). Temporary WAV is
  rendered first; FFmpeg converts to MP3 (44.1 kHz, VBR quality ~2).
  Extremely short samples are padded with trailing silence *in the temp
  input only* so at least one MP3 frame can be encoded.
* Sample decoding respects the effective per-sample encoding (Auto or your
  override); `render_all` uses that per sample.
* Filenames: `{bank}_{id:03}_{sanitized-name}.wav|.mp3`; **Export all**
  adds one file per sample; failed / skipped entries are reported. Empty
  placeholder samples still export as empty WAV; cannot be encoded as MP3
  (empty samples are skipped/reported).

### Persistence

Remembers (via eframe storage) the **last opened SDT file**, explicit RAW
override, last used folder, and volume. On startup, a file passed on the
command line wins; otherwise the last opened bank is reopened if it still
exists. Save/restore happens through eframe's `save`. 

## Playback output details

Playback outputs mono audio at each sample's own rate through the system
audio device (via [rodio](https://github.com/RustAudio/rodio); resampling
to the device rate is handled there). The output stream opens robustly
(`BufferSize::Default`, clamped buffer sizes, supported-config fallbacks,
other outputs; works with e.g. Bluetooth outputs that reject oversized
buffers). No audio output device → a clear error in the status bar;
browsing + exporting still work.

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
* Sample name tables for stock GTA2 banks; see `names/README.md`.
* Built on [egui/eframe](https://github.com/emilk/egui),
  [rodio](https://github.com/RustAudio/rodio), [rfd](https://github.com/PolyMeilex/rfd).

MIT licensed (this project). Game audio files themselves are not included.
