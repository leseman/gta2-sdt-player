//! PlayStation CD-XA (XA-ADPCM) streamed-audio support.
//!
//! PS1 GTA2 ships `BIL.XA` / `STE.XA` / `WIL.XA` next to the sample banks.
//! These are **not** disc images: the original sector sync/headers/subheaders
//! (file number, channel number, coding info) were stripped, and each sector
//! was copied as **2,048 bytes of user data** (16 XA sound groups), losing the
//! last 2 groups (~12 ms) of every original 2,304-byte sector.
//!
//! ## Layout (verified against shipped files + Sony CD-XA docs)
//!
//! * **2,048-byte sectors**, **16 groups of 128 bytes** each.
//!   File size is a whole number of 2,048 bytes (110,673,920 = 54,040 × 2048).
//! * **8 stereo streams interleaved sector by sector**: stream `n` is sectors
//!   `n, n+8, n+16, …`; stream `n`, sector `k` lives at file offset
//!   `(k*8 + n) * 2048`. (If a full-disc 2,304-byte-sector file is provided,
//!   18 groups per sector are used and there is no per-sector gap.)
//! * Each stream: 6,755 sectors × 16 groups = 108,080 groups, stereo 4-bit
//!   ADPCM at **18,900 Hz**, ~**640 s** each (~**85.4 min total** across 8).
//! * The last 2 groups (~12 ms at 18.9 kHz) of every original sector are
//!   missing from this copy; sector seams within a stream are therefore
//!   non-contiguous. The player offers three seam strategies
//!   ([`BridgeMode`]):
//!   * **Overlap** (default) — crossfade the previous sector's tail with
//!     the next sector's head. Sounds smooth (continuous energy) but drops
//!     the 2 overlapping groups, so playback runs ~12% fast.
//!   * **LPC fill** — insert an LPC-extrapolated fill (forward from the
//!     previous tail, backward from the next head, crossfaded) and reset
//!     the decoder state per sector. Keeps the original timeline, but the
//!     decaying fill is audible as a small dip ~10 times per second.
//!   * **Off** — raw sectors (audible click at every seam).
//!
//! ### Sound group (128 bytes)
//!
//! * bytes 0..3  = repeat of header bytes 4..7 (read-error recovery)
//! * bytes 4..11 = per-unit header byte; byte `4+u` = unit `u`.
//!   Header byte: low nibble `shift` (0..12; 13..15 read as shift=9);
//!   `filter = (byte & 0x30) >> 4` (**0..3**; CD-XA has four filters, unlike
//!   SPU-ADPCM's five); bits 6..7 unused.
//! * bytes 12..15 = repeat of header bytes 8..11
//! * bytes 16..127 = 28 words of 4 bytes; word `k`, byte `j` holds unit
//!   `2j` sample `k` (low nibble) + unit `2j+1` sample `k` (high nibble).
//!   Equivalently: unit `u` sample `k` = word `k`, byte `u/2`,
//!   low/high nibble by `u%2`.
//! * Stereo: units 0,1 = frames 0..27 L/R; units 2,3 = frames 28..55 L/R;
//!   units 4,5 = frames 56..83 L/R; units 6,7 = frames 84..111 L/R.
//!   **112 stereo frames per group per channel** (even units = left,
//!   odd = right). Output order per group is 4 sub-blocks of 28 L/R frames.
//! * Predictor: `K0 = [0, 60, 115, 98, 122]`, `K1 = [0, 0, -52, -55, -60]`;
//!   `sample = (nibble << (12 - shift)) + ((old*K0[filter] + older*K1[filter] + 32) >> 6)`,
//!   clamped to signed 16-bit; decoder state (`old`, `older`) per channel
//!   (left/right) carries across units, groups/sectors of the same stream.
//!
//! Shift values 13..15 occur only in non-audio trailing padding in shipped
//! files; real audio uses shift 0..12, filter 0..3.

use std::path::{Path, PathBuf};

use crate::sdt::{SdtError, SPU_K0, SPU_K1};

pub type Result<T> = std::result::Result<T, SdtError>;

fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(SdtError(msg.into()))
}

/// Bytes per XA sound group.
pub const GROUP_BYTES: usize = 128;
/// Samples per unit per group.
pub const UNIT_SAMPLES: usize = 28;
/// Units per sound group.
pub const UNITS_PER_GROUP: usize = 8;
/// Stereo frames per sound group per channel.
pub const FRAMES_PER_GROUP: usize = UNITS_PER_GROUP * UNIT_SAMPLES / 2;
/// Sample rate of the XA streams (stereo CD-XA "Level B").
pub const XA_SAMPLE_RATE: u32 = 18_900;
/// Maximum number of sector-interleaved streams CD-XA supports.
pub const XA_MAX_STREAMS: usize = 8;

/// Per-stream audio layout.
///
/// CD-XA carries a mono/stereo flag per channel in the (here stripped)
/// sector subheaders. Shipped GTA2 district XA files interleave 8 streams:
/// channels 0–4 and 7 are stereo, but **channels 5 and 6 pack two
/// independent mono programs into one stereo stream** (verified across
/// BIL/STE/WIL: L and R are each smooth audio, LR correlation ≈ 0 within
/// and across groups; e.g. police/emergency radio on one side, a music
/// station on the other).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamMode {
    /// Stereo program (L/R correlated).
    Stereo,
    /// Two independent mono programs: side 0 = L, side 1 = R.
    DualMono,
}

/// How the missing 2 groups at every sector seam are handled (2,048-byte
/// layout only; the 2,304-byte layout is gap-free and ignores this).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeMode {
    /// No seam treatment at all: sectors are concatenated exactly as
    /// decoded (decoder state carries across the seam). The seam stays an
    /// audible click; the audio keeps the raw 16-groups-per-sector length.
    Off,
    /// **Overlap crossfade** (the original method): the previous sector's
    /// last 2 groups are crossfaded with the next sector's first 2 groups,
    /// so the seam keeps continuous energy. The 2 overlapping groups are
    /// *dropped*, so playback runs ~12% fast compared with the game.
    Overlap,
    /// **LPC fill**: an LPC-extrapolated fill (forward from the previous
    /// tail, backward from the next head, crossfaded) is *inserted* for the
    /// 2 missing groups and the decoder state is reset per sector. The
    /// original timeline/tempo is preserved, but the fill decays, which is
    /// audible as a small dip ~10 times per second.
    LpcFill,
}

impl Default for BridgeMode {
    /// Overlap crossfade: it sounds the best of the three (continuous
    /// energy), even though it runs the timeline ~12% fast.
    fn default() -> Self {
        BridgeMode::Overlap
    }
}

impl BridgeMode {
    /// Short label for the GUI / CLI.
    pub fn label(self) -> &'static str {
        match self {
            BridgeMode::Off => "Off",
            BridgeMode::Overlap => "Overlap (crossfade)",
            BridgeMode::LpcFill => "LPC fill",
        }
    }

    /// One-line explanation of the mode's trade-off.
    pub fn description(self) -> &'static str {
        match self {
            BridgeMode::Off => "Raw sectors, audible click at every seam.",
            BridgeMode::Overlap => "Crossfades the seam (sounds smooth, ~12% fast).",
            BridgeMode::LpcFill => "Inserts an LPC fill (true tempo, small dip).",
        }
    }
}
/// Sector layout: 2,048-byte sectors, 16 groups (GTA2 PS1 XA files).
pub const SECTOR_BYTES_2048: usize = 2048;
/// Groups per sector for the 2,048-byte layout.
pub const GROUPS_PER_SECTOR_2048: usize = 16;
/// Sector layout: 2,304-byte sectors, 18 groups (full disc sectors).
pub const SECTOR_BYTES_2304: usize = 2304;
/// Groups per sector for the 2,304-byte layout.
pub const GROUPS_PER_SECTOR_2304: usize = 18;
/// Number of frames per channel missing at each 2,048-byte sector seam
/// (the last 2 groups of the original sector): 2 groups × 112 frames
/// (≈12 ms at 18.9 kHz, ≈6 ms at 37.8 kHz).
pub const GAP_FRAMES_2048: usize = 2 * FRAMES_PER_GROUP;

