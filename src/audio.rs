//! Audio output (rodio) + PCM conversion helpers.

use std::num::{NonZeroU16, NonZeroU32};
use std::time::Duration;

/// Owns the OS audio device and a rodio player. Dropping stops audio.
pub struct AudioOut {
    _sink: rodio::MixerDeviceSink,
    player: rodio::Player,
}

impl AudioOut {
    pub fn open() -> Result<Self, String> {
        let mut sink =
            open_output_sink().map_err(|e| format!("could not open audio output device: {e}"))?;
        sink.log_on_drop(false); // don't print shutdown noise
        let player = rodio::Player::connect_new(sink.mixer());
        Ok(Self {
            _sink: sink,
            player,
        })
    }

    /// Replace whatever is queued with `samples` (mono f32, -1.0..=1.0) at
    /// `sample_rate`, and start playing. Whatever was playing is stopped
    /// first, which matters when navigating quickly through samples.
    #[allow(dead_code)] // convenience wrapper; app uses `play_mono_with_loop`
    pub fn play_mono(
        &self,
        samples: Vec<f32>,
        sample_rate: u32,
        volume: f32,
    ) -> Result<(), String> {
        self.play_mono_with_loop(samples, sample_rate, volume, false)
    }

    /// Like [`play_mono`](Self::play_mono), but repeat the source forever
    /// when `looped` is set. Stop / replacement clears the loop.
    pub fn play_mono_with_loop(
        &self,
        samples: Vec<f32>,
        sample_rate: u32,
        volume: f32,
        looped: bool,
    ) -> Result<(), String> {
        self.player.stop();
        if samples.is_empty() {
            return Ok(());
        }
        let rate = NonZeroU32::new(sample_rate).ok_or("sample rate is 0")?;
        let channels = NonZeroU16::new(1).unwrap();
        let source = rodio::buffer::SamplesBuffer::new(channels, rate, samples);
        if looped {
            use rodio::Source;
            self.player.append(source.repeat_infinite());
        } else {
            self.player.append(source);
        }
        self.player.set_volume(clamp_volume(volume));
        self.player.play();
        Ok(())
    }

    /// Pause playback, keeping position.
    pub fn pause(&self) {
        self.player.pause();
    }

    /// Resume after pause (also starts a queued source).
    pub fn resume(&self) {
        self.player.play();
    }

    /// Stop playback and drop anything queued. A later `play_mono` /
    /// `resume` starts fresh.
    pub fn stop(&self) {
        self.player.stop();
    }

    /// Whether nothing is queued / left to play.
    pub fn finished(&self) -> bool {
        self.player.empty()
    }

    /// Current playback position in the currently playing sample.
    pub fn position(&self) -> Duration {
        self.player.get_pos()
    }

    pub fn set_volume(&self, volume: f32) {
        self.player.set_volume(clamp_volume(volume));
    }
}

pub fn clamp_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

/// Render mono f32 samples to a 16-bit PCM WAV file (used by CLI export +
/// verification). Samples are clamped to [-1.0, 1.0].
pub fn write_wav_mono_i16(
    path: &std::path::Path,
    sample_rate: u32,
    samples: &[f32],
) -> std::io::Result<()> {
    let pcm: Vec<i16> = samples
        .iter()
        .map(|&s| {
            let s = if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            (s * 32767.0).round() as i16
        })
        .collect();

    let data_len = (pcm.len() * 2) as u32;
    let byte_rate = sample_rate * 2;
    let mut out = Vec::with_capacity(44 + data_len as usize);

    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk len
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_volume_bounds() {
        assert_eq!(clamp_volume(0.5), 0.5);
        assert_eq!(clamp_volume(-1.0), 0.0);
        assert_eq!(clamp_volume(2.0), 1.0);
        assert_eq!(clamp_volume(f32::NAN), 1.0);
    }

    #[test]
    fn writes_valid_wav_header() {
        let path = std::env::temp_dir().join(format!("sdt-test-{}.wav", std::process::id()));
        write_wav_mono_i16(&path, 8000, &[0.0, 1.0, -1.0, 0.5]).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(bytes.len(), 44 + 8);
    }
}

#[cfg(test)]
mod device_tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    #[ignore] // requires a real audio output device; run with --ignored
    fn real_device_smoke() {
        let audio = AudioOut::open().unwrap();
        let rate = 8000u32;
        let samples: Vec<f32> = (0..rate / 4)
            .map(|i| ((i as f32 / rate as f32) * 440.0 * 2.0 * PI).sin() * 0.3)
            .collect();
        audio.play_mono(samples, rate, 0.5).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let pos1 = audio.position();
        std::thread::sleep(Duration::from_millis(100));
        let pos2 = audio.position();
        println!("pos1={pos1:?} pos2={pos2:?}");
        assert!(pos2 >= pos1);
        std::thread::sleep(Duration::from_millis(300));
        println!("finished={}", audio.finished());
        assert!(audio.finished());
    }
}

