use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use localscribe_protocol::{
    AppError, AppResult, AudioEncoding, AudioFormat, AudioSource, CaptureEndReason, CaptureSink,
    DeviceChoice, DeviceInfo, ErrorCode, OpenedEndpoint, PACKET_FLAG_DATA_DISCONTINUITY,
    PACKET_FLAG_SILENT, PACKET_FLAG_TIMESTAMP_ERROR, RawAudioPacket, Stage, StopSignal,
};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, RPC_E_CHANGED_MODE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_RESOURCES_INVALIDATED,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IAudioCaptureClient, IAudioClient,
    IMMDevice, IMMDeviceCollection, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    WAVE_FORMAT_PCM, eMultimedia, eRender,
};
use windows::Win32::Media::KernelStreaming::{
    KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    STGM_READ,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{SetEvent, WaitForMultipleObjects};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows_core::{HSTRING, PCWSTR, PWSTR, implement};

fn win_err(code: ErrorCode, context: impl Into<String>, err: windows_core::Error) -> AppError {
    let context = context.into();
    let native = i64::from(err.code().0);
    AppError::new(code, Stage::Capture, format!("{context}: {err}")).with_native_code(native)
}

fn hresult_text(hr: windows_core::HRESULT) -> String {
    format!("0x{:08X}", hr.0 as u32)
}

#[link(name = "kernel32")]
unsafe extern "system" {
    // windows-rs gates CreateEventW behind Win32_Security, which this workspace does not enable.
    fn CreateEventW(
        attrs: *const c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> HANDLE;
}

fn create_event(manual_reset: bool) -> AppResult<OwnedHandle> {
    let handle =
        unsafe { CreateEventW(std::ptr::null(), i32::from(manual_reset), 0, std::ptr::null()) };
    if handle.0.is_null() {
        let err = windows_core::Error::from_thread();
        return Err(win_err(ErrorCode::AudioPipelineError, "CreateEventW", err));
    }
    Ok(OwnedHandle(handle))
}

struct ComGuard;

impl ComGuard {
    fn init() -> AppResult<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            return Ok(Self);
        }
        let code = i64::from(hr.0);
        if hr == RPC_E_CHANGED_MODE {
            return Err(AppError::new(
                ErrorCode::ComInitFailed,
                Stage::Capture,
                "COM is already initialized with a different threading model; MTA is required",
            )
            .with_native_code(code));
        }
        Err(AppError::new(
            ErrorCode::ComInitFailed,
            Stage::Capture,
            format!("CoInitializeEx(MTA) failed: {}", hresult_text(hr)),
        )
        .with_native_code(code))
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct WakerReset<'a>(&'a StopSignal);

impl Drop for WakerReset<'_> {
    fn drop(&mut self) {
        self.0.set_waker(|| {});
    }
}

unsafe fn take_pwstr(pw: PWSTR) -> String {
    let text = unsafe { pw.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(pw.0 as *const c_void)) };
    text
}

fn friendly_name(device: &IMMDevice, fallback: &str) -> String {
    unsafe {
        let store: IPropertyStore = match device.OpenPropertyStore(STGM_READ) {
            Ok(store) => store,
            Err(_) => return fallback.to_string(),
        };
        let mut prop = match store.GetValue(&PKEY_Device_FriendlyName) {
            Ok(prop) => prop,
            Err(_) => return fallback.to_string(),
        };
        let name = match PropVariantToStringAlloc(&prop) {
            Ok(pw) => take_pwstr(pw),
            Err(_) => String::new(),
        };
        let _ = PropVariantClear(&mut prop);
        if name.is_empty() {
            fallback.to_string()
        } else {
            name
        }
    }
}

fn unsupported(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::DeviceFormatUnsupported, Stage::Capture, message)
}

