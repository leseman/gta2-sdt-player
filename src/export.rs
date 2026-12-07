//! Sample export: WAV (built-in) and MP3 (via external FFmpeg + libmp3lame).
//!
//! Samples are rendered exactly like playback: mono f32 in [-1.0, 1.0] at
//! the sample's native rate. WAV output is written in-process as 16-bit PCM;
//! MP3 output renders a temporary WAV and converts it with FFmpeg.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::audio;
use crate::sdt::{Bank, Encoding};

/// Output container / codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Wav,
    Mp3,
}

impl ExportFormat {
    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Wav => "WAV",
            ExportFormat::Mp3 => "MP3",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Wav => "wav",
            ExportFormat::Mp3 => "mp3",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            ExportFormat::Wav => "16-bit PCM WAV (no extra tools)",
            ExportFormat::Mp3 => "MP3 via FFmpeg + libmp3lame",
        }
    }
}

/// Result of an export-all run.
#[derive(Default, Debug)]
pub struct ExportReport {
    pub written: Vec<PathBuf>,
    pub skipped: Vec<String>,
    pub failed: Vec<String>,
}

impl ExportReport {
    pub fn summary(&self, format: ExportFormat, dir: &Path) -> String {
        let mut s = format!(
            "Exported {} sample(s) as {} to {}",
            self.written.len(),
            format.label(),
            dir.display()
        );
        if !self.skipped.is_empty() {
            s.push_str(&format!("; {} skipped", self.skipped.len()));
        }
        if !self.failed.is_empty() {
            s.push_str(&format!("; {} failed", self.failed.len()));
        }
        s
    }
}

/// Sanitize a string for use as a file name.
pub fn sanitize_file_stem(s: &str) -> String {
    let mut out = String::new();
    let mut last_sep = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
            out.push(c);
            last_sep = false;
        } else if !last_sep {
            out.push('_');
            last_sep = true;
        }
    }
    let trimmed = out.trim_matches(|c| c == '_' || c == '.').to_string();
    let mut trimmed = if trimmed.is_empty() {
        "sample".to_string()
    } else {
        trimmed
    };
    if trimmed.chars().count() > 80 {
        trimmed = trimmed.chars().take(80).collect();
    }
    trimmed
}

/// Suggested file stem for sample `idx` in `bank`, e.g.
/// `bil_000_SFX_NEAR_CAR_NOISE_1`.
pub fn sample_file_stem(bank: &Bank, idx: usize) -> String {
    let name = bank.name(idx).unwrap_or_else(|| format!("Sample_{idx}"));
    let stem = if bank.stem().is_empty() {
        "sample".to_string()
    } else {
        sanitize_file_stem(&bank.stem())
    };
    format!("{stem}_{idx:03}_{}", sanitize_file_stem(&name))
}

/// Decode sample `idx`; returns `(sample_rate, samples)`.
pub fn decode_entry(
    bank: &Bank,
    idx: usize,
    encoding: Encoding,
) -> Result<(u32, Vec<f32>), String> {
    let entry = bank
        .entries
        .get(idx)
        .ok_or_else(|| format!("no sample with id {idx}"))?;
    let rate = entry.sample_rate;
    if rate == 0 {
        return Err(format!("sample {idx}: sample rate is 0"));
    }
    let samples = crate::sdt::decode_bank_sample(bank, idx, encoding).map_err(|e| e.to_string())?;
    Ok((rate, samples))
}

/// Render sample `idx` to `out` in `format`.
pub fn render_entry(
    bank: &Bank,
    idx: usize,
    encoding: Encoding,
    out: &Path,
    format: ExportFormat,
) -> Result<PathBuf, String> {
    match format {
        ExportFormat::Wav => render_entry_wav(bank, idx, encoding, out),
        ExportFormat::Mp3 => render_entry_mp3(bank, idx, encoding, out),
    }
}

/// Render sample `idx` to a 16-bit mono WAV file.
pub fn render_entry_wav(
    bank: &Bank,
    idx: usize,
    encoding: Encoding,
    out: &Path,
) -> Result<PathBuf, String> {
    let (rate, samples) = decode_entry(bank, idx, encoding)?;
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    audio::write_wav_mono_i16(out, rate, &samples).map_err(|e| e.to_string())?;
    Ok(out.to_path_buf())
}

