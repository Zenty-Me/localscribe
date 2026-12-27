use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hound::{SampleFormat, WavReader, WavSpec};
use localscribe_protocol::{
    AppError, AppResult, AudioEncoding, AudioFormat, CaptureEndReason, CaptureSink, ErrorCode,
    OpenedEndpoint, RawAudioPacket, Stage, StopSignal,
};

fn io_error(path: &Path, err: &hound::Error) -> AppError {
    let message = format!("failed to read WAV {}: {err}", path.display());
    match err {
        hound::Error::FormatError(_) => {
            AppError::new(ErrorCode::DeviceFormatUnsupported, Stage::Capture, message)
        }
        _ => AppError::new(ErrorCode::AudioPipelineError, Stage::Capture, message),
    }
}

pub(crate) fn format_from_spec(spec: &WavSpec) -> AppResult<AudioFormat> {
    if spec.channels == 0 || spec.sample_rate == 0 {
        return Err(AppError::new(
            ErrorCode::DeviceFormatUnsupported,
            Stage::Capture,
            "invalid WAV header (zero channels or sample rate)",
        ));
    }
    let channels = spec.channels;
    let bytes_per_sample: u16 = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, 16) => 2,
        (SampleFormat::Int, 24) => 3,
        (SampleFormat::Int, 32) => 4,
        (SampleFormat::Float, 32) => 4,
        (_, bits) => {
            return Err(AppError::new(
                ErrorCode::DeviceFormatUnsupported,
                Stage::Capture,
                format!("unsupported WAV sample depth {bits}"),
            ));
        }
    };
    let encoding = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, 16) => AudioEncoding::Pcm16,
        (SampleFormat::Int, 24) => AudioEncoding::Pcm24,
        (SampleFormat::Int, 32) => AudioEncoding::Pcm32,
        (SampleFormat::Float, 32) => AudioEncoding::Float32,
        _ => unreachable!(),
    };
    let channel_mask = match channels {
        1 => 0x4,
        2 => 0x3,
        _ => 0,
    };
    Ok(AudioFormat {
        rate: spec.sample_rate,
        channels,
        channel_mask,
        block_align: channels
            .checked_mul(bytes_per_sample)
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::DeviceFormatUnsupported,
                    Stage::Capture,
                    "invalid WAV block alignment",
                )
            })?,
        encoding,
        valid_bits: spec.bits_per_sample,
    })
}

fn pace_chunk(stop: &StopSignal, duration: Duration) {
    let deadline = Instant::now() + duration;
    while !stop.is_triggered() {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let remaining = deadline - now;
        std::thread::sleep(remaining.min(Duration::from_millis(5)));
    }
}

fn pump<S: hound::Sample, I, F>(
    samples: &mut I,
    format: &AudioFormat,
    frames_per_chunk: u32,
    encode: F,
    sink: &mut dyn CaptureSink,
    stop: &StopSignal,
    realtime_pacing: bool,
) -> AppResult<CaptureEndReason>
where
    I: Iterator<Item = Result<S, hound::Error>>,
    F: Fn(S, &mut Vec<u8>),
{
    let channels = usize::from(format.channels);
    let bytes_per_sample = usize::from(format.block_align) / channels;
    let chunk_samples = frames_per_chunk as usize * channels;
    let chunk_seconds = (frames_per_chunk as f64) / (format.rate as f64);
    let chunk_duration = Duration::from_secs_f64(chunk_seconds);

    let mut seq = 1u64;
    let mut frame_offset = 0u64;
    let mut buf = Vec::with_capacity(chunk_samples * bytes_per_sample);

    loop {
        if stop.is_triggered() {
            return Ok(CaptureEndReason::Stopped);
        }
        buf.clear();
        let mut sample_count = 0usize;
        while sample_count < chunk_samples {
            match samples.next() {
                Some(Ok(sample)) => {
                    encode(sample, &mut buf);
                    sample_count += 1;
                }
                Some(Err(err)) => {
                    return Err(AppError::new(
                        ErrorCode::AudioPipelineError,
                        Stage::Capture,
                        format!("failed to decode WAV samples: {err}"),
                    ));
                }
                None => break,
            }
        }
        let frames = (sample_count / channels) as u32;
        if frames == 0 {
            return Ok(CaptureEndReason::Stopped);
        }
        let byte_len = frames as usize * usize::from(format.block_align);
        let qpc_100ns =
            ((frame_offset as i128) * 10_000_000 / i128::from(format.rate)) as u64;
        sink.packet(RawAudioPacket {
            seq,
            frames,
            device_pos: Some(frame_offset),
            qpc_100ns: Some(qpc_100ns),
            flags: 0,
            bytes: &buf[..byte_len],
        });
        seq += 1;
        frame_offset += u64::from(frames);

        if realtime_pacing {
            let duration = Duration::from_secs_f64(
                f64::from(frames) / f64::from(format.rate),
            );
            pace_chunk(stop, duration.min(chunk_duration));
            if stop.is_triggered() {
                return Ok(CaptureEndReason::Stopped);
            }
        }
    }
}

fn open_reader(path: &Path) -> AppResult<WavReader<std::io::BufReader<std::fs::File>>> {
    WavReader::open(path).map_err(|err| io_error(path, &err))
}

pub(crate) fn open_endpoint(path: &Path) -> AppResult<OpenedEndpoint> {
    let reader = open_reader(path)?;
    let format = format_from_spec(&reader.spec())?;
    let device_id = format!("wav:{}", path.display());
    let device_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    Ok(OpenedEndpoint {
        device_id,
        device_name,
        is_default_choice: false,
        format,
    })
}

pub(crate) fn run_wav(
    path: &PathBuf,
    realtime_pacing: bool,
    sink: &mut dyn CaptureSink,
    stop: &StopSignal,
) -> AppResult<CaptureEndReason> {
    let mut reader = open_reader(path)?;
    let spec = reader.spec();
    let format = format_from_spec(&spec)?;
    let frames_per_chunk = ((u64::from(format.rate) * 20) / 1000).max(1) as u32;

    match format.encoding {
        AudioEncoding::Pcm16 => {
            let mut samples = reader.samples::<i16>();
            pump(
                &mut samples,
                &format,
                frames_per_chunk,
                |sample, out| out.extend_from_slice(&sample.to_le_bytes()),
                sink,
                stop,
                realtime_pacing,
            )
        }
        AudioEncoding::Pcm24 => {
            let mut samples = reader.samples::<i32>();
            pump(
                &mut samples,
                &format,
                frames_per_chunk,
                |sample, out| {
                    let bytes = sample.to_le_bytes();
                    out.extend_from_slice(&bytes[..3]);
                },
                sink,
                stop,
                realtime_pacing,
            )
        }
        AudioEncoding::Pcm32 => {
            let mut samples = reader.samples::<i32>();
            pump(
                &mut samples,
                &format,
                frames_per_chunk,
                |sample, out| out.extend_from_slice(&sample.to_le_bytes()),
                sink,
                stop,
                realtime_pacing,
            )
        }
        AudioEncoding::Float32 => {
            let mut samples = reader.samples::<f32>();
            pump(
                &mut samples,
                &format,
                frames_per_chunk,
                |sample, out| out.extend_from_slice(&sample.to_le_bytes()),
                sink,
                stop,
                realtime_pacing,
            )
        }
    }
}