unsafe fn parse_mix_format(ptr: *const WAVEFORMATEX) -> AppResult<AudioFormat> {
    if ptr.is_null() {
        return Err(unsupported("GetMixFormat returned a null pointer"));
    }
    let base = unsafe { std::ptr::read_unaligned(ptr) };
    let channels = base.nChannels;
    let rate = base.nSamplesPerSec;
    let block_align = base.nBlockAlign;
    let container_bits = base.wBitsPerSample;
    if channels == 0 || rate == 0 || block_align == 0 {
        return Err(unsupported("mix format has zero channels, rate, or block alignment"));
    }
    let bytes_per_sample = usize::from(block_align) / usize::from(channels);
    if usize::from(block_align) % usize::from(channels) != 0 || bytes_per_sample == 0 {
        return Err(unsupported("mix format block_align does not divide by channels"));
    }
    let expected_bytes = usize::from(container_bits) / 8;
    if container_bits % 8 != 0 || bytes_per_sample != expected_bytes {
        return Err(unsupported(
            "mix format bytes per sample disagree with wBitsPerSample",
        ));
    }

    let tag = u32::from(base.wFormatTag);
    let (encoding, valid_bits, channel_mask) = if tag == u32::from(WAVE_FORMAT_EXTENSIBLE) {
        if base.cbSize < 22 {
            return Err(unsupported("WAVEFORMATEXTENSIBLE cbSize too small"));
        }
        let ext = unsafe { std::ptr::read_unaligned(ptr as *const WAVEFORMATEXTENSIBLE) };
        let valid = unsafe { ext.Samples.wValidBitsPerSample };
        let effective = if valid == 0 { container_bits } else { valid };
        if effective == 0 || effective > container_bits {
            return Err(unsupported("invalid wValidBitsPerSample"));
        }
        let subformat = ext.SubFormat;
        let encoding = if subformat == KSDATAFORMAT_SUBTYPE_PCM {
            match container_bits {
                16 => AudioEncoding::Pcm16,
                24 => AudioEncoding::Pcm24,
                32 => {
                    if effective == 24 {
                        AudioEncoding::Pcm24
                    } else {
                        AudioEncoding::Pcm32
                    }
                }
                _ => {
                    return Err(unsupported(format!(
                        "unsupported PCM container width {container_bits}"
                    )));
                }
            }
        } else if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
            if container_bits != 32 {
                return Err(unsupported(format!(
                    "unsupported float container width {container_bits}"
                )));
            }
            AudioEncoding::Float32
        } else {
            return Err(unsupported("unsupported WAVEFORMATEXTENSIBLE SubFormat"));
        };
        (encoding, effective, ext.dwChannelMask)
    } else if tag == WAVE_FORMAT_PCM {
        let encoding = match container_bits {
            16 => AudioEncoding::Pcm16,
            24 => AudioEncoding::Pcm24,
            32 => AudioEncoding::Pcm32,
            _ => {
                return Err(unsupported(format!(
                    "unsupported PCM bit depth {container_bits}"
                )));
            }
        };
        (encoding, container_bits, 0)
    } else if tag == WAVE_FORMAT_IEEE_FLOAT {
        if container_bits != 32 {
            return Err(unsupported(format!(
                "unsupported float bit depth {container_bits}"
            )));
        }
        (AudioEncoding::Float32, 32, 0)
    } else {
        return Err(unsupported(format!("unsupported mix format tag {tag}")));
    };

    if encoding == AudioEncoding::Pcm24 && bytes_per_sample != 3 && bytes_per_sample != 4 {
        return Err(unsupported("Pcm24 mix format must use 3 or 4 bytes per sample"));
    }
    if encoding == AudioEncoding::Pcm16 && bytes_per_sample != 2 {
        return Err(unsupported("Pcm16 mix format must use 2 bytes per sample"));
    }

    Ok(AudioFormat {
        rate,
        channels,
        channel_mask,
        block_align,
        encoding,
        valid_bits,
    })
}

fn map_device_error(context: impl Into<String>, err: windows_core::Error) -> AppError {
    let is_not_found = err.code().0 == 0x8007_04A0u32 as i32 // ERROR_NOT_FOUND
        || err.code().0 == 0x8007_0454u32 as i32; // ERROR_MOD_NOT_FOUND-ish fallback
    let code = if is_not_found {
        ErrorCode::DeviceNotFound
    } else {
        ErrorCode::DeviceUnavailable
    };
    win_err(code, context, err)
}

fn create_enumerator() -> AppResult<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|e| win_err(ErrorCode::ComInitFailed, "CoCreateInstance(MMDeviceEnumerator)", e))
}

fn open_device(enumerator: &IMMDeviceEnumerator, id: &str) -> AppResult<IMMDevice> {
    let wide = HSTRING::from(id);
    unsafe { enumerator.GetDevice(&wide) }
        .map_err(|e| win_err(ErrorCode::DeviceNotFound, format!("render endpoint {id:?}"), e))
}

