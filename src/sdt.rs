//! Parsing and decoding of GTA2-style SDT/RAW sound banks.
//!
//! Format (verified against GTA2 `bil`/`ste`/`wil`/`fstyle` banks and the
//! documented GTA2 sound format):
//!
//! * **SDT**: index file. Contains N records of 24 bytes, six little-endian
//!   `u32` fields:
//!   1. `offset`      byte offset into the accompanying RAW file
//!   2. `size`        byte length of the sample data in RAW
//!   3. `sample_rate` sample rate in Hz
//!   4. `loop_start`  loop start point, in *bytes* from sample start (0 = none)
//!   5. `loop_end`    loop end point, in *bytes* (0 = end of sample / none)
//!   6. `trailing`    always `0xFFFFFFFF` in GTA2
//! * **RAW**: sample data, packed back to back, no headers, no padding.
//!   Audio is mono. Encoding:
//!   * **16-bit signed little-endian PCM** (`Encoding::S16Le`) for almost all
//!     samples.
//!   * **8-bit unsigned PCM** (`Encoding::U8`, silence = 128) for the
//!     "cop radio" samples. In GTA2 these are exactly the 68 samples at
//!     5500 Hz (ids 69..=136 in `bil`/`ste`/`wil`, i.e. `COP_RAD_*` /
//!     `COP_RADIO_*`), including three 10-byte silent spacer/stub samples.
//!     We verified this by measuring waveform smoothness against actual
//!     GTA2 data; the documented GTA2 sound format states that all sounds
//!     are 16-bit mono except the cop radio sounds, which are 8-bit.
//!   * **SPU-ADPCM** (`Encoding::SpuAdpcm`) in the PlayStation (PS1) banks
//!     (`BIL`/`STE`/`WIL` .SDT/.RAW): mono Sony SPU-ADPCM, 28 samples per
//!     16-byte block. Auto-detected by validating every block's shift,
//!     filter and flag bytes (verified: 147/147 entries in each PS1 bank
//!     pass; 0/320 entries in any PC bank does). The same SDT index layout
//!     is used on both platforms.

use std::fmt;
use std::path::{Path, PathBuf};

/// Size in bytes of one SDT record.
pub const ENTRY_SIZE: usize = 24;

/// Value found in the sixth field of every GTA2 record.
pub const TRAILING_SENTINEL: u32 = 0xFFFFFFFF;

/// Sample rate (Hz) shared by the 8-bit unsigned samples in GTA2.
pub const U8_SAMPLE_RATE: u32 = 5500;

/// Which encoding a sample uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// Signed 16-bit little-endian PCM (PC banks).
    S16Le,
    /// Unsigned 8-bit PCM, silence at 128 (PC cop-radio samples).
    U8,
    /// Sony SPU-ADPCM, mono, 28 samples per 16-byte block (PS1 banks).
    SpuAdpcm,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Encoding::S16Le => "16-bit PCM",
            Encoding::U8 => "8-bit unsigned",
            Encoding::SpuAdpcm => "SPU-ADPCM",
        }
    }

    /// Short label for tight table cells.
    pub fn short_label(self) -> &'static str {
        match self {
            Encoding::S16Le => "16-bit",
            Encoding::U8 => "8-bit",
            Encoding::SpuAdpcm => "ADPCM",
        }
    }

    /// Number of audio samples contained in `size_bytes` of sample data.
    pub fn samples_in(self, size_bytes: usize) -> usize {
        match self {
            Encoding::S16Le => size_bytes / 2,
            Encoding::U8 => size_bytes,
            Encoding::SpuAdpcm => size_bytes / SPU_BLOCK_SIZE * SPU_BLOCK_SAMPLES,
        }
    }
}

/// Size in bytes of one SPU-ADPCM block (28 samples).
pub const SPU_BLOCK_SIZE: usize = 16;
/// Samples decoded from one SPU-ADPCM block.
pub const SPU_BLOCK_SAMPLES: usize = 28;

/// SPU-ADPCM block flag bytes seen in shipped PS1 banks.
///
/// Flag byte bits (Sony SPU): bit 0 = loop end (+ jump to loop address),
/// bit 1 = loop repeat (End+Repeat `3` vs End+Mute `1`; inert alone),
/// bit 2 = loop start. `7` accepted for completeness. Shipped PS1 GTA2
/// banks contain `0`, `1`, `2`, `3`, `6` (verified by counting):
/// `1` end + trailing-dummy one-shots; `6`/`3` + `2` looping samples.
pub const SPU_FLAGS: [u8; 6] = [0, 1, 2, 3, 6, 7];

