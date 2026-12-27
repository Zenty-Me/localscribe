use localscribe_protocol::{
    AppError, AppResult, AudioEncoding, AudioFormat, ErrorCode, Stage,
};

const LFE_CHANNEL_BIT: u32 = 0x8;

/// Resolve the container bytes per sample, validating against the declared encoding.
pub(crate) fn sample_bytes(format: &AudioFormat) -> AppResult<usize> {
    if format.rate == 0 {
        return Err(AppError::new(
            ErrorCode::DeviceFormatUnsupported,
            Stage::Audio,
            "audio sample rate must be greater than zero",
        ));
    }
    if format.channels == 0 {
        return Err(AppError::new(
            ErrorCode::DeviceFormatUnsupported,
            Stage::Audio,
            "audio channel count must be greater than zero",
        ));
    }

    let default_bps = match format.encoding {
        AudioEncoding::Pcm16 => 2,
        AudioEncoding::Pcm24 => 3,
        AudioEncoding::Pcm32 => 4,
        AudioEncoding::Float32 => 4,
    };

    let channels = format.channels as usize;
    if format.block_align == 0 {
        return Ok(default_bps);
    }

    let block_align = format.block_align as usize;
    if block_align % channels != 0 {
        return Err(AppError::new(
            ErrorCode::DeviceFormatUnsupported,
            Stage::Audio,
            format!(
                "block_align {block_align} is not divisible by channel count {channels}"
            ),
        ));
    }
    let bps = block_align / channels;
    let valid = match format.encoding {
        AudioEncoding::Pcm16 => bps == 2,
        // Pcm24 is either tightly packed 3-byte samples or 24-in-32 high-aligned.
        AudioEncoding::Pcm24 => bps == 3 || bps == 4,
        AudioEncoding::Pcm32 => bps == 4,
        AudioEncoding::Float32 => bps == 4,
    };
    if !valid {
        return Err(AppError::new(
            ErrorCode::DeviceFormatUnsupported,
            Stage::Audio,
            format!(
                "unsupported sample size {bps} bytes for {:?}",
                format.encoding
            ),
        ));
    }
    Ok(bps)
}

/// Channel indices that participate in the mono downmix. LFE (channel bit 0x8) is excluded.
pub(crate) fn active_channels(format: &AudioFormat) -> Vec<usize> {
    let channels = format.channels as usize;
    if channels <= 1 {
        return vec![0];
    }
    if format.channel_mask == 0 {
        return (0..channels).collect();
    }
    let mut active = Vec::with_capacity(channels);
    let mut channel_index = 0usize;
    for bit_index in 0..32u32 {
        if format.channel_mask & (1u32 << bit_index) == 0 {
            continue;
        }
        if channel_index >= channels {
            break;
        }
        if (1u32 << bit_index) != LFE_CHANNEL_BIT {
            active.push(channel_index);
        }
        channel_index += 1;
    }
    if active.is_empty() {
        return (0..channels).collect();
    }
    active
}

/// Decode one raw packet into mono f32 samples, returning `(rms, peak)` in `[0, 1]`.
pub(crate) fn decode_packet(
    format: &AudioFormat,
    sample_bytes: usize,
    active_channels: &[usize],
    frames: u32,
    silent: bool,
    bytes: &[u8],
    out: &mut Vec<f32>,
) -> AppResult<(f32, f32)> {
    let frames = frames as usize;
    out.clear();
    out.reserve(frames);

    let channels = format.channels as usize;
    let frame_bytes = sample_bytes * channels;
    let treat_as_silent = silent || bytes.is_empty();
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f32;

    for frame in 0..frames {
        let mut mono = 0.0f32;
        if !treat_as_silent {
            let base = frame * frame_bytes;
            if base + frame_bytes <= bytes.len() {
                let mut sum = 0.0f32;
                for &ch in active_channels {
                    let offset = base + ch * sample_bytes;
                    sum += decode_sample(
                        format.encoding,
                        sample_bytes,
                        &bytes[offset..offset + sample_bytes],
                    );
                }
                mono = sum / active_channels.len() as f32;
            }
        }
        if !mono.is_finite() {
            mono = 0.0;
        }
        out.push(mono);
        sum_sq += (mono as f64) * (mono as f64);
        let abs = mono.abs();
        if abs > peak {
            peak = abs;
        }
    }

    let rms = if frames == 0 {
        0.0
    } else {
        (sum_sq / frames as f64).sqrt() as f32
    };
    Ok((rms.clamp(0.0, 1.0), peak.clamp(0.0, 1.0)))
}

fn decode_sample(encoding: AudioEncoding, sample_bytes: usize, bytes: &[u8]) -> f32 {
    match encoding {
        AudioEncoding::Pcm16 => {
            let v = i16::from_le_bytes([bytes[0], bytes[1]]) as f32;
            v / 32_768.0
        }
        AudioEncoding::Pcm24 => {
            if sample_bytes >= 4 {
                // 24-in-32: the 24 significant bits are aligned to the high bits of the i32 container.
                let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32;
                v / 2_147_483_648.0
            } else {
                let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]);
                let signed = if raw & 0x0080_0000 != 0 {
                    (raw | 0xFF00_0000) as i32
                } else {
                    raw as i32
                };
                signed as f32 / 8_388_608.0
            }
        }
        AudioEncoding::Pcm32 => {
            let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32;
            v / 2_147_483_648.0
        }
        AudioEncoding::Float32 => {
            let v = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm24_compact_and_high_aligned_match() {
        let compact = decode_sample(AudioEncoding::Pcm24, 3, &[0x00, 0x00, 0x40]); // 0.5
        let aligned = decode_sample(AudioEncoding::Pcm24, 4, &[0x00, 0x00, 0x00, 0x40]); // 0.5
        assert!((compact - 0.5).abs() < 1e-6);
        assert!((aligned - 0.5).abs() < 1e-6);

        let neg_compact = decode_sample(AudioEncoding::Pcm24, 3, &[0x00, 0x00, 0xC0]);
        let neg_aligned = decode_sample(AudioEncoding::Pcm24, 4, &[0x00, 0x00, 0x00, 0xC0]);
        assert!((neg_compact + 0.5).abs() < 1e-6);
        assert!((neg_aligned + 0.5).abs() < 1e-6);
    }
}
