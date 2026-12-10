//! The egui GUI: browse samples in an SDT/RAW sound bank, play/pause/stop.

use std::path::PathBuf;
use std::time::Duration;

use eframe::egui;

use crate::audio::AudioOut;
use crate::export::{self, ExportFormat};
use crate::sdt::{self, Bank, Encoding, SampleEntry};
use crate::xa::XaFile;

/// What's currently going on in the player.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum PlayerState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

/// Columns in the sample table that can be sorted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
enum SortColumn {
    #[default]
    Id,
    Name,
    Rate,
    Size,
    Duration,
    Encoding,
    Loop,
    Offset,
}

impl SortColumn {
    fn label(self) -> &'static str {
        match self {
            SortColumn::Id => "ID",
            SortColumn::Name => "Name",
            SortColumn::Rate => "Rate",
            SortColumn::Size => "Size",
            SortColumn::Duration => "Dur",
            SortColumn::Encoding => "Enc",
            SortColumn::Loop => "Loop",
            SortColumn::Offset => "Offset",
        }
    }
}

/// Deferred UI actions collected inside egui closures, applied afterwards.
enum Action {
    OpenSdt,
    OpenXaPath(PathBuf),
    Reload,
    OpenPath(PathBuf),
    Select(usize),
    PlaySample(usize),
    PlayXa(usize),
    Play,
    Pause,
    Stop,
    ExportXa(usize),
    ExportXaAll,
    SetXaProgram(usize),
    SetXaBridge(crate::xa::BridgeMode),
    SetXaSampleRate(u32),
    SetAutoPlay(bool),
    SetLoopCurrent(bool),
    SetLoopAll(bool),
    SetSort(SortColumn),
    SetOverride(usize, Option<Encoding>),
    Navigate(isize),
    ExportIndividual,
    ExportAll,
    SetExportFormat(ExportFormat),
}

/// Persisted between runs (eframe storage): last opened bank + view state.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct SavedState {
    last_sdt: Option<PathBuf>,
    last_dir: Option<PathBuf>,
    /// Folder last used for WAV/MP3/XA exports (reopened next time).
    last_export_dir: Option<PathBuf>,
    volume: f32,
    auto_play: bool,
    loop_current: bool,
    loop_all: bool,
    sort_column: SortColumn,
    sort_ascending: bool,
}

impl Default for SavedState {
    fn default() -> Self {
        Self {
            last_sdt: None,
            last_dir: None,
            last_export_dir: None,
            volume: 0.8,
            auto_play: false,
            loop_current: false,
            loop_all: false,
            sort_column: SortColumn::Id,
            sort_ascending: true,
        }
    }
}

pub struct SdtPlayerApp {
    egui_ctx: egui::Context,

    /// SDT file currently loaded (if any).
    sdt_path: Option<PathBuf>,
    bank: Option<Bank>,

    /// Sample id selected in the list.
    selected: Option<usize>,
    /// Sample currently loaded in the player (if any).
    current: Option<usize>,
    state: PlayerState,

    /// Per-sample encoding override; `None` = auto-detect.
    overrides: Vec<Option<Encoding>>,

    audio: Option<AudioOut>,
    audio_error: Option<String>,

    /// Optional PS1 CD-XA stream (BIL.XA / STE.XA / WIL.XA, or loaded
    /// manually); independent of any loaded sample bank.
    xa: Option<XaFile>,
    /// XA stream currently loaded in the player (if any).
    xa_current: Option<usize>,
    /// Which XA stream the XA section targets for play/export.
    xa_program: usize,

    error: Option<String>,
    status: String,
    filter: String,
    volume: f32,

    last_dir: Option<PathBuf>,
    /// Folder last used for exports; remembered between runs.
    last_export_dir: Option<PathBuf>,

    /// Automatically play a sample whenever selection changes.
    auto_play: bool,
    /// Repeat the currently playing sample forever.
    loop_current: bool,
    /// Play + loop samples while browsing; implies auto play.
    loop_all: bool,
    /// Sample id currently playing in looped mode (for progress display).
    playing_looped: bool,

    /// Column sorting for the sample list.
    sort_column: SortColumn,
    sort_ascending: bool,

    /// Output format for WAV / MP3 exports.
    export_format: ExportFormat,
}