/// Whether one 16-byte block looks like a valid SPU-ADPCM block.
pub fn spu_block_ok(block: &[u8]) -> bool {
    if block.len() < SPU_BLOCK_SIZE {
        return false;
    }
    let shift = block[0] & 0x0F;
    let filter = block[0] >> 4;
    shift <= 12 && filter <= 4 && SPU_FLAGS.contains(&block[1])
}

/// Whether a byte buffer is consistent with SPU-ADPCM throughout: every
/// 16-byte block must have a sane shift/filter header and a known flag byte.
///
/// Real ADPCM data passes this for thousands of blocks in a row; PC PCM
/// (16- or 8-bit) fails almost immediately, which is what makes
/// auto-detection reliable.
pub fn looks_like_spu_adpcm(buf: &[u8]) -> bool {
    if buf.len() < SPU_BLOCK_SIZE || !buf.len().is_multiple_of(SPU_BLOCK_SIZE) {
        return false;
    }
    buf.as_chunks::<SPU_BLOCK_SIZE>()
        .0
        .iter()
        .all(|block| spu_block_ok(block))
}

/// The PC-era encoding rule: samples at 5500 Hz are unsigned 8-bit
/// (cop radio), everything else 16-bit signed PCM.
pub fn detect_encoding(entry: &SampleEntry) -> Encoding {
    if entry.sample_rate == U8_SAMPLE_RATE {
        Encoding::U8
    } else {
        Encoding::S16Le
    }
}

/// One 24-byte SDT record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SampleEntry {
    /// Sample id: position in the SDT file (0..N).
    pub index: usize,
    /// Byte offset into RAW.
    pub offset: u32,
    /// Byte length in RAW.
    pub size: u32,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Loop start point, bytes from sample start (0 = none/start).
    pub loop_start: u32,
    /// Loop end point, bytes (0 = none/end of sample).
    pub loop_end: u32,
    /// Sixth field; `TRAILING_SENTINEL` in stock GTA2 files.
    pub trailing: u32,
}

impl SampleEntry {
    /// Number of audio samples assuming `encoding`.
    pub fn sample_count(&self, encoding: Encoding) -> usize {
        encoding.samples_in(self.size as usize)
    }

    /// Duration in seconds assuming `encoding`.
    pub fn duration_secs(&self, encoding: Encoding) -> f64 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        self.sample_count(encoding) as f64 / self.sample_rate as f64
    }

    pub fn has_loop(&self) -> bool {
        self.loop_start != 0 || self.loop_end != 0
    }
}

/// An error while reading or decoding a bank.
#[derive(Debug)]
pub struct SdtError(pub String);

impl fmt::Display for SdtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SdtError {}