/// Open a rodio output sink robustly.
///
/// rodio's [`rodio::DeviceSinkBuilder::open_default_sink`] pins
/// `buffer_size = Fixed(~50ms)`, which some outputs (e.g. Bluetooth) reject
/// ("Buffer size N not in supported range min..=max"); its fallbacks reuse
/// that buffer size. We retry explicitly with `BufferSize::Default`, several
/// `Fixed` sizes clamped to the device's supported range, other supported
/// stream configs, and other output devices, before falling back to rodio's
/// `open_default_sink`. All errors are preserved.
pub fn open_output_sink() -> Result<rodio::MixerDeviceSink, String> {
    use rodio::cpal::traits::HostTrait;
    use rodio::cpal::{BufferSize, SupportedBufferSize};
    use rodio::DeviceTrait;

    fn try_open(
        device: &rodio::Device,
        buffer_size: BufferSize,
        supported: Option<&rodio::SupportedStreamConfig>,
    ) -> Result<rodio::MixerDeviceSink, String> {
        let mut builder =
            rodio::DeviceSinkBuilder::from_device(device.clone()).map_err(|e| format!("{e:?}"))?;
        if let Some(sc) = supported {
            builder = builder.with_supported_config(sc);
        }
        let sink = builder
            .with_buffer_size(buffer_size)
            .open_stream()
            .map_err(|e| format!("{e:?}"))?;
        Ok(sink)
    }

    fn buffer_size_candidates(device: &rodio::Device) -> Vec<BufferSize> {
        let mut candidates = vec![BufferSize::Default];
        // Supported range of frames per buffer, if the platform reports it.
        let range = device
            .default_output_config()
            .ok()
            .and_then(|cfg| match *cfg.buffer_size() {
                SupportedBufferSize::Range { min, max } => Some((min, max)),
                SupportedBufferSize::Unknown => None,
            });
        let mut fixed_targets = vec![512u32, 256, 1024, 128, 64];
        if let Some((min, max)) = range {
            if min > 0 && max >= min {
                fixed_targets = fixed_targets
                    .into_iter()
                    .map(|t| t.clamp(min, max))
                    .collect();
            }
        }
        for target in fixed_targets {
            if target > 0 {
                let bs = BufferSize::Fixed(target);
                if !candidates.contains(&bs) {
                    candidates.push(bs);
                }
            }
        }
        candidates
    }

    let host = rodio::cpal::default_host();
    let mut errors: Vec<String> = Vec::new();

    // --- Default output device -------------------------------------------
    if let Some(device) = host.default_output_device() {
        for buf in buffer_size_candidates(&device) {
            match try_open(&device, buf, None) {
                Ok(mut sink) => {
                    sink.log_on_drop(false);
                    return Ok(sink);
                }
                Err(e) => errors.push(format!("default buffer {buf:?}: {e}")),
            }
        }
        // Try other supported stream configs with OS-chosen buffer size.
        match rodio::stream::supported_output_configs(&device) {
            Ok(configs) => {
                for sc in configs {
                    match try_open(&device, BufferSize::Default, Some(&sc)) {
                        Ok(mut sink) => {
                            sink.log_on_drop(false);
                            return Ok(sink);
                        }
                        Err(e) => errors.push(format!("default supported-config {sc:?}: {e}")),
                    }
                }
            }
            Err(e) => errors.push(format!("default listing supported configs: {e:?}")),
        }
    } else {
        errors.push("no default output device".to_string());
    }

    // --- Any other output device ------------------------------------------
    if let Ok(devices) = host.output_devices() {
        for device in devices {
            // BufferSize::Default first; then a clamped 512 if possible.
            match try_open(&device, BufferSize::Default, None) {
                Ok(mut sink) => {
                    sink.log_on_drop(false);
                    return Ok(sink);
                }
                Err(e) => errors.push(format!("other device buffer Default: {e}")),
            }
            match try_open(&device, BufferSize::Fixed(512), None) {
                Ok(mut sink) => {
                    sink.log_on_drop(false);
                    return Ok(sink);
                }
                Err(e) => errors.push(format!("other device buffer Fixed(512): {e}")),
            }
            if let Ok(configs) = rodio::stream::supported_output_configs(&device) {
                // Only try a bounded number of configs per device.
                for sc in configs.take(8) {
                    match try_open(&device, BufferSize::Default, Some(&sc)) {
                        Ok(mut sink) => {
                            sink.log_on_drop(false);
                            return Ok(sink);
                        }
                        Err(e) => errors.push(format!("other device supported-config: {e}")),
                    }
                }
            }
        }
    }

    // --- Last resort: rodio's own opening logic ---------------------------
    match rodio::DeviceSinkBuilder::open_default_sink() {
        Ok(mut sink) => {
            sink.log_on_drop(false);
            Ok(sink)
        }
        Err(e) => {
            errors.push(format!("rodio open_default_sink: {e:?}"));
            let shown = errors
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            let total = errors.len();
            Err(format!(
                "no output configuration would open ({total} attempts). First errors: {shown}. \
                 Last error: {e:?}"
            ))
        }
    }
}

#[cfg(test)]
mod loop_device_tests {
    use super::*;

    #[test]
    #[ignore] // requires real output; run with --ignored
    fn real_device_loop_smoke() {
        let audio = AudioOut::open().unwrap();
        let rate = 8000u32;
        let samples = vec![0.1f32; rate as usize / 100]; // 10 ms
        audio.play_mono_with_loop(samples, rate, 0.2, true).unwrap();
        std::thread::sleep(Duration::from_millis(50)); // 5 loops
        println!("position={:?}", audio.position());
        assert!(!audio.finished(), "infinite source should not finish");
        audio.pause();
        audio.resume();
        audio.stop();
        std::thread::sleep(Duration::from_millis(50));
        println!("after stop len check finished={}", audio.finished());
        assert!(audio.finished());
    }
}
