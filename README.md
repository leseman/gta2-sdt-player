# SDT Player

A small **Rust + egui** GUI player for **SDT / RAW sound banks**, with GTA2
(Grand Theft Auto 2) as the primary target.

Open a `.sdt` sample index; the accompanying `.raw` file holding the actual
audio is found automatically (same folder, same stem). Opening one source
closes any other; you can only have one sound bank / stream loaded at a
time. PS1 `.xa` streams can also be opened. Browse all samples, see what
each one is, and use **Play / Pause / Stop**.

```bash
cargo run --release
# or pre-load a bank:
cargo run --release -- "Documents/GTA2/data/audio/bil.sdt"
```

## macOS app

```bash
./scripts/build-macos-app.sh
```

### App icon

Drop an image in `src/`. Common names are preferred (`icon.*`, `app.*`,
`app-icon.*`, `appicon.*`, `logo.*`, `sdt*`); any decodable image in
`src/` is picked up. **In-app window icon:** PNG / JPEG / ICO / BMP /
WebP. **macOS app bundle icon** (`CFBundleIconFile`; `sips` + `iconutil`
are used when available): `.icns` directly, or PNG / JPEG / ICO / BMP /
WebP converted. With no image, a generated placeholder icon is used.
Currently `src/` has no icon, so the generated one is active.

Builds the release binary, leaves a plain `sdt-player` CLI binary in the
repository root, and assembles a double-clickable **`SDT Player.app`** in
the project folder (ad-hoc signed; no Apple Developer account needed).
Inside the app use **Open…**, or drag an `.sdt` or PS1 `.xa` file
onto the window. A prebuilt copy of the binary at `target/release/sdt-player`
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
  The app always relies on auto-discovery; `Bank::load` (library) accepts
  an explicit RAW path. Single **Open…** opens `.sdt` / `.xa` only.

GTA2 stubs: ids **99, 120, 121** (`COP_RADIO_IS`, `COP_RADIO_SPACER_A/B`)
are 10-byte silent placeholders; in `wil`, id **136** is a stub as well.
Several 5500 Hz samples have odd byte lengths, which rules out 16-bit for
them. A total of ~293 s of audio per district bank.

## PlayStation (PS1) banks

The PS1 GTA2 discs ship **`BIL` / `STE` / `WIL`.SDT + .RAW** (uppercase;
and an extra `.XA` stream per district). They use the **same 24-byte SDT
index**, but `.raw` holds **Sony SPU-ADPCM**, not PCM:

* `BIL`: **147** samples (not 320; a different sound set; no name table);
  `STE` / `WIL` likewise. All offsets/sizes are multiples of 16; samples
  are packed back to back. Verified: 147/147 entries in each bank pass.
* **Encoding — SPU-ADPCM, mono.** Each 16-byte block carries 28 samples:
  * byte 0: low nibble `shift` (0..12), high nibble `filter` (0..4)
  * byte 1: flag bits (Sony SPU; bit 0 = loop end, bit 1 = loop repeat,
    bit 2 = loop start). Shipped PS1 GTA2 uses flag byte `0` (normal),
    `1` (end + mute), `2` (inert filler on body blocks of looping
    samples), `3` (end + repeat → jump to loop address), `6` (loop
    start; with bit 1 armed for repeat). **Verified shipped pattern:**
    every one of 147 samples begins with a leading silent block;
    **114 one-shots** = `0` + audio + flag `1` + trailing silent-dummy
    block; **33 looping samples** = `0` + pre-loop + flag `6` (loop
    start at some block L) + flag `2` body blocks + flag `3` at last
    block, jumping back to L. Counts identical in shipped BIL / STE /
    WIL. The player honors flag `1`/`3` *end* for one-shots: output stops
    after the first end block; trailing dummy blocks are not rendered.
    **Per-sample sub-loop regions are not emulated** (looping repeats
    the whole sample, as it does on PC); flag `2` needs nothing. 
    **SDT loop fields are present on PS1 but their unit is not verified
    and observed values can exceed the sample size;** they do not
    obviously match SPU blocks or SPU flag positions.
  * bytes 2..16: 28 packed 4-bit nibbles, low nibble first
  * Predictor: `K0 = [0, 60, 115, 98, 122]`, `K1 = [0, 0, -52, -55, -60]`;
    per block: `sample = ((nibble << (12 - shift)) + ((old*K0[filter]
    + older*K1[filter] + 32) >> 6))`, clamped to signed 16-bit; `old` /
    `older` history carries across blocks. (Shift 13..15 would read as
    shift=9 on hardware.)