pub fn list_render_devices() -> AppResult<Vec<DeviceInfo>> {
    let _com = ComGuard::init()?;
    let enumerator = create_enumerator()?;
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }
        .ok()
        .and_then(|dev| unsafe { dev.GetId() }.ok())
        .map(|pw| unsafe { take_pwstr(pw) });

    let collection: IMMDeviceCollection =
        unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
            .map_err(|e| win_err(ErrorCode::DeviceUnavailable, "EnumAudioEndpoints", e))?;
    let count = unsafe { collection.GetCount() }
        .map_err(|e| win_err(ErrorCode::DeviceUnavailable, "IMMDeviceCollection::GetCount", e))?;
    let mut devices = Vec::with_capacity(count as usize);
    for index in 0..count {
        let device = match unsafe { collection.Item(index) } {
            Ok(device) => device,
            Err(err) => {
                tracing::warn!("skipping render endpoint index {index}: {err}");
                continue;
            }
        };
        let id = match unsafe { device.GetId() } {
            Ok(pw) => unsafe { take_pwstr(pw) },
            Err(err) => {
                tracing::warn!("skipping render endpoint index {index} without id: {err}");
                continue;
            }
        };
        if id.is_empty() {
            continue;
        }
        let name = friendly_name(&device, &id);
        let (sample_rate, channels) = match unsafe { device.Activate::<IAudioClient>(CLSCTX_ALL, None) } {
            Ok(client) => match unsafe { client.GetMixFormat() } {
                Ok(ptr) => {
                    let parsed = unsafe { parse_mix_format(ptr) };
                    unsafe { CoTaskMemFree(Some(ptr as *const c_void)) };
                    match parsed {
                        Ok(format) => (Some(format.rate), Some(format.channels)),
                        Err(err) => {
                            tracing::warn!("mix format unavailable for endpoint {id}: {err}");
                            (None, None)
                        }
                    }
                }
                Err(_) => (None, None),
            },
            Err(_) => (None, None),
        };
        devices.push(DeviceInfo {
            is_default: default_id.as_deref() == Some(id.as_str()),
            id,
            name,
            sample_rate,
            channels,
        });
    }
    Ok(devices)
}

#[derive(Default)]
pub struct WasapiLoopbackSource {
    opened: Option<OpenedEndpoint>,
}

impl WasapiLoopbackSource {
    pub fn new() -> Self {
        Self { opened: None }
    }
}