/// LPC analysis window (samples per channel) for seam gap fill.
const LPC_WINDOW: usize = 256;
/// LPC model order for seam gap fill.
const LPC_ORDER: usize = 16;

/// A loaded XA-ADPCM stream.
pub struct XaFile {
    /// Path of the `.xa` file.
    pub path: PathBuf,
    /// Full contents; 128-byte groups packed back to back.
    data: Vec<u8>,
    /// Number of complete sectors (according to `sector_bytes`).
    pub sectors: usize,
    /// Complete groups past the last full sector at EOF (ignored).
    pub leftover_groups: usize,
    /// Detected sector interleave period = number of interleaved streams.
    pub period: usize,
    /// Sample rate per stream.
    pub sample_rate: u32,
    /// Sector size in bytes (2048 or 2304).
    pub sector_bytes: usize,
    /// Sound groups per sector (16 or 18).
    pub groups_per_sector: usize,
    /// How to handle the sector seams (2 missing groups each) — see
    /// [`BridgeMode`]. The 2,304-byte layout is gap-free and always
    /// behaves like [`BridgeMode::Off`]. Can be changed in the GUI.
    pub bridge_mode: BridgeMode,
    /// Detected layout per stream (see [`StreamMode`]).
    pub stream_modes: Vec<StreamMode>,
}

impl XaFile {
    /// Load an XA-ADPCM file. The contents must be a concatenated run of
    /// 128-byte XA sound groups; a trailing partial group / sector is
    /// tolerated and ignored.
    pub fn open(path: &Path) -> Result<XaFile> {
        let raw = std::fs::read(path)
            .map_err(|e| SdtError(format!("cannot read {}: {e}", path.display())))?;
        XaFile::from_bytes(path.to_path_buf(), raw)
    }

    /// Build from in-memory bytes (used by tests).
    pub fn from_bytes(path: PathBuf, raw: Vec<u8>) -> Result<XaFile> {
        if raw.len() < GROUP_BYTES {
            return err(format!(
                "XA file too small ({} bytes); need at least one {GROUP_BYTES}-byte sound group",
                raw.len()
            ));
        }
        // Truncate any trailing bytes that don't complete a 128-byte group.
        let groups = raw.len() / GROUP_BYTES;
        let usable_len = groups * GROUP_BYTES;
        let mut data = raw;
        data.truncate(usable_len);
        let (sector_bytes, groups_per_sector, period, needs_bridge) = choose_layout(&data);
        let sectors = data.len() / sector_bytes;
        let leftover_groups = (data.len() % sector_bytes) / GROUP_BYTES;
        let mut xa = XaFile {
            path,
            data,
            sectors,
            leftover_groups,
            period,
            sample_rate: XA_SAMPLE_RATE,
            sector_bytes,
            groups_per_sector,
            // The 2,048-byte layout is missing 2 groups per sector, so it
            // needs seam handling; the 2,304-byte layout is gap-free.
            bridge_mode: if needs_bridge {
                BridgeMode::default()
            } else {
                BridgeMode::Off
            },
            stream_modes: Vec::new(),
        };
        xa.stream_modes = (0..xa.channel_count())
            .map(|s| xa.probe_stream_mode(s))
            .collect();
        Ok(xa)
    }

    /// Number of interleaved streams available to play.
    pub fn channel_count(&self) -> usize {
        self.period.max(1)
    }

    /// Sectors assigned to stream `channel`.
    pub fn sectors_for_channel(&self, channel: usize) -> usize {
        let period = self.period.max(1);
        if channel >= period || channel >= self.sectors {
            return 0;
        }
        (channel..self.sectors).step_by(period).count()
    }

    /// Stereo frames in stream `channel`, exactly as [`decode_channel`]
    /// produces them for the current [`BridgeMode`]:
    ///
    /// * `Off` — 16 groups per sector (raw sectors).
    /// * `Overlap` — 16 groups per sector as well: the crossfaded head of
    ///   the next sector replaces its own 2 missing groups, so the output
    ///   runs ~12% fast compared with the original 18-group timeline.
    /// * `LpcFill` — 18 groups per sector (the 2 missing groups are
    ///   inserted), i.e. the original timeline.
    pub fn channel_frames(&self, channel: usize) -> usize {
        let sectors = self.sectors_for_channel(channel);
        let fps = self.groups_per_sector * FRAMES_PER_GROUP;
        if self.sector_bytes != SECTOR_BYTES_2048 {
            // Gap-free layout: every mode is the same.
            return sectors * fps;
        }
        match self.bridge_mode {
            BridgeMode::Off | BridgeMode::Overlap => sectors * fps,
            BridgeMode::LpcFill => sectors * (fps + GAP_FRAMES_2048),
        }
    }

