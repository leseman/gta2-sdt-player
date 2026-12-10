//! SDT Player — a small GUI player for GTA2-style SDT/RAW sound banks.
//!
//! Usage:
//!   sdt-player [FILE.sdt]        open GUI, optionally pre-loading a bank
//!   sdt-player --list FILE.sdt   list samples, exit
//!   sdt-player --render-wav FILE.sdt ID OUT.wav
//!                                render sample ID to a WAV file, exit
//!   sdt-player --scan DIR        list SDT files in DIR + RAW match check
//!   sdt-player --version         print version

mod app;
mod audio;
mod export;
mod icon;
mod names;
mod sdt;
mod xa;

use std::path::{Path, PathBuf};

use app::SdtPlayerApp;
use sdt::Bank;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("sdt-player {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if let Some(i) = args.iter().position(|a| a == "--list") {
        match args.get(i + 1) {
            Some(path) => return cli_list(Path::new(path)),
            None => {
                eprintln!("error: --list requires an SDT path");
                std::process::exit(2);
            }
        }
    }

    if let Some(i) = args.iter().position(|a| a == "--render-xa") {
        let (Some(path), Some(channel), Some(out)) =
            (args.get(i + 1), args.get(i + 2), args.get(i + 3))
        else {
            eprintln!("error: --render-xa requires FILE.XA CHANNEL OUT.wav");
            std::process::exit(2);
        };
        let rate_out = args
            .get(i + 4)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(44_100);
        // Optional 5th argument: seam mode (off | overlap | lpc).
        let mode = match args.get(i + 5).map(|s| s.to_ascii_lowercase()) {
            None => None,
            Some(ref s) if s == "off" => Some(xa::BridgeMode::Off),
            Some(ref s) if s == "overlap" || s == "a" => Some(xa::BridgeMode::Overlap),
            Some(ref s) if s == "lpc" || s == "lpcfill" || s == "b" => {
                Some(xa::BridgeMode::LpcFill)
            }
            Some(ref s) => {
                eprintln!("error: unknown seam mode {s:?} (off | overlap | lpc)");
                std::process::exit(2);
            }
        };
        return cli_render_xa(Path::new(path), channel, Path::new(out), rate_out, mode);
    }

    if let Some(i) = args.iter().position(|a| a == "--render-wav") {
        let (Some(path), Some(id), Some(out)) = (args.get(i + 1), args.get(i + 2), args.get(i + 3))
        else {
            eprintln!("error: --render-wav requires FILE.sdt ID OUT.wav");
            std::process::exit(2);
        };
        return cli_render_wav(Path::new(path), id, Path::new(out));
    }

    if let Some(i) = args.iter().position(|a| a == "--scan") {
        match args.get(i + 1) {
            Some(dir) => return cli_scan(Path::new(dir)),
            None => {
                eprintln!("error: --scan requires a directory");
                std::process::exit(2);
            }
        }
    }

    let initial = args.iter().find(|a| !a.starts_with('-')).map(PathBuf::from);

    run_gui(initial)
}

fn print_help() {
    println!(
        "SDT Player {}\n\
         Play samples from GTA2-style SDT + RAW sound banks.\n\n\
         USAGE:\n\
           sdt-player [FILE.sdt]                    Open GUI, optionally pre-loading FILE.sdt\n\
           sdt-player --list FILE.sdt               List samples and exit\n\
           sdt-player --render-wav FILE.sdt ID OUT.wav\n\
                                                    Render sample ID to WAV and exit\n\
           sdt-player --render-xa FILE.XA CHANNEL OUT.wav [RATE] [MODE]\n\
                                                    Render XA stream CHANNEL to WAV\n\
                                                     (RATE defaults to 44100; MODE: off|overlap|lpc)\n\
           sdt-player --scan DIR                    Show SDT files + accompanying RAW check\n\
           sdt-player --version                     Print version\n\
           sdt-player --help                        Show this help\n\n\
         GTA2 banks: Documents/GTA2/data/audio/{{bil,ste,wil,fstyle}}.sdt\n\
         Format: 24-byte LE records {{offset,size,rate,loop_start,loop_end,0xFFFFFFFF}};\n\
         RAW = concatenated 16-bit signed PCM mono; unsigned 8-bit for GTA2\n\
         cop-radio samples at 5500 Hz. PS1 (PlayStation) banks: same SDT\n\
         index, SPU-ADPCM data (auto-detected); optional XA-ADPCM streamed\n\
         audio (.XA) next to the bank; BIL/STE/WIL.",
        env!("CARGO_PKG_VERSION")
    );
}

fn run_gui(initial: Option<PathBuf>) -> eframe::Result {
    let viewport = egui_viewport();
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "SDT Player",
        options,
        Box::new(move |cc| Ok(Box::new(SdtPlayerApp::new(cc, initial)))),
    )
}

fn egui_viewport() -> eframe::egui::ViewportBuilder {
    eframe::egui::ViewportBuilder::default()
        .with_inner_size([1200.0, 760.0])
        .with_min_inner_size([900.0, 560.0])
        .with_title("SDT Player")
        .with_icon(icon::app_icon())
}