impl AudioSource for WasapiLoopbackSource {
    fn open(&mut self, choice: &DeviceChoice) -> AppResult<OpenedEndpoint> {
        let _com = ComGuard::init()?;
        let enumerator = create_enumerator()?;
        let (device, is_default_choice) = match choice {
            DeviceChoice::DefaultMultimedia => {
                let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }
                    .map_err(|e| {
                        map_device_error("no default multimedia render endpoint", e)
                    })?;
                (device, true)
            }
            DeviceChoice::Endpoint { id } => {
                if id.is_empty() {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        Stage::Capture,
                        "endpoint id must not be empty",
                    ));
                }
                (open_device(&enumerator, id)?, false)
            }
        };
        let state = unsafe { device.GetState() }
            .map_err(|e| map_device_error("IMMDevice::GetState", e))?;
        if state.0 & DEVICE_STATE_ACTIVE.0 == 0 {
            return Err(AppError::new(
                ErrorCode::DeviceUnavailable,
                Stage::Capture,
                "selected render endpoint is not active",
            ));
        }
        let id = unsafe { device.GetId() }
            .map_err(|e| map_device_error("IMMDevice::GetId", e))?;
        let device_id = unsafe { take_pwstr(id) };
        let device_name = friendly_name(&device, &device_id);

        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| {
            win_err(ErrorCode::DeviceUnavailable, "activate IAudioClient", e)
        })?;
        let ptr = unsafe { client.GetMixFormat() }
            .map_err(|e| win_err(ErrorCode::AudioPipelineError, "IAudioClient::GetMixFormat", e))?;
        let parsed = unsafe { parse_mix_format(ptr) };
        unsafe { CoTaskMemFree(Some(ptr as *const c_void)) };
        let format = parsed?;

        let opened = OpenedEndpoint {
            device_id,
            device_name,
            is_default_choice,
            format,
        };
        self.opened = Some(opened.clone());
        Ok(opened)
    }

    fn run(&mut self, sink: &mut dyn CaptureSink, stop: &StopSignal) -> AppResult<CaptureEndReason> {
        let opened = self.opened.clone().ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidState,
                Stage::Capture,
                "WasapiLoopbackSource::run called before open",
            )
        })?;
        let _com = ComGuard::init()?;
        let enumerator = create_enumerator()?;
        let device = open_device(&enumerator, &opened.device_id)?;
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| win_err(ErrorCode::DeviceUnavailable, "activate IAudioClient", e))?;

        let mix_ptr = unsafe { client.GetMixFormat() }
            .map_err(|e| win_err(ErrorCode::AudioPipelineError, "IAudioClient::GetMixFormat", e))?;
        let format_result = unsafe { parse_mix_format(mix_ptr) };
        let init_result = match format_result {
            Ok(_) => unsafe {
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    0,
                    0,
                    mix_ptr,
                    None,
                )
            },
            Err(_) => Ok(()),
        };
        unsafe { CoTaskMemFree(Some(mix_ptr as *const c_void)) };
        let format = format_result?;
        init_result.map_err(|e| {
            let code = if e.code() == AUDCLNT_E_DEVICE_INVALIDATED
                || e.code() == AUDCLNT_E_RESOURCES_INVALIDATED
            {
                ErrorCode::DeviceLost
            } else {
                ErrorCode::AudioPipelineError
            };
            win_err(code, "IAudioClient::Initialize", e)
        })?;

        let stop_event = create_event(true)?;
        let device_event = create_event(false)?;
        let audio_event = create_event(false)?;

        let stop_raw = stop_event.0 .0 as usize;
        stop.set_waker(move || {
            let _ = unsafe { SetEvent(HANDLE(stop_raw as *mut c_void)) };
        });
        let waker_guard = WakerReset(stop);

        unsafe { client.SetEventHandle(audio_event.0) }
            .map_err(|e| win_err(ErrorCode::AudioPipelineError, "IAudioClient::SetEventHandle", e))?;
        let capture: IAudioCaptureClient = unsafe { client.GetService() }
            .map_err(|e| win_err(ErrorCode::AudioPipelineError, "GetService(IAudioCaptureClient)", e))?;

        let default_changed = Arc::new(AtomicBool::new(false));
        let device_lost = Arc::new(AtomicBool::new(false));
        let notifier: IMMNotificationClient = DeviceNotifier {
            is_default_choice: opened.is_default_choice,
            endpoint_id_wide: opened.device_id.encode_utf16().collect(),
            default_changed: Arc::clone(&default_changed),
            device_lost: Arc::clone(&device_lost),
            wake_raw: device_event.0 .0 as usize,
        }
        .into();
        unsafe { enumerator.RegisterEndpointNotificationCallback(&notifier) }
            .map_err(|e| win_err(ErrorCode::AudioPipelineError, "RegisterEndpointNotificationCallback", e))?;
        let notify_guard = NotificationGuard {
            enumerator: &enumerator,
            client: notifier,
        };

        unsafe { client.Start() }
            .map_err(|e| win_err(ErrorCode::AudioPipelineError, "IAudioClient::Start", e))?;

        let mut freq = 0i64;
        unsafe { QueryPerformanceFrequency(&mut freq) }
            .map_err(|e| win_err(ErrorCode::AudioPipelineError, "QueryPerformanceFrequency", e))?;

        let handles = [stop_event.0, device_event.0, audio_event.0];
        let mut seq = 1u64;
        let mut last_seq = 0u64;
        let end_reason;

        loop {
            if stop.is_triggered() {
                end_reason = CaptureEndReason::Stopped;
                break;
            }
            let wait = unsafe { WaitForMultipleObjects(&handles, false, 25) };
            let index = wait.0;
            if index == WAIT_FAILED.0 {
                let err = windows_core::Error::from_thread();
                return Err(win_err(
                    ErrorCode::AudioPipelineError,
                    "WaitForMultipleObjects",
                    err,
                ));
            }
            if index == WAIT_OBJECT_0.0 {
                end_reason = CaptureEndReason::Stopped;
                break;
            }

            match drain_available(
                &capture,
                &format,
                sink,
                stop,
                true,
                &mut seq,
                &mut last_seq,
            )? {
                DrainOutcome::Stopped => {
                    end_reason = CaptureEndReason::Stopped;
                    break;
                }
                DrainOutcome::DeviceLost => {
                    end_reason = CaptureEndReason::DeviceLost;
                    break;
                }
                DrainOutcome::Drained => {}
            }

            if stop.is_triggered() {
                end_reason = CaptureEndReason::Stopped;
                break;
            }
            let lost = device_lost.load(Ordering::Acquire);
            let changed = default_changed.load(Ordering::Acquire);
            if opened.is_default_choice && changed {
                end_reason = CaptureEndReason::DefaultDeviceChanged;
                break;
            }
            if lost {
                end_reason = CaptureEndReason::DeviceLost;
                break;
            }
            if index == WAIT_TIMEOUT.0 {
                let now = unsafe { qpc_now_100ns(freq) };
                sink.heartbeat(now, last_seq);
            }
        }

        if let Err(err) = unsafe { client.Stop() } {
            tracing::warn!("IAudioClient::Stop failed during cleanup: {err}");
        }
        // Drain whatever frames remain available after stopping before releasing COM.
        match drain_available(&capture, &format, sink, stop, false, &mut seq, &mut last_seq) {
            Ok(DrainOutcome::Drained) | Ok(DrainOutcome::Stopped) => {}
            Ok(DrainOutcome::DeviceLost) => {}
            Err(err) => tracing::warn!("residual packet drain failed: {err}"),
        }

        drop(notify_guard);
        drop(waker_guard);

        match end_reason {
            CaptureEndReason::DefaultDeviceChanged => {
                sink.device_event(end_reason, "default multimedia endpoint changed");
            }
            CaptureEndReason::DeviceLost => {
                sink.device_event(end_reason, "render endpoint unplugged or disabled");
            }
            _ => {}
        }
        Ok(end_reason)
    }
}