impl SdtPlayerApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        let saved: SavedState = cc
            .storage
            .and_then(|storage| eframe::get_value(storage, eframe::APP_KEY))
            .unwrap_or_default();

        let mut app = Self {
            egui_ctx: cc.egui_ctx.clone(),
            sdt_path: None,
            bank: None,
            selected: None,
            current: None,
            state: PlayerState::Stopped,
            overrides: Vec::new(),
            audio: None,
            audio_error: None,
            xa: None,
            xa_current: None,
            xa_program: 0,
            error: None,
            status: "Open an SDT sound bank to begin.".to_string(),
            filter: String::new(),
            volume: saved.volume.clamp(0.0, 1.0),
            last_dir: None,
            last_export_dir: saved.last_export_dir,
            auto_play: saved.auto_play,
            loop_current: saved.loop_current,
            loop_all: saved.loop_all,
            playing_looped: false,
            sort_column: saved.sort_column,
            sort_ascending: saved.sort_ascending,
            export_format: ExportFormat::Wav,
        };

        // Precedence: explicitly passed file > last opened file > nothing.
        if let Some(path) = initial {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "xa" {
                app.open_xa(path);
            } else {
                app.open_sdt(path);
            }
        } else if let Some(last_sdt) = saved.last_sdt.filter(|p| p.is_file()) {
            // Re-open the last bank.
            app.last_dir = saved
                .last_dir
                .or_else(|| last_sdt.parent().map(|p| p.to_path_buf()));
            app.sdt_path = Some(last_sdt);
            app.load_bank();
        } else if let Some(dir) = saved.last_dir {
            app.last_dir = Some(dir);
        }
        app
    }

    // -- Bank loading -------------------------------------------------------

    fn open_sdt(&mut self, path: PathBuf) {
        self.stop();
        self.last_dir = path.parent().map(|p| p.to_path_buf());
        self.sdt_path = Some(path.clone());
        // Only one source at a time: opening a sample bank closes any XA.
        self.xa = None;
        self.xa_current = None;
        self.xa_program = 0;
        self.load_bank();
    }

    /// One open dialog for everything: `.sdt` sample banks, PS1 `.xa`
    /// streams, `.raw` data, anything. Opening one source closes any other.
    fn open_any_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Sound bank / stream", &["sdt", "SDT", "xa", "XA"])
            .add_filter("SDT sound bank", &["sdt", "SDT"])
            .add_filter("XA audio stream", &["xa", "XA"])
            .add_filter("All files", &["*"]);
        if let Some(dir) = self.preferred_dir() {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "xa" {
                self.open_xa(path);
            } else if ext == "sdt" {
                self.open_sdt(path);
            } else {
                // Anything else: try it as an SDT bank.
                self.open_sdt(path);
            }
        }
    }

    fn open_xa(&mut self, path: PathBuf) {
        self.stop();
        // Only one source at a time: opening XA closes any sample bank.
        self.bank = None;
        self.sdt_path = None;
        self.overrides.clear();
        self.selected = None;
        self.current = None;
        self.xa_current = None;
        match XaFile::open(&path) {
            Ok(stream) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                let programs = stream.program_count();
                let streams = stream.channel_count();
                let total_min = stream.total_duration_secs() / 60.0;
                self.xa = Some(stream);
                self.xa_current = None;
                self.xa_program = 0;
                self.error = None;
                self.status = format!(
                    "Loaded XA stream {name}: {streams} streams, {programs} programs, \
                     {total_min:.1} min total"
                );
                self.last_dir = path.parent().map(|p| p.to_path_buf());
            }
            Err(e) => {
                self.error = Some(format!("Failed to load XA {}: {e}", path.display()));
            }
        }
    }

    fn preferred_dir(&self) -> Option<PathBuf> {
        self.last_dir
            .clone()
            .or_else(|| {
                self.sdt_path
                    .as_ref()
                    .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            })
            .or_else(gta2_audio_dir)
    }

    /// Folder to open export dialogs in: last export folder if known,
    /// else the normal `preferred_dir`.
    fn preferred_export_dir(&self) -> Option<PathBuf> {
        self.last_export_dir
            .clone()
            .or_else(|| self.preferred_dir())
    }

    /// Remember `out`'s parent folder as the last export folder.
    fn remember_export_dir(&mut self, out: &std::path::Path) {
        if let Some(parent) = out.parent() {
            self.last_export_dir = Some(parent.to_path_buf());
        }
    }

    fn reload(&mut self) {
        if self.sdt_path.is_some() {
            self.load_bank();
        }
    }

    fn load_bank(&mut self) {
        let Some(sdt_path) = self.sdt_path.clone() else {
            return;
        };
        self.stop();

        match Bank::load(&sdt_path, None) {
            Ok(bank) => {
                let name = bank
                    .sdt_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| bank.sdt_path.display().to_string());
                let raw_name = bank
                    .raw_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| bank.raw_path.display().to_string());

                let n = bank.len();
                let warn_count = bank.warnings.len();
                let total = bank.expected_raw_len();
                let raw_len = bank.raw.len();
                self.status = format!(
                    "Loaded {name} + {raw_name}: {n} samples, {raw_len} / {total} bytes of audio\
                     {}",
                    if warn_count > 0 {
                        format!(", {warn_count} warning(s)")
                    } else {
                        String::new()
                    }
                );
                self.error = None;
                self.overrides = vec![None; n];
                self.selected = if n > 0 { Some(0) } else { None };
                self.current = None;
                self.bank = Some(bank);
                self.last_dir = sdt_path.parent().map(|p| p.to_path_buf());
            }
            Err(e) => {
                self.error = Some(format!("Failed to load {}: {e}", sdt_path.display()));
                self.status.clear();
                self.bank = None;
                self.overrides.clear();
                self.selected = None;
                self.current = None;
                self.xa = None;
                self.xa_current = None;
            }
        }
    }

    // -- Player -------------------------------------------------------------

    fn encoding_for(&self, idx: usize) -> Encoding {
        if let Some(ov) = self.overrides.get(idx).copied().flatten() {
            return ov;
        }
        match &self.bank {
            Some(bank) => bank.encoding(idx),
            None => Encoding::S16Le,
        }
    }

    fn stop(&mut self) {
        if let Some(audio) = &self.audio {
            audio.stop();
        }
        self.state = PlayerState::Stopped;
        self.playing_looped = false;
    }

    fn play(&mut self) {
        match self.state {
            PlayerState::Playing => {}
            PlayerState::Paused => {
                if let Some(audio) = &self.audio {
                    audio.resume();
                }
                self.state = PlayerState::Playing;
                self.status = format!("Resumed {}", self.current_name());
            }
            PlayerState::Stopped => {
                // XA programs first; then samples.
                if let Some(xa) = &self.xa {
                    let count = xa.program_count();
                    let p = self.xa_program.min(count.saturating_sub(1));
                    self.start_xa_program(p);
                    return;
                }
                let idx = self.selected.or(self.current).unwrap_or(0);
                let in_range = self.bank.as_ref().map(|b| idx < b.len()).unwrap_or(false);
                if in_range {
                    self.start_sample(idx);
                }
            }
        }
    }

    fn pause(&mut self) {
        if self.state == PlayerState::Playing {
            if let Some(audio) = &self.audio {
                audio.pause();
            }
            self.state = PlayerState::Paused;
            self.status = format!("Paused {}", self.current_name());
        }
    }

    fn stop_and_report(&mut self) {
        let name = self.current_name();
        self.stop();
        self.status = if name.is_empty() {
            "Stopped".to_string()
        } else {
            format!("Stopped {name}")
        };
    }

    fn current_name(&self) -> String {
        if let Some(ch) = self.xa_current {
            return self.xa_name(ch);
        }
        match self.current {
            Some(idx) => self.sample_name(idx),
            None => String::new(),
        }
    }

    fn xa_name(&self, program: usize) -> String {
        match &self.xa {
            Some(xa) => format!(
                "{} ({} of {})",
                xa.program_name(program),
                program + 1,
                xa.program_count()
            ),
            None => format!("XA program {program}"),
        }
    }

    fn sample_name(&self, idx: usize) -> String {
        match &self.bank {
            Some(bank) => bank.name(idx).unwrap_or_else(|| format!("Sample {idx}")),
            None => format!("Sample {idx}"),
        }
    }

    /// Indices of samples matching the current filter, in display order.
    fn filtered_indices(&self) -> Vec<usize> {
        let Some(bank) = &self.bank else {
            return Vec::new();
        };
        let filter_lc = self.filter.trim().to_ascii_lowercase();
        let mut ids = Vec::new();
        for entry in &bank.entries {
            let idx = entry.index;
            if !filter_lc.is_empty() {
                let name = sample_name_in_bank(bank, idx);
                let hay = format!(
                    "{} {} {}",
                    idx,
                    name.to_ascii_lowercase(),
                    entry.sample_rate
                );
                if !hay.contains(&filter_lc) {
                    continue;
                }
            }
            ids.push(idx);
        }

        // Column sorting; ties fall back to stable sample id order.
        let sort_column = self.sort_column;
        let sort_ascending = self.sort_ascending;
        ids.sort_by(|a, b| {
            let a_id = *a;
            let b_id = *b;
            let a_entry = &bank.entries[a_id];
            let b_entry = &bank.entries[b_id];
            let ord = match sort_column {
                SortColumn::Id => a_id.cmp(&b_id),
                SortColumn::Name => sample_name_in_bank(bank, a_id)
                    .to_ascii_lowercase()
                    .cmp(&sample_name_in_bank(bank, b_id).to_ascii_lowercase()),
                SortColumn::Rate => a_entry.sample_rate.cmp(&b_entry.sample_rate),
                SortColumn::Size => a_entry.size.cmp(&b_entry.size),
                SortColumn::Duration => a_entry
                    .duration_secs(self.encoding_for(a_id))
                    .partial_cmp(&b_entry.duration_secs(self.encoding_for(b_id)))
                    .unwrap_or(std::cmp::Ordering::Equal),
                SortColumn::Encoding => self
                    .encoding_for(a_id)
                    .label()
                    .cmp(self.encoding_for(b_id).label()),
                SortColumn::Loop => (a_entry.loop_start, a_entry.loop_end)
                    .cmp(&(b_entry.loop_start, b_entry.loop_end)),
                SortColumn::Offset => a_entry.offset.cmp(&b_entry.offset),
            };
            let ord = if sort_ascending { ord } else { ord.reverse() };
            ord.then(a_id.cmp(&b_id))
        });
        ids
    }

    fn select_sample(&mut self, idx: usize) {
        self.selected = Some(idx);
        if self.auto_play || self.loop_all {
            self.start_sample(idx);
        }
    }

    /// Move selection `delta` steps (with wraparound) through visible samples.
    fn navigate(&mut self, delta: isize) {
        // PS1 CD-XA programs navigate program by program.
        if let Some(xa) = &self.xa {
            let len = xa.program_count();
            if len == 0 {
                return;
            }
            let cur = self
                .xa_current
                .or(if self.xa_program < len {
                    Some(self.xa_program)
                } else {
                    None
                })
                .unwrap_or(0);
            let len_i = len as isize;
            let new_pos = (cur as isize + delta).rem_euclid(len_i) as usize;
            self.xa_program = new_pos;
            if self.auto_play || self.loop_all {
                self.start_xa_program(new_pos);
            }
            return;
        }

        let ids = self.filtered_indices();
        if ids.is_empty() {
            return;
        }
        let len = ids.len() as isize;
        let cur = self.selected.or(self.current).unwrap_or(0);
        let pos = ids.iter().position(|&i| i == cur);
        let new_pos = match pos {
            Some(p) => (p as isize + delta).rem_euclid(len) as usize,
            None => {
                if delta < 0 {
                    (len - 1) as usize
                } else {
                    0
                }
            }
        };
        let next = ids[new_pos];
        self.selected = Some(next);
        if self.auto_play || self.loop_all {
            // `start_sample` first stops anything already playing; rapid
            // navigation therefore can't leave the previous sample running.
            self.start_sample(next);
        }
    }

    // -- Export -------------------------------------------------------------

    fn export_individual_dialog(&mut self) {
        let Some(idx) = self.selected.or(self.current) else {
            self.error = Some("Select a sample to export.".to_string());
            return;
        };
        let in_range = self.bank.as_ref().map(|b| idx < b.len()).unwrap_or(false);
        if !in_range {
            return;
        }

        let format = self.export_format;
        let name = self.sample_name(idx);
        let suggested = format!(
            "{}.{}",
            export::sanitize_file_stem(&name),
            format.extension()
        );

        let mut dialog = rfd::FileDialog::new()
            .add_filter(format.label(), &[format.extension()])
            .set_file_name(suggested);
        if let Some(dir) = self.preferred_export_dir() {
            dialog = dialog.set_directory(dir);
        }

        if let Some(mut out) = dialog.save_file() {
            out.set_extension(format.extension());
            let encoding = self.encoding_for(idx);
            let rendered = match &self.bank {
                Some(bank) => export::render_entry(bank, idx, encoding, &out, format),
                None => return,
            };
            match rendered {
                Ok(path) => {
                    self.error = None;
                    self.remember_export_dir(&path);
                    self.status = format!(
                        "Exported sample {idx} ({name}) as {} to {}",
                        format.label(),
                        path.display()
                    );
                }
                Err(e) => {
                    self.error = Some(format!("Export failed for sample {idx} ({name}): {e}"));
                }
            }
        }
    }

    fn export_all_dialog(&mut self) {
        if self.bank.is_none() {
            return;
        }
        let format = self.export_format;

        let mut dialog = rfd::FileDialog::new();
        if let Some(dir) = self.preferred_export_dir() {
            dialog = dialog.set_directory(dir);
        }
        let Some(out_dir) = dialog.pick_folder() else {
            return;
        };

        let report = match &self.bank {
            Some(bank) => export::render_all(bank, &out_dir, format, |idx| self.encoding_for(idx)),
            None => return,
        };

        self.last_export_dir = Some(out_dir.clone());
        self.status = report.summary(format, &out_dir);
        if !report.failed.is_empty() {
            let shown = report
                .failed
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            self.error = Some(format!(
                "{} export failure(s): {shown}{}",
                report.failed.len(),
                if report.failed.len() > 5 { " …" } else { "" }
            ));
        } else if !report.skipped.is_empty() {
            let shown = report
                .skipped
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            self.error = Some(format!(
                "{} sample(s) skipped: {shown}{}",
                report.skipped.len(),
                if report.skipped.len() > 5 { " …" } else { "" }
            ));
        } else {
            self.error = None;
        }
    }

    fn start_sample(&mut self, idx: usize) {
        self.xa_current = None;
        let encoding = self.encoding_for(idx);
        let rate = match &self.bank {
            Some(bank) => match bank.entries.get(idx) {
                Some(e) => e.sample_rate,
                None => return,
            },
            None => return,
        };
        let name = self.sample_name(idx);

        let samples = match &self.bank {
            Some(bank) => match sdt::decode_bank_sample(bank, idx, encoding) {
                Ok(s) => s,
                Err(e) => {
                    self.error = Some(format!("Cannot decode sample {idx} ({name}): {e}"));
                    self.stop();
                    return;
                }
            },
            None => return,
        };

        if rate == 0 {
            self.error = Some(format!("Sample {idx} ({name}) has sample rate 0"));
            self.stop();
            return;
        }

        if samples.is_empty() {
            self.stop();
            self.status = format!("Sample {idx} ({name}): empty / placeholder sample");
            self.current = Some(idx);
            self.selected = Some(idx);
            return;
        }

        let duration = samples.len() as f64 / rate as f64;

        // Open audio device lazily.
        if self.audio.is_none() {
            match AudioOut::open() {
                Ok(audio) => {
                    audio.set_volume(self.volume);
                    self.audio = Some(audio);
                    self.audio_error = None;
                }
                Err(e) => {
                    self.audio_error = Some(e.clone());
                    self.error = Some(format!("Audio output unavailable: {e}"));
                    self.stop();
                    return;
                }
            }
        }

        let looped = self.loop_current || self.loop_all;
        // Pre-resample to the output device's rate with the 32-tap
        // Kaiser-windowed sinc so rodio's built-in linear converter (which
        // dulls high frequencies) is bypassed entirely.
        let result = match &self.audio {
            Some(audio) => {
                let out_rate = audio.output_rate();
                let pcm: Vec<i16> = samples
                    .iter()
                    .map(|&s| ((s.clamp(-1.0, 1.0)) * 32768.0).round() as i16)
                    .collect();
                let resampled = if rate == out_rate {
                    pcm
                } else {
                    crate::audio::resample_sinc(&pcm, 1, rate, out_rate)
                };
                let shared: std::sync::Arc<[i16]> = resampled.into();
                audio.play_i16_with_loop(shared, 1, out_rate, self.volume, looped)
            }
            None => return,
        };

        match result {
            Ok(()) => {
                self.current = Some(idx);
                self.selected = Some(idx);
                self.state = PlayerState::Playing;
                self.playing_looped = looped;
                self.error = None;
                self.status = format!(
                    "Playing {idx} {name} @ {rate} Hz, {:.3}s, {}{}",
                    duration,
                    encoding.label(),
                    if looped { ", looped" } else { "" }
                );
            }
            Err(e) => {
                self.error = Some(format!("Playback failed for sample {idx} ({name}): {e}"));
                self.stop();
            }
        }
    }

    /// Play XA program `program` (a stereo stream, or one side of a
    /// dual-mono stream).
    fn start_xa_program(&mut self, program: usize) {
        self.stop();
        let Some(xa) = &self.xa else { return };
        if program >= xa.program_count() {
            self.error = Some(format!(
                "XA program {program} out of range ({} programs)",
                xa.program_count()
            ));
            return;
        }
        let name = self.xa_name(program);
        let rate = xa.sample_rate;
        let duration = xa.program_duration_secs(program);
        let channels_label = match xa.program_side(program) {
            None => "stereo",
            Some(_) => "mono",
        };

        // Decode the program (can take a moment for ~10-minute streams).
        let (samples, channels): (Vec<i16>, u16) = match xa.decode_program(program) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("Cannot decode {name}: {e}"));
                return;
            }
        };
        if samples.is_empty() {
            self.status = format!("{name}: empty / placeholder stream");
            return;
        }
        // Open audio device lazily.
        if self.audio.is_none() {
            match AudioOut::open() {
                Ok(audio) => {
                    audio.set_volume(self.volume);
                    self.audio = Some(audio);
                    self.audio_error = None;
                }
                Err(e) => {
                    self.audio_error = Some(e.clone());
                    self.error = Some(format!("Audio output unavailable: {e}"));
                    return;
                }
            }
        }

        // Pre-resample to the output device's rate with the 32-tap
        // Kaiser-windowed sinc so rodio's built-in linear converter (which
        // dulls high frequencies) is bypassed entirely.
        let play_rate = self
            .audio
            .as_ref()
            .map(|a| a.output_rate())
            .unwrap_or(44_100);
        let shared: std::sync::Arc<[i16]> = if rate == play_rate {
            samples.into()
        } else {
            crate::audio::resample_sinc(&samples, channels, rate, play_rate).into()
        };

        let looped = self.loop_current || self.loop_all;
        let result = match &self.audio {
            Some(audio) => {
                audio.play_i16_with_loop(shared, channels, play_rate, self.volume, looped)
            }
            None => return,
        };

        match result {
            Ok(()) => {
                self.current = None;
                self.xa_current = Some(program);
                self.xa_program = program;
                self.state = PlayerState::Playing;
                self.playing_looped = looped;
                self.error = None;
                self.status = format!(
                    "Playing {name} @ {rate} Hz, {duration:.3}s, {channels_label} XA-ADPCM{}",
                    if looped { ", looped" } else { "" }
                );
            }
            Err(e) => {
                self.error = Some(format!("Playback failed for {name}: {e}"));
                self.stop();
            }
        }
    }

    /// Export XA program `program` to WAV or MP3 at 44,100 Hz.
    fn export_xa_program_dialog(&mut self, program: usize, format: ExportFormat) {
        let Some(xa) = &self.xa else { return };
        if program >= xa.program_count() {
            return;
        }
        let file_stem = program_file_stem(xa, program);
        let suggested = format!("{}.{}", file_stem, format.extension());

        let mut dialog = rfd::FileDialog::new()
            .add_filter(format.label(), &[format.extension()])
            .set_file_name(suggested);
        if let Some(dir) = self.preferred_export_dir() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut out) = dialog.save_file() else {
            return;
        };
        out.set_extension(format.extension());

        let name = xa.program_name(program);
        let result = render_xa_export(xa, program, &out, format);
        self.remember_export_dir(&out);
        match result {
            Ok(()) => {
                self.error = None;
                self.status = format!("Exported {name} as {} to {}", format.label(), out.display());
            }
            Err(e) => {
                self.error = Some(format!("XA export failed for {name}: {e}"));
            }
        }
    }

    /// Export every XA program to a folder.
    fn export_xa_all_dialog(&mut self) {
        let Some(xa) = &self.xa else { return };
        let format = self.export_format;

        let mut dialog = rfd::FileDialog::new();
        if let Some(dir) = self.preferred_export_dir() {
            dialog = dialog.set_directory(dir);
        }
        let Some(out_dir) = dialog.pick_folder() else {
            return;
        };

        let report = render_xa_all(xa, &out_dir, format);
        self.last_export_dir = Some(out_dir.clone());
        self.status = report.summary(format, &out_dir);
        if !report.failed.is_empty() {
            let shown = report
                .failed
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            self.error = Some(format!(
                "{} export failure(s): {shown}{}",
                report.failed.len(),
                if report.failed.len() > 5 { " …" } else { "" }
            ));
        } else if !report.skipped.is_empty() {
            let shown = report
                .skipped
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            self.error = Some(format!(
                "{} stream(s) skipped: {shown}{}",
                report.skipped.len(),
                if report.skipped.len() > 5 { " …" } else { "" }
            ));
        } else {
            self.error = None;
        }
    }

    // -- Per-frame logic ----------------------------------------------------

    /// If no loop mode remains enabled, don't leave an infinite source
    /// running; disabling Loop current / Loop all itself clears it.
    fn stop_active_loop_if_disabled(&mut self) {
        if self.playing_looped && !(self.loop_current || self.loop_all) {
            self.stop_and_report();
        }
    }

    fn check_finished(&mut self, ctx: &egui::Context) {
        if self.state == PlayerState::Playing {
            if self.playing_looped {
                // An infinite source never finishes; keep progress animation.
                ctx.request_repaint_after(Duration::from_millis(50));
                return;
            }
            let finished = self.audio.as_ref().map(|a| a.finished()).unwrap_or(false);
            if finished {
                self.state = PlayerState::Stopped;
                let name = self.current_name();
                self.status = if name.is_empty() {
                    "Finished".to_string()
                } else {
                    format!("Finished {name}")
                };
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::OpenSdt => self.open_any_dialog(),
            Action::OpenXaPath(p) => self.open_xa(p),
            Action::Reload => self.reload(),
            Action::OpenPath(p) => self.open_sdt(p),
            Action::Select(idx) => self.select_sample(idx),
            Action::PlaySample(idx) => {
                self.selected = Some(idx);
                self.start_sample(idx);
            }
            Action::PlayXa(program) => self.start_xa_program(program),
            Action::Play => self.play(),
            Action::Pause => self.pause(),
            Action::Stop => self.stop_and_report(),
            Action::ExportXa(program) => self.export_xa_program_dialog(program, self.export_format),
            Action::ExportXaAll => self.export_xa_all_dialog(),
            Action::SetXaProgram(program) => self.xa_program = program,
            Action::SetXaBridge(mode) => {
                if let Some(xa) = &mut self.xa {
                    xa.bridge_mode = mode;
                }
            }
            Action::SetXaSampleRate(rate) => {
                if let Some(xa) = &mut self.xa {
                    if rate > 0 {
                        xa.sample_rate = rate;
                    }
                }
            }
            Action::SetAutoPlay(enabled) => self.auto_play = enabled,
            Action::SetLoopCurrent(enabled) => {
                self.loop_current = enabled;
                self.stop_active_loop_if_disabled();
            }
            Action::SetLoopAll(enabled) => {
                self.loop_all = enabled;
                self.stop_active_loop_if_disabled();
            }
            Action::SetSort(column) => {
                if self.sort_column == column {
                    self.sort_ascending = !self.sort_ascending;
                } else {
                    self.sort_column = column;
                    self.sort_ascending = true;
                }
            }
            Action::SetOverride(idx, enc) => {
                if let Some(slot) = self.overrides.get_mut(idx) {
                    *slot = enc;
                }
            }
            Action::Navigate(delta) => self.navigate(delta),
            Action::ExportIndividual => self.export_individual_dialog(),
            Action::ExportAll => self.export_all_dialog(),
            Action::SetExportFormat(format) => self.export_format = format,
        }
    }

    // -- UI -----------------------------------------------------------------

    fn header_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            if ui
                .button("Open…")
                .on_hover_text("Open a sound bank or stream: .sdt / PS1 .xa — one at a time; .sdt finds its .raw")
                .clicked()
            {
                actions.push(Action::OpenSdt);
            }
            if ui
                .add_enabled(self.sdt_path.is_some(), egui::Button::new("Reload"))
                .clicked()
            {
                actions.push(Action::Reload);
            }
            ui.separator();
            ui.label("Volume");
            let resp = ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(true));
            if resp.changed() {
                if let Some(audio) = &self.audio {
                    audio.set_volume(self.volume);
                }
            }
        });

        // Quick access to GTA2 banks.
        if let Some(dir) = gta2_audio_dir() {
            ui.horizontal(|ui| {
                ui.label("GTA2:");
                for bank in ["bil", "ste", "wil", "fstyle"] {
                    if ui.button(bank).clicked() {
                        actions.push(Action::OpenPath(dir.join(format!("{bank}.sdt"))));
                    }
                }
                ui.label(
                    egui::RichText::new(dir.display().to_string())
                        .small()
                        .weak(),
                );
            });
        }

        ui.horizontal(|ui| {
            if let Some(path) = &self.sdt_path {
                ui.label(format!("SDT: {}", path.display()));
            } else {
                ui.label("No bank loaded");
            }
        });

        if self.bank.is_some() || self.xa.is_some() {
            ui.horizontal(|ui| {
                ui.label("Filter:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("name or id…")
                        .desired_width(240.0),
                );
                if ui.button("Clear").clicked() {
                    self.filter.clear();
                }
            });
        }

        if let Some(bank) = &self.bank {
            let raw_path = &bank.raw_path;
            let raw_len = bank.raw.len();
            let expected = bank.expected_raw_len();
            let sum_ok = raw_len == expected;
            let packed = bank.packed_tight();
            let n8 = bank
                .entries
                .iter()
                .enumerate()
                .filter(|(i, _)| self.encoding_for(*i) == Encoding::U8)
                .count();
            let nadpcm = bank
                .entries
                .iter()
                .enumerate()
                .filter(|(i, _)| self.encoding_for(*i) == Encoding::SpuAdpcm)
                .count();
            let n16 = bank.len() - n8 - nadpcm;
            let bank_kind = if bank.is_ps1_adpcm() {
                "  ·  PS1 SPU-ADPCM"
            } else {
                ""
            };
            ui.horizontal(|ui| {
                ui.label(format!("RAW: {}", raw_path.display()));
                ui.separator();
                ui.label(format!("{} samples{bank_kind}", bank.len()));
            });
            ui.horizontal(|ui| {
                let mut enc_summary = format!("{n16} × 16-bit, {n8} × 8-bit");
                if nadpcm > 0 {
                    enc_summary = format!("{nadpcm} × ADPCM (PS1)");
                    if n16 + n8 > 0 {
                        enc_summary =
                            format!("{nadpcm} × ADPCM (PS1), {n16} × 16-bit, {n8} × 8-bit");
                    }
                }
                ui.label(enc_summary);
                ui.separator();
                let size_label = if sum_ok {
                    egui::RichText::new(format!("{raw_len} bytes, packed OK"))
                        .color(egui::Color32::from_rgb(96, 200, 130))
                } else {
                    egui::RichText::new(format!("{raw_len} bytes, expected {expected}"))
                        .color(egui::Color32::from_rgb(230, 170, 80))
                };
                ui.label(size_label);
                if !packed {
                    ui.label(
                        egui::RichText::new("(gaps in packing)")
                            .color(egui::Color32::from_rgb(230, 170, 80)),
                    );
                }
            });

            if !bank.warnings.is_empty() {
                egui::CollapsingHeader::new(format!("{} warning(s)", bank.warnings.len()))
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(120.0)
                            .show(ui, |ui| {
                                for w in &bank.warnings {
                                    ui.label(egui::RichText::new(w).small().weak());
                                }
                            });
                    });
            }
        }

        if let Some(xa) = &self.xa {
            let programs = xa.program_count();
            let streams = xa.channel_count();
            let xa_name = xa
                .path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| xa.path.display().to_string());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("XA: {xa_name}")).strong());
                ui.separator();
                ui.label(format!(
                    "{streams} streams, {programs} programs · {} Hz · {:.1} min total",
                    xa.sample_rate,
                    xa.total_duration_secs() / 60.0
                ));
            });
            let mut info = format!(
                "CD-XA ADPCM; {}-byte sectors ({} groups/sector); period {}; per stream {:.1} min",
                xa.sector_bytes,
                xa.groups_per_sector,
                xa.period,
                xa.channel_duration_secs(0) / 60.0,
            );
            if xa.leftover_groups > 0 {
                info.push_str(&format!("; {} trailing groups ignored", xa.leftover_groups));
            }
            ui.label(egui::RichText::new(info).small().weak());
        }

        if let Some(error) = &self.error {
            ui.add_space(4.0);
            ui.colored_label(egui::Color32::from_rgb(235, 105, 105), error);
        }
    }

    fn list_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        // PS1 CD-XA stream: same table + player structure, one stream per row.
        if self.xa.is_some() {
            return self.xa_list_ui(ui, actions);
        }

        let Some(bank) = &self.bank else {
            ui.centered_and_justified(|ui| {
                ui.label("Open a sound bank (SDT + RAW, or PS1 XA), e.g. GTA2 audio or BIL.XA");
            });
            return;
        };

        let ids = self.filtered_indices();
        let selected = self.selected;
        let shown = ids.len();
        let current_sort = self.sort_column;
        let sort_ascending = self.sort_ascending;

        use egui_extras::{Column, TableBuilder};

        let sortable_columns = [
            SortColumn::Id,
            SortColumn::Name,
            SortColumn::Rate,
            SortColumn::Size,
            SortColumn::Duration,
            SortColumn::Encoding,
            SortColumn::Loop,
            SortColumn::Offset,
        ];

        let table = TableBuilder::new(ui)
            .id_salt("sample_table")
            .striped(true)
            .resizable(true)
            .vscroll(true)
            .auto_shrink([false, false])
            .column(Column::auto().at_least(42.0).at_most(64.0))
            .column(Column::remainder().at_least(170.0).clip(true))
            .column(Column::auto().at_least(52.0))
            .column(Column::auto().at_least(58.0))
            .column(Column::auto().at_least(54.0))
            .column(Column::auto().at_least(52.0))
            .column(Column::auto().at_least(78.0))
            .column(Column::auto().at_least(60.0))
            .column(Column::auto().at_least(44.0));

        table
            .header(22.0, |mut header| {
                // Emit header cells; sorting buttons.
                for column in sortable_columns {
                    header.col(|ui| {
                        let arrow = if current_sort == column {
                            if sort_ascending {
                                " ▲"
                            } else {
                                " ▼"
                            }
                        } else {
                            ""
                        };
                        let label = format!("{}{arrow}", column.label());
                        if ui
                            .add(
                                egui::Label::new(egui::RichText::new(label).strong())
                                    .halign(egui::Align::LEFT)
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text("Sort; click again to reverse")
                            .clicked()
                        {
                            actions.push(Action::SetSort(column));
                        }
                    });
                }
                header.col(|ui| {
                    ui.label(egui::RichText::new("Play").strong());
                });
            })
            .body(|mut body| {
                for idx in ids {
                    let Some(entry) = bank.entries.get(idx) else {
                        continue;
                    };
                    let name = sample_name_in_bank(bank, idx);

                    let encoding = self.encoding_for(idx);
                    let is_sel = selected == Some(idx);
                    let is_current = self.current == Some(idx);
                    let playing_marker = match (is_current, self.state) {
                        (true, PlayerState::Playing) => "▶ ",
                        (true, PlayerState::Paused) => "⏸ ",
                        _ => "",
                    };

                    body.row(22.0, |mut row| {
                        row.col(|ui| {
                            if ui.selectable_label(is_sel, idx.to_string()).clicked() {
                                actions.push(Action::Select(idx));
                            }
                        });
                        row.col(|ui| {
                            let name_text = format!("{playing_marker}{name}");
                            if ui.selectable_label(is_sel, name_text).clicked() {
                                actions.push(Action::Select(idx));
                            }
                        });
                        row.col(|ui| {
                            ui.label(format!("{}", entry.sample_rate));
                        });
                        row.col(|ui| {
                            let stub = if entry.size == 0 {
                                " (empty)"
                            } else if entry.size <= 10 {
                                " (stub)"
                            } else {
                                ""
                            };
                            ui.label(format!("{}{stub}", entry.size));
                        });
                        row.col(|ui| {
                            ui.label(format!("{:.3}", entry.duration_secs(encoding)));
                        });
                        row.col(|ui| {
                            ui.label(encoding.short_label());
                        });
                        row.col(|ui| {
                            if entry.has_loop() {
                                ui.label(format!("{}..{}", entry.loop_start, entry.loop_end))
                                    .on_hover_text("loop start..end, in bytes from sample start");
                            } else {
                                ui.label("-");
                            }
                        });
                        row.col(|ui| {
                            ui.label(format!("{}", entry.offset));
                        });
                        row.col(|ui| {
                            if ui.small_button("▶").on_hover_text("Play").clicked() {
                                actions.push(Action::PlaySample(idx));
                            }
                        });
                    });
                }
            });

        if shown == 0 {
            ui.add_space(8.0);
            ui.label("No samples match the filter.");
        }
    }

    fn xa_list_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(xa) = &self.xa else { return };
        let count = xa.program_count();
        let picked = self.xa_program.min(count.saturating_sub(1));
        let playing_marker_for = |state: PlayerState, active: bool| match (active, state) {
            (true, PlayerState::Playing) => "▶ ",
            (true, PlayerState::Paused) => "⏸ ",
            _ => "",
        };

        let filter_lc = self.filter.trim().to_ascii_lowercase();
        let rate = xa.sample_rate;

        use egui_extras::{Column, TableBuilder};

        let table = TableBuilder::new(ui)
            .id_salt("xa_stream_table")
            .striped(true)
            .resizable(true)
            .vscroll(true)
            .auto_shrink([false, false])
            .column(Column::auto().at_least(42.0).at_most(64.0))
            .column(Column::remainder().at_least(170.0).clip(true))
            .column(Column::auto().at_least(52.0))
            .column(Column::auto().at_least(58.0))
            .column(Column::auto().at_least(54.0))
            .column(Column::auto().at_least(52.0))
            .column(Column::auto().at_least(78.0))
            .column(Column::auto().at_least(60.0))
            .column(Column::auto().at_least(44.0));

        table
            .header(22.0, |mut header| {
                for label in [
                    "ID", "Name", "Rate", "Size", "Dur", "Enc", "Loop", "Offset", "Play",
                ] {
                    header.col(|ui| {
                        ui.label(egui::RichText::new(label).strong());
                    });
                }
            })
            .body(|mut body| {
                for p in 0..count {
                    let name = xa.program_name(p);
                    if !filter_lc.is_empty() {
                        let hay = format!("{p} {} {name} {rate}", name.to_ascii_lowercase());
                        if !hay.contains(&filter_lc) {
                            continue;
                        }
                    }
                    let dur = xa.program_duration_secs(p);
                    let byte_size = xa.program_byte_size(p);
                    let first_sector_offset = xa.program_first_sector_offset(p);
                    let stereo = xa.program_side(p).is_none();
                    let enc = if stereo { "XA-ADPCM" } else { "XA-ADPCM mono" };
                    let is_playing = self.xa_current == Some(p);
                    let is_picked = picked == p;

                    body.row(22.0, |mut row| {
                        row.col(|ui| {
                            if ui.selectable_label(is_picked, p.to_string()).clicked() {
                                actions.push(Action::SetXaProgram(p));
                            }
                        });
                        row.col(|ui| {
                            let marker = playing_marker_for(self.state, is_playing);
                            if ui
                                .selectable_label(is_picked, format!("{marker}{name}"))
                                .clicked()
                            {
                                actions.push(Action::SetXaProgram(p));
                            }
                        });
                        row.col(|ui| {
                            ui.label(format!("{rate}"));
                        });
                        row.col(|ui| {
                            ui.label(format!("{byte_size}"));
                        });
                        row.col(|ui| {
                            ui.label(format!("{dur:.3}"));
                        });
                        row.col(|ui| {
                            ui.label(enc);
                        });
                        row.col(|ui| {
                            ui.label("-");
                        });
                        row.col(|ui| {
                            ui.label(format!("{first_sector_offset}"));
                        });
                        row.col(|ui| {
                            if ui.small_button("▶").on_hover_text("Play").clicked() {
                                actions.push(Action::PlayXa(p));
                            }
                        });
                    });
                }
            });
    }

    fn xa_details_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(xa) = &self.xa else { return };
        let count = xa.program_count();
        let p = self.xa_program.min(count.saturating_sub(1));
        let name = xa.program_name(p);

        let dur = xa.program_duration_secs(p);
        let frames = xa.program_frames(p);
        let sectors = xa.sectors_for_channel(xa.program_stream(p));
        let byte_size = xa.program_byte_size(p);
        let first_sector_offset = xa.program_first_sector_offset(p);
        let channels_label = if xa.program_side(p).is_none() {
            "stereo"
        } else {
            "mono (dual-mono program)"
        };

        ui.heading(format!("#{p} {name}"));
        ui.add_space(4.0);

        egui::Grid::new("xa_details_grid")
            .num_columns(2)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                ui.label("Sample rate");
                ui.label(format!("{} Hz", xa.sample_rate));
                ui.end_row();
                ui.label("Channels");
                ui.label(channels_label);
                ui.end_row();
                ui.label("Encoding");
                ui.label("CD-XA ADPCM (4-bit)");
                ui.end_row();
                ui.label("Duration");
                ui.label(format!("{dur:.4} s ({})", fmt_mmss(dur)));
                ui.end_row();
                ui.label("Samples per channel");
                ui.label(format!("{frames}"));
                ui.end_row();
                ui.label("Byte size (stream share)");
                ui.label(format!("{byte_size}"));
                ui.end_row();
                ui.label("Sectors in stream");
                ui.label(format!("{sectors}"));
                ui.end_row();
                ui.label("Sector size");
                ui.label(format!(
                    "{} bytes, {} groups of {}",
                    xa.sector_bytes,
                    xa.groups_per_sector,
                    crate::xa::GROUP_BYTES
                ));
                ui.end_row();
                ui.label("First sector offset");
                ui.label(format!(
                    "{first_sector_offset} (byte {first_sector_offset:#x})"
                ));
                ui.end_row();
                ui.label("Programs");
                ui.label(format!(
                    "{count} ({} streams, period {})",
                    xa.channel_count(),
                    xa.period
                ));
                ui.end_row();
            });

        ui.add_space(8.0);
        {
            // Source-rate override (no per-stream rate info was preserved in
            // this copy; shipped streams are stereo CD-XA at 18.9 kHz, but
            // some streams/files may use another rate).
            let cur_rate = xa.sample_rate;
            let mut picked_rate = cur_rate;
            ui.horizontal(|ui| {
                ui.label("Source rate");
                egui::ComboBox::from_id_salt("xa_sample_rate")
                    .selected_text(format!("{cur_rate} Hz"))
                    .show_ui(ui, |ui| {
                        for rate in [18_900u32, 37_800, 22_050, 44_100, 11_025, 8_000] {
                            ui.selectable_value(&mut picked_rate, rate, format!("{rate} Hz"));
                        }
                    });
                // free-form entry
                let mut rate_txt = cur_rate.to_string();
                let resp = ui.add(egui::TextEdit::singleline(&mut rate_txt).desired_width(70.0));
                if resp.lost_focus() || ui.button("Set").clicked() {
                    if let Ok(v) = rate_txt.trim().parse::<u32>() {
                        if v > 0 {
                            picked_rate = v;
                        }
                    }
                }
            });
            if picked_rate != cur_rate && picked_rate > 0 {
                actions.push(Action::SetXaSampleRate(picked_rate));
            }
        }

        ui.add_space(8.0);
        if xa.sector_bytes == crate::xa::SECTOR_BYTES_2048 {
            ui.label(egui::RichText::new("Sector seam handling").strong());
            let mut mode = xa.bridge_mode;
            egui::ComboBox::from_id_salt("xa_bridge_mode")
                .selected_text(mode.label())
                .show_ui(ui, |ui| {
                    for candidate in [
                        crate::xa::BridgeMode::Off,
                        crate::xa::BridgeMode::Overlap,
                        crate::xa::BridgeMode::LpcFill,
                    ] {
                        ui.selectable_value(&mut mode, candidate, candidate.label())
                            .on_hover_text(candidate.description());
                    }
                });
            if mode != xa.bridge_mode {
                actions.push(Action::SetXaBridge(mode));
            }
            ui.label(egui::RichText::new(mode.description()).small().weak());
            ui.label(
                egui::RichText::new(
                    "The last 2 groups of every sector are missing (unrecoverable); \
                     Overlap sounds smooth but runs ~12% fast, LPC fill keeps the true tempo.",
                )
                .small()
                .weak(),
            );
        }

        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(format!("Stream: {}", xa.path.display()))
                .small()
                .weak(),
        );
    }

    fn details_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        // PS1 CD-XA stream details (one source at a time).
        if self.xa.is_some() {
            return self.xa_details_ui(ui, actions);
        }

        let Some(idx) = self.selected.or(self.current) else {
            ui.label("Select a sample.");
            return;
        };
        let Some(bank) = &self.bank else { return };
        let Some(entry): Option<&SampleEntry> = bank.entries.get(idx) else {
            return;
        };

        let name = bank.name(idx).unwrap_or_else(|| format!("Sample {idx}"));
        let encoding = self.encoding_for(idx);
        let auto = bank.encoding(idx);
        let cur_override = self.overrides.get(idx).copied().flatten();

        ui.heading(format!("#{idx} {name}"));
        ui.add_space(4.0);

        egui::Grid::new("details_grid")
            .num_columns(2)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                ui.label("Sample rate");
                ui.label(format!("{} Hz", entry.sample_rate));
                ui.end_row();
                ui.label("Byte size");
                ui.label(format!("{}", entry.size));
                ui.end_row();
                ui.label("Byte offset");
                ui.label(format!("{}", entry.offset));
                ui.end_row();
                ui.label("Samples");
                ui.label(format!("{}", entry.sample_count(encoding)));
                ui.end_row();
                ui.label("Duration");
                ui.label(format!("{:.4} s", entry.duration_secs(encoding)));
                ui.end_row();
                let ps1_loop = bank.is_ps1_adpcm() && encoding == Encoding::SpuAdpcm;
                ui.label("Loop start");
                ui.label(if entry.loop_start != 0 {
                    if ps1_loop {
                        format!("{} (unit unverified)", entry.loop_start)
                    } else {
                        format!("{} bytes", entry.loop_start)
                    }
                } else {
                    "none".to_string()
                });
                ui.end_row();
                ui.label("Loop end");
                ui.label(if entry.loop_end != 0 {
                    if ps1_loop {
                        format!("{} (unit unverified)", entry.loop_end)
                    } else {
                        format!("{} bytes", entry.loop_end)
                    }
                } else {
                    "end of sample".to_string()
                });
                ui.end_row();
                ui.label("Trailing field");
                ui.label(format!("{:#010x}", entry.trailing));
                ui.end_row();
            });

        let ps1 = bank.is_ps1_adpcm() && encoding == Encoding::SpuAdpcm;
        if ps1 {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "PS1 SPU-ADPCM: SDT loop fields are present but their unit isn't                      verified; in-data SPU flags may mark loops. Looping repeats the                      whole sample.",
                )
                .small()
                .weak(),
            );
        }

        ui.add_space(8.0);
        ui.label("Encoding");
        let mut new_override = cur_override;
        let selected_text = match cur_override {
            None => format!("Auto ({})", auto.label()),
            Some(Encoding::S16Le) => Encoding::S16Le.label().to_string(),
            Some(Encoding::U8) => Encoding::U8.label().to_string(),
            Some(Encoding::SpuAdpcm) => Encoding::SpuAdpcm.label().to_string(),
        };
        egui::ComboBox::from_id_salt("encoding_override")
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut new_override, None, format!("Auto ({})", auto.label()));
                ui.selectable_value(
                    &mut new_override,
                    Some(Encoding::S16Le),
                    Encoding::S16Le.label(),
                );
                ui.selectable_value(&mut new_override, Some(Encoding::U8), Encoding::U8.label());
                ui.selectable_value(
                    &mut new_override,
                    Some(Encoding::SpuAdpcm),
                    Encoding::SpuAdpcm.label(),
                );
            });
        if new_override != cur_override {
            actions.push(Action::SetOverride(idx, new_override));
        }

        if let Some(hint) = sdt::encoding_hint(entry, encoding) {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(hint).small().weak());
        }

        // Show which name table we used.
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(format!("Bank: {}", bank.sdt_path.display()))
                .small()
                .weak(),
        );
    }

    fn transport_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            let playing = self.state == PlayerState::Playing;
            let paused = self.state == PlayerState::Paused;
            let have_bank = self.bank.as_ref().map(|b| !b.is_empty()).unwrap_or(false);
            let have_playable = have_bank || self.xa.is_some();

            // Sample navigation.
            if ui
                .add_enabled(have_playable, egui::Button::new("◀"))
                .on_hover_text("Previous sample / stream (← / ↑)")
                .clicked()
            {
                actions.push(Action::Navigate(-1));
            }
            if ui
                .add_enabled(have_playable, egui::Button::new("▶"))
                .on_hover_text("Next sample / stream (→ / ↓)")
                .clicked()
            {
                actions.push(Action::Navigate(1));
            }

            ui.separator();

            if ui
                .add_enabled(have_playable && !playing, egui::Button::new("Play"))
                .on_hover_text(if self.loop_current || self.loop_all {
                    "Play selected sample, repeating"
                } else {
                    "Play selected sample"
                })
                .clicked()
            {
                actions.push(Action::Play);
            }
            if ui
                .add_enabled(
                    have_playable,
                    egui::Button::new("Loop current").selected(self.loop_current),
                )
                .on_hover_text("Repeat the played sound effect indefinitely; Stop clears it")
                .clicked()
            {
                actions.push(Action::SetLoopCurrent(!self.loop_current));
            }
            if ui
                .add_enabled(playing, egui::Button::new("Pause"))
                .clicked()
            {
                actions.push(Action::Pause);
            }
            if ui
                .add_enabled(playing || paused, egui::Button::new("Stop"))
                .clicked()
            {
                actions.push(Action::Stop);
            }

            ui.separator();

            let mut auto_play = self.auto_play;
            if ui
                .add_enabled(have_bank, egui::Checkbox::new(&mut auto_play, "Auto Play"))
                .on_hover_text("Play each sample when you click it, or when moving with arrows / Prev / Next; stops previous")
                .changed()
            {
                actions.push(Action::SetAutoPlay(auto_play));
            }
            let mut loop_all = self.loop_all;
            if ui
                .add_enabled(have_playable, egui::Checkbox::new(&mut loop_all, "Loop all"))
                .on_hover_text("Play + repeat samples while browsing; implies Auto Play; Stop clears current loop")
                .changed()
            {
                actions.push(Action::SetLoopAll(loop_all));
            }

            ui.separator();

            match self.state {
                PlayerState::Stopped => ui.label("stopped"),
                PlayerState::Playing => ui.label("playing"),
                PlayerState::Paused => ui.label("paused"),
            };

            if self.xa_current.is_some() || self.current.is_some() {
                ui.label(format!("· {}", self.current_name()));

                let total = if let Some(ch) = self.xa_current {
                    self.xa
                        .as_ref()
                        .map(|x| x.channel_duration_secs(ch))
                        .unwrap_or(0.0)
                } else if let Some(idx) = self.current {
                    let encoding = self.encoding_for(idx);
                    match &self.bank {
                        Some(bank) => bank
                            .entries
                            .get(idx)
                            .map(|e| e.duration_secs(encoding))
                            .unwrap_or(0.0),
                        None => 0.0,
                    }
                } else {
                    0.0
                };
                let pos = match self.state {
                    PlayerState::Stopped => 0.0,
                    _ => self
                        .audio
                        .as_ref()
                        .map(|a| a.position().as_secs_f64())
                        .unwrap_or(0.0),
                };
                let total = total.max(0.0001);
                let shown_pos = if self.playing_looped {
                    pos.rem_euclid(total)
                } else {
                    pos.min(total)
                };
                let frac = (shown_pos / total).clamp(0.0, 1.0) as f32;
                let bar = egui::ProgressBar::new(frac)
                    .desired_width(180.0)
                    .text(format!("{:.2}s / {:.2}s", shown_pos, total));
                ui.add(bar);
            }
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let have_bank = self.bank.as_ref().map(|b| !b.is_empty()).unwrap_or(false);
            let have_selected = self.selected.or(self.current).is_some();
            let format = self.export_format;

            ui.label("Export");
            let mut new_format = format;
            egui::ComboBox::from_id_salt("export_format")
                .selected_text(format.label())
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut new_format,
                        ExportFormat::Wav,
                        ExportFormat::Wav.label(),
                    );
                    ui.selectable_value(
                        &mut new_format,
                        ExportFormat::Mp3,
                        ExportFormat::Mp3.label(),
                    );
                })
                .response
                .on_hover_text(format.description());
            if new_format != format {
                actions.push(Action::SetExportFormat(new_format));
            }

            let have_xa = self.xa.is_some();
            if have_bank {
                if ui
                    .add_enabled(have_selected, egui::Button::new("Export selected…"))
                    .on_hover_text("Render the selected sample to WAV or MP3")
                    .clicked()
                {
                    actions.push(Action::ExportIndividual);
                }
                if ui
                    .button("Export all…")
                    .on_hover_text("Render every sample in the bank to a folder")
                    .clicked()
                {
                    actions.push(Action::ExportAll);
                }
            } else if have_xa {
                // PS1 CD-XA stream export; the stream is picked in the list
                // + details pane. Format (WAV/MP3) shared with bank export.
                let count = self.xa.as_ref().map(|x| x.program_count()).unwrap_or(1);
                let pick = self.xa_program.min(count.saturating_sub(1));
                if ui
                    .button("Export selected…")
                    .on_hover_text("Render the selected stream to WAV or MP3")
                    .clicked()
                {
                    actions.push(Action::ExportXa(pick));
                }
                if ui
                    .button("Export all…")
                    .on_hover_text("Render every stream to a folder")
                    .clicked()
                {
                    actions.push(Action::ExportXaAll);
                }
            }
        });

        ui.add_space(4.0);
        let status = self.status.clone();
        if !status.is_empty() {
            ui.label(egui::RichText::new(status).small().weak());
        }
        if let Some(audio_err) = &self.audio_error {
            ui.colored_label(
                egui::Color32::from_rgb(230, 170, 80),
                format!("audio output: {audio_err}"),
            );
        }
    }
}

