//! Audio output (rodio) + PCM conversion helpers.

use std::num::{NonZeroU16, NonZeroU32};
use std::time::Duration;

/// Owns the OS audio device and a rodio player. Dropping stops audio.
pub struct AudioOut {
    _sink: rodio::MixerDeviceSink,
    player: rodio::Player,
    output_rate: u32,
}

impl AudioOut {
    pub fn open() -> Result<Self, String> {
        let (mut sink, output_rate) =
            open_output_sink().map_err(|e| format!("could not open audio output device: {e}"))?;
        sink.log_on_drop(false); // don't print shutdown noise
        let player = rodio::Player::connect_new(sink.mixer());
        Ok(Self {
            _sink: sink,
            player,
            output_rate,
        })
    }

    /// The output stream's sample rate (Hz). Pre-resampling sources to this
    /// rate lets rodio skip its built-in linear rate conversion.
    pub fn output_rate(&self) -> u32 {
        self.output_rate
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
    #[allow(dead_code)] // kept for parity with play_mono; app uses play_i16_with_loop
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

    /// Replace whatever is queued with interleaved i16 samples (`channels`
    /// 1 = mono, 2 = stereo) at `sample_rate`, start playing. Conversion to
    /// f32 happens lazily while playing (half the memory of f32 buffers).
    /// Whatever was playing is stopped first. `looped` repeats forever;
    /// Stop / replacement clears it.
    pub fn play_i16_with_loop(
        &self,
        samples: std::sync::Arc<[i16]>,
        channels: u16,
        sample_rate: u32,
        volume: f32,
        looped: bool,
    ) -> Result<(), String> {
        self.player.stop();
        if samples.is_empty() {
            return Ok(());
        }
        let rate = NonZeroU32::new(sample_rate).ok_or("sample rate is 0")?;
        let channels = NonZeroU16::new(channels.max(1)).unwrap();
        let source = I16Source::new(samples, rate.get(), channels.get());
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

// ---------------------------------------------------------------------------
// Stereo i16 source + WAV output + resampling
// ---------------------------------------------------------------------------

/// rodio `Source` over interleaved stereo i16 samples, converting to f32
/// (scaled by 1/32768) on the fly. Cheap to clone (shared buffer).
#[derive(Clone)]
pub struct I16Source {
    data: std::sync::Arc<[i16]>,
    pos: usize,
    rate: u32,
    channels: u16,
    total_duration: Duration,
}

impl I16Source {
    pub fn new(data: std::sync::Arc<[i16]>, sample_rate: u32, channels: u16) -> Self {
        let rate = sample_rate.max(1);
        let ch = channels.max(1);
        let frames = data.len() as u64 / u64::from(ch);
        let total_duration =
            Duration::from_nanos(frames.saturating_mul(1_000_000_000) / u64::from(rate));
        Self {
            data,
            pos: 0,
            rate,
            channels: ch,
            total_duration,
        }
    }
}

impl Iterator for I16Source {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        let s = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(s as f32 / 32768.0)
    }
}

impl rodio::Source for I16Source {
    fn current_span_len(&self) -> Option<usize> {
        if self.pos >= self.data.len() {
            Some(0)
        } else {
            Some(self.data.len())
        }
    }
    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::new(self.channels).unwrap()
    }
    fn sample_rate(&self) -> NonZeroU32 {
        NonZeroU32::new(self.rate).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        Some(self.total_duration)
    }
}

/// Render interleaved i16 samples (1 = mono, 2 = stereo) to a 16-bit PCM
/// WAV file.
pub fn write_wav_i16(
    path: &std::path::Path,
    sample_rate: u32,
    channels: u16,
    interleaved: &[i16],
) -> std::io::Result<()> {
    let channels = channels.max(1);
    let bytes_per_frame = channels as u32 * 2;
    let data_len = (interleaved.len() * 2) as u32;
    let byte_rate = sample_rate * bytes_per_frame;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk len
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(bytes_per_frame as u16).to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in interleaved {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out)
}

/// High-quality resample of interleaved i16 audio with `channels`
/// (1 = mono, 2 = stereo) from `rate_in` to `rate_out`.
///
/// Windowed-sinc interpolation with a **Kaiser window** (β = 8, ≈ 80 dB
/// stopband) and **32 taps** per phase. The cutoff sits at 0.47 of the
/// *input* rate (just under the input Nyquist), so the images of the
/// source spectrum around the input sampling rate are suppressed by
/// ~85 dBc — a short Lanczos-3 kernel leaves them at only ~10 dBc, which
/// is audible as a harsh echo of the top octave.
///
/// The kernel is evaluated polyphase: one weight set per distinct
/// fractional input position (`rate_out / gcd(rate_in, rate_out)` phases,
/// e.g. 7 for 18.9 → 44.1 kHz), each normalised to unity gain.
pub fn resample_sinc(samples: &[i16], channels: u16, rate_in: u32, rate_out: u32) -> Vec<i16> {
    let ch = channels.max(1) as usize;
    if samples.len() < ch * 2 || rate_in == 0 || rate_out == 0 || rate_in == rate_out {
        return samples.to_vec();
    }
    let ri = rate_in as i64;
    let ro = rate_out as i64;
    let (table, phases) = sinc_table(ri, ro);

    let in_frames = samples.len() / ch;
    let out_frames = in_frames as u64 * rate_out as u64 / rate_in as u64;
    let mut out = Vec::with_capacity(out_frames as usize * ch);
    let last = (in_frames - 1) as i64;

    for i in 0..out_frames as i64 {
        // Exact input position of this output frame: i * ri / ro.
        let num = i * ri;
        let k = num / ro;
        let phase = ((num % ro) as usize * phases) / ro as usize;
        let weights = &table[phase];
        for c in 0..ch {
            let mut acc = 0.0f64;
            for (t, &w) in weights.iter().enumerate() {
                // Tap t covers input frame (k + t - half + 1).
                let frame = (k + t as i64 - SINC_TAPS as i64 / 2 + 1).clamp(0, last);
                acc += samples[frame as usize * ch + c] as f64 * w;
            }
            out.push(acc.round().clamp(-32768.0, 32767.0) as i16);
        }
    }
    out
}

/// Taps per phase of the windowed-sinc kernel.
const SINC_TAPS: usize = 32;
/// Kaiser window β (≈ 80 dB stopband attenuation).
const SINC_BETA: f64 = 8.0;
/// Cutoff of the interpolation filter, as a fraction of the *input* rate
/// (0.5 = the input Nyquist; 0.47 leaves a little margin).
const SINC_CUTOFF: f64 = 0.47;

/// Modified Bessel function of the first kind, order 0.
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0f64, 1.0f64);
    let q = x * x / 4.0;
    for k in 1..60 {
        term *= q / (k * k) as f64;
        sum += term;
        if term < 1e-14 * sum {
            break;
        }
    }
    sum
}