struct NotificationGuard<'a> {
    enumerator: &'a IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl Drop for NotificationGuard<'_> {
    fn drop(&mut self) {
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

#[implement(IMMNotificationClient)]
struct DeviceNotifier {
    is_default_choice: bool,
    endpoint_id_wide: Vec<u16>,
    default_changed: Arc<AtomicBool>,
    device_lost: Arc<AtomicBool>,
    wake_raw: usize,
}

impl DeviceNotifier {
    fn same_device(&self, id: &PCWSTR) -> bool {
        if id.is_null() {
            return false;
        }
        unsafe { id.as_wide() == self.endpoint_id_wide.as_slice() }
    }

    fn wake(&self) {
        let _ = unsafe { SetEvent(HANDLE(self.wake_raw as *mut c_void)) };
    }

    fn handle_device_state_changed(&self, id: &PCWSTR, new_state: DEVICE_STATE) {
        if new_state.0 & DEVICE_STATE_ACTIVE.0 == 0 && self.same_device(id) {
            self.device_lost.store(true, Ordering::Release);
            self.wake();
        }
    }

    fn handle_device_removed(&self, id: &PCWSTR) {
        if self.same_device(id) {
            self.device_lost.store(true, Ordering::Release);
            self.wake();
        }
    }

    fn handle_default_device_changed(&self, flow: EDataFlow, role: ERole, id: &PCWSTR) {
        if self.is_default_choice
            && flow == eRender
            && role == eMultimedia
            && !self.same_device(id)
        {
            self.default_changed.store(true, Ordering::Release);
            self.wake();
        }
    }
}

impl IMMNotificationClient_Impl for DeviceNotifier_Impl {
    fn OnDeviceStateChanged(
        &self,
        pwstrdeviceid: &PCWSTR,
        dwnewstate: DEVICE_STATE,
    ) -> windows_core::Result<()> {
        self.handle_device_state_changed(pwstrdeviceid, dwnewstate);
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        self.handle_device_removed(pwstrdeviceid);
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows_core::Result<()> {
        self.handle_default_device_changed(flow, role, pwstrdefaultdeviceid);
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _key: &windows::Win32::Foundation::PROPERTYKEY,
    ) -> windows_core::Result<()> {
        Ok(())
    }
}

enum DrainOutcome {
    Drained,
    Stopped,
    DeviceLost,
}

fn is_device_lost_error(err: &windows_core::Error) -> bool {
    err.code() == AUDCLNT_E_DEVICE_INVALIDATED || err.code() == AUDCLNT_E_RESOURCES_INVALIDATED
}

fn map_capture_error(context: &str, err: windows_core::Error) -> AppError {
    if is_device_lost_error(&err) {
        win_err(ErrorCode::DeviceLost, context, err)
    } else {
        win_err(ErrorCode::AudioPipelineError, context, err)
    }
}

struct ReleaseGuard<'a> {
    capture: &'a IAudioCaptureClient,
    frames: u32,
    released: bool,
}

impl ReleaseGuard<'_> {
    fn release(&mut self) -> windows_core::Result<()> {
        self.released = true;
        unsafe { self.capture.ReleaseBuffer(self.frames) }
    }
}

impl Drop for ReleaseGuard<'_> {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            let _ = unsafe { self.capture.ReleaseBuffer(self.frames) };
        }
    }
}

