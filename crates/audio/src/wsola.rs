use std::f32::consts::PI;

/// Pitch-preserving WSOLA (Waveform Similarity Overlap-Add) time-stretcher for 16 kHz mono audio.
///
/// When a user plays a lecture or video at 1.25x..2.0x speed, phonemes are compressed
/// beyond ASR training distributions. Stretching the utterance back by `speed = speed_x100 / 100.0`
/// restores natural 1.0x speech cadence without shifting vocal pitch, dramatically improving
/// recognition accuracy on sped-up playback while keeping UI timestamps anchored to wall time.
pub fn stretch_for_playback_speed(samples: &[f32], speed_x100: u16) -> Vec<f32> {
    if speed_x100 <= 105 || samples.len() < 640 {
        return samples.to_vec();
    }
    let factor = (f64::from(speed_x100.clamp(100, 250))) / 100.0;
    wsola_stretch_16k(samples, factor)
}

fn wsola_stretch_16k(input: &[f32], stretch_factor: f64) -> Vec<f32> {
    const WIN: usize = 400; // 25ms @ 16kHz
    const HALF: usize = WIN / 2; // 12.5ms synthesis hop (50% Hann overlap -> unity sum!)
    const SEARCH: usize = 96; // +/- 6ms pitch alignment search radius

    if input.len() <= WIN {
        return input.to_vec();
    }

    let hann: Vec<f32> = (0..WIN)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / WIN as f32).cos()))
        .collect();

    let out_len = ((input.len() as f64) * stretch_factor).round() as usize;
    let mut out = vec![0.0f32; out_len + WIN];
    let mut norm = vec![0.0f32; out_len + WIN];

    // Seed first frame directly.
    for i in 0..WIN {
        out[i] += input[i] * hann[i];
        norm[i] += hann[i];
    }

    let mut prev_src_pos: usize = 0;
    let mut out_pos: usize = HALF;
    let max_start = input.len() - WIN;

    while out_pos < out_len {
        let target_in = ((out_pos as f64) / stretch_factor).round() as usize;
        if target_in > max_start {
            break;
        }

        // Natural continuation template from the previous selected analysis window.
        let natural_pos = (prev_src_pos + HALF).min(max_start);
        let search_lo = target_in.saturating_sub(SEARCH);
        let search_hi = (target_in + SEARCH).min(max_start);

        let mut best_pos = target_in;
        let mut best_score = f32::NEG_INFINITY;

        // Cross-correlate candidate first half with natural continuation (stride 2 for speed).
        for cand in search_lo..=search_hi {
            let mut dot = 0.0f32;
            let mut e_cand = 1e-8f32;
            let mut i = 0;
            while i < HALF {
                let a = input[natural_pos + i];
                let b = input[cand + i];
                dot += a * b;
                e_cand += b * b;
                i += 2;
            }
            let score = dot / e_cand.sqrt();
            if score > best_score {
                best_score = score;
                best_pos = cand;
            }
        }

        for i in 0..WIN {
            out[out_pos + i] += input[best_pos + i] * hann[i];
            norm[out_pos + i] += hann[i];
        }

        prev_src_pos = best_pos;
        out_pos += HALF;
    }

    out.truncate(out_len);
    for (y, w) in out.iter_mut().zip(norm.iter()) {
        if *w > 1e-4 {
            *y = (*y / *w).clamp(-1.0, 1.0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_at_normal_speed_and_stretches_at_2x() {
        let mut tone = vec![0.0f32; 8_000]; // 0.5s @ 16kHz
        for (i, s) in tone.iter_mut().enumerate() {
            *s = 0.4 * (2.0 * PI * 220.0 * i as f32 / 16_000.0).sin();
        }
        let same = stretch_for_playback_speed(&tone, 100);
        assert_eq!(same.len(), tone.len());

        let stretched = stretch_for_playback_speed(&tone, 200);
        assert_eq!(stretched.len(), 16_000);
        let rms = (stretched.iter().map(|&v| v * v).sum::<f32>() / stretched.len() as f32).sqrt();
        assert!(rms > 0.20 && rms < 0.35, "stretched sine should preserve energy, rms={rms}");
    }
}