/// Build the polyphase weight table: `phases` sets of [`SINC_TAPS`]
/// weights, each normalised to unity gain.
fn sinc_table(rate_in: i64, rate_out: i64) -> (Vec<[f64; SINC_TAPS]>, usize) {
    let g = gcd(rate_in, rate_out);
    let phases = (rate_out / g) as usize;
    // Never let the cutoff exceed the output Nyquist (would alias when
    // downsampling).
    let cutoff = SINC_CUTOFF.min(0.49 * rate_out as f64 / rate_in as f64);
    let i0b = bessel_i0(SINC_BETA);
    let half = SINC_TAPS / 2;

    let mut table = Vec::with_capacity(phases);
    for p in 0..phases {
        // Fractional input position of this phase.
        let frac = p as f64 / phases as f64;
        let mut weights = [0.0f64; SINC_TAPS];
        let mut sum = 0.0f64;
        for (t, w) in weights.iter_mut().enumerate() {
            // Tap t covers input sample (base + t - half + 1); the distance
            // to the output position is (t - half + 1) - frac.
            let d = (t as i64 + 1 - half as i64) as f64 - frac;
            let x = d / half as f64;
            let window = if x.abs() >= 1.0 {
                0.0
            } else {
                bessel_i0(SINC_BETA * (1.0 - x * x).max(0.0).sqrt()) / i0b
            };
            let sinc = if d.abs() < 1e-12 {
                1.0
            } else {
                let px = std::f64::consts::PI * 2.0 * cutoff * d;
                px.sin() / px
            };
            *w = window * sinc;
            sum += *w;
        }
        if sum.abs() > 1e-12 {
            for w in weights.iter_mut() {
                *w /= sum;
            }
        }
        table.push(weights);
    }
    (table, phases)
}

/// Greatest common divisor (Euclid).
fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.abs().max(1)
}

