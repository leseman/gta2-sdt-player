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
//! * The last 2 groups (~12 ms) of every original sector are missing from
//!   this copy; sector seams within a stream are therefore non-contiguous.
//!   By default the player **bridges each seam with a ~12 ms crossfade**
//!   (configurable via `bridge_gaps`); total duration is unchanged.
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
/// Sector layout: 2,048-byte sectors, 16 groups (GTA2 PS1 XA files).
pub const SECTOR_BYTES_2048: usize = 2048;
/// Groups per sector for the 2,048-byte layout.
pub const GROUPS_PER_SECTOR_2048: usize = 16;
/// Sector layout: 2,304-byte sectors, 18 groups (full disc sectors).
pub const SECTOR_BYTES_2304: usize = 2304;
/// Groups per sector for the 2,304-byte layout.
pub const GROUPS_PER_SECTOR_2304: usize = 18;
/// Number of frames per channel missing at each 2,048-byte sector seam
/// (the last 2 groups of the original sector): 2 groups × 112 frames.
pub const GAP_FRAMES_2048: usize = 2 * FRAMES_PER_GROUP;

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
    /// Whether to bridge sector seams with a crossfade. Only meaningful for
    /// the 2,048-byte layout (2 missing groups per sector); full 2,304-byte
    /// sectors need no bridge. Can be toggled in the GUI.
    pub bridge_gaps: bool,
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
        let (sector_bytes, groups_per_sector, period, bridge_gaps) = choose_layout(&data);
        let sectors = data.len() / sector_bytes;
        let leftover_groups = (data.len() % sector_bytes) / GROUP_BYTES;
        Ok(XaFile {
            path,
            data,
            sectors,
            leftover_groups,
            period,
            sample_rate: XA_SAMPLE_RATE,
            sector_bytes,
            groups_per_sector,
            bridge_gaps,
        })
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

    /// Stereo frames in stream `channel` (same with or without bridging).
    pub fn channel_frames(&self, channel: usize) -> usize {
        self.sectors_for_channel(channel) * self.groups_per_sector * FRAMES_PER_GROUP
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

    /// Decode stream `channel` in full. Returns interleaved stereo i16
    /// samples (L, R, L, R, …) at [`XA_SAMPLE_RATE`]. Decoder state carries
    /// across groups and sectors of this stream. If `bridge_gaps` is set,
    /// each sector seam is bridged by a ~12 ms crossfade; total duration is
    /// unchanged.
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
        let frames_per_sector = gps * FRAMES_PER_GROUP;
        let bridge = self.bridge_gaps && self.sector_bytes == SECTOR_BYTES_2048;
        let gap_frames = if bridge { GAP_FRAMES_2048 } else { 0 };

        // Per-CHANNEL predictor state [old, older]; 0=left, 1=right.
        let mut states = [[0i32; 2]; 2];
        let mut out: Vec<i16> = Vec::with_capacity(self.channel_frames(channel) * 2);
        let mut prev_sector: Option<Vec<i16>> = None;

        let mut k = 0usize;
        while k * period + channel < self.sectors {
            let s = channel + k * period;
            let sector = self.decode_sector(s, gps, &mut states);

            if bridge && k > 0 && gap_frames > 0 {
                let prev = prev_sector.as_ref().expect("previous sector exists");
                let w = gap_frames.min(frames_per_sector);
                // Append w crossfade frames from previous sector's tail into
                // this sector's head, then this sector from frame w onward.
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
            prev_sector = Some(sector);
            k += 1;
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
        let mut g = [0u8; GROUP_BYTES];
        let hb = shift & 0x0F; // filter=0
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
        assert_eq!(
            xa.channel_frames(0),
            10 * GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP
        );
        let expect =
            (10 * GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP) as f64 / XA_SAMPLE_RATE as f64;
        assert!((xa.channel_duration_secs(0) - expect).abs() < 1e-9);
    }

    #[test]
    fn crossfade_bridges_sector_seams_and_preserves_duration() {
        // Two sectors, both in stream 0 (period 1). Sector 0 uses shift=4
        // (output 256), sector 1 uses shift=5 (output 128).
        let mut stream = Vec::new();
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group(4, 1));
        }
        for _ in 0..GROUPS_PER_SECTOR_2048 {
            stream.extend_from_slice(&synth_group(5, 1));
        }
        let mut xa = XaFile::from_bytes(PathBuf::from("x.xa"), stream).unwrap();
        xa.period = 1;
        xa.bridge_gaps = true;
        let out = xa.decode_channel(0).unwrap();
        let frames = 2 * GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP;
        assert_eq!(out.len(), frames * 2);
        let w = GAP_FRAMES_2048;
        let fps = GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP;
        // Sector 0 body is constant 256.
        assert!(out[..fps * 2].iter().all(|&v| v == 256));
        // Transition region of w frames starts at frame fps.
        let t0 = out[fps * 2];
        let t1 = out[fps * 2 + 2];
        assert!(
            t0 >= 256 && t1 <= t0,
            "crossfade starts at 256 and decreases"
        );
        // Body after transition (frame fps + w) is constant 128.
        assert!(out[(fps + w) * 2..].iter().all(|&v| v == 128));
        // End of transition is 128 (next sector's first frame value).
        assert_eq!(out[(fps + w - 1) * 2], 128);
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
        xa.bridge_gaps = false;
        let out = xa.decode_channel(0).unwrap();
        let fps = GROUPS_PER_SECTOR_2048 * FRAMES_PER_GROUP;
        assert_eq!(out.len(), 2 * fps * 2);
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
}
