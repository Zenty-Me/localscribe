use localscribe_protocol::{
    AppError, AppResult, AudioEncoding, AudioFormat, AudioSource, CaptureEndReason, CaptureSink,
    DeviceChoice, ErrorCode, OpenedEndpoint, PACKET_FLAG_DATA_DISCONTINUITY, PACKET_FLAG_SILENT,
    RawAudioPacket, Stage, StopSignal,
};

/// One scripted event emitted by [`MockAudioSource`].
#[derive(Debug, Clone, PartialEq)]
pub enum MockStep {
    /// Normal data packet with the given frame count and sample value.
    Packet { frames: u32, flags: u32, sample: f32 },
    /// WASAPI-style silent packet (empty bytes, real frame count).
    Silent { frames: u32 },
    /// Data packet flagged as a discontinuity.
    Discontinuity { frames: u32 },
    /// Heartbeat tick; `None` uses the source's synthetic QPC clock.
    Heartbeat { now_100ns: Option<u64> },
    /// Current endpoint unplugged.
    DeviceLost,
    /// Default multimedia endpoint changed.
    DefaultDeviceChanged,
}

pub struct MockAudioSource {
    endpoint: OpenedEndpoint,
    steps: Vec<MockStep>,
}

impl MockAudioSource {
    pub fn new(endpoint: OpenedEndpoint) -> Self {
        Self {
            endpoint,
            steps: Vec::new(),
        }
    }

    /// Default scripted endpoint: 48 kHz stereo Float32, marked default choice.
    pub fn with_default_endpoint() -> Self {
        let mut format = AudioFormat {
            rate: 48_000,
            channels: 2,
            channel_mask: 0x3,
            block_align: 8,
            encoding: AudioEncoding::Float32,
            valid_bits: 32,
        };
        format.block_align = format.channels * 4;
        Self::new(OpenedEndpoint {
            device_id: "mock-endpoint".into(),
            device_name: "Mock Render Endpoint".into(),
            is_default_choice: true,
            format,
        })
    }

    pub fn from_format(format: AudioFormat) -> Self {
        Self::new(OpenedEndpoint {
            device_id: "mock-endpoint".into(),
            device_name: "Mock Render Endpoint".into(),
            is_default_choice: true,
            format,
        })
    }

    pub fn push_packet(&mut self, frames: u32, sample: f32) -> &mut Self {
        self.push_packet_with_flags(frames, 0, sample)
    }

    pub fn push_packet_with_flags(&mut self, frames: u32, flags: u32, sample: f32) -> &mut Self {
        self.steps.push(MockStep::Packet {
            frames,
            flags,
            sample,
        });
        self
    }

    pub fn push_silent(&mut self, frames: u32) -> &mut Self {
        self.steps.push(MockStep::Silent { frames });
        self
    }

    pub fn push_discontinuity(&mut self, frames: u32) -> &mut Self {
        self.steps.push(MockStep::Discontinuity { frames });
        self
    }

    pub fn push_heartbeat(&mut self, now_100ns: Option<u64>) -> &mut Self {
        self.steps.push(MockStep::Heartbeat { now_100ns });
        self
    }

    pub fn push_device_lost(&mut self) -> &mut Self {
        self.steps.push(MockStep::DeviceLost);
        self
    }

    pub fn push_default_device_changed(&mut self) -> &mut Self {
        self.steps.push(MockStep::DefaultDeviceChanged);
        self
    }

    pub fn steps(&self) -> &[MockStep] {
        &self.steps
    }
}

fn encode_sample(format: &AudioFormat, bytes_per_sample: usize, sample: f32) -> Vec<u8> {
    let s = sample.clamp(-1.0, 1.0);
    match format.encoding {
        AudioEncoding::Pcm16 => {
            let v = (s * 32_767.0).round() as i16;
            v.to_le_bytes().to_vec()
        }
        AudioEncoding::Pcm24 => {
            let v = (s * 8_388_607.0).round() as i32;
            if bytes_per_sample == 4 {
                (v << 8).to_le_bytes().to_vec()
            } else {
                v.to_le_bytes()[..3].to_vec()
            }
        }
        AudioEncoding::Pcm32 => {
            let v = (s * 2_147_483_647.0).round() as i32;
            v.to_le_bytes().to_vec()
        }
        AudioEncoding::Float32 => s.to_le_bytes().to_vec(),
    }
}