/// High-quality windowed-sinc (**Lanczos-3**) resample of interleaved i16
/// audio with `channels` (1 = mono, 2 = stereo) from `rate_in` to
/// `rate_out`.
///
/// Kept for comparison/testing; [`resample_sinc`] is the production path.
#[allow(dead_code)]
pub fn resample_lanczos(samples: &[i16], channels: u16, rate_in: u32, rate_out: u32) -> Vec<i16> {
    let channels = channels.max(1) as usize;
    if samples.len() < channels * 2 || rate_in == 0 || rate_out == 0 || rate_in == rate_out {
        return samples.to_vec();
    }
    const A: i32 = 3; // Lanczos-3 window
    let a_f = A as f64;

    fn sinc(x: f64) -> f64 {
        if x.abs() < 1e-12 {
            1.0
        } else {
            let px = std::f64::consts::PI * x;
            px.sin() / px
        }
    }
    fn lanczos_kernel(x: f64, a: f64) -> f64 {
        if x.abs() >= a {
            0.0
        } else {
            sinc(x) * sinc(x / a)
        }
    }

    let in_frames = samples.len() / channels;
    let out_frames = in_frames * rate_out as usize / rate_in as usize;
    let mut out = Vec::with_capacity(out_frames * channels);
    let ratio = rate_in as f64 / rate_out as f64;
    for i in 0..out_frames {
        let src = i as f64 * ratio;
        let k = src.floor() as i32;
        for ch in 0..channels {
            let mut acc = 0.0f64;
            for j in (k - (A - 1))..=(k + A) {
                let idx = j.clamp(0, in_frames as i32 - 1) as usize;
                acc += samples[idx * channels + ch] as f64 * lanczos_kernel(src - j as f64, a_f);
            }
            let v = acc.round().clamp(-32768.0, 32767.0) as i16;
            out.push(v);
        }
    }
    out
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
            // Scale by 32768 (matching i16 decode scaling); clamp before
            // casting so +1.0 maps to 32767 and -1.0 to -32768.
            ((s * 32768.0).round() as i32).clamp(-32768, 32767) as i16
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
/// Open a robust output sink; returns the sink and its sample rate (Hz).
pub fn open_output_sink() -> Result<(rodio::MixerDeviceSink, u32), String> {
    use rodio::cpal::traits::HostTrait;
    use rodio::cpal::{BufferSize, SupportedBufferSize};
    use rodio::DeviceTrait;

    fn try_open(
        device: &rodio::Device,
        buffer_size: BufferSize,
        supported: Option<&rodio::SupportedStreamConfig>,
    ) -> Result<(rodio::MixerDeviceSink, u32), String> {
        let rate = match supported {
            Some(sc) => sc.sample_rate(),
            None => device
                .default_output_config()
                .map(|c| c.sample_rate())
                .unwrap_or(44_100),
        };
        let mut builder =
            rodio::DeviceSinkBuilder::from_device(device.clone()).map_err(|e| format!("{e:?}"))?;
        if let Some(sc) = supported {
            builder = builder.with_supported_config(sc);
        }
        let sink = builder
            .with_buffer_size(buffer_size)
            .open_stream()
            .map_err(|e| format!("{e:?}"))?;
        Ok((sink, rate))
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
                Ok((mut sink, rate)) => {
                    sink.log_on_drop(false);
                    return Ok((sink, rate));
                }
                Err(e) => errors.push(format!("default buffer {buf:?}: {e}")),
            }
        }
        // Try other supported stream configs with OS-chosen buffer size.
        match rodio::stream::supported_output_configs(&device) {
            Ok(configs) => {
                for sc in configs {
                    match try_open(&device, BufferSize::Default, Some(&sc)) {
                        Ok((mut sink, rate)) => {
                            sink.log_on_drop(false);
                            return Ok((sink, rate));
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
                Ok((mut sink, rate)) => {
                    sink.log_on_drop(false);
                    return Ok((sink, rate));
                }
                Err(e) => errors.push(format!("other device buffer Default: {e}")),
            }
            match try_open(&device, BufferSize::Fixed(512), None) {
                Ok((mut sink, rate)) => {
                    sink.log_on_drop(false);
                    return Ok((sink, rate));
                }
                Err(e) => errors.push(format!("other device buffer Fixed(512): {e}")),
            }
            if let Ok(configs) = rodio::stream::supported_output_configs(&device) {
                // Only try a bounded number of configs per device.
                for sc in configs.take(8) {
                    match try_open(&device, BufferSize::Default, Some(&sc)) {
                        Ok((mut sink, rate)) => {
                            sink.log_on_drop(false);
                            return Ok((sink, rate));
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
            // Rate unknown here; rodio's own conversion applies.
            Ok((sink, 44_100))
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

    /// Amplitude of `freq` in `samples` (Goertzel).
    fn goertzel(samples: &[f64], rate: u32, freq: f64) -> f64 {
        let n = samples.len() as f64;
        let w = 2.0 * std::f64::consts::PI * freq / rate as f64;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &x in samples {
            let s0 = x + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - coeff * s1 * s2).sqrt() / n * 2.0
    }

    /// 1 second of a sine at `freq`, as i16.
    fn sine_i16(rate: u32, freq: f64, amp: f64) -> Vec<i16> {
        (0..rate as usize)
            .map(|i| {
                let v = amp * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin();
                (v * 32767.0).round() as i16
            })
            .collect()
    }

    #[test]
    fn resample_sinc_suppresses_the_image_and_keeps_the_passband() {
        // 8 kHz tone at 18.9 kHz → 44.1 kHz. The reconstruction filter's
        // stopband must suppress the image of the source spectrum around
        // the input sampling rate (18.9 - 8 = 10.9 kHz, inside the output
        // band) to well below the tone, and the passband must stay flat.
        let rate_in = 18900u32;
        let rate_out = 44100u32;
        let freq = 8000.0f64;
        let input = sine_i16(rate_in, freq, 0.5);
        let out = resample_sinc(&input, 1, rate_in, rate_out);
        assert_eq!(out.len(), rate_out as usize);
        let outf: Vec<f64> = out.iter().map(|&v| v as f64 / 32768.0).collect();
        let fund = goertzel(&outf, rate_out, freq);
        let image = goertzel(&outf, rate_out, rate_in as f64 - freq);
        let dbc = 20.0 * (image / fund).log10();
        assert!(dbc < -60.0, "image at 10.9 kHz is {dbc:.1} dBc");
        // Passband: the 8 kHz tone must not be dulled (Lanczos-3 loses
        // ~2.4 dB here, linear interpolation much more).
        let level_db = 20.0 * (fund / 0.5).log10();
        assert!(
            level_db > -1.0 && level_db < 0.2,
            "8 kHz level is {level_db:.2} dB"
        );
    }

    #[test]
    fn resample_sinc_beats_lanczos_on_image_suppression() {
        let rate_in = 18900u32;
        let rate_out = 44100u32;
        let freq = 8000.0f64;
        let input = sine_i16(rate_in, freq, 0.5);
        let image_db = |out: &[i16]| -> f64 {
            let outf: Vec<f64> = out.iter().map(|&v| v as f64 / 32768.0).collect();
            let fund = goertzel(&outf, rate_out, freq);
            let image = goertzel(&outf, rate_out, rate_in as f64 - freq);
            20.0 * (image / fund).log10()
        };
        let sinc = image_db(&resample_sinc(&input, 1, rate_in, rate_out));
        let lanczos = image_db(&resample_lanczos(&input, 1, rate_in, rate_out));
        assert!(
            sinc < lanczos - 40.0,
            "sinc image {sinc:.1} dBc vs lanczos {lanczos:.1} dBc"
        );
    }

    #[test]
    fn resample_sinc_passthrough_when_rate_equal() {
        let samples: Vec<i16> = (0..1000).collect();
        let out = resample_sinc(&samples, 2, 18900, 18900);
        assert_eq!(out, samples);
    }

    #[test]
    fn resample_stereo_lanczos_beats_linear_on_sine() {
        let rate_in = 18900u32;
        let rate_out = 44100u32;
        let freq = 3000.0f32;
        let in_frames = rate_in as usize / 10;
        let mut samples = Vec::with_capacity(in_frames * 2);
        for i in 0..in_frames {
            let v = (((i as f32) * freq * std::f32::consts::TAU) / rate_in as f32).sin() * 20000.0;
            samples.push(v as i16);
            samples.push(v as i16);
        }
        let out = resample_lanczos(&samples, 2, rate_in, rate_out);
        // reference tone at output rate
        let out_frames = out.len() / 2;
        let mut err_l = 0.0f64;
        let mut err_lin = 0.0f64;
        let mut sig = 0.0f64;
        let lead = out_frames / 8;
        let tail = out_frames - lead;
        // simple linear rescaler for comparison
        let ratio = rate_in as f64 / rate_out as f64;
        for i in lead..tail {
            let src = i as f64 * ratio;
            let k = src.floor() as usize;
            let f = src - k as f64;
            let k1 = (k + 1).min(in_frames - 1);
            let lin_l =
                samples[k * 2] as f64 + (samples[k1 * 2] as f64 - samples[k * 2] as f64) * f;
            let want = (((i as f64 / rate_out as f64) * freq as f64 * std::f64::consts::TAU).sin())
                * 20000.0;
            let got_l = out[i * 2] as f64;
            err_l += (got_l - want).powi(2);
            err_lin += (lin_l - want).powi(2);
            sig += want * want;
        }
        let snr_l = 10.0 * (sig / err_l + 1e-30).log10();
        let snr_lin = 10.0 * (sig / err_lin + 1e-30).log10();
        assert!(
            snr_l > snr_lin + 3.0,
            "lanczos {snr_l:.1} vs linear {snr_lin:.1}"
        );
    }

    #[test]
    fn resample_stereo_lanczos_passthrough_when_rate_equal() {
        let samples: Vec<i16> = (0..1000).collect();
        let out = resample_lanczos(&samples, 2, 18900, 18900);
        assert_eq!(out, samples);
    }
}
