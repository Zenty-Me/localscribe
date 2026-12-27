use localscribe_protocol::{AppError, AppResult, AudioEncoding, AudioFormat, ErrorCode, Stage};

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::InvalidArgument, Stage::Capture, message)
}

/// Decodes raw interleaved bytes in `format` into mono `f32` samples in `[-1.0, 1.0]`.
pub fn decode_to_mono_f32(
    format: &AudioFormat,
    bytes: &[u8],
    frames: u32,
    out: &mut Vec<f32>,
) -> AppResult<()> {
    if format.channels == 0 || format.rate == 0 || format.block_align == 0 {
        return Err(invalid("invalid audio format"));
    }
    let channels = usize::from(format.channels);
    let block_align = usize::from(format.block_align);
    if block_align % channels != 0 {
        return Err(invalid("block_align is not a multiple of channel count"));
    }
    let bytes_per_sample = block_align / channels;
    let frames = frames as usize;
    let needed = frames
        .checked_mul(block_align)
        .ok_or_else(|| invalid("frame count overflows buffer size"))?;

    if bytes.is_empty() {
        // WASAPI SILENT packets carry no backing bytes but still consume frames.
        out.resize(out.len() + frames, 0.0);
        return Ok(());
    }
    if bytes.len() < needed {
        return Err(invalid(format!(
            "buffer too short: have {} bytes, need {}",
            bytes.len(),
            needed
        )));
    }

    match format.encoding {
        AudioEncoding::Pcm16 if bytes_per_sample != 2 => {
            return Err(invalid("Pcm16 requires 2 bytes per sample"));
        }
        AudioEncoding::Pcm24 if bytes_per_sample != 3 && bytes_per_sample != 4 => {
            return Err(invalid("Pcm24 requires 3 or 4 bytes per sample"));
        }
        AudioEncoding::Pcm32 if bytes_per_sample != 4 => {
            return Err(invalid("Pcm32 requires 4 bytes per sample"));
        }
        AudioEncoding::Float32 if bytes_per_sample != 4 => {
            return Err(invalid("Float32 requires 4 bytes per sample"));
        }
        _ => {}
    }

    let mask = format.channel_mask;
    // For >2 channels with a nonzero mask, only include masked non-LFE channels.
    let equal_weights = channels > 2 && mask != 0;
    let mut active = vec![false; channels];
    let mut active_count = 0usize;
    if equal_weights {
        for (ch, flag) in active.iter_mut().enumerate() {
            let bit = 1u32.checked_shl(ch as u32).unwrap_or(0);
            let is_lfe = bit == 0x8;
            if bit != 0 && mask & bit != 0 && !is_lfe {
                *flag = true;
                active_count += 1;
            }
        }
        if active_count == 0 {
            active.fill(true);
            active_count = channels;
        }
    }

    let decode = |offset: usize| -> f32 {
        let b = &bytes[offset..offset + bytes_per_sample];
        match format.encoding {
            AudioEncoding::Pcm16 => {
                f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0
            }
            AudioEncoding::Pcm24 => {
                if bytes_per_sample == 3 {
                    let raw = i32::from(b[0]) | (i32::from(b[1]) << 8) | (i32::from(b[2]) << 16);
                    let signed = (raw << 8) >> 8;
                    signed as f32 / 8_388_608.0
                } else {
                    let raw = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    (raw >> 8) as f32 / 8_388_608.0
                }
            }
            AudioEncoding::Pcm32 => {
                i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0
            }
            AudioEncoding::Float32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    };

    for frame in 0..frames {
        let base = frame * block_align;
        let mono = if channels == 1 {
            decode(base)
        } else if channels == 2 {
            let l = decode(base);
            let r = decode(base + bytes_per_sample);
            (l + r) * 0.5
        } else if equal_weights {
            let mut sum = 0.0f32;
            for ch in 0..channels {
                if active[ch] {
                    sum += decode(base + ch * bytes_per_sample);
                }
            }
            sum / active_count as f32
        } else {
            let mut sum = 0.0f32;
            for ch in 0..channels {
                sum += decode(base + ch * bytes_per_sample);
            }
            sum / channels as f32
        };
        out.push(mono.clamp(-1.0, 1.0));
    }
    Ok(())
}