impl eframe::App for SdtPlayerApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.check_finished(ctx);

        // Arrow-key sample navigation when no text field is focused.
        if !ctx.egui_wants_keyboard_input() {
            let (back, fwd) = ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowDown),
                )
            });
            if back {
                self.navigate(-1);
            }
            if fwd {
                self.navigate(1);
            }
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let state = SavedState {
            last_sdt: self.sdt_path.clone(),
            last_dir: self.last_dir.clone(),
            last_export_dir: self.last_export_dir.clone(),
            volume: self.volume,
            auto_play: self.auto_play,
            loop_current: self.loop_current,
            loop_all: self.loop_all,
            sort_column: self.sort_column,
            sort_ascending: self.sort_ascending,
        };
        eframe::set_value(storage, eframe::APP_KEY, &state);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut actions: Vec<Action> = Vec::new();

        // Drag & drop: .sdt opens a bank; .raw points at accompanying data.
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        for p in dropped {
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            match ext.as_str() {
                "sdt" => actions.push(Action::OpenPath(p)),
                "xa" => actions.push(Action::OpenXaPath(p)),
                _ => {}
            }
        }

        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(4.0);
            self.header_ui(ui, &mut actions);
            ui.add_space(4.0);
        });

        egui::Panel::bottom("transport").show(ui, |ui| {
            ui.add_space(4.0);
            self.transport_ui(ui, &mut actions);
            ui.add_space(4.0);
        });

        egui::Panel::right("details")
            .resizable(true)
            .default_size(340.0)
            .min_size(280.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.details_ui(ui, &mut actions);
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            self.list_ui(ui, &mut actions);
        });

        for action in actions {
            self.apply(action);
        }

        // Keep repainting while playing; egui otherwise idles.
        if self.state == PlayerState::Playing {
            let ctx = &self.egui_ctx;
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
}

