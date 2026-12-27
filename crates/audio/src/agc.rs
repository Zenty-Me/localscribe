/// Lightweight real-time Automatic Gain Control (AGC) with noise gate and soft limiter.
///
/// Windows WASAPI loopback captures post-volume-mixer audio; when a user listens on
/// headphones at 10-20% system volume, peak levels often drop to ~0.01 (-38 dBFS),
/// starving ASR feature extractors. This AGC smoothly boosts speech toward ~0.09 RMS
/// (up to +24 dB) while leaving silence below the noise gate unamplified.
#[derive(Debug, Clone)]
pub struct AudioAgc {
    enabled: bool,
    gain: f32,
    target_rms: f32,
    noise_gate_rms: f32,
    min_gain: f32,
    max_gain: f32,
}

impl AudioAgc {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            gain: 1.0,
            target_rms: 0.09,
            noise_gate_rms: 0.0005, // ~ -66 dBFS
            min_gain: 0.5,
            max_gain: 16.0, // +24 dB max boost
        }
    }

    pub fn reset(&mut self) {
        self.gain = 1.0;
    }

    pub fn process_in_place(&mut self, samples: &mut [f32]) {
        if !self.enabled || samples.is_empty() {
            return;
        }
        let mut sum_sq = 0.0f64;
        for &s in samples.iter() {
            let v = f64::from(s);
            sum_sq += v * v;
        }
        let rms = (sum_sq / samples.len() as f64).sqrt() as f32;

        let desired_gain = if rms < self.noise_gate_rms {
            // Pure silence / noise floor: decay gently toward unity so hiss is not boosted.
            1.0
        } else {
            (self.target_rms / rms).clamp(self.min_gain, self.max_gain)
        };

        // Fast attack when reducing gain (prevent clipping), smooth release when boosting.
        let alpha = if desired_gain < self.gain { 0.35 } else { 0.12 };
        let start_gain = self.gain;
        let end_gain = start_gain + alpha * (desired_gain - start_gain);
        self.gain = end_gain;

        let inv_len = 1.0 / samples.len() as f32;
        for (i, sample) in samples.iter_mut().enumerate() {
            let t = i as f32 * inv_len;
            let g = start_gain + (end_gain - start_gain) * t;
            let boosted = *sample * g;
            // Soft-knee limiter above 0.75 to keep peaks safely in [-0.95, 0.95].
            *sample = soft_limit(boosted);
        }
    }
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    let abs = x.abs();
    if abs <= 0.75 {
        x
    } else {
        let excess = abs - 0.75;
        let compressed = 0.75 + 0.20 * (excess / 0.20).tanh();
        compressed.copysign(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boosts_quiet_speech_without_clipping_and_leaves_silence_silent() {
        let mut agc = AudioAgc::new(true);
        // Simulate quiet -37 dBFS speech (Peak ~0.014, RMS ~0.010) matching user screenshot.
        let mut quiet = vec![0.0f32; 3200];
        for (i, s) in quiet.iter_mut().enumerate() {
            *s = 0.014 * (i as f32 * 0.12).sin();
        }
        for chunk in quiet.chunks_mut(320) {
            agc.process_in_place(chunk);
        }
        let tail = &quiet[quiet.len() - 640..];
        let rms = (tail.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>()
            / tail.len() as f64)
            .sqrt() as f32;
        let peak = tail.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(rms > 0.05, "quiet speech should be boosted, got rms={rms}");
        assert!(peak <= 0.96, "soft limiter must prevent clipping, got peak={peak}");

        // Pure silence stays zero.
        let mut silence = vec![0.0f32; 640];
        agc.process_in_place(&mut silence);
        assert!(silence.iter().all(|&v| v == 0.0));
    }
}