* **Sample rate** comes from the SDT `rate` field; verified on real data
  (e.g. PS1 BIL entries 0/1 at 22050 Hz match their PC counterparts;
  147 samples ≈ 94 s per bank per format notes). **Auto-detection:**
  SPU-ADPCM is chosen when (nearly) all 16-aligned samples in the bank
  pass a strict per-block shift/filter/flag scan; PC banks are unaffected
  (0 false positives on `bil` / `ste` / `wil` / `fstyle`). A per-sample
  encoding override (SPU-ADPCM / 16-bit / 8-bit unsigned) is in the
  details pane.
* Sample names: PS1 banks aren't one of the named stock tables; ids show
  as `Sample N`.

### `BIL.XA` / `STE.XA` / `WIL.XA` — streamed CD-XA audio

Each PS1 district ships an ~110 MB **CD-XA ADPCM stereo stream**. Open
it through the same **Open…** button (`.xa`, case-insensitive; drag &
drop works; `.xa` paths work on the command line; CLI `--render-xa`
renders a stream to stereo WAV at 44.1 kHz). **Only one source is loaded
at a time** — opening an XA stream closes any sample bank, and vice
versa. The streams are listed in the same sample table as bank samples
(one stream per row; id, name, rate, byte size, duration, XA-ADPCM,
offset, play; filter + navigation + details pane + transport work the
same); press a row's **▶** or **Play**. In the bottom **Export** pane,
pick **WAV / MP3** + which stream in the list, then
**Export selected…** (one stream) or **Export all…** (every stream to
a folder); output stereo at 44.1 kHz; naming `{stem}_xa_stream{N}.{wav|mp3}`. **Sector seam handling**
(Overlap / LPC fill / Off) in the details pane (when applicable). **Play / Pause /
Stop**, volume, **Loop current / Loop all**, progress, Prev / Next, and
keyboard arrows work as for samples.

**Dual-mono streams (two programs in one channel):** in shipped
`BIL.XA` / `STE.XA` / `WIL.XA`, streams **5 and 6 are dual-mono** — L and
R carry two *independent* mono programs (verified: L/R each smooth audio,
LR correlation ≈ 0 within and across groups; e.g. a police/emergency
radio on one side, the 'Zaibatsu' station on the other). The player
detects this and lists them as **two mono programs** (`Stream 5·L`,
`Stream 5·R`), played/exported as mono 18.9 kHz. Stereo streams (0–4, 7)
are unaffected. FRONTEND.XA (4 streams) has no dual-mono streams.

**Format (verified against shipped GTA2 PS1 files + Sony CD-XA docs):**

* The disc's XA stream was copied as **2,048-byte sectors** (Mode 2 Form 1
  user data): 110,673,920 bytes = **54,040 × 2,048**. Each sector holds
  **16 sound groups of 128 bytes**. The original disc sectors were 2,304
  bytes (18 groups); **the last 2 groups (~12 ms) of every sector were cut
  off by the copy** and are not recoverable from this file. If a full-disc
  2,304-byte-sector file is provided instead, 18 groups per sector are used
  and there is no per-sector gap.
