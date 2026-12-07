//! Parsing and decoding of GTA2-style SDT/RAW sound banks.
//!
//! Format (verified against GTA2 `bil`/`ste`/`wil`/`fstyle` banks and the
//! GTA Wave 4 readme):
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
//!     GTA2 data; the GTA Wave readme confirms: "In GTA2, all the sounds
//!     are in 16-bit mono format, except the cop radio sounds, which are
//!     8-bit."

use std::fmt;
use std::path::{Path, PathBuf};

/// Size in bytes of one SDT record.
pub const ENTRY_SIZE: usize = 24;

/// Value found in the sixth field of every GTA2 record.
pub const TRAILING_SENTINEL: u32 = 0xFFFFFFFF;

/// Sample rate (Hz) shared by the 8-bit unsigned samples in GTA2.
pub const U8_SAMPLE_RATE: u32 = 5500;

/// Which PCM encoding a sample uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// Signed 16-bit little-endian PCM.
    S16Le,
    /// Unsigned 8-bit PCM, silence at 128.
    U8,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Encoding::S16Le => "16-bit PCM",
            Encoding::U8 => "8-bit unsigned",
        }
    }

    /// Short label for tight table cells.
    pub fn short_label(self) -> &'static str {
        match self {
            Encoding::S16Le => "16-bit",
            Encoding::U8 => "8-bit",
        }
    }

    pub fn bytes_per_sample(self) -> usize {
        match self {
            Encoding::S16Le => 2,
            Encoding::U8 => 1,
        }
    }
}

/// Auto-detect the encoding of a sample.
///
/// GTA2 rule (confirmed empirically + from docs): samples at 5500 Hz are
/// unsigned 8-bit; everything else is 16-bit signed PCM. The GUI allows an
/// explicit per-sample override.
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
        (self.size as usize) / encoding.bytes_per_sample()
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
}

impl Bank {
    /// Number of samples in the bank.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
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

        Ok(Bank {
            sdt_path: sdt_path.to_path_buf(),
            raw_path,
            entries,
            raw,
            warnings,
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

/// Decode raw sample bytes into mono f32 samples in [-1.0, 1.0].
///
/// * `Encoding::S16Le`: signed 16-bit little-endian, scaled by 1/32768.
///   An odd trailing byte is an error.
/// * `Encoding::U8`: unsigned 8-bit, `(b - 128) / 128`, silence at 128.
pub fn decode_samples(buf: &[u8], encoding: Encoding) -> Result<Vec<f32>> {
    match encoding {
        Encoding::S16Le => {
            if !buf.len().is_multiple_of(2) {
                return err(format!(
                    "odd byte length ({}) for 16-bit sample",
                    buf.len()
                ));
            }
            Ok(buf
                .as_chunks::<2>().0.iter()
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                .collect())
        }
        Encoding::U8 => Ok(buf
            .iter()
            .map(|&b| (b as f32 - 128.0) / 128.0)
            .collect()),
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
        let dir = std::env::temp_dir().join(format!(
            "sdt-player-test-{}-{}",
            std::process::id(),
            name
        ));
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