/// Render XA stream `channel` to stereo WAV at `rate_out` Hz
/// (32-tap Kaiser-windowed sinc resampling).
pub fn render_xa_wav(
    xa: &XaFile,
    program: usize,
    out: &std::path::Path,
    rate_out: u32,
) -> Result<(), String> {
    if rate_out == 0 {
        return Err("output sample rate is 0".into());
    }
    let (samples, channels) = xa.decode_program(program).map_err(|e| e.to_string())?;
    let resampled = crate::audio::resample_sinc(&samples, channels, xa.sample_rate, rate_out);
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    crate::audio::write_wav_i16(out, rate_out, channels, &resampled).map_err(|e| e.to_string())
}

/// File stem for program `p`, e.g. `bil_xa_stream5` / `bil_xa_stream5L`.
pub fn program_file_stem(xa: &XaFile, p: usize) -> String {
    let stream = xa.program_stream(p);
    let stem = xa
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "xa".to_string());
    let stem = export::sanitize_file_stem(&stem);
    match xa.program_side(p) {
        None => format!("{stem}_xa_stream{stream:03}"),
        Some(0) => format!("{stem}_xa_stream{stream:03}L"),
        Some(_) => format!("{stem}_xa_stream{stream:03}R"),
    }
}

fn fmt_mmss(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Render every XA program in `xa` to `out_dir` in `format`.
pub fn render_xa_all(
    xa: &XaFile,
    out_dir: &std::path::Path,
    format: ExportFormat,
) -> export::ExportReport {
    let mut report = export::ExportReport::default();

    if let Err(e) = std::fs::create_dir_all(out_dir) {
        report
            .failed
            .push(format!("create {}: {e}", out_dir.display()));
        return report;
    }

    let ext = format.extension();
    for p in 0..xa.program_count() {
        let out = out_dir.join(format!("{}.{}", program_file_stem(xa, p), ext));
        let name = xa.program_name(p);
        match render_xa_export(xa, p, &out, format) {
            Ok(()) => report.written.push(out),
            Err(e) => report.failed.push(format!("{p} {name}: {e}")),
        }
    }
    report
}

/// Render XA program `program` to `format` at `out` (44.1 kHz).
pub fn render_xa_export(
    xa: &XaFile,
    program: usize,
    out: &std::path::Path,
    format: ExportFormat,
) -> Result<(), String> {
    match format {
        ExportFormat::Wav => render_xa_wav(xa, program, out, 44_100),
        ExportFormat::Mp3 => render_xa_mp3(xa, program, out),
    }
}

/// Render XA program `program` to MP3 by rendering a temporary WAV (44.1
/// kHz) and converting with FFmpeg + libmp3lame.
fn render_xa_mp3(xa: &XaFile, program: usize, out: &std::path::Path) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp_dir = std::env::temp_dir().join("sdt-player-export");
    std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    let tmp_wav = tmp_dir.join(format!("xa-program-{program}-{}.wav", std::process::id()));
    render_xa_wav(xa, program, &tmp_wav, 44_100)?;
    let result = export::convert_wav_to_mp3(&tmp_wav, out);
    let _ = std::fs::remove_file(&tmp_wav);
    result
}