fn cli_list(path: &Path) -> eframe::Result {
    match Bank::load(path, None) {
        Ok(bank) => {
            println!("file : {}", bank.sdt_path.display());
            println!(
                "raw  : {} ({} bytes)",
                bank.raw_path.display(),
                bank.raw.len()
            );
            println!(
                "size : {} samples; {} bytes accounted; packed_tight={}",
                bank.len(),
                bank.expected_raw_len(),
                bank.packed_tight()
            );
            println!();
            println!(
                "{:>4} {:<40} {:>7} {:>9} {:>8} {:>4} {:>9} {:>9} {:>9}",
                "id", "name", "rate", "bytes", "dur(s)", "enc", "offset", "loop_start", "loop_end"
            );
            for e in &bank.entries {
                let enc = bank.encoding(e.index);
                let name = bank
                    .name(e.index)
                    .unwrap_or_else(|| format!("Sample {}", e.index));
                println!(
                    "{:>4} {:<40} {:>7} {:>9} {:>8.3} {:>4} {:>9} {:>9} {:>9}",
                    e.index,
                    truncate(&name, 40),
                    e.sample_rate,
                    e.size,
                    e.duration_secs(enc),
                    enc.short_label(),
                    e.offset,
                    e.loop_start,
                    e.loop_end,
                );
            }
            if !bank.warnings.is_empty() {
                println!("\nwarnings:");
                for w in &bank.warnings {
                    println!("  - {w}");
                }
            }
            Ok(())
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn cli_render_xa(
    path: &Path,
    channel: &str,
    out: &Path,
    rate_out: u32,
    mode: Option<xa::BridgeMode>,
) -> eframe::Result {
    let ch: usize = match channel.parse() {
        Ok(v) => v,
        Err(_) => {
            eprintln!("error: XA stream {channel:?} is not a number");
            std::process::exit(2);
        }
    };
    let result = (|| -> Result<(), String> {
        let mut xa = crate::xa::XaFile::open(path).map_err(|e| e.to_string())?;
        if let Some(m) = mode {
            xa.bridge_mode = m;
        }
        let count = xa.channel_count();
        if ch >= count {
            return Err(format!("XA stream {ch} out of range ({count} streams)"));
        }
        app::render_xa_wav(&xa, ch, out, rate_out)?;
        println!(
            "rendered XA stream {ch}/{count} -> {} ({} Hz, {:.1}s source @ {} Hz; {} total streams; period {}; {}-byte sectors, {} groups/sector; seam mode: {}; file {})",
            out.display(),
            rate_out,
            xa.channel_duration_secs(ch),
            xa.sample_rate,
            count,
            xa.period,
            xa.sector_bytes,
            xa.groups_per_sector,
            xa.bridge_mode.label(),
            path.display()
        );
        Ok(())
    })();
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    Ok(())
}

fn cli_render_wav(path: &Path, id: &str, out: &Path) -> eframe::Result {
    let idx: usize = match id.parse() {
        Ok(v) => v,
        Err(_) => {
            eprintln!("error: sample id {id:?} is not a number");
            std::process::exit(2);
        }
    };

    let result = (|| -> Result<(), String> {
        let bank = Bank::load(path, None).map_err(|e| e.to_string())?;
        let entry = bank
            .entries
            .get(idx)
            .ok_or_else(|| format!("no sample with id {idx} (bank has {})", bank.len()))?;
        let encoding = bank.encoding(idx);
        let samples = sdt::decode_bank_sample(&bank, idx, encoding).map_err(|e| e.to_string())?;
        let rate = entry.sample_rate;
        if rate == 0 {
            return Err("sample rate is 0".into());
        }
        audio::write_wav_mono_i16(out, rate, &samples).map_err(|e| e.to_string())?;
        println!(
            "rendered sample {idx} ({}) -> {} ({} samples @ {} Hz, {})",
            bank.name(idx).unwrap_or_else(|| format!("Sample {idx}")),
            out.display(),
            samples.len(),
            rate,
            encoding.label()
        );
        Ok(())
    })();

    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    Ok(())
}

fn cli_scan(dir: &Path) -> eframe::Result {
    let read_dir = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: cannot read directory {}: {e}", dir.display());
            std::process::exit(1);
        }
    };

    let mut sdt_files: Vec<PathBuf> = read_dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .map(|e| e.to_string_lossy().eq_ignore_ascii_case("sdt"))
                .unwrap_or(false)
        })
        .collect();
    sdt_files.sort();

    if sdt_files.is_empty() {
        println!("no .sdt files in {}", dir.display());
        return Ok(());
    }

    for sdt_path in sdt_files {
        let name = sdt_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let raw = sdt::find_raw(&sdt_path);
        match Bank::load(&sdt_path, None) {
            Ok(bank) => {
                let total = bank.expected_raw_len();
                let actual = bank.raw.len();
                let kind = if bank.entries.len() == 320 {
                    "GTA2-style 320"
                } else if bank.entries.len() == 18 {
                    "fstyle-style 18"
                } else {
                    "other"
                };
                println!(
                    "{name}: {} entries ({kind}), raw {} vs {} bytes, match={}, packed={}, warnings={}",
                    bank.entries.len(),
                    actual,
                    total,
                    actual == total,
                    bank.packed_tight(),
                    bank.warnings.len()
                );
            }
            Err(e) => {
                println!(
                    "{name}: FAILED ({e}); raw={}",
                    raw.as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "none found".into())
                );
            }
        }
    }
    Ok(())
}