fn drain_available(
    capture: &IAudioCaptureClient,
    format: &AudioFormat,
    sink: &mut dyn CaptureSink,
    stop: &StopSignal,
    check_stop: bool,
    seq: &mut u64,
    last_seq: &mut u64,
) -> AppResult<DrainOutcome> {
    loop {
        if check_stop && stop.is_triggered() {
            return Ok(DrainOutcome::Stopped);
        }
        let next_size = match unsafe { capture.GetNextPacketSize() } {
            Ok(size) => size,
            Err(err) => {
                if is_device_lost_error(&err) {
                    return Ok(DrainOutcome::DeviceLost);
                }
                return Err(map_capture_error("IAudioCaptureClient::GetNextPacketSize", err));
            }
        };
        if next_size == 0 {
            return Ok(DrainOutcome::Drained);
        }

        let mut data: *mut u8 = std::ptr::null_mut();
        let mut frames: u32 = 0;
        let mut flags: u32 = 0;
        let mut device_pos: u64 = 0;
        let mut qpc_pos: u64 = 0;
        if let Err(err) = unsafe {
            capture.GetBuffer(
                &mut data,
                &mut frames,
                &mut flags,
                Some(&mut device_pos),
                Some(&mut qpc_pos),
            )
        } {
            if is_device_lost_error(&err) {
                return Ok(DrainOutcome::DeviceLost);
            }
            return Err(map_capture_error("IAudioCaptureClient::GetBuffer", err));
        }
        if frames == 0 {
            // Never dereference data or call ReleaseBuffer for an empty packet.
            continue;
        }

        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        let timestamp_error = flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0;
        let mut packet_flags = 0u32;
        if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
            packet_flags |= PACKET_FLAG_DATA_DISCONTINUITY;
        }
        if silent {
            packet_flags |= PACKET_FLAG_SILENT;
        }
        if timestamp_error {
            packet_flags |= PACKET_FLAG_TIMESTAMP_ERROR;
        }
        let bytes: &[u8] = if silent || data.is_null() {
            &[]
        } else {
            let len = frames as usize * usize::from(format.block_align);
            unsafe { std::slice::from_raw_parts(data, len) }
        };

        let mut guard = ReleaseGuard {
            capture,
            frames,
            released: false,
        };
        sink.packet(RawAudioPacket {
            seq: *seq,
            frames,
            device_pos: if timestamp_error { None } else { Some(device_pos) },
            qpc_100ns: if timestamp_error { None } else { Some(qpc_pos) },
            flags: packet_flags,
            bytes,
        });
        *last_seq = *seq;
        *seq += 1;
        match guard.release() {
            Ok(()) => {}
            Err(err) => {
                if is_device_lost_error(&err) {
                    return Ok(DrainOutcome::DeviceLost);
                }
                return Err(map_capture_error(
                    "IAudioCaptureClient::ReleaseBuffer",
                    err,
                ));
            }
        }
    }
}