impl From<std::io::Error> for SdtError {
    fn from(e: std::io::Error) -> Self {
        SdtError(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, SdtError>;

fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(SdtError(msg.into()))
}

/// A loaded sound bank: parsed SDT index plus the raw sample bytes.
pub struct Bank {
    /// Path of the `.sdt` file this bank was loaded from.
    pub sdt_path: PathBuf,
    /// Path of the `.raw` file that was loaded.
    pub raw_path: PathBuf,
    /// Parsed sample records.
    pub entries: Vec<SampleEntry>,
    /// Contents of the `.raw` file (may be shorter than expected; warnings
    /// list what is wrong; individual sample extraction then fails cleanly).
    pub raw: Vec<u8>,
    /// Non-fatal observations (wrong raw size, gaps, bad trailing fields...).
    pub warnings: Vec<String>,
    /// Encoding per sample, as detected when the bank was loaded
    /// (before any per-sample user override).
    pub encodings: Vec<Encoding>,
    /// True when the bank was identified as a PS1-style SPU-ADPCM bank
    /// (i.e. most 16-aligned samples pass the SPU block scan).
    pub ps1_adpcm: bool,
}

impl Bank {
    /// Number of samples in the bank.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Detected encoding of sample `index` (before any user override).
    pub fn encoding(&self, index: usize) -> Encoding {
        self.encodings
            .get(index)
            .copied()
            .unwrap_or(Encoding::S16Le)
    }

    /// Whether this bank was detected as PS1 SPU-ADPCM.
    pub fn is_ps1_adpcm(&self) -> bool {
        self.ps1_adpcm
    }

    /// File stem of the SDT (e.g. `bil`, `fstyle`), lowercased.
    pub fn stem(&self) -> String {
        self.sdt_path
            .file_stem()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    }

    /// Sum of all sample sizes; what RAW *should* contain.
    pub fn expected_raw_len(&self) -> usize {
        self.entries.iter().map(|e| e.size as usize).sum()
    }

    /// Whether offsets/sizes pack the RAW file back to back with no gaps.
    pub fn packed_tight(&self) -> bool {
        let mut pos: u64 = 0;
        for e in &self.entries {
            if e.offset as u64 != pos {
                return false;
            }
            pos += e.size as u64;
        }
        pos == self.raw.len() as u64
    }

    /// Display name for sample `index`.
    pub fn name(&self, index: usize) -> Option<String> {
        crate::names::name_for_bank(&self.stem(), index, self.entries.len())
    }

    /// Borrow the raw bytes of sample `index`, bounds-checked.
    pub fn sample_bytes(&self, index: usize) -> Result<&[u8]> {
        let e = self
            .entries
            .get(index)
            .ok_or_else(|| SdtError(format!("no sample with id {index}")))?;
        let start = e.offset as usize;
        let end = start
            .checked_add(e.size as usize)
            .ok_or_else(|| SdtError("sample offset+size overflows".into()))?;
        if end > self.raw.len() {
            return err(format!(
                "sample {index}: needs bytes {start}..{end} but RAW has only {} bytes",
                self.raw.len()
            ));
        }
        Ok(&self.raw[start..end])
    }

    /// Load an SDT file. `raw_override`, if given, names the RAW file;
    /// otherwise an accompanying `.raw` next to the SDT (same stem) is used.
    pub fn load(sdt_path: &Path, raw_override: Option<&Path>) -> Result<Bank> {
        let sdt_data = std::fs::read(sdt_path)
            .map_err(|e| SdtError(format!("cannot read {}: {e}", sdt_path.display())))?;

        let mut entries = parse_sdt(&sdt_data)?;
        for (i, e) in entries.iter_mut().enumerate() {
            e.index = i;
        }

        let raw_path = match raw_override {
            Some(p) => p.to_path_buf(),
            None => find_raw(sdt_path).unwrap_or_else(|| guess_raw_path(sdt_path)),
        };

        let raw = std::fs::read(&raw_path).map_err(|e| {
            SdtError(format!(
                "cannot read accompanying RAW file {}: {e}",
                raw_path.display()
            ))
        })?;

        let mut warnings = Vec::new();

        // Cross-checks (non-fatal; GTA2 ships tightly packed files, but we
        // want to *show* mismatches rather than refuse to open).
        let mut pos: u64 = 0;
        for e in &entries {
            let end = e.offset as u64 + e.size as u64;
            if e.offset as u64 != pos {
                warnings.push(format!(
                    "sample {}: offset {} (expected packed offset {pos})",
                    e.index, e.offset
                ));
            }
            pos += e.size as u64;
            if e.sample_rate == 0 {
                warnings.push(format!("sample {}: sample rate is 0", e.index));
            }
            if end > raw.len() as u64 {
                warnings.push(format!(
                    "sample {}: data {end} beyond RAW length {}",
                    e.index,
                    raw.len()
                ));
            }
            if e.trailing != TRAILING_SENTINEL {
                warnings.push(format!(
                    "sample {}: trailing field is {:#010x}, expected {TRAILING_SENTINEL:#010x}",
                    e.index, e.trailing
                ));
            }
        }

        let expected = pos as usize;
        if raw.len() != expected {
            warnings.push(format!(
                "RAW size mismatch: file has {} bytes, index accounts for {expected} bytes",
                raw.len()
            ));
        }

        // Encoding detection. PS1 banks (BIL/STE/WIL.SDT) hold SPU-ADPCM
        // instead of PCM in the same SDT/RAW container. Detect per entry by
        // scanning every 16-byte block, but gate the decision at bank level:
        // a PS1 bank has (nearly) all entries passing the scan, while in a
        // PC bank even an all-zero sample should stay PCM.
        let mut qualifying = 0usize; // size >= 16, multiple of 16, inside RAW
        let mut candidates = 0usize; // qualifying AND passes the block scan
        for e in &entries {
            let start = e.offset as usize;
            let end = start + e.size as usize;
            if e.size >= SPU_BLOCK_SIZE as u32
                && (e.size as usize).is_multiple_of(SPU_BLOCK_SIZE)
                && end <= raw.len()
            {
                qualifying += 1;
                if looks_like_spu_adpcm(&raw[start..end]) {
                    candidates += 1;
                }
            }
        }
        let ps1_adpcm = qualifying > 0 && candidates >= 4 && candidates * 2 >= qualifying;

        let mut encodings = Vec::with_capacity(entries.len());
        for e in &entries {
            let start = e.offset as usize;
            let end = start + e.size as usize;
            let in_bounds = end <= raw.len();
            let aligned = e.size > 0 && (e.size as usize).is_multiple_of(SPU_BLOCK_SIZE);
            if ps1_adpcm {
                if aligned && in_bounds {
                    // Trust ADPCM for aligned samples even if a block looks
                    // odd: the decoder clamps invalid shift/filter values.
                    if !looks_like_spu_adpcm(&raw[start..end]) {
                        warnings.push(format!(
                            "sample {}: SPU-ADPCM block scan failed; decoding with clamped headers",
                            e.index
                        ));
                    }
                    encodings.push(Encoding::SpuAdpcm);
                } else {
                    if e.size > 0 {
                        warnings.push(format!(
                            "sample {}: byte size {} is not a multiple of {SPU_BLOCK_SIZE}; \
                             cannot be SPU-ADPCM",
                            e.index, e.size
                        ));
                    }
                    encodings.push(detect_encoding(e));
                }
            } else {
                encodings.push(detect_encoding(e));
            }
        }

        Ok(Bank {
            sdt_path: sdt_path.to_path_buf(),
            raw_path,
            entries,
            raw,
            warnings,
            encodings,
            ps1_adpcm,
        })
    }
}

/// Parse SDT bytes into records. Fails if the length is not a positive
/// multiple of 24.
pub fn parse_sdt(data: &[u8]) -> Result<Vec<SampleEntry>> {
    if data.is_empty() {
        return err("SDT file is empty");
    }
    if !data.len().is_multiple_of(ENTRY_SIZE) {
        return err(format!(
            "SDT size {} is not a multiple of {ENTRY_SIZE} bytes",
            data.len()
        ));
    }
    let mut entries = Vec::with_capacity(data.len() / ENTRY_SIZE);
    for (i, rec) in data.as_chunks::<ENTRY_SIZE>().0.iter().enumerate() {
        let field = |k: usize| u32::from_le_bytes(rec[k * 4..k * 4 + 4].try_into().unwrap());
        entries.push(SampleEntry {
            index: i,
            offset: field(0),
            size: field(1),
            sample_rate: field(2),
            loop_start: field(3),
            loop_end: field(4),
            trailing: field(5),
        });
    }
    Ok(entries)
}

/// Guess where RAW should live: same directory, same stem, `.raw`.
pub fn guess_raw_path(sdt_path: &Path) -> PathBuf {
    let mut p = sdt_path.to_path_buf();
    p.set_extension("raw");
    p
}

/// Find an accompanying RAW file: same directory, same stem, extension
/// `.raw` (case-insensitive), preferring an exact `.raw` name. Also matches
/// stems case-insensitively.
pub fn find_raw(sdt_path: &Path) -> Option<PathBuf> {
    let dir = sdt_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = sdt_path.file_stem()?.to_string_lossy().to_string();
    let stem_lc = stem.to_ascii_lowercase();

    // Scan the directory. Prefer an exact-stem match; accept any case.
    let mut stem_ci_match = None;
    if let Ok(read_dir) = std::fs::read_dir(dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext_ok = path
                .extension()
                .map(|e| e.to_string_lossy().eq_ignore_ascii_case("raw"))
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

    // Fallbacks (also cover case-sensitive filesystems).
    let lower = dir.join(format!("{stem}.raw"));
    if lower.is_file() {
        return Some(lower);
    }
    let upper = dir.join(format!("{stem}.RAW"));
    if upper.is_file() {
        return Some(upper);
    }
    None
}

/// SPU-ADPCM prediction coefficients: `history * K0 + older * K1`, then
/// arithmetic-shifted right by 6 with rounding.
pub const SPU_K0: [i32; 5] = [0, 60, 115, 98, 122];
/// See [`SPU_K0`].
pub const SPU_K1: [i32; 5] = [0, 0, -52, -55, -60];

/// Decode Sony SPU-ADPCM bytes (mono, 28 samples per 16-byte block) into
/// mono f32 samples in [-1.0, 1.0].
///
/// Block layout: byte 0 = shift (low nibble) + filter (high nibble),
/// byte 1 = flags (ignored here; the whole byte range is decoded, which is
/// verified to reproduce the sounds correctly), bytes 2..16 = 14 bytes of
/// 28 packed 4-bit nibbles, low nibble first. Decoder history carries
/// across blocks. Invalid shift/filter header values are clamped instead
/// of rejected, matching how the data in shipped banks behaves.
pub fn decode_spu_adpcm(buf: &[u8]) -> Result<Vec<f32>> {
    if !buf.len().is_multiple_of(SPU_BLOCK_SIZE) {
        return err(format!(
            "SPU-ADPCM data length ({}) is not a multiple of {SPU_BLOCK_SIZE}",
            buf.len()
        ));
    }
    let blocks = buf.as_chunks::<SPU_BLOCK_SIZE>().0;

    // Honor SPU flag-based end for one-shots. Flag byte bits (Sony SPU):
    //   bit0 = loop end (jump to loop address; bit1 picks repeat vs mute)
    //   bit1 = loop repeat
    //   bit2 = loop start (set loop address)
    // Shipped PS1 samples: one-shots are leading-silence + audio + flag-1
    // end + trailing dummy block; loops (flag 6 start + flag 3 end) are
    // rendered in full. Flag `2` alone on body blocks is harmless filler.
    let has_loop_start = blocks.iter().any(|b| b[1] & 0x04 != 0);
    let last_block = if has_loop_start {
        blocks.len().saturating_sub(1)
    } else if let Some(end_idx) = blocks.iter().position(|b| b[1] & 0x01 != 0) {
        end_idx
    } else {
        blocks.len().saturating_sub(1)
    };
    let blocks = if blocks.is_empty() {
        blocks
    } else {
        &blocks[..=last_block.min(blocks.len() - 1)]
    };

    let mut out = Vec::with_capacity(blocks.len() * SPU_BLOCK_SAMPLES);
    let mut old: i32 = 0;
    let mut older: i32 = 0;
    for block in blocks {
        let shift = (block[0] & 0x0F).min(12);
        let filter = ((block[0] >> 4).min(4)) as usize;
        let k0 = SPU_K0[filter];
        let k1 = SPU_K1[filter];
        for k in 0..SPU_BLOCK_SAMPLES {
            let byte = block[2 + k / 2];
            let mut n = if k % 2 == 0 {
                (byte & 0x0F) as i32
            } else {
                (byte >> 4) as i32
            };
            if n >= 8 {
                n -= 16;
            }
            let prediction = (old * k0 + older * k1 + 32) >> 6;
            let v = (((n << 12) >> shift) + prediction).clamp(-32768, 32767);
            older = old;
            old = v;
            out.push(v as f32 / 32768.0);
        }
    }
    Ok(out)
}

/// Decode raw sample bytes into mono f32 samples in [-1.0, 1.0].
///
/// * `Encoding::S16Le`: signed 16-bit little-endian, scaled by 1/32768.
///   An odd trailing byte is an error.
/// * `Encoding::U8`: unsigned 8-bit, `(b - 128) / 128`, silence at 128.
/// * `Encoding::SpuAdpcm`: Sony SPU-ADPCM (PS1 banks), 28 samples per
///   16-byte block; see [`decode_spu_adpcm`].
pub fn decode_samples(buf: &[u8], encoding: Encoding) -> Result<Vec<f32>> {
    match encoding {
        Encoding::S16Le => {
            if !buf.len().is_multiple_of(2) {
                return err(format!("odd byte length ({}) for 16-bit sample", buf.len()));
            }
            Ok(buf
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                .collect())
        }
        Encoding::U8 => Ok(buf.iter().map(|&b| (b as f32 - 128.0) / 128.0).collect()),
        Encoding::SpuAdpcm => decode_spu_adpcm(buf),
    }
}

/// Decode sample `index` of `bank` with `encoding`, bounds-checked.
pub fn decode_bank_sample(bank: &Bank, index: usize, encoding: Encoding) -> Result<Vec<f32>> {
    let bytes = bank.sample_bytes(index)?;
    decode_samples(bytes, encoding)
}

/// Encoding hint shown when auto-detect can't know for sure (e.g. odd
/// length sample marked 16-bit).
pub fn encoding_hint(entry: &SampleEntry, encoding: Encoding) -> Option<String> {
    match encoding {
        Encoding::S16Le if entry.size % 2 == 1 => Some(format!(
            "sample {} has odd byte length; 16-bit PCM needs even sizes",
            entry.index
        )),
        Encoding::SpuAdpcm if !(entry.size as usize).is_multiple_of(SPU_BLOCK_SIZE) => {
            Some(format!(
                "sample {} has byte length {}; SPU-ADPCM needs multiples of {SPU_BLOCK_SIZE}",
                entry.index, entry.size
            ))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(offset: u32, size: u32, rate: u32, ls: u32, le: u32, trail: u32) -> Vec<u8> {
        let mut v = Vec::new();
        for f in [offset, size, rate, ls, le, trail] {
            v.extend_from_slice(&f.to_le_bytes());
        }
        v
    }

    #[test]
    fn parses_24_byte_little_endian_records() {
        let mut data = rec(0, 100, 8000, 500, 0, TRAILING_SENTINEL);
        data.extend(rec(100, 50, 5500, 0, 0, TRAILING_SENTINEL));
        let entries = parse_sdt(&data).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].offset, 0);
        assert_eq!(entries[0].size, 100);
        assert_eq!(entries[0].sample_rate, 8000);
        assert_eq!(entries[0].loop_start, 500);
        assert_eq!(entries[0].loop_end, 0);
        assert_eq!(entries[0].trailing, TRAILING_SENTINEL);
        assert_eq!(entries[1].index, 1);
        assert_eq!(entries[1].offset, 100);
        assert_eq!(entries[1].sample_rate, 5500);
    }

    #[test]
    fn rejects_bad_sizes() {
        assert!(parse_sdt(&[]).is_err());
        assert!(parse_sdt(&[0u8; 23]).is_err());
        assert!(parse_sdt(&[0u8; 25]).is_err());
        assert!(parse_sdt(&[0u8; 24]).is_ok());
        assert!(parse_sdt(&[0u8; 48]).is_ok());
    }

    #[test]
    fn decodes_s16le() {
        // 0x0000 = 0, 0x7FFF = +max, 0x8000 = -1.0, 0xFFFF = -1 sample
        let buf = [
            0x00, 0x00, // 0
            0xFF, 0x7F, // 32767
            0x00, 0x80, // -32768
            0xFF, 0xFF, // -1
        ];
        let s = decode_samples(&buf, Encoding::S16Le).unwrap();
        assert_eq!(s[0], 0.0);
        assert!((s[1] - (32767.0 / 32768.0)).abs() < 1e-6);
        assert_eq!(s[2], -1.0);
        assert!((s[3] - (-1.0 / 32768.0)).abs() < 1e-9);
    }

    #[test]
    fn s16le_rejects_odd_length() {
        assert!(decode_samples(&[0u8; 3], Encoding::S16Le).is_err());
    }

    #[test]
    fn decodes_u8() {
        let buf = [0u8, 128, 255];
        let s = decode_samples(&buf, Encoding::U8).unwrap();
        assert_eq!(s[0], -1.0);
        assert_eq!(s[1], 0.0); // silence at 128
        assert!((s[2] - (127.0 / 128.0)).abs() < 1e-6);
    }

    #[test]
    fn u8_stubs_are_silence() {
        let buf = [128u8; 10]; // GTA2 ids 99/120/121
        let s = decode_samples(&buf, Encoding::U8).unwrap();
        assert_eq!(s.len(), 10);
        assert!(s.iter().all(|&v| v == 0.0));
    }

    // -- SPU-ADPCM (PS1) ---------------------------------------------------

    fn spu_block(filter_shift: u8, nibbles: &[i32]) -> [u8; 16] {
        let mut blk = [0u8; 16];
        blk[0] = filter_shift;
        blk[1] = 0; // flag
        for k in 0..28 {
            let n = nibbles.get(k).copied().unwrap_or(0);
            let nib = (n & 0xF) as u8;
            let slot = 2 + k / 2;
            if k % 2 == 0 {
                blk[slot] = nib;
            } else {
                blk[slot] |= nib << 4;
            }
        }
        blk
    }

    #[test]
    fn decodes_spu_adpcm_basic_block() {
        // filter 0, shift 0: output = nibble * 4096, scaled by 1/32768.
        let n: Vec<i32> = (0..28).map(|k| k % 7 - 3).collect();
        let blk = spu_block(0x00, &n);
        let out = decode_spu_adpcm(&blk).unwrap();
        assert_eq!(out.len(), 28);
        for (k, &v) in out.iter().enumerate() {
            let expect = n[k] as f32 / 8.0;
            assert!((v - expect).abs() < 1e-6, "k={k} got {v} want {expect}");
        }
    }

    #[test]
    fn decodes_spu_adpcm_shift_and_filter_header() {
        // filter 1, shift 12: output[0] = n * (1<<12 >> shift)... with
        // shift=12 output[0] = n + prediction(0) = n scaled by 1/32768...
        // K0[1]=60 K1[1]=0; output[1] = output[0] * 60/64 + n1(=0)...
        // Just verify shift scaling on a filter-0 block: shift=12 halves.
        let blk = spu_block(0x0C, &[4]); // filter=0 shift=12, first nibble 4
        let out = decode_spu_adpcm(&blk).unwrap();
        // (4 << 12) >> 12 = 4; /32768 = 4/32768
        assert!((out[0] - 4.0 / 32768.0).abs() < 1e-9, "{}", out[0]);
    }

    #[test]
    fn spu_adpcm_state_carries_across_blocks() {
        let mut two = [0u8; 32];
        // block 1: filter=1 shift=0, first sample nibble 1
        let b1 = spu_block(0x10, &[1]);
        two[..16].copy_from_slice(&b1);
        // block 2: filter=1 shift=0, all nibbles 0
        let b2 = spu_block(0x10, &[]);
        two[16..].copy_from_slice(&b2);
        let out = decode_spu_adpcm(&two).unwrap();
        assert_eq!(out.len(), 56);
        assert!(out[28] != 0.0, "history should leak into next block");
        assert!(out[28..].iter().any(|&v| v != 0.0));
    }

    #[test]
    fn spu_adpcm_clamps_invalid_headers() {
        // filter=15 shift=15 gets clamped to filter=4 shift=12, not rejected.
        let blk = spu_block(0xFF, &[3, -3, 3, -3]);
        let out = decode_spu_adpcm(&blk).unwrap();
        assert_eq!(out.len(), 28);
        assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
    }

    #[test]
    fn spu_adpcm_rejects_partial_block() {
        assert!(decode_spu_adpcm(&[0u8; 8]).is_err());
        assert!(decode_spu_adpcm(&[0u8; 17]).is_err());
        assert!(decode_spu_adpcm(&[]).unwrap().is_empty());
    }

    #[test]
    fn spu_block_ok_and_scan() {
        let good = spu_block(0x00, &[1, -1, 2, -2]);
        assert!(spu_block_ok(&good));
        assert!(looks_like_spu_adpcm(&good));
        assert!(!spu_block_ok(&good[..8]));

        let mut bad_filter = good;
        bad_filter[0] = 5 << 4;
        assert!(!spu_block_ok(&bad_filter));
        let mut bad_shift = good;
        bad_shift[0] = 13;
        assert!(!spu_block_ok(&bad_shift));
        let mut bad_flag = good;
        bad_flag[1] = 9;
        assert!(!spu_block_ok(&bad_flag));

        let mut two = good.to_vec();
        two.extend_from_slice(&good);
        assert!(looks_like_spu_adpcm(&two));
        // one bad block poisons the scan
        let mut three = two.clone();
        three.extend_from_slice(&good);
        three[16 + 1] = 9;
        assert!(!looks_like_spu_adpcm(&three));
    }

    #[test]
    fn spu_sample_count_and_duration() {
        let e = SampleEntry {
            index: 0,
            offset: 0,
            size: 16 * 10, // 10 blocks = 280 samples
            sample_rate: 22050,
            loop_start: 0,
            loop_end: 0,
            trailing: 0,
        };
        assert_eq!(e.sample_count(Encoding::SpuAdpcm), 280);
        assert!((e.duration_secs(Encoding::SpuAdpcm) - 280.0 / 22050.0).abs() < 1e-12);
        assert_eq!(Encoding::SpuAdpcm.samples_in(16 * 10), 280);
        assert_eq!(Encoding::SpuAdpcm.samples_in(15), 0);
    }

    fn raw_spu_block(flag: u8, nib: i32) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[1] = flag;
        let v = (nib & 0xF) as u8;
        let byte = v | (v << 4);
        for slot in b.iter_mut().skip(2) {
            *slot = byte;
        }
        b
    }

    #[test]
    fn spu_adpcm_one_shot_stops_at_end_flag_and_skips_trailing() {
        let mut data = Vec::new();
        data.extend_from_slice(&raw_spu_block(0, 0)); // leading silence
        data.extend_from_slice(&raw_spu_block(0, 1)); // audio
        data.extend_from_slice(&raw_spu_block(0, 1)); // audio
        data.extend_from_slice(&raw_spu_block(1, 7)); // end+mute
        data.extend_from_slice(&raw_spu_block(0, 7)); // trailing dummy junk
        let out = decode_spu_adpcm(&data).unwrap();
        // rendered: leading + 2 audio + end block; trailing block skipped
        assert_eq!(out.len(), 4 * SPU_BLOCK_SAMPLES);
    }

    #[test]
    fn spu_adpcm_loop_renders_all_blocks() {
        let mut data = Vec::new();
        data.extend_from_slice(&raw_spu_block(0, 0)); // leading silence
        data.extend_from_slice(&raw_spu_block(6, 1)); // loop start
        data.extend_from_slice(&raw_spu_block(2, 1)); // body
        data.extend_from_slice(&raw_spu_block(3, 1)); // end + repeat
        let out = decode_spu_adpcm(&data).unwrap();
        assert_eq!(out.len(), 4 * SPU_BLOCK_SAMPLES);
    }

    #[test]
    fn spu_adpcm_renders_all_when_no_end_flag() {
        let mut data = Vec::new();
        data.extend_from_slice(&raw_spu_block(0, 1));
        data.extend_from_slice(&raw_spu_block(0, 1));
        let out = decode_spu_adpcm(&data).unwrap();
        assert_eq!(out.len(), 2 * SPU_BLOCK_SAMPLES);
    }

    #[test]
    fn empty_sample_decodes_to_empty() {
        assert!(decode_samples(&[], Encoding::S16Le).unwrap().is_empty());
        assert!(decode_samples(&[], Encoding::U8).unwrap().is_empty());
    }

    #[test]
    fn detects_gta2_encoding_by_rate() {
        let e = |rate| SampleEntry {
            index: 0,
            offset: 0,
            size: 100,
            sample_rate: rate,
            loop_start: 0,
            loop_end: 0,
            trailing: TRAILING_SENTINEL,
        };
        assert_eq!(detect_encoding(&e(5500)), Encoding::U8);
        assert_eq!(detect_encoding(&e(8000)), Encoding::S16Le);
        assert_eq!(detect_encoding(&e(22050)), Encoding::S16Le);
        assert_eq!(detect_encoding(&e(5000)), Encoding::S16Le);
        assert_eq!(detect_encoding(&e(5012)), Encoding::S16Le);
    }

    #[test]
    fn duration_and_sample_count() {
        let e = SampleEntry {
            index: 0,
            offset: 0,
            size: 22050 * 2,
            sample_rate: 22050,
            loop_start: 0,
            loop_end: 0,
            trailing: 0,
        };
        assert_eq!(e.sample_count(Encoding::S16Le), 22050);
        assert!((e.duration_secs(Encoding::S16Le) - 1.0).abs() < 1e-9);
    }

    // -- Bank-level tests with synthetic files ------------------------------

    fn write_tmp(name: &str, bytes: &[u8]) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sdt-player-test-{}-{}", std::process::id(), name));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn bank_loads_and_finds_raw() {
        let mut sdt = rec(0, 4, 8000, 0, 0, TRAILING_SENTINEL);
        sdt.extend(rec(4, 4, 8000, 0, 0, TRAILING_SENTINEL));
        let sdt_path = write_tmp("synth.sdt", &sdt);
        let raw_path = sdt_path.with_extension("raw");
        std::fs::write(&raw_path, [1u8, 2, 3, 4, 5, 6, 7, 8]).unwrap();

        let bank = Bank::load(&sdt_path, None).unwrap();
        assert_eq!(bank.len(), 2);
        assert_eq!(bank.raw_path, raw_path);
        assert_eq!(bank.sample_bytes(0).unwrap(), &[1, 2, 3, 4]);
        assert_eq!(bank.sample_bytes(1).unwrap(), &[5, 6, 7, 8]);
        assert!(bank.warnings.is_empty(), "{:?}", bank.warnings);
        assert_eq!(bank.expected_raw_len(), 8);
        assert!(bank.packed_tight());
        assert_eq!(bank.stem(), "synth");
    }

    #[test]
    fn bank_reports_raw_mismatch_and_gaps_without_failing() {
        let mut sdt = rec(0, 4, 8000, 0, 0, TRAILING_SENTINEL);
        sdt.extend(rec(8, 4, 8000, 0, 0, 0)); // gap + bad trailing
        let sdt_path = write_tmp("synth2.sdt", &sdt);
        std::fs::write(sdt_path.with_extension("raw"), [0u8; 4]).unwrap(); // too short

        let bank = Bank::load(&sdt_path, None).unwrap();
        assert!(!bank.warnings.is_empty());
        let joined = bank.warnings.join("\n");
        assert!(joined.contains("offset"), "{joined}");
        assert!(joined.contains("trailing"), "{joined}");
        assert!(joined.contains("size mismatch"), "{joined}");
        // extraction fails cleanly per sample
        assert!(bank.sample_bytes(1).is_err());
    }

    #[test]
    fn bank_raw_override() {
        let sdt = rec(0, 4, 8000, 0, 0, TRAILING_SENTINEL);
        let sdt_path = write_tmp("synth3.sdt", &sdt);
        let raw_alt = write_tmp("synth3-other.bin", &[9u8, 9, 9, 9]);
        let bank = Bank::load(&sdt_path, Some(&raw_alt)).unwrap();
        assert_eq!(bank.raw_path, raw_alt);
        assert_eq!(bank.sample_bytes(0).unwrap(), &[9, 9, 9, 9]);
    }

    #[test]
    fn finds_raw_case_insensitive() {
        let sdt = rec(0, 4, 8000, 0, 0, TRAILING_SENTINEL);
        let sdt_path = write_tmp("synth4.SDT", &sdt);
        let raw_path = sdt_path.with_file_name("SYNTH4.RAW");
        std::fs::write(&raw_path, [0u8; 4]).unwrap();
        let bank = Bank::load(&sdt_path, None).unwrap();
        assert_eq!(bank.raw_path, raw_path);
    }
}