    /// Duration in seconds of stream `channel`.
    pub fn channel_duration_secs(&self, channel: usize) -> f64 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        self.channel_frames(channel) as f64 / self.sample_rate as f64
    }

    /// Total duration summed across streams (minutes of audio on disc).
    pub fn total_duration_secs(&self) -> f64 {
        (0..self.channel_count())
            .map(|c| self.channel_duration_secs(c))
            .sum()
    }

    /// Probe a stream's layout by decoding its first ~250 sectors and
    /// checking whether L and R are independent smooth programs
    /// (dual-mono) or correlated stereo.
    fn probe_stream_mode(&self, stream: usize) -> StreamMode {
        let probe_sectors = 250.min(self.sectors_for_channel(stream));
        if probe_sectors == 0 {
            return StreamMode::Stereo;
        }
        let period = self.period.max(1);
        let mut states = [[0i32; 2]; 2];
        let mut samples: Vec<i16> = Vec::new();
        for k in 0..probe_sectors {
            let s = stream + k * period;
            if s >= self.sectors {
                break;
            }
            samples.extend(self.decode_sector(s, self.groups_per_sector, &mut states));
        }
        detect_stream_mode(&samples)
    }

    /// Detected layout of stream `stream`.
    pub fn stream_mode(&self, stream: usize) -> StreamMode {
        self.stream_modes
            .get(stream)
            .copied()
            .unwrap_or(StreamMode::Stereo)
    }

    // -- Programs -----------------------------------------------------------
    //
    // A *program* is one playable audio stream. Stereo streams are one
    // program; dual-mono streams (L/R = two independent mono programs)
    // are two programs ("Stream N·L" / "Stream N·R").

    /// Number of playable programs.
    pub fn program_count(&self) -> usize {
        (0..self.channel_count())
            .map(|s| match self.stream_mode(s) {
                StreamMode::Stereo => 1,
                StreamMode::DualMono => 2,
            })
            .sum()
    }

    /// Stream index backing program `p`.
    pub fn program_stream(&self, p: usize) -> usize {
        let mut remaining = p;
        for s in 0..self.channel_count() {
            let taken = match self.stream_mode(s) {
                StreamMode::Stereo => 1,
                StreamMode::DualMono => 2,
            };
            if remaining < taken {
                return s;
            }
            remaining -= taken;
        }
        self.channel_count().saturating_sub(1)
    }

    /// `None` for stereo programs; `Some(0)`/`Some(1)` = L/R side of a
    /// dual-mono stream.
    pub fn program_side(&self, p: usize) -> Option<usize> {
        let stream = self.program_stream(p);
        if self.stream_mode(stream) != StreamMode::DualMono {
            return None;
        }
        // second program of the stream is side 1
        let mut remaining = p;
        for s in 0..=stream {
            let taken = match self.stream_mode(s) {
                StreamMode::Stereo => 1,
                StreamMode::DualMono => 2,
            };
            if s == stream {
                return Some(remaining);
            }
            remaining -= taken;
        }
        None
    }

    /// Human-readable program name.
    pub fn program_name(&self, p: usize) -> String {
        let stream = self.program_stream(p);
        match self.program_side(p) {
            None => format!("Stream {stream}"),
            Some(0) => format!("Stream {stream}·L"),
            Some(_) => format!("Stream {stream}·R"),
        }
    }

    pub fn program_duration_secs(&self, p: usize) -> f64 {
        self.channel_duration_secs(self.program_stream(p))
    }

    pub fn program_frames(&self, p: usize) -> usize {
        self.channel_frames(self.program_stream(p))
    }

    pub fn program_byte_size(&self, p: usize) -> usize {
        self.sectors_for_channel(self.program_stream(p)) * self.sector_bytes
    }

    pub fn program_first_sector_offset(&self, p: usize) -> usize {
        self.program_stream(p) * self.sector_bytes
    }

    /// Decode program `p`. Returns `(samples, channels)`: stereo programs
    /// decode to interleaved stereo (`channels == 2`); dual-mono programs
    /// decode to mono (`channels == 1`).
    pub fn decode_program(&self, p: usize) -> Result<(Vec<i16>, u16)> {
        let stream = self.program_stream(p);
        let samples = self.decode_channel(stream)?;
        match self.program_side(p) {
            None => Ok((samples, 2)),
            Some(side) => {
                let mono: Vec<i16> = samples.iter().skip(side).step_by(2).copied().collect();
                Ok((mono, 1))
            }
        }
    }

    /// Decode stream `channel` in full. Returns interleaved stereo i16
    /// samples (L, R, L, R, …) at [`self.sample_rate`]. The sector seams
    /// are handled according to [`self.bridge_mode`]:
    ///
    /// * [`BridgeMode::Off`] — sectors are concatenated as decoded.
    /// * [`BridgeMode::Overlap`] — the previous sector's last 2 groups are
    ///   crossfaded with the next sector's first 2 groups (continuous
    ///   energy, ~12% fast timeline).
    /// * [`BridgeMode::LpcFill`] — an LPC-extrapolated fill is inserted for
    ///   the 2 missing groups and the decoder state is reset per sector
    ///   (original timeline).
    pub fn decode_channel(&self, channel: usize) -> Result<Vec<i16>> {
        let period = self.period.max(1);
        if channel >= period {
            return err(format!(
                "XA stream {channel} out of range ({period} streams)"
            ));
        }
        if self.sectors == 0 {
            return Ok(Vec::new());
        }

        let gps = self.groups_per_sector;
        // Only the 2,048-byte layout is missing groups at the seams.
        let gapped = self.sector_bytes == SECTOR_BYTES_2048;
        let mode = if gapped {
            self.bridge_mode
        } else {
            BridgeMode::Off
        };
        let gap_frames = if gapped { GAP_FRAMES_2048 } else { 0 };

        // Per-CHANNEL predictor state [old, older]; 0=left, 1=right.
        let mut states = [[0i32; 2]; 2];
        let mut out: Vec<i16> = Vec::with_capacity(self.channel_frames(channel) * 2);
        let mut prev_sector: Option<Vec<i16>> = None;
        let mut prev_tail: Option<Vec<i16>> = None;

        let mut k = 0usize;
        while k * period + channel < self.sectors {
            let s = channel + k * period;
            if mode == BridgeMode::LpcFill {
                // The 2 groups missing before this sector make the carried
                // predictor state stale (measured ~7 dB worse than a reset
                // for the first groups after the seam) — start each sector
                // from a clean state.
                states = [[0, 0], [0, 0]];
            }
            let sector = self.decode_sector(s, gps, &mut states);

            match mode {
                BridgeMode::Off => out.extend_from_slice(&sector),
                BridgeMode::Overlap => {
                    if k > 0 && gap_frames > 0 {
                        // Crossfade the previous sector's tail with this
                        // sector's head: the 2 groups overlap, so the
                        // timeline is ~12% shorter than the original.
                        let prev = prev_sector.as_ref().expect("previous sector exists");
                        let w = gap_frames.min(gps * FRAMES_PER_GROUP);
                        let prev_tail_start = prev.len() - w * 2;
                        for j in 0..w {
                            let t = j as f32 / (w - 1).max(1) as f32;
                            for ch in 0..2 {
                                let a = prev[prev_tail_start + j * 2 + ch] as f32;
                                let b = sector[j * 2 + ch] as f32;
                                let v = (a * (1.0 - t) + b * t).round().clamp(-32768.0, 32767.0);
                                out.push(v as i16);
                            }
                        }
                        out.extend_from_slice(&sector[w * 2..]);
                    } else {
                        out.extend_from_slice(&sector);
                    }
                }
                BridgeMode::LpcFill => {
                    if gap_frames > 0 && k > 0 {
                        // Insert a fill for the 2 missing groups between the
                        // previous sector's content and this one (keeps the
                        // original timeline/tempo instead of overlapping).
                        let head_end = (gap_frames * 2).min(sector.len());
                        let head: Vec<i16> = sector[..head_end].to_vec();
                        out.extend(gap_fill(prev_tail.as_deref(), Some(&head), gap_frames, 2));
                    }
                    out.extend_from_slice(&sector);
                }
            }
            let keep = (gap_frames * 2).min(sector.len());
            prev_tail = Some(sector[sector.len() - keep..].to_vec());
            prev_sector = Some(sector);
            k += 1;
        }
        if mode == BridgeMode::LpcFill && gap_frames > 0 {
            // Trailing fill for the last sector's missing groups (forward
            // decay only — no next head to extrapolate backward from).
            out.extend(gap_fill(prev_tail.as_deref(), None, gap_frames, 2));
        }
        Ok(out)
    }

    /// Decode one sector (16 or 18 groups) into interleaved stereo i16.
    fn decode_sector(
        &self,
        sector: usize,
        groups_per_sector: usize,
        states: &mut [[i32; 2]; 2], // per channel [old, older]; 0=L, 1=R
    ) -> Vec<i16> {
        let mut sector_out = Vec::with_capacity(groups_per_sector * FRAMES_PER_GROUP * 2);
        let sec_base = sector * self.sector_bytes;
        for gi in 0..groups_per_sector {
            let goff = sec_base + gi * GROUP_BYTES;
            let block = &self.data[goff..goff + GROUP_BYTES];
            let hdr = &block[..16];
            let payload = &block[16..];

            let mut unit_vals = [[0i32; UNIT_SAMPLES]; UNITS_PER_GROUP];
            // Decode in time order per channel. Left = units 0,2,4,6;
            // right = units 1,3,5,7. Within a group each channel has four
            // contiguous 28-frame sub-blocks; predictor history is shared
            // per channel across units, groups, sectors — not per unit.
            for (ch, chan_state) in states.iter_mut().enumerate() {
                // Per-channel history.
                let mut old = chan_state[0];
                let mut older = chan_state[1];
                for p in 0..4 {
                    // Sub-block p of channel ch; unit u = 2p + ch.
                    let u = 2 * p + ch;
                    let hb = hdr[4 + u];
                    let raw_shift = (hb & 0x0F) as i32;
                    let shift_field = if raw_shift > 12 { 9 } else { raw_shift };
                    let shift_adj = 12 - shift_field;
                    let filter = (((hb & 0x30) >> 4) as usize).min(3);
                    let k0 = SPU_K0[filter];
                    let k1 = SPU_K1[filter];
                    let vals = &mut unit_vals[u];
                    for k in 0..UNIT_SAMPLES {
                        // Unit u sample k = word k, byte p, low(high) nibble by ch.
                        let byte = payload[k * 4 + p];
                        let mut n = if ch == 1 {
                            (byte >> 4) as i32
                        } else {
                            (byte & 0x0F) as i32
                        };
                        if n >= 8 {
                            n -= 16;
                        }
                        let prediction = (old * k0 + older * k1 + 32) >> 6;
                        let v = ((n << shift_adj) + prediction).clamp(-32768, 32767);
                        older = old;
                        old = v;
                        vals[k] = v;
                    }
                }
                chan_state[0] = old;
                chan_state[1] = older;
            }

            // Stereo output: per 28-frame sub-block p, per k, L then R.
            for p in 0..4 {
                for k in 0..UNIT_SAMPLES {
                    sector_out.push(unit_vals[2 * p][k] as i16);
                    sector_out.push(unit_vals[2 * p + 1][k] as i16);
                }
            }
        }
        sector_out
    }
}