unsafe fn qpc_now_100ns(freq: i64) -> u64 {
    let mut ticks = 0i64;
    if unsafe { QueryPerformanceCounter(&mut ticks) }.is_err() || freq <= 0 {
        return 0;
    }
    ((i128::from(ticks.max(0)) * 10_000_000) / i128::from(freq)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0;
    use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
    use windows::Win32::System::Threading::WaitForSingleObject;
    use windows::Win32::Foundation::WAIT_OBJECT_0;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn pcw(text: &[u16]) -> PCWSTR {
        PCWSTR(text.as_ptr())
    }

    #[test]
    fn parse_plain_pcm16() {
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 192000,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let parsed = unsafe { parse_mix_format(&fmt) }.unwrap();
        assert_eq!(
            parsed,
            AudioFormat {
                rate: 48000,
                channels: 2,
                channel_mask: 0,
                block_align: 4,
                encoding: AudioEncoding::Pcm16,
                valid_bits: 16,
            }
        );
    }

    #[test]
    fn parse_plain_float32() {
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: 2,
            nSamplesPerSec: 44100,
            nAvgBytesPerSec: 44100 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let parsed = unsafe { parse_mix_format(&fmt) }.unwrap();
        assert_eq!(parsed.encoding, AudioEncoding::Float32);
        assert_eq!(parsed.rate, 44100);
        assert_eq!(parsed.valid_bits, 32);
    }

    fn extensible(
        tag: u16,
        channels: u16,
        rate: u32,
        block_align: u16,
        bits: u16,
        valid_bits: u16,
        mask: u32,
        sub_format: windows_core::GUID,
    ) -> WAVEFORMATEXTENSIBLE {
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: tag,
                nChannels: channels,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * u32::from(block_align),
                nBlockAlign: block_align,
                wBitsPerSample: bits,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: valid_bits,
            },
            dwChannelMask: mask,
            SubFormat: sub_format,
        }
    }

    #[test]
    fn parse_extensible_float_5_1() {
        let ext = extensible(
            WAVE_FORMAT_EXTENSIBLE as u16,
            6,
            48000,
            24,
            32,
            32,
            0x3F,
            KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        );
        let parsed = unsafe { parse_mix_format(&ext.Format) }.unwrap();
        assert_eq!(parsed.encoding, AudioEncoding::Float32);
        assert_eq!(parsed.channels, 6);
        assert_eq!(parsed.channel_mask, 0x3F);
        assert_eq!(parsed.valid_bits, 32);
        assert_eq!(parsed.block_align, 24);
    }

    #[test]
    fn parse_extensible_pcm24_packed() {
        let ext = extensible(
            WAVE_FORMAT_EXTENSIBLE as u16,
            2,
            48000,
            6,
            24,
            24,
            0x3,
            KSDATAFORMAT_SUBTYPE_PCM,
        );
        let parsed = unsafe { parse_mix_format(&ext.Format) }.unwrap();
        assert_eq!(parsed.encoding, AudioEncoding::Pcm24);
        assert_eq!(parsed.valid_bits, 24);
        assert_eq!(parsed.block_align, 6);
    }

    #[test]
    fn parse_extensible_pcm24_in_32() {
        let ext = extensible(
            WAVE_FORMAT_EXTENSIBLE as u16,
            2,
            48000,
            8,
            32,
            24,
            0x3,
            KSDATAFORMAT_SUBTYPE_PCM,
        );
        let parsed = unsafe { parse_mix_format(&ext.Format) }.unwrap();
        assert_eq!(parsed.encoding, AudioEncoding::Pcm24);
        assert_eq!(parsed.valid_bits, 24);
        assert_eq!(parsed.block_align, 8);
    }

    #[test]
    fn parse_rejects_unknown_format() {
        let fmt = WAVEFORMATEX {
            wFormatTag: 0x0002,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 192000,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let err = unsafe { parse_mix_format(&fmt) }.unwrap_err();
        assert_eq!(err.code, ErrorCode::DeviceFormatUnsupported);
    }

    #[test]
    fn parse_rejects_odd_width() {
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 192000,
            nBlockAlign: 4,
            wBitsPerSample: 12,
            cbSize: 0,
        };
        let err = unsafe { parse_mix_format(&fmt) }.unwrap_err();
        assert_eq!(err.code, ErrorCode::DeviceFormatUnsupported);
    }

    fn notifier(is_default_choice: bool, event: &OwnedHandle) -> DeviceNotifier {
        DeviceNotifier {
            is_default_choice,
            endpoint_id_wide: "dev-a".encode_utf16().collect(),
            default_changed: Arc::new(AtomicBool::new(false)),
            device_lost: Arc::new(AtomicBool::new(false)),
            wake_raw: event.0.0 as usize,
        }
    }

    #[test]
    fn default_choice_change_flags_only_other_render_multimedia_endpoint() {
        let event = create_event(false).unwrap();
        let n = notifier(true, &event);
        let same = wide("dev-a");
        let other = wide("dev-b");

        n.handle_default_device_changed(eRender, eMultimedia, &pcw(&same));
        assert!(!n.default_changed.load(Ordering::Acquire));
        assert_eq!(unsafe { WaitForSingleObject(event.0, 0) }, WAIT_TIMEOUT);

        n.handle_default_device_changed(eRender, eMultimedia, &pcw(&other));
        assert!(n.default_changed.load(Ordering::Acquire));
        assert_eq!(unsafe { WaitForSingleObject(event.0, 0) }, WAIT_OBJECT_0);
    }

    #[test]
    fn fixed_endpoint_ignores_default_device_changes() {
        let event = create_event(false).unwrap();
        let n = notifier(false, &event);
        let other = wide("dev-b");
        n.handle_default_device_changed(eRender, eMultimedia, &pcw(&other));
        assert!(!n.default_changed.load(Ordering::Acquire));
        assert!(!n.device_lost.load(Ordering::Acquire));
        assert_eq!(unsafe { WaitForSingleObject(event.0, 0) }, WAIT_TIMEOUT);
    }

    #[test]
    fn unplug_and_disable_flag_only_bound_endpoint() {
        let event = create_event(false).unwrap();
        let n = notifier(true, &event);
        let same = wide("dev-a");
        let other = wide("dev-b");

        n.handle_device_removed(&pcw(&other));
        n.handle_device_state_changed(&pcw(&other), DEVICE_STATE(0));
        assert!(!n.device_lost.load(Ordering::Acquire));

        n.handle_device_state_changed(&pcw(&same), DEVICE_STATE_ACTIVE);
        assert!(!n.device_lost.load(Ordering::Acquire));

        n.handle_device_state_changed(&pcw(&same), DEVICE_STATE(0));
        assert!(n.device_lost.load(Ordering::Acquire));
        assert_eq!(unsafe { WaitForSingleObject(event.0, 0) }, WAIT_OBJECT_0);
    }

    #[test]
    fn removed_flags_bound_endpoint() {
        let event = create_event(false).unwrap();
        let n = notifier(true, &event);
        n.handle_device_removed(&pcw(&wide("dev-a")));
        assert!(n.device_lost.load(Ordering::Acquire));
        assert_eq!(unsafe { WaitForSingleObject(event.0, 0) }, WAIT_OBJECT_0);
    }

    #[test]
    fn com_guard_rejects_non_mta_thread() {
        std::thread::spawn(|| {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            assert!(hr.is_ok(), "STA init failed: {hr:?}");
            let err = match ComGuard::init() {
                Ok(_) => panic!("MTA init must fail on an STA thread"),
                Err(err) => err,
            };
            assert_eq!(err.code, ErrorCode::ComInitFailed);
            let again = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            assert_eq!(again.0, 1, "STA must remain initialized with S_FALSE");
            unsafe {
                CoUninitialize();
                CoUninitialize();
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn com_guard_balances_s_false_initialization() {
        std::thread::spawn(|| {
            let first = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            assert_eq!(first.0, 0);
            {
                let guard = ComGuard::init().unwrap();
                drop(guard);
            }
            let probe = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            assert!(probe.is_ok());
            assert_eq!(probe.0, 1, "S_FALSE expected while reference is still live");
            unsafe {
                CoUninitialize();
                CoUninitialize();
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn qpc_conversion_uses_100ns_units() {
        assert_eq!(unsafe { qpc_now_100ns(10_000_000) } > 0, true);
        assert_eq!(unsafe { qpc_now_100ns(0) }, 0);
    }

    #[test]
    #[ignore = "requires a Windows render endpoint; run manually"]
    fn wasapi_m0_smoke() {
        let devices = list_render_devices().expect("list render devices");
        println!("devices: {devices:#?}");
        let mut source = WasapiLoopbackSource::new();
        let opened = source
            .open(&DeviceChoice::DefaultMultimedia)
            .expect("open default loopback");
        println!("opened: {opened:#?}");
        assert!(opened.is_default_choice);

        struct Sink {
            packets: u64,
            frames: u64,
        }
        impl CaptureSink for Sink {
            fn packet(&mut self, packet: RawAudioPacket<'_>) {
                self.packets += 1;
                self.frames += u64::from(packet.frames);
            }
            fn heartbeat(&mut self, _now: u64, _seq: u64) {}
            fn device_event(&mut self, _reason: CaptureEndReason, _message: &str) {}
        }

        let stop = StopSignal::new();
        let stopper = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            stopper.trigger();
        });
        let mut sink = Sink { packets: 0, frames: 0 };
        let reason = source.run(&mut sink, &stop).expect("loopback run");
        assert_eq!(reason, CaptureEndReason::Stopped);
        assert!(sink.packets > 0, "expected packets while playing audio");
    }

    #[test]
    #[ignore = "requires a Windows audio device; open/close only"]
    fn wasapi_m0_open_close_without_audio() {
        let mut source = WasapiLoopbackSource::new();
        let opened = source
            .open(&DeviceChoice::DefaultMultimedia)
            .expect("open default loopback");
        let stop = StopSignal::new();
        let mut sink = NullSink;
        let reason = source.run(&mut sink, &stop).expect("run silent loopback");
        assert_eq!(reason, CaptureEndReason::Stopped);
        assert_eq!(opened.format.channels > 0, true);
    }

    struct NullSink;
    impl CaptureSink for NullSink {
        fn packet(&mut self, _packet: RawAudioPacket<'_>) {}
        fn heartbeat(&mut self, _now: u64, _seq: u64) {}
        fn device_event(&mut self, _reason: CaptureEndReason, _message: &str) {}
    }
}