fn build_data(format: &AudioFormat, frames: u32, sample: f32) -> Vec<u8> {
    let channels = usize::from(format.channels.max(1));
    let bytes_per_sample = (usize::from(format.block_align) / channels).max(1);
    let frame_bytes = encode_sample(format, bytes_per_sample, sample);
    let mut out = Vec::with_capacity(frames as usize * frame_bytes.len() * channels);
    for _ in 0..frames {
        for _ in 0..channels {
            out.extend_from_slice(&frame_bytes);
        }
    }
    out
}

impl AudioSource for MockAudioSource {
    fn open(&mut self, _choice: &DeviceChoice) -> AppResult<OpenedEndpoint> {
        if self.endpoint.format.channels == 0 || self.endpoint.format.rate == 0 {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                Stage::Capture,
                "mock endpoint has invalid format",
            ));
        }
        Ok(self.endpoint.clone())
    }

    fn run(&mut self, sink: &mut dyn CaptureSink, stop: &StopSignal) -> AppResult<CaptureEndReason> {
        let format = self.endpoint.format;
        let channels = format.channels.max(1);
        let bytes_per_sample = usize::from(format.block_align) / usize::from(channels);
        if bytes_per_sample == 0 {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                Stage::Capture,
                "mock endpoint has invalid block alignment",
            ));
        }
        let mut seq = 1u64;
        let mut last_seq = 0u64;
        let mut frame_offset = 0u64;
        let qpc = |frames: u64| -> u64 {
            if format.rate == 0 {
                0
            } else {
                ((frames as i128) * 10_000_000 / i128::from(format.rate)) as u64
            }
        };

        for step in &self.steps {
            if stop.is_triggered() {
                return Ok(CaptureEndReason::Stopped);
            }
            match step {
                MockStep::Packet {
                    frames,
                    flags,
                    sample,
                } => {
                    let data = build_data(&format, *frames, *sample);
                    sink.packet(RawAudioPacket {
                        seq,
                        frames: *frames,
                        device_pos: Some(frame_offset),
                        qpc_100ns: Some(qpc(frame_offset)),
                        flags: *flags,
                        bytes: &data,
                    });
                    seq += 1;
                    last_seq = seq - 1;
                    frame_offset += u64::from(*frames);
                }
                MockStep::Silent { frames } => {
                    sink.packet(RawAudioPacket {
                        seq,
                        frames: *frames,
                        device_pos: Some(frame_offset),
                        qpc_100ns: Some(qpc(frame_offset)),
                        flags: PACKET_FLAG_SILENT,
                        bytes: &[],
                    });
                    seq += 1;
                    last_seq = seq - 1;
                    frame_offset += u64::from(*frames);
                }
                MockStep::Discontinuity { frames } => {
                    let data = build_data(&format, *frames, 0.0);
                    sink.packet(RawAudioPacket {
                        seq,
                        frames: *frames,
                        device_pos: Some(frame_offset),
                        qpc_100ns: Some(qpc(frame_offset)),
                        flags: PACKET_FLAG_DATA_DISCONTINUITY,
                        bytes: &data,
                    });
                    seq += 1;
                    last_seq = seq - 1;
                    frame_offset += u64::from(*frames);
                }
                MockStep::Heartbeat { now_100ns } => {
                    sink.heartbeat(now_100ns.unwrap_or_else(|| qpc(frame_offset)), last_seq);
                }
                MockStep::DeviceLost => {
                    sink.device_event(CaptureEndReason::DeviceLost, "mock endpoint unplugged");
                    return Ok(CaptureEndReason::DeviceLost);
                }
                MockStep::DefaultDeviceChanged => {
                    sink.device_event(
                        CaptureEndReason::DefaultDeviceChanged,
                        "mock default multimedia endpoint changed",
                    );
                    return Ok(CaptureEndReason::DefaultDeviceChanged);
                }
            }
        }
        Ok(CaptureEndReason::Stopped)
    }
}