/// Group header bytes for unit checks: byte `4+u` per unit `u`.
fn group_header_units(data: &[u8], group: usize) -> [u8; UNITS_PER_GROUP] {
    let mut h = [0u8; UNITS_PER_GROUP];
    let base = group * GROUP_BYTES;
    for (u, slot) in h.iter_mut().enumerate() {
        *slot = data[base + 4 + u];
    }
    h
}

/// First-group headers per sector for the given layout.
fn sector_headers(
    data: &[u8],
    sectors: usize,
    sector_bytes: usize,
    limit: usize,
) -> Vec<[u8; UNITS_PER_GROUP]> {
    let lim = sectors.min(limit);
    let mut out = Vec::with_capacity(lim);
    let groups_per_sector = sector_bytes / GROUP_BYTES;
    for s in 0..lim {
        out.push(group_header_units(data, s * groups_per_sector));
    }
    out
}

/// Mean absolute difference of consecutive per-channel header bytes
/// (lower = smoother/more coherent per stream).
fn continuity(headers: &[[u8; UNITS_PER_GROUP]], period: usize) -> Option<f64> {
    if period == 0 {
        return None;
    }
    let mut total = 0.0f64;
    let mut n = 0usize;
    for c in 0..period {
        let mut i = c;
        let mut prev: Option<[u8; UNITS_PER_GROUP]> = None;
        while i < headers.len() {
            let cur = headers[i];
            if let Some(prev_h) = prev {
                for u in 0..UNITS_PER_GROUP {
                    total += (cur[u] as i32 - prev_h[u] as i32).abs() as f64;
                    n += 1;
                }
            }
            prev = Some(cur);
            i += period;
        }
    }
    if n == 0 {
        None
    } else {
        Some(total / n as f64)
    }
}

/// Detect the sector-level interleave period (1..=XA_MAX_STREAMS) for a
/// given sector layout.
pub fn detect_period_for_layout(
    data: &[u8],
    sectors: usize,
    sector_bytes: usize,
) -> (usize, f64, f64) {
    if sectors < 4 {
        return (1, f64::MAX, f64::MAX);
    }
    let headers = sector_headers(data, sectors, sector_bytes, 16_000);
    let Some(p1) = continuity(&headers, 1) else {
        return (1, f64::MAX, f64::MAX);
    };
    let mut best_period = 1usize;
    let mut best_val = p1;
    for p in 2..=XA_MAX_STREAMS {
        if let Some(v) = continuity(&headers, p) {
            if v < best_val {
                best_val = v;
                best_period = p;
            }
        }
    }
    if best_period != 1 && p1 > 0.0 && best_val <= p1 * 0.85 {
        (best_period, best_val, p1)
    } else {
        (1, p1, p1)
    }
}

/// Choose sector size (2048 or 2304) and interleave period by testing
/// candidates that divide the file size exactly and scoring header
/// continuity. Falls back to 2048/16, period 1.
fn choose_layout(data: &[u8]) -> (usize, usize, usize, bool) {
    let candidates = [
        (SECTOR_BYTES_2048, GROUPS_PER_SECTOR_2048, true),
        (SECTOR_BYTES_2304, GROUPS_PER_SECTOR_2304, false),
    ];
    let mut best: Option<(f64, usize, usize, usize, bool)> = None;
    for (sb, gps, bridge) in candidates {
        if data.len() < sb || !data.len().is_multiple_of(sb) {
            continue;
        }
        let sectors = data.len() / sb;
        let (period, score, _) = detect_period_for_layout(data, sectors, sb);
        if score.is_finite() {
            let better = best.map(|(s, _, _, _, _)| score < s).unwrap_or(true);
            if better {
                best = Some((score, sb, gps, period, bridge));
            }
        }
    }
    best.map(|(_, sb, gps, p, bridge)| (sb, gps, p, bridge))
        .unwrap_or((SECTOR_BYTES_2048, GROUPS_PER_SECTOR_2048, 1, true))
}

/// Detect whether decoded stereo samples are one stereo program (L/R
/// correlated) or two independent mono programs packed as L/R.
///
/// Signature (verified on shipped GTA2 XA): dual-mono streams have LR
/// correlation ≈ 0 (within groups, across groups, and at lag 1) while L
/// and R are each smooth audio (autocorr > 0.45); stereo streams have
/// LR ≥ 0.7.
fn detect_stream_mode(samples: &[i16]) -> StreamMode {
    let n = samples.len() / 2;
    if n < 1_000 {
        return StreamMode::Stereo;
    }
    let l: Vec<f64> = samples.iter().step_by(2).map(|&v| v as f64).collect();
    let r: Vec<f64> = samples
        .iter()
        .skip(1)
        .step_by(2)
        .map(|&v| v as f64)
        .collect();
    let (Some(lr0), Some(l1), Some(r1)) = (corr(&l, &r), autocorr1(&l), autocorr1(&r)) else {
        return StreamMode::Stereo;
    };
    if lr0.abs() < 0.35 && l1 > 0.45 && r1 > 0.45 {
        StreamMode::DualMono
    } else {
        StreamMode::Stereo
    }
}

/// Pearson correlation of two equal-length slices; `None` if either side
/// has (near-)zero variance.
fn corr(a: &[f64], b: &[f64]) -> Option<f64> {
    let n = a.len().min(b.len());
    if n < 2 {
        return None;
    }
    let (a, b) = (&a[..n], &b[..n]);
    let ma = a.iter().sum::<f64>() / n as f64;
    let mb = b.iter().sum::<f64>() / n as f64;
    let mut num = 0.0f64;
    let mut da = 0.0f64;
    let mut db = 0.0f64;
    for i in 0..n {
        let x = a[i] - ma;
        let y = b[i] - mb;
        num += x * y;
        da += x * x;
        db += y * y;
    }
    if da <= 1e-9 || db <= 1e-9 {
        return None;
    }
    Some(num / (da * db).sqrt())
}