* **8 stereo streams interleaved sector by sector**: stream `n` is sectors
  `n, n+8, n+16, …`; stream `n`, sector `k` lives at file offset
  `(k*8 + n) * 2048`. (Period auto-detected 1..=8 from header continuity;
  shipped files resolve to **8** across the whole file. Earlier readings
  suggesting 7 were an artifact of using 2,304-byte framing on 2,048-byte
  data: 8 × 2,304 = 9 × 2,048, so 2,048-byte boundaries aliased.)
* Per stream: 6,755 sectors × 16 groups = 108,080 groups, stereo 4-bit
  ADPCM at **18,900 Hz**, ~**640 s** each (~**85.4 min total** across 8).
  No names; which stream is which station is unknown.
* Sound group (128 bytes):
  * bytes 0..3 = repeat of header bytes 4..7; bytes 4..11 = per-unit header
    byte (`4+u` = unit `u`). Header byte: low nibble `shift` (0..12;
    13..15 read as shift=9), `filter = (byte & 0x30) >> 4` (**0..3**;
    CD-XA has four filters, unlike SPU-ADPCM's five); bits 6..7 unused.
  * bytes 12..15 = repeat of header bytes 8..11
  * bytes 16..127 = 28 words of 4 bytes; word `k`, byte `j` holds unit
    `2j` sample `k` (low nibble) + unit `2j+1` sample `k` (high nibble).
  * Stereo: **units 0,2,4,6 = left; 1,3,5,7 = right**; per 28-frame
    sub-block `p` (4 per group): unit `2p` = L, unit `2p+1` = R;
    output order per group is `[L0,R0…L27,R27][L28,R28…L55,R55]
    [L56,R56…L83,R83][L84,R84…L111,R111]`.
  * Predictor: `K0 = [0, 60, 115, 98, 122]`, `K1 = [0, 0, -52, -55, -60]`;
    `sample = (nibble << (12 - shift)) + ((old*K0[filter]
    + older*K1[filter] + 32) >> 6)`, clamped to signed 16-bit;
    decoder state per channel (L/R) carries across units, groups and
    sectors of the same stream. **Shift values 13..15 occur only in non-audio trailing
    padding**; real audio uses shift 0..12, filter 0..3.
* **Sample rate:** XA streams ship with no per-stream rate info (disc
  subheaders were stripped); shipped PS1 GTA2 XA streams are stereo
  18,900 Hz, verified. A **Source rate** override in the details pane
  (18,900 / 37,800 / 22,050 / 44,100 / other; CD-XA hardware also
  supports 37,800 Hz stereo) retimes playback, progress, duration and
  rendering. If a stream sounds slow/fast, test 37,800 Hz. FRONTEND.XA
  (`FRONTEND/FRONTEND.XA`, menu) was checked: period **4** streams,
  2,048/16; streams 0–2 verified valid stereo; stream 3 uncertain; rate
  not recoverable from the file alone; test renders at 18.9k / 37.8k
  were produced. 
* **Sector seams:** because 2 groups (~12 ms at 18.9 kHz) are missing per
  sector, sector seams within a stream are non-contiguous. The details
  pane offers three **seam modes**:
  * **Overlap (crossfade)** *(default)* — the previous sector's tail is
    crossfaded into the next sector's head and the decoder state carries
    across the seam. Sounds the smoothest (continuous energy), but the
    2 missing groups stay missing, so the stream is **~12% faster** than
    in the game (640 s vs. the original 720 s for `WIL.XA`).
  * **LPC fill** — an LPC-extrapolated fill (forward from the previous
    tail, backward from the next head, crossfaded) is *inserted* for the
    2 missing groups and the decoder state is reset per sector (~7 dB
    better than carrying stale state). Keeps the **original tempo**
    (720 s), but the decaying fill is audible as a small dip ~10 times
    per second.
  * **Off** — raw sectors, decoder state carried; the seam stays an
    audible click.

  With full 2,304-byte sectors there is no gap and every mode behaves
  the same (state carries continuously).
* Rendering `render-xa` outputs stereo (mono for dual-mono programs).
  Playback + export are resampled with a **32-tap Kaiser-windowed sinc**
  (β = 8, cutoff 0.47 of the source rate, polyphase, unity-gain
  weights) — playback targets the **output device's actual rate**
  (queried via cpal), so rodio's built-in **linear** rate converter is
  bypassed entirely; export targets 44,100 Hz (some players refuse
  18,900 Hz WAV; a native-rate render is possible via
  `render-xa … RATE`). The long kernel keeps the passband flat to
  ~8.9 kHz and suppresses the images of the source spectrum around the
  source sampling rate to **≈ -86 dBc**; a short Lanczos-3 kernel
  leaves them at only ≈ -10 dBc (an audible harsh echo of the top
  octave) and dulls 8 kHz by ~2.4 dB. Note the material's own bandwidth
  is limited to half the XA sample rate (9.45 kHz at 18.9 kHz), so it
  will not sound as bright as full-rate audio. Sample-bank playback
  (SDT/RAW, PS1 SPU-ADPCM) is also pre-resampled to the device rate the
  same way.

## Player


* **Play** — start the selected sample from the beginning, or resume after
  Pause. If Play is pressed after Stop/Finish, the current/selected sample
  restarts.
* **Pause** — pause, keeping position. Play resumes.
* **Stop** — stop and reset; clears any active loop. Play restarts the
  sample from the start.
* **Auto Play** (toggle) — play a sample when it is clicked, or when moving
  with `◀` / `▶`, keyboard arrows, Prev/Next, etc. If selection changes
  quickly, anything already playing is **stopped first**; rapid navigation
  doesn't stack or overlap samples.
* **Loop current** (toggle at Play) — repeat the currently played sound
  effect indefinitely. This repeats the **whole sample**, not just the
  sample's `loop_start` / `loop_end` region. Stop clears it; Pause holds it.
  Turning off Loop current stops active looping unless Loop all remains on.
* **Loop all** (toggle) — while browsing, play + repeat each selected sample;
  implies Auto Play; Stop clears the currently playing sample. Whether it
  is checked or Auto Play is checked, selection changes replace the previous
  sample rather than layering. Turning off Loop all stops active looping
  unless Loop current remains on; turning off the last loop mode clears the
  active infinite source automatically.
* **Navigation** — `◀` / `▶` buttons, or `←` / `→` (`↑` / `↓`) keys,
  step through samples (wrapping); navigation respects the current filter
  and current sort order.
* **Volume** slider; transport progress (cyclic progress while looped).
* **Filter** box; **Clear** button next to it resets the filter.
* **Column sorting** — click any sample-table header to sort ascending;
  click again to reverse. Sortable: id, name, rate, byte size, duration,
  encoding, loop points, offset. Ties break by sample id. Sorting applies
  after filtering and affects navigation order; the header stays locked
  while the body scrolls.
* **Locked header**: the sample table's header row stays put while the body
  scrolls. Per-sample encoding override in the details pane.
* Columns: id, name, rate, byte size, duration, encoding, loop points,
  offset, play; plus `(stub)` / `(empty)` markers. Sample ids, name, rate,
  byte size, duration, encoding, loop points, offset, and (for stock banks)
  human-readable names.

Auto Play / Loop current / Loop all + sort direction + sort column are
remembered between runs along with the other persisted view state.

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
override, last used folder, volume, Auto Play, Loop current, Loop all, sort
column + direction. On startup, a file passed on the command line wins;
otherwise the last opened bank is reopened if it still exists. Save/restore
happens through eframe's `save`. 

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
                                         render sample ID to WAV
sdt-player --render-xa FILE.XA CHANNEL OUT.wav [RATE] [MODE]
                                         render XA stream CHANNEL to WAV
                                         (RATE defaults to 44100; MODE:
                                          off | overlap | lpc — sector seam
                                          handling; PS1 CD-XA streams)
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
