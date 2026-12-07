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
        let mut sink = rodio::DeviceSinkBuilder::open_default_sink()
            .map_err(|e| format!("could not open audio output device: {e}"))?;
        sink.log_on_drop(false); // don't print shutdown noise
        let player = rodio::Player::connect_new(sink.mixer());
        Ok(Self {
            _sink: sink,
            player,
        })
    }

    /// Replace whatever is queued with `samples` (mono f32, -1.0..=1.0) at
    /// `sample_rate`, and start playing.
    pub fn play_mono(&self, samples: Vec<f32>, sample_rate: u32, volume: f32) -> Result<(), String> {
        self.player.stop();
        if samples.is_empty() {
            return Ok(());
        }
        let rate = NonZeroU32::new(sample_rate).ok_or("sample rate is 0")?;
        let channels = NonZeroU16::new(1).unwrap();
        let source = rodio::buffer::SamplesBuffer::new(channels, rate, samples);
        self.player.append(source);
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
pub fn write_wav_mono_i16(path: &std::path::Path, sample_rate: u32, samples: &[f32]) -> std::io::Result<()> {
    let pcm: Vec<i16> = samples
        .iter()
        .map(|&s| {
            let s = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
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