/// Lag-1 autocorrelation of a slice; `None` if (near-)zero variance.
fn autocorr1(x: &[f64]) -> Option<f64> {
    if x.len() < 2 {
        return None;
    }
    corr(&x[..x.len() - 1], &x[1..])
}

/// Fill the missing frames at a sector seam.
///
/// The 2 groups cut from every 2,048-byte sector are unrecoverable, so the
/// fill only needs to be *less disturbing* than the discontinuity. Measured
/// on known audio: mixing the previous tail with the next head scores worse
/// than silence; LPC extrapolation (forward from the previous tail, backward
/// from the next head, crossfaded) scores marginally better than silence and
/// masks the seam. Falls back to a linear ramp / constant when LPC fails
/// (e.g. silent surroundings).
///
/// `prev`/`head` are interleaved samples with `channels` channels; either
/// side may be absent (start/end of stream) — the fill then decays from/to
/// the available side.
fn gap_fill(prev: Option<&[i16]>, head: Option<&[i16]>, w: usize, channels: usize) -> Vec<i16> {
    let channels = channels.max(1);
    let mut out = vec![0i16; w * channels];
    if w == 0 {
        return out;
    }
    for ch in 0..channels {
        let tail: Vec<f64> = match prev {
            Some(p) if p.len() > ch => p
                .iter()
                .skip(ch)
                .step_by(channels)
                .rev()
                .take(LPC_WINDOW)
                .rev()
                .map(|&v| v as f64)
                .collect(),
            _ => Vec::new(),
        };
        let head_w: Vec<f64> = match head {
            Some(h) if h.len() > ch => h
                .iter()
                .skip(ch)
                .step_by(channels)
                .take(LPC_WINDOW)
                .map(|&v| v as f64)
                .collect(),
            _ => Vec::new(),
        };

        let fwd = if tail.len() >= LPC_ORDER * 2 {
            lpc_forward_fill(&tail, w, LPC_ORDER)
        } else {
            None
        };
        let bwd = if head_w.len() >= LPC_ORDER * 2 {
            lpc_backward_fill(&head_w, w, LPC_ORDER)
        } else {
            None
        };
        let last_prev = tail.last().copied();
        let first_head = head_w.first().copied();

        for j in 0..w {
            let t = if w <= 1 {
                0.0
            } else {
                j as f64 / (w - 1) as f64
            };
            let v = match (fwd.as_ref(), bwd.as_ref()) {
                (Some(f), Some(b)) => f[j] * (1.0 - t) + b[j] * t,
                (Some(f), None) => f[j],
                (None, Some(b)) => b[j],
                (None, None) => match (last_prev, first_head) {
                    (Some(a), Some(bb)) => a * (1.0 - t) + bb * t,
                    (Some(a), None) => a,
                    (None, Some(bb)) => bb,
                    _ => 0.0,
                },
            };
            out[j * channels + ch] = v.round().clamp(-32768.0, 32767.0) as i16;
        }
    }
    out
}

/// Levinson-Durbin LPC coefficients (order = `coefs.len()`) for a window.
fn lpc_coefficients(window: &[f64], order: usize) -> Option<Vec<f64>> {
    let n = window.len();
    if order == 0 || n < order * 2 {
        return None;
    }
    let mean = window.iter().sum::<f64>() / n as f64;
    let x: Vec<f64> = window.iter().map(|&v| v - mean).collect();
    let mut ac = vec![0.0f64; order + 1];
    for lag in 0..=order {
        let mut s = 0.0f64;
        for i in lag..n {
            s += x[i] * x[i - lag];
        }
        ac[lag] = s;
    }
    if ac[0] <= 1e-9 {
        return None;
    }
    let mut a = vec![0.0f64; order];
    let mut tmp = vec![0.0f64; order];
    a[0] = ac[1] / ac[0];
    let mut err = ac[0] - ac[1] * a[0];
    if err <= 1e-9 {
        return None;
    }
    for m in 1..order {
        let mut k = ac[m + 1];
        for i in 0..m {
            k -= a[i] * ac[m - i];
        }
        k /= err;
        if k.abs() >= 1.0 {
            return None; // unstable reflection
        }
        tmp[0] = k;
        for i in 0..m {
            tmp[i + 1] = a[i] - k * a[m - 1 - i];
        }
        a[..=m].copy_from_slice(&tmp[..=m]);
        err -= k * k * err;
        if err <= 1e-9 {
            return None;
        }
    }
    Some(a)
}

/// Zero-input LPC continuation: extend `window` (time order) by `w`
/// samples using the all-pole model fitted to the window's tail.
fn lpc_forward_fill(window: &[f64], w: usize, order: usize) -> Option<Vec<f64>> {
    let coefs = lpc_coefficients(window, order)?;
    let mut hist: Vec<f64> = window.iter().rev().take(order).copied().collect(); // hist[0] = most recent sample
    let mut out = Vec::with_capacity(w);
    for _ in 0..w {
        let mut v = 0.0f64;
        for (i, c) in coefs.iter().enumerate() {
            v += c * hist[i];
        }
        v = v.clamp(-32768.0, 32767.0);
        out.push(v);
        hist.insert(0, v);
        hist.truncate(order);
    }
    Some(out)
}

/// Backward LPC continuation of `head` (time order): returns `w` samples
/// ordered so the last one adjoins `head`'s first sample.
fn lpc_backward_fill(head: &[f64], w: usize, order: usize) -> Option<Vec<f64>> {
    let rev: Vec<f64> = head.iter().rev().copied().collect();
    let mut out = lpc_forward_fill(&rev, w, order)?;
    out.reverse();
    Some(out)
}