/// Render sample `idx` to MP3 by writing a temp WAV + FFmpeg conversion.
pub fn render_entry_mp3(
    bank: &Bank,
    idx: usize,
    encoding: Encoding,
    out: &Path,
) -> Result<PathBuf, String> {
    let (rate, samples) = decode_entry(bank, idx, encoding)?;
    if samples.is_empty() {
        return Err(format!("sample {idx}: empty sample; cannot encode MP3"));
    }
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    // Extremely short samples can't form a complete MP3 frame; pad *only the
    // temporary MP3 input* with trailing silence (WAV exports are untouched).
    let mut mp3_input = samples;
    let min_len = (rate as usize) / 20; // ~50 ms
    if mp3_input.len() < min_len {
        mp3_input.resize(min_len, 0.0);
    }

    let tmp_dir = temp_export_dir();
    std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    let tmp_wav = tmp_dir.join(format!("sample-{idx}-{}.wav", std::process::id()));
    audio::write_wav_mono_i16(&tmp_wav, rate, &mp3_input).map_err(|e| e.to_string())?;

    let result = convert_wav_to_mp3(&tmp_wav, out);
    let _ = std::fs::remove_file(&tmp_wav);
    result?;
    Ok(out.to_path_buf())
}

/// Export every sample in `bank` to `out_dir` in `format`.
pub fn render_all(
    bank: &Bank,
    out_dir: &Path,
    format: ExportFormat,
    encoding_for: impl Fn(usize) -> Encoding,
) -> ExportReport {
    let mut report = ExportReport::default();

    if let Err(e) = std::fs::create_dir_all(out_dir) {
        report
            .failed
            .push(format!("create {}: {e}", out_dir.display()));
        return report;
    }

    let ext = format.extension();
    for idx in 0..bank.len() {
        let name = bank.name(idx).unwrap_or_else(|| format!("Sample {idx}"));
        let stem = sample_file_stem(bank, idx);
        let out = out_dir.join(format!("{stem}.{ext}"));
        let encoding = encoding_for(idx);
        match render_entry(bank, idx, encoding, &out, format) {
            Ok(path) => report.written.push(path),
            Err(e) if e.contains("empty sample") => {
                // For WAV we can write empty; render_entry_wav wouldn't err.
                report.skipped.push(format!("{idx} {name}: {e}"));
            }
            Err(e) => report.failed.push(format!("{idx} {name}: {e}")),
        }
    }
    report
}

fn temp_export_dir() -> PathBuf {
    std::env::temp_dir().join("sdt-player-export")
}

/// Convert a rendered WAV to MP3 using FFmpeg + libmp3lame.
pub fn convert_wav_to_mp3(in_wav: &Path, out_mp3: &Path) -> Result<(), String> {
    ensure_runtime_path();

    // Sanity check: FFmpeg present?
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map_err(|e| {
            format!("MP3 export needs FFmpeg (with libmp3lame) in PATH; could not run ffmpeg: {e}")
        })?;

    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(in_wav)
        .args(["-codec:a", "libmp3lame", "-q:a", "2", "-ar", "44100"])
        .arg(out_mp3)
        .output()
        .map_err(|e| format!("could not run ffmpeg: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(format!(
            "ffmpeg MP3 conversion failed{}",
            if msg.is_empty() {
                String::new()
            } else {
                format!(": {msg}")
            }
        ));
    }
    Ok(())
}

/// Make sure common install locations are on PATH (macOS `.app` launches
/// don't inherit shell PATH; Homebrew installs FFmpeg in /opt/homebrew/bin).
pub fn ensure_runtime_path() {
    if which("ffmpeg").is_some() {
        return;
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();

    #[cfg(target_os = "macos")]
    let extra = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];
    #[cfg(not(target_os = "macos"))]
    let extra = ["/usr/local/bin", "/usr/bin", "/bin"];

    for dir in extra {
        let candidate = PathBuf::from(dir);
        if candidate.is_dir() && !dirs.iter().any(|existing| existing == &candidate) {
            dirs.push(candidate);
        }
    }
    if let Ok(joined) = std::env::join_paths(&dirs) {
        std::env::set_var("PATH", joined);
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_file_stems() {
        assert_eq!(
            sanitize_file_stem("SFX_NEAR_CAR_NOISE_1"),
            "SFX_NEAR_CAR_NOISE_1"
        );
        assert_eq!(
            sanitize_file_stem("COP RADIO / AREA 1!"),
            "COP_RADIO_AREA_1"
        );
        assert_eq!(sanitize_file_stem(""), "sample");
        assert_eq!(sanitize_file_stem("..."), "sample");
        assert_eq!(sanitize_file_stem("a  b"), "a_b");
        let long = "x".repeat(200);
        assert!(sanitize_file_stem(&long).len() <= 80);
    }

    #[test]
    fn export_format_details() {
        assert_eq!(ExportFormat::Wav.extension(), "wav");
        assert_eq!(ExportFormat::Mp3.extension(), "mp3");
        assert_eq!(ExportFormat::Wav.label(), "WAV");
        assert_eq!(ExportFormat::Mp3.label(), "MP3");
    }
}