fn sample_name_in_bank(bank: &Bank, idx: usize) -> String {
    bank.name(idx).unwrap_or_else(|| format!("Sample {idx}"))
}

/// `$HOME/Documents/GTA2/data/audio`, if it exists.
pub fn gta2_audio_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    let p = PathBuf::from(home)
        .join("Documents")
        .join("GTA2")
        .join("data")
        .join("audio");
    p.is_dir().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdt::TRAILING_SENTINEL;

    fn entry(
        index: usize,
        name_rate: u32,
        size: u32,
        offset: u32,
        loop_start: u32,
        loop_end: u32,
    ) -> SampleEntry {
        let _ = name_rate;
        SampleEntry {
            index,
            offset,
            size,
            sample_rate: name_rate,
            loop_start,
            loop_end,
            trailing: TRAILING_SENTINEL,
        }
    }

    fn test_app(entries: Vec<SampleEntry>) -> SdtPlayerApp {
        let encodings = entries.iter().map(sdt::detect_encoding).collect();
        SdtPlayerApp {
            egui_ctx: egui::Context::default(),
            sdt_path: None,
            bank: Some(Bank {
                sdt_path: PathBuf::from("mystery.sdt"),
                raw_path: PathBuf::new(),
                entries,
                raw: Vec::new(),
                warnings: Vec::new(),
                encodings,
                ps1_adpcm: false,
            }),
            selected: None,
            current: None,
            state: PlayerState::Stopped,
            overrides: Vec::new(),
            audio: None,
            audio_error: None,
            xa: None,
            xa_current: None,
            xa_program: 0,
            error: None,
            status: String::new(),
            filter: String::new(),
            volume: 0.8,
            last_dir: None,
            last_export_dir: None,
            auto_play: false,
            loop_current: false,
            loop_all: false,
            playing_looped: false,
            sort_column: SortColumn::Id,
            sort_ascending: true,
            export_format: ExportFormat::Wav,
        }
    }

    fn ordered(app: &SdtPlayerApp) -> Vec<usize> {
        app.filtered_indices()
    }

    #[test]
    fn sorts_numeric_columns_ascending_descending_and_id_tiebreak() {
        let mut app = test_app(vec![
            entry(0, 22050, 300, 0, 0, 0),
            entry(1, 8000, 100, 500, 1000, 0),
            entry(2, 22050, 200, 300, 0, 0),
            entry(3, 11025, 50, 100, 0, 0),
        ]);
        // Fix ids if constructor was called out of order.
        let entries = &mut app.bank.as_mut().unwrap().entries;
        for (i, e) in entries.iter_mut().enumerate() {
            e.index = i;
        }

        app.sort_column = SortColumn::Rate;
        app.sort_ascending = true;
        assert_eq!(ordered(&app), vec![1, 3, 0, 2]); // 22050 tie id order
        app.sort_ascending = false;
        assert_eq!(ordered(&app), vec![0, 2, 3, 1]); // equal keys tie-break by id ascending

        app.sort_column = SortColumn::Size;
        app.sort_ascending = true;
        assert_eq!(ordered(&app), vec![3, 1, 2, 0]);
        app.sort_ascending = false;
        assert_eq!(ordered(&app), vec![0, 2, 1, 3]);

        app.sort_column = SortColumn::Offset;
        app.sort_ascending = true;
        assert_eq!(ordered(&app), vec![0, 3, 2, 1]);
    }

    #[test]
    fn sorts_name_case_insensitive_with_fallback() {
        // Unknown `mystery` bank has no embedded names; inject display test
        // through id order + rate order instead. Name table checked separately.
        let mut app = test_app(vec![entry(0, 8000, 2, 0, 0, 0), entry(1, 8000, 1, 0, 0, 0)]);
        app.sort_column = SortColumn::Name;
        app.sort_ascending = true;
        assert_eq!(ordered(&app), vec![0, 1]); // Sample 0 / Sample 1
    }

    #[test]
    fn sorting_applies_after_filter_and_drives_navigation_order() {
        let mut app = test_app(vec![
            entry(0, 8000, 300, 0, 0, 0),
            entry(1, 8000, 100, 0, 0, 0),
            entry(2, 8000, 200, 0, 0, 0),
            entry(3, 8000, 50, 0, 0, 0),
        ]);
        app.sort_column = SortColumn::Size;
        app.sort_ascending = true;
        app.filter = "Sample".to_string(); // all Sample names; nothing removed
        assert_eq!(ordered(&app), vec![3, 1, 2, 0]);
        app.selected = Some(3);
        app.navigate(1); // auto_play=false: selection only
        assert_eq!(app.selected, Some(1));
        app.navigate(1);
        assert_eq!(app.selected, Some(2));
        app.navigate(1);
        assert_eq!(app.selected, Some(0));
        app.navigate(1); // wraps in *sorted* order
        assert_eq!(app.selected, Some(3));
    }

    #[test]
    fn filter_still_applies_before_sort() {
        let mut app = test_app(vec![
            entry(0, 8000, 300, 0, 0, 0),
            entry(1, 8000, 100, 0, 0, 0),
            entry(2, 8000, 200, 0, 0, 0),
        ]);
        app.sort_column = SortColumn::Size;
        app.sort_ascending = true;
        app.filter = "1".to_string(); // id/name/rate containing 1
        assert_eq!(ordered(&app), vec![1]);
    }

    #[test]
    fn disabling_last_loop_mode_stops_active_loop() {
        let mut app = test_app(vec![entry(0, 8000, 100, 0, 0, 0)]);
        app.current = Some(0);
        app.selected = Some(0);
        app.state = PlayerState::Playing;
        app.playing_looped = true;
        app.loop_current = true;
        app.loop_all = false;

        app.apply(Action::SetLoopCurrent(false));
        assert_eq!(app.state, PlayerState::Stopped);
        assert!(!app.playing_looped);
        assert!(!app.loop_current);
    }

    #[test]
    fn disabling_one_loop_mode_keeps_loop_if_other_remains() {
        let mut app = test_app(vec![entry(0, 8000, 100, 0, 0, 0)]);
        app.current = Some(0);
        app.state = PlayerState::Playing;
        app.playing_looped = true;
        app.loop_current = true;
        app.loop_all = true;

        app.apply(Action::SetLoopCurrent(false));
        assert_eq!(app.state, PlayerState::Playing);
        assert!(app.playing_looped);
        assert!(app.loop_all);

        app.apply(Action::SetLoopAll(false));
        assert_eq!(app.state, PlayerState::Stopped);
        assert!(!app.playing_looped);
    }

    #[test]
    fn disabling_loop_when_not_looping_does_nothing() {
        let mut app = test_app(vec![entry(0, 8000, 100, 0, 0, 0)]);
        app.loop_current = true;
        app.apply(Action::SetLoopCurrent(false));
        assert_eq!(app.state, PlayerState::Stopped);
        assert!(!app.playing_looped);
    }

    #[test]
    fn opening_xa_closes_bank_and_opening_bank_closes_xa() {
        let mut app = test_app(vec![entry(0, 8000, 4, 0, 0, 0)]);
        app.sdt_path = Some(PathBuf::from("mystery.sdt"));
        app.xa_program = 3;

        // synthetic XA: one full 2,048-byte sector
        let dir = std::env::temp_dir().join(format!("app-xa-excl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xa_path = dir.join("test.xa");
        std::fs::write(&xa_path, vec![0u8; crate::xa::SECTOR_BYTES_2048]).unwrap();

        app.open_xa(xa_path);
        assert!(app.xa.is_some());
        assert!(app.bank.is_none());
        assert!(app.sdt_path.is_none());
        assert!(app.current.is_none() && app.xa_current.is_none());
        assert_eq!(app.xa_program, 0);

        // synthetic SDT + RAW bank
        let sdt_path = dir.join("mystery.sdt");
        let mut sdt = Vec::new();
        for f in [0u32, 4, 8000, 0, 0, crate::sdt::TRAILING_SENTINEL] {
            sdt.extend_from_slice(&f.to_le_bytes());
        }
        std::fs::write(&sdt_path, sdt).unwrap();
        std::fs::write(dir.join("mystery.raw"), [0u8; 4]).unwrap();

        app.open_sdt(sdt_path);
        assert!(app.xa.is_none());
        assert!(app.xa_current.is_none());
        assert!(app.bank.is_some());
    }

    #[test]
    fn render_xa_all_renders_every_stream() {
        let mut stream = Vec::new();
        for _ in 0..(4 * crate::xa::GROUPS_PER_SECTOR_2048) {
            stream.extend(std::iter::repeat_n(0u8, crate::xa::GROUP_BYTES));
        }
        let mut xa = XaFile::from_bytes(PathBuf::from("bil.xa"), stream).unwrap();
        xa.period = 1;
        let out_dir = std::env::temp_dir().join(format!("xa-all-test-{}", std::process::id()));
        let report = render_xa_all(&xa, &out_dir, ExportFormat::Wav);
        assert_eq!(report.failed.len(), 0, "{:?}", report.failed);
        assert_eq!(report.written.len(), xa.channel_count());
        let first = out_dir.join("bil_xa_stream000.wav");
        assert!(first.exists(), "first stream exists: {first:?}");
    }

    #[test]
    fn preferred_export_dir_remembers_last_export_folder() {
        let mut app = test_app(vec![entry(0, 8000, 4, 0, 0, 0)]);
        let src = PathBuf::from("/tmp/source");
        let dst = PathBuf::from("/tmp/Downloads");
        app.last_dir = Some(src.clone());
        // falls back to preferred_dir when no export yet
        assert_eq!(app.preferred_export_dir(), Some(src));
        // remembers last export folder once set
        app.last_export_dir = Some(dst.clone());
        assert_eq!(app.preferred_export_dir(), Some(dst.clone()));
        // remember_export_dir records the output's parent
        let mut app2 = test_app(vec![entry(0, 8000, 4, 0, 0, 0)]);
        app2.remember_export_dir(&dst.join("clip.wav"));
        assert_eq!(app2.last_export_dir, Some(dst));
    }

    #[test]
    fn source_rate_scales_render_duration() {
        let mut xa = XaFile::from_bytes(
            PathBuf::from("x.xa"),
            vec![0u8; crate::xa::SECTOR_BYTES_2048 * 16],
        )
        .unwrap();
        xa.period = 1;
        let base_dur = xa.channel_duration_secs(0); // assumes XA_SAMPLE_RATE
        for rate in [18_900u32, 37_800, 22_050] {
            let mut x = XaFile::from_bytes(
                PathBuf::from("x.xa"),
                vec![0u8; crate::xa::SECTOR_BYTES_2048 * 16],
            )
            .unwrap();
            x.period = 1;
            x.sample_rate = rate;
            let tmp =
                std::env::temp_dir().join(format!("rate-test-{rate}-{}.wav", std::process::id()));
            render_xa_wav(&x, 0, &tmp, 44_100).unwrap();
            // read back duration
            let dur = wav_duration_secs(&tmp);
            let expect = base_dur * crate::xa::XA_SAMPLE_RATE as f64 / rate as f64;
            assert!(
                (dur - expect).abs() < 0.05,
                "rate {rate} dur {dur} expect {expect}"
            );
        }
    }

    fn wav_duration_secs(p: &std::path::Path) -> f64 {
        let bytes = std::fs::read(p).unwrap();
        let data_len = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as f64;
        data_len / 4.0 / 44_100.0 // stereo i16
    }
}
