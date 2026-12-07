//! The egui GUI: browse samples in an SDT/RAW sound bank, play/pause/stop.

use std::path::PathBuf;
use std::time::Duration;

use eframe::egui;

use crate::audio::AudioOut;
use crate::export::{self, ExportFormat};
use crate::sdt::{self, Bank, Encoding, SampleEntry};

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
    OpenRaw,
    Reload,
    OpenPath(PathBuf),
    SetRawOverride(PathBuf),
    Select(usize),
    PlaySample(usize),
    Play,
    Pause,
    Stop,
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
    raw_override: Option<PathBuf>,
    last_dir: Option<PathBuf>,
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
            raw_override: None,
            last_dir: None,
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
    /// RAW file explicitly chosen by the user; otherwise auto-discovered.
    raw_override: Option<PathBuf>,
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

    error: Option<String>,
    status: String,
    filter: String,
    volume: f32,

    last_dir: Option<PathBuf>,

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
            raw_override: None,
            bank: None,
            selected: None,
            current: None,
            state: PlayerState::Stopped,
            overrides: Vec::new(),
            audio: None,
            audio_error: None,
            error: None,
            status: "Open an SDT sound bank to begin.".to_string(),
            filter: String::new(),
            volume: saved.volume.clamp(0.0, 1.0),
            last_dir: None,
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
            app.open_sdt(path);
        } else if let Some(last_sdt) = saved.last_sdt.filter(|p| p.is_file()) {
            // Re-open the last bank, restoring any explicit RAW override.
            let raw_override = saved.raw_override.filter(|p| p.is_file());
            app.last_dir = saved
                .last_dir
                .or_else(|| last_sdt.parent().map(|p| p.to_path_buf()));
            app.sdt_path = Some(last_sdt);
            app.raw_override = raw_override;
            app.load_bank();
        } else if let Some(dir) = saved.last_dir {
            app.last_dir = Some(dir);
        }
        app
    }

    // -- Bank loading -------------------------------------------------------

    fn open_sdt(&mut self, path: PathBuf) {
        self.raw_override = None;
        self.last_dir = path.parent().map(|p| p.to_path_buf());
        self.sdt_path = Some(path.clone());
        self.load_bank();
    }

    fn open_sdt_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("SDT sound bank", &["sdt", "SDT"])
            .add_filter("All files", &["*"]);
        if let Some(dir) = self.preferred_dir() {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.open_sdt(path);
        }
    }

    fn open_raw_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("RAW audio data", &["raw", "RAW"])
            .add_filter("All files", &["*"]);
        if let Some(dir) = self.preferred_dir() {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.raw_override = Some(path);
            self.reload();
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

        match Bank::load(&sdt_path, self.raw_override.as_deref()) {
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
            }
        }
    }

    // -- Player -------------------------------------------------------------

    fn encoding_for(&self, idx: usize) -> Encoding {
        if let Some(ov) = self.overrides.get(idx).copied().flatten() {
            return ov;
        }
        match &self.bank {
            Some(bank) => match bank.entries.get(idx) {
                Some(entry) => sdt::detect_encoding(entry),
                None => Encoding::S16Le,
            },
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
        match self.current {
            Some(idx) => self.sample_name(idx),
            None => String::new(),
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
        if let Some(dir) = self.preferred_dir() {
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
        if let Some(dir) = self.preferred_dir() {
            dialog = dialog.set_directory(dir);
        }
        let Some(out_dir) = dialog.pick_folder() else {
            return;
        };

        let report = match &self.bank {
            Some(bank) => export::render_all(bank, &out_dir, format, |idx| self.encoding_for(idx)),
            None => return,
        };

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
        let result = match &self.audio {
            Some(audio) => audio.play_mono_with_loop(samples, rate, self.volume, looped),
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
            Action::OpenSdt => self.open_sdt_dialog(),
            Action::OpenRaw => self.open_raw_dialog(),
            Action::Reload => self.reload(),
            Action::OpenPath(p) => self.open_sdt(p),
            Action::SetRawOverride(p) => {
                self.raw_override = Some(p);
                self.reload();
            }
            Action::Select(idx) => self.select_sample(idx),
            Action::PlaySample(idx) => {
                self.selected = Some(idx);
                self.start_sample(idx);
            }
            Action::Play => self.play(),
            Action::Pause => self.pause(),
            Action::Stop => self.stop_and_report(),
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
            if ui.button("Open SDT…").clicked() {
                actions.push(Action::OpenSdt);
            }
            if ui
                .add_enabled(self.sdt_path.is_some(), egui::Button::new("Open RAW…"))
                .on_hover_text("Point at the accompanying .raw file if it wasn't found")
                .clicked()
            {
                actions.push(Action::OpenRaw);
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
            let n16 = bank.len() - n8;
            ui.horizontal(|ui| {
                ui.label(format!("RAW: {}", raw_path.display()));
                ui.separator();
                ui.label(format!("{} samples", bank.len()));
            });
            ui.horizontal(|ui| {
                ui.label(format!("{n16} × 16-bit, {n8} × 8-bit"));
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

        if let Some(error) = &self.error {
            ui.add_space(4.0);
            ui.colored_label(egui::Color32::from_rgb(235, 105, 105), error);
        }
    }

    fn list_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(bank) = &self.bank else {
            ui.centered_and_justified(|ui| {
                ui.label("Open an SDT file (GTA2: Documents/GTA2/data/audio/*.sdt)");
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

    fn details_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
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
        let auto = sdt::detect_encoding(entry);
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
                ui.label("Loop start");
                ui.label(if entry.loop_start != 0 {
                    format!("{} bytes", entry.loop_start)
                } else {
                    "none".to_string()
                });
                ui.end_row();
                ui.label("Loop end");
                ui.label(if entry.loop_end != 0 {
                    format!("{} bytes", entry.loop_end)
                } else {
                    "end of sample".to_string()
                });
                ui.end_row();
                ui.label("Trailing field");
                ui.label(format!("{:#010x}", entry.trailing));
                ui.end_row();
            });

        ui.add_space(8.0);
        ui.label("Encoding");
        let mut new_override = cur_override;
        let selected_text = match cur_override {
            None => format!("Auto ({})", auto.label()),
            Some(Encoding::S16Le) => Encoding::S16Le.label().to_string(),
            Some(Encoding::U8) => Encoding::U8.label().to_string(),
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

            // Sample navigation.
            if ui
                .add_enabled(have_bank, egui::Button::new("◀"))
                .on_hover_text("Previous sample (← / ↑)")
                .clicked()
            {
                actions.push(Action::Navigate(-1));
            }
            if ui
                .add_enabled(have_bank, egui::Button::new("▶"))
                .on_hover_text("Next sample (→ / ↓)")
                .clicked()
            {
                actions.push(Action::Navigate(1));
            }

            ui.separator();

            if ui
                .add_enabled(have_bank && !playing, egui::Button::new("Play"))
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
                    have_bank,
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
                .add_enabled(have_bank, egui::Checkbox::new(&mut loop_all, "Loop all"))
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

            if let Some(idx) = self.current {
                ui.label(format!("· {}", self.sample_name(idx)));

                let encoding = self.encoding_for(idx);
                let total = match &self.bank {
                    Some(bank) => bank
                        .entries
                        .get(idx)
                        .map(|e| e.duration_secs(encoding))
                        .unwrap_or(0.0),
                    None => 0.0,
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

            if ui
                .add_enabled(
                    have_bank && have_selected,
                    egui::Button::new("Export selected…"),
                )
                .on_hover_text("Render the selected sample to WAV or MP3")
                .clicked()
            {
                actions.push(Action::ExportIndividual);
            }
            if ui
                .add_enabled(have_bank, egui::Button::new("Export all…"))
                .on_hover_text("Render every sample in the bank to a folder")
                .clicked()
            {
                actions.push(Action::ExportAll);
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
            raw_override: self.raw_override.clone(),
            last_dir: self.last_dir.clone(),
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
                "raw" => actions.push(Action::SetRawOverride(p)),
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
        SdtPlayerApp {
            egui_ctx: egui::Context::default(),
            sdt_path: None,
            raw_override: None,
            bank: Some(Bank {
                sdt_path: PathBuf::from("mystery.sdt"),
                raw_path: PathBuf::new(),
                entries,
                raw: Vec::new(),
                warnings: Vec::new(),
            }),
            selected: None,
            current: None,
            state: PlayerState::Stopped,
            overrides: Vec::new(),
            audio: None,
            audio_error: None,
            error: None,
            status: String::new(),
            filter: String::new(),
            volume: 0.8,
            last_dir: None,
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
}