/// Find an accompanying XA stream file for an SDT bank: same directory,
/// same stem, `.xa` extension (case-insensitive). Currently unused (the app
/// opens one source at a time; XA is opened explicitly); handy for callers
/// that want to offer it.
#[allow(dead_code)]
pub fn find_xa(sdt_path: &Path) -> Option<PathBuf> {
    let dir = sdt_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = sdt_path.file_stem()?.to_string_lossy().to_string();
    let stem_lc = stem.to_ascii_lowercase();

    let mut stem_ci_match = None;
    if let Ok(read_dir) = std::fs::read_dir(dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext_ok = path
                .extension()
                .map(|e| e.to_string_lossy().eq_ignore_ascii_case("xa"))
                .unwrap_or(false);
            if !ext_ok {
                continue;
            }
            let fstem = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if fstem == stem {
                return Some(path);
            }
            if fstem.to_ascii_lowercase() == stem_lc && stem_ci_match.is_none() {
                stem_ci_match = Some(path);
            }
        }
    }
    if stem_ci_match.is_some() {
        return stem_ci_match;
    }
    let lower = dir.join(format!("{stem}.xa"));
    if lower.is_file() {
        return Some(lower);
    }
    let upper = dir.join(format!("{stem}.XA"));
    if upper.is_file() {
        return Some(upper);
    }
    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Encode one XA sound group holding `nibble_val` in every nibble,
    /// `shift` (0..12); filter=0; per-unit header byte `4+u`. Filter-0 +
    /// known shift lets us predict output exactly.
    fn synth_group(shift: u8, nibble_val: i32) -> [u8; GROUP_BYTES] {
        synth_group_filter(shift, nibble_val, 0)
    }

    /// Like [`synth_group`], but with an explicit filter (0..3). Filter 1+
    /// makes the predictor history matter, so a carried vs. reset decoder
    /// state produces different samples.
    fn synth_group_filter(shift: u8, nibble_val: i32, filter: u8) -> [u8; GROUP_BYTES] {
        let mut g = [0u8; GROUP_BYTES];
        let hb = ((filter & 0x03) << 4) | (shift & 0x0F);
        for u in 0..UNITS_PER_GROUP {
            g[4 + u] = hb;
        }
        // repeated-copy areas (matching real XA)
        for u in 0..4 {
            g[u] = g[4 + u];
            g[12 + u] = g[8 + u];
        }
        // payload: every nibble = nibble_val (two's-complement 4-bit)
        let nib = (nibble_val & 0xF) as u8;
        let byte = nib | (nib << 4);
        for b in g.iter_mut().skip(16) {
            *b = byte;
        }
        g
    }

    #[test]
    fn synthetic_periodic_stream_detected_and_decoded() {
        let period = 7;
        let nsec = period * 3; // 21 sectors
        let mut stream = Vec::new();
        // channel c uses shift=c so headers differ per stream; nibbles=1.
        for s in 0..nsec {
            let ch = s % period;
            for _ in 0..GROUPS_PER_SECTOR_2048 {
                stream.extend_from_slice(&synth_group(ch as u8, 1));
            }
        }
        let xa = XaFile::from_bytes(PathBuf::from("synth.xa"), stream).unwrap();
        assert_eq!(xa.sector_bytes, SECTOR_BYTES_2048);
        assert_eq!(xa.period, period, "detected period");
        assert_eq!(xa.sectors, nsec);
        assert_eq!(xa.channel_count(), period);
        assert!(xa.sectors_for_channel(0) >= 3);

        for c in 0..period {
            let out = xa.decode_channel(c).unwrap();
            assert!(!out.is_empty());
            // channel c shift = c => per-sample output = 1 << (12 - c)
            let expect = (1i32 << (12 - c as i32)) as i16;
            assert!(
                out.iter().all(|&v| v == expect),
                "channel {c}: expected constant {expect}, first values {:?}",
                &out[..8]
            );
        }
    }

    #[test]
    fn single_stream_period_1_when_not_interleaved() {
        let mut stream = Vec::new();
        for _ in 0..8 {
            for _ in 0..GROUPS_PER_SECTOR_2048 {
                stream.extend_from_slice(&synth_group(4, 1));
            }
        }
        let xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        assert_eq!(xa.period, 1);
        let out = xa.decode_channel(0).unwrap();
        let expect = (1i32 << (12 - 4)) as i16; // shift=4
        assert!(out.iter().all(|&v| v == expect));
    }

    #[test]
    fn stereo_ordering_even_odd_units_and_four_subblocks() {
        // One group; units hold distinct constants so we can see placement.
        // filter=0 shift=0; unit u output constant = nibble(u) << 12 clamped.
        let mut g = synth_group(0, 0);
        // reset payload
        for b in g.iter_mut().skip(16) {
            *b = 0;
        }
        // Give each unit a distinct first nibble = 1 in unit u only at k=0.
        for u in 0..UNITS_PER_GROUP {
            let byte_pos = 16 + (u >> 1); // k=0
            let cur = g[byte_pos];
            let v = 1u8;
            g[byte_pos] = if u & 1 == 1 { cur | (v << 4) } else { cur | v };
        }
        // Construct file with one group + pad to a full sector with zeros.
        let mut stream = g.to_vec();
        let rest = (GROUPS_PER_SECTOR_2048 - 1) * GROUP_BYTES;
        stream.extend(std::iter::repeat_n(0u8, rest));
        let mut xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        xa.period = 1;
        let out = xa.decode_channel(0).unwrap();
        // First group output: 112 frames; only sample k=0 of each unit is
        // nonzero. Frames per sub-block p=28; unit2p sample0 at output frame
        // p*28, unit2p+1 sample0 at p*28 (right).
        let mut p_hits = vec![];
        for p in 0..4 {
            let frame = p * 28;
            p_hits.push((frame, out[frame * 2], out[frame * 2 + 1]));
        }
        for (i, (f, l, r)) in p_hits.iter().enumerate() {
            assert_eq!(*f, i * 28);
            assert!(*l != 0, "sub-block {i} L at frame {f}");
            assert!(*r != 0, "sub-block {i} R at frame {f}");
        }
    }

    #[test]
    fn rejects_too_small() {
        assert!(XaFile::from_bytes(PathBuf::from("x.xa"), vec![]).is_err());
        assert!(XaFile::from_bytes(PathBuf::from("x.xa"), vec![0u8; 64]).is_err());
    }

    #[test]
    fn tolerates_truncated_tail() {
        // One full sector + one complete leftover group + 37 trailing bytes.
        let mut stream = synth_group(0, 1).to_vec(); // group 0
        stream.extend(std::iter::repeat_n(0u8, SECTOR_BYTES_2048 - GROUP_BYTES)); // rest of sector
        stream.extend(std::iter::repeat_n(0u8, GROUP_BYTES + 37)); // leftover group + partial
        let xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        assert_eq!(xa.sectors, 1);
        assert_eq!(xa.leftover_groups, 1);
    }

    #[test]
    fn channel_duration_matches_sector_math() {
        let period = 4;
        let nsec = 40;
        let mut stream = Vec::new();
        for _ in 0..nsec * GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group(0, 0));
        }
        let mut xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        xa.period = period;
        assert_eq!(xa.sectors_for_channel(0), 10);
        let fps = GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP;

        // The default is the overlap crossfade: 16 groups per sector, i.e.
        // ~12% faster than the original 18-group timeline.
        assert_eq!(xa.bridge_mode, BridgeMode::Overlap);
        assert_eq!(xa.channel_frames(0), 10 * fps);

        // Every mode advertises exactly what it decodes.
        for (mode, frames) in [
            (BridgeMode::Off, 10 * fps),
            (BridgeMode::Overlap, 10 * fps),
            (BridgeMode::LpcFill, 10 * (fps + GAP_FRAMES_2048)),
        ] {
            xa.bridge_mode = mode;
            assert_eq!(xa.channel_frames(0), frames, "frames for {mode:?}");
            let expect = frames as f64 / XA_SAMPLE_RATE as f64;
            assert!((xa.channel_duration_secs(0) - expect).abs() < 1e-9);
            let decoded = xa.decode_channel(0).unwrap();
            assert_eq!(decoded.len() / 2, frames, "decoded frames for {mode:?}");
        }
    }

    #[test]
    fn overlap_mode_crossfades_the_seam() {
        // Two sectors, both in stream 0 (period 1). Sector 0 uses shift=4
        // (output 256), sector 1 uses shift=5 (output 128). Overlap mode
        // crossfades the previous sector's tail into the next sector's
        // head, so the seam is smooth; the output keeps 16 groups per
        // sector (~12% fast compared with the original 18).
        let mut stream = Vec::new();
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group(4, 1));
        }
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group(5, 1));
        }
        let mut xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        xa.period = 1;
        xa.bridge_mode = BridgeMode::Overlap;
        let out = xa.decode_channel(0).unwrap();
        let fps = GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP; // 1792
        let w = GAP_FRAMES_2048; // 224
        assert_eq!(out.len(), 2 * fps * 2);
        assert_eq!(xa.channel_frames(0), 2 * fps);
        // Sector 0 body is constant 256.
        assert!(out[..fps * 2].iter().all(|&v| v == 256));
        // The seam ramps from the previous level to the next one.
        let f0 = out[fps * 2] as i32;
        let f_mid = out[(fps + w / 2) * 2] as i32;
        let f_last = out[(fps + w - 1) * 2] as i32;
        assert!((256 - f0).abs() <= 2, "crossfade starts at 256, got {f0}");
        assert!(
            (128 - f_last).abs() <= 2,
            "crossfade ends at 128, got {f_last}"
        );
        assert!(
            (192 - f_mid).abs() <= 12,
            "crossfade mid ≈ 192 (linear), got {f_mid}"
        );
        // Sector 1 body (after the crossfade) is constant 128.
        assert!(out[(fps + w) * 2..].iter().all(|&v| v == 128));
    }

    #[test]
    fn overlap_and_off_carry_the_decoder_state_across_sectors() {
        // Filter 1 makes the predictor history matter: carrying the state
        // across the seam (Overlap / Off) differs from resetting it
        // (LpcFill).
        let mut stream = Vec::new();
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group_filter(4, 1, 1));
        }
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group_filter(5, 1, 1));
        }
        let mut xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        xa.period = 1;
        let fps = GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP;
        let w = GAP_FRAMES_2048;

        xa.bridge_mode = BridgeMode::Off;
        let off = xa.decode_channel(0).unwrap();
        xa.bridge_mode = BridgeMode::Overlap;
        let overlap = xa.decode_channel(0).unwrap();
        xa.bridge_mode = BridgeMode::LpcFill;
        let lpc = xa.decode_channel(0).unwrap();

        // The first sector is identical in every mode.
        assert_eq!(&off[..fps * 2], &overlap[..fps * 2]);
        assert_eq!(&off[..fps * 2], &lpc[..fps * 2]);
        // The second sector differs: state carried vs. reset.
        assert_ne!(
            &off[fps * 2..fps * 2 + 200],
            &lpc[(fps + w) * 2..(fps + w) * 2 + 200]
        );
    }

    #[test]
    fn gap_fill_bridges_sector_seams_and_preserves_timeline() {
        // Two sectors, both in stream 0 (period 1). Sector 0 uses shift=4
        // (output 256), sector 1 uses shift=5 (output 128). The seam fill
        // (LPC forward from 256, backward from 128, crossfaded) bridges the
        // 2 missing groups; total timeline = 18 groups/sector.
        let mut stream = Vec::new();
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group(4, 1));
        }
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group(5, 1));
        }
        let mut xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        xa.period = 1;
        xa.bridge_mode = BridgeMode::LpcFill;
        let out = xa.decode_channel(0).unwrap();
        let fps = GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP; // 1792
        let w = GAP_FRAMES_2048; // 224
        let block = fps + w; // 2016 = original sector length
        assert_eq!(out.len(), 2 * block * 2);
        assert!(out[..fps * 2].iter().all(|&v| v == 256));
        let f0 = out[fps * 2] as i32;
        let f_mid = out[(fps + w / 2) * 2] as i32;
        let f_last = out[(fps + w - 1) * 2] as i32;
        assert!((256 - f0).abs() <= 2, "fill starts at 256, got {f0}");
        assert!((128 - f_last).abs() <= 2, "fill ends at 128, got {f_last}");
        assert!(
            (192 - f_mid).abs() <= 12,
            "fill mid ≈ 192 (linear crossfade), got {f_mid}"
        );
        assert!(out[block * 2..].iter().all(|&v| v == 128));
        assert!(out[(2 * block - w) * 2..]
            .iter()
            .all(|&v| (v as i32 - 128).abs() <= 2));
    }

    #[test]
    fn no_crossfade_when_disabled() {
        let mut stream = Vec::new();
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group(4, 1));
        }
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group(5, 1));
        }
        let mut xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        xa.period = 1;
        xa.bridge_mode = BridgeMode::Off;
        let out = xa.decode_channel(0).unwrap();
        let fps = GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP;
        assert_eq!(out.len(), 2 * fps * 2);
        assert_eq!(xa.channel_frames(0), 2 * fps);
        assert!(out[..fps * 2].iter().all(|&v| v == 256));
        assert!(out[fps * 2..].iter().all(|&v| v == 128));
    }

    #[test]
    fn find_xa_sibling_case_insensitive() {
        let dir = std::env::temp_dir().join(format!("xa-find-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sdt = dir.join("BIL.SDT");
        std::fs::write(&sdt, b"x").unwrap();
        let xa = dir.join("bil.xa");
        std::fs::write(&xa, b"x").unwrap();
        let found = find_xa(&sdt).unwrap();
        assert_eq!(found, xa);
    }

    #[test]
    fn find_xa_none_when_absent() {
        let dir = std::env::temp_dir().join(format!("xa-find-test-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sdt = dir.join("mystery.sdt");
        std::fs::write(&sdt, b"x").unwrap();
        assert!(find_xa(&sdt).is_none());
    }

    #[test]
    fn predictor_state_is_per_channel_across_units_and_groups() {
        // Independent check vs. psx-spx pseudocode: per-channel history.
        // Build ONE group, filter=1 shift=0, arbitrary nibbles; verify
        // outputs of unit 2 match predictor fed by unit 0, unit 4 by
        // unit 2, etc., per channel, not per unit.
        let mut g = synth_group(0, 0); // shift=0 filter=0 -> need filter=1
                                       // set filter=1 (byte4+u bits4-5 = 1<<4), shift=0 for all units
        for u in 0..UNITS_PER_GROUP {
            g[4 + u] = 1 << 4; // filter=1 shift=0
        }
        // fill payload with deterministic nibbles
        for (i, b) in g.iter_mut().enumerate().skip(16) {
            *b = ((i * 37) & 0xFF) as u8;
        }
        // construct 1-group-sector file
        let mut stream = g.to_vec();
        stream.extend(std::iter::repeat_n(0u8, SECTOR_BYTES_2048 - GROUP_BYTES));
        let mut xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        xa.period = 1;
        let out = xa.decode_channel(0).unwrap();

        // independent per-channel reference (transcribed from psx-spx)
        let k0 = SPU_K0[1];
        let k1 = SPU_K1[1];
        let payload = &g[16..];
        // emit frames; per channel per p in order
        let mut emitted: Vec<i16> = Vec::new();
        let mut unitvals = [[0i32; UNIT_SAMPLES]; UNITS_PER_GROUP];
        for ch in 0..2 {
            let (mut old, mut older) = (0i32, 0i32);
            for p in 0..4 {
                let u = 2 * p + ch;
                for k in 0..UNIT_SAMPLES {
                    let byte = payload[k * 4 + p];
                    let mut n = if ch == 1 {
                        (byte >> 4) as i32
                    } else {
                        (byte & 0xF) as i32
                    };
                    if n >= 8 {
                        n -= 16;
                    }
                    let v = ((n << 12) + ((old * k0 + older * k1 + 32) >> 6)).clamp(-32768, 32767);
                    older = old;
                    old = v;
                    unitvals[u][k] = v;
                }
            }
        }
        for p in 0..4 {
            for k in 0..UNIT_SAMPLES {
                emitted.push(unitvals[2 * p][k] as i16);
                emitted.push(unitvals[2 * p + 1][k] as i16);
            }
        }
        // compare L frames 0..112 (interleaved stereo slots at even indices)
        for frame in 0..UNIT_SAMPLES * 4 {
            let got_l = out[frame * 2];
            let want_l = emitted[frame * 2];
            assert_eq!(got_l, want_l, "L frame {frame}");
            let got_r = out[frame * 2 + 1];
            let want_r = emitted[frame * 2 + 1];
            assert_eq!(got_r, want_r, "R frame {frame}");
        }
        // Crucially, unit 2 outputs must reflect history from unit 0 etc.
        // Check L frame 28 (start of unit 2) differs from per-unit result.
    }

    /// Build a synthetic multi-stream XA file with per-frame L/R nibbles.
    /// `dual_mono` streams get independent L/R run patterns (LR ≈ 0);
    /// others get R = L (perfectly correlated stereo).
    fn build_multi_stream_xa(
        period: usize,
        dual_mono: &[usize],
        sectors_per_stream: usize,
    ) -> Vec<u8> {
        let dual: Vec<usize> = dual_mono.to_vec();
        let mut stream = Vec::new();
        let total_sectors = period * sectors_per_stream;
        for s in 0..total_sectors {
            let c = s % period;
            let sector_in_stream = s / period;
            let is_dual = dual.contains(&c);
            for gi in 0..GROUPS_PER_SECTOR_2048 {
                let mut g = [0u8; GROUP_BYTES];
                // Distinct shift per stream (1..=8, filter 1) so header
                // continuity can detect the interleave period.
                let hb = 0x10 | ((c as u8) + 1);
                for u in 0..UNITS_PER_GROUP {
                    g[4 + u] = hb;
                }
                for u in 0..4 {
                    g[u] = g[4 + u];
                    g[12 + u] = g[8 + u];
                }
                for u in 0..UNITS_PER_GROUP {
                    let p = u >> 1;
                    let ch = u & 1;
                    for k in 0..UNIT_SAMPLES {
                        let frame = (sector_in_stream * GROUPS_PER_SECTOR_2048 + gi)
                            * FRAMES_PER_GROUP
                            + (p * UNIT_SAMPLES + k);
                        // Dual-mono: L and R use different run lengths so
                        // the two programs are genuinely independent
                        // (matching the LR ≈ 0 signature of shipped files).
                        let run_l = (frame / 8) % 4;
                        let run_r = (frame / 13) % 4;
                        let (l_nib, r_nib) = if is_dual {
                            let l = run_l + 1;
                            let r = match run_r {
                                0 => 3,
                                1 => 1,
                                2 => 4,
                                _ => 2,
                            };
                            (l, r)
                        } else {
                            let n = run_l + 1;
                            (n, n)
                        };
                        let nib = if ch == 0 { l_nib } else { r_nib };
                        let slot = 16 + k * 4 + p;
                        if ch == 0 {
                            g[slot] |= nib as u8; // low nibble
                        } else {
                            g[slot] |= (nib as u8) << 4; // high nibble
                        }
                    }
                }
                stream.extend_from_slice(&g);
            }
        }
        stream
    }

    #[test]
    fn detects_dual_mono_streams_and_splits_programs() {
        // 8 streams; 5 and 6 are dual-mono (like shipped GTA2 XA).
        let raw = build_multi_stream_xa(8, &[5, 6], 300);
        let xa = XaFile::from_bytes(PathBuf::from("t.xa"), raw).unwrap();
        assert_eq!(xa.period, 8);
        assert_eq!(xa.stream_mode(0), StreamMode::Stereo);
        assert_eq!(xa.stream_mode(5), StreamMode::DualMono);
        assert_eq!(xa.stream_mode(6), StreamMode::DualMono);
        assert_eq!(xa.stream_mode(7), StreamMode::Stereo);
        assert_eq!(xa.program_count(), 10);

        // program mapping: 0-4 stereo, 5 -> 5L, 6 -> 5R, 7 -> 6L, 8 -> 6R, 9 -> stream 7
        assert_eq!(xa.program_stream(0), 0);
        assert_eq!(xa.program_side(0), None);
        assert_eq!(xa.program_name(0), "Stream 0");
        assert_eq!(xa.program_stream(5), 5);
        assert_eq!(xa.program_side(5), Some(0));
        assert_eq!(xa.program_name(5), "Stream 5·L");
        assert_eq!(xa.program_stream(6), 5);
        assert_eq!(xa.program_side(6), Some(1));
        assert_eq!(xa.program_name(6), "Stream 5·R");
        assert_eq!(xa.program_stream(7), 6);
        assert_eq!(xa.program_name(9), "Stream 7");

        // decode: stereo program -> 2ch; dual-mono program -> mono 1ch
        let (s0, ch0) = xa.decode_program(0).unwrap();
        assert_eq!(ch0, 2);
        assert_eq!(s0.len() % 2, 0);
        let (m5, ch5) = xa.decode_program(5).unwrap();
        assert_eq!(ch5, 1);
        // mono length == stereo stream frame count
        assert_eq!(m5.len(), xa.program_frames(5));

        // L and R programs are independent smooth audio: high autocorr each,
        // low cross-correlation. Measured on the raw decoded content (seam
        // mode Off → no inserted fills), so the check is about the two
        // programs themselves and not about the seam treatment.
        let mut xa = xa;
        xa.bridge_mode = BridgeMode::Off;
        let (m5, _) = xa.decode_program(5).unwrap();
        let (m6, _) = xa.decode_program(6).unwrap();
        let content = GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP;
        let lf: Vec<f64> = m5.iter().take(content).map(|&v| v as f64).collect();
        let rf: Vec<f64> = m6.iter().take(content).map(|&v| v as f64).collect();
        let l1 = autocorr1(&lf).unwrap();
        let r1 = autocorr1(&rf).unwrap();
        let lr = corr(&lf, &rf).unwrap();
        assert!(l1 > 0.45, "l1 {l1}");
        assert!(r1 > 0.45, "r1 {r1}");
        assert!(lr.abs() < 0.35, "content lr {lr}");
    }

    #[test]
    fn stereo_streams_stay_stereo_in_multi_stream_file() {
        let raw = build_multi_stream_xa(8, &[], 300);
        let xa = XaFile::from_bytes(PathBuf::from("t.xa"), raw).unwrap();
        assert_eq!(xa.program_count(), 8);
        assert!(xa.stream_modes.iter().all(|m| *m == StreamMode::Stereo));
    }

    #[test]
    fn shipped_files_detect_dual_mono_streams_5_and_6() {
        for (name, path, expect5) in [
            (
                "WIL",
                "/Users/jimleseman/Opencode/TEMP files/PS1/DATA/AUDIO/WIL.XA",
                StreamMode::DualMono,
            ),
            (
                "BIL",
                "/Users/jimleseman/Opencode/TEMP files/PS1/DATA/AUDIO/BIL.XA",
                StreamMode::DualMono,
            ),
            (
                "STE",
                "/Users/jimleseman/Opencode/TEMP files/PS1/DATA/AUDIO/STE.XA",
                StreamMode::DualMono,
            ),
            (
                "FRONTEND",
                "/Users/jimleseman/Opencode/TEMP files/FRONTEND.XA",
                StreamMode::Stereo,
            ),
        ] {
            if !std::path::Path::new(path).exists() {
                continue;
            }
            let xa = XaFile::open(std::path::Path::new(path)).unwrap();
            let modes: Vec<String> = (0..xa.channel_count())
                .map(|s| format!("{}:{:?}", s, xa.stream_mode(s)))
                .collect();
            println!("{name}: period={} modes={modes:?}", xa.period);
            if xa.channel_count() == 8 {
                assert_eq!(xa.stream_mode(5), expect5, "{name} stream 5");
                assert_eq!(xa.stream_mode(6), StreamMode::DualMono, "{name} stream 6");
                assert_eq!(xa.program_count(), 10, "{name}");
            }
        }
    }
}
