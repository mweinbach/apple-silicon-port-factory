//! Host audio backends behind the WASAPI objects.
//!
//! * **CoreAudio** (macOS): endpoints = HAL output devices
//!   (`AudioObjectGetPropertyData`). Each initialized `IAudioClient` gets one
//!   output unit — `kAudioUnitSubType_DefaultOutput` for the default endpoint
//!   (follows system default-device switches by itself) or
//!   `kAudioUnitSubType_HALOutput` bound to a specific device — pulling
//!   interleaved float32 from the client's lock-free [`Ring`] in its render
//!   callback. The unit's input-scope format is the *client* format; AUHAL's
//!   converter resamples / maps channels to whatever the device runs.
//! * **Null**: a virtual 48 kHz stereo endpoint consumed in real time by a
//!   clock thread. Used when there is no output device, in tests, or with
//!   `AW2_AUDIO_BACKEND=null`.
//!
//! Threading rules (docs/design/ADVICE_M2_A1.md §2.1, Track 1 §1.1 rule 5):
//! * every CoreAudio/AudioToolbox/CoreFoundation call runs on one host
//!   "aw2-coreaudio" control thread ([`ca_sync`]), never on a Win32 thread —
//!   Win32 threads alias pthread TSD slots 6/11/12 with TEB/TLS/PEB;
//! * the render callback (CoreAudio IO thread) only touches atomics and the
//!   ring and signals a mach semaphore; a per-stream host "pump" thread turns
//!   that into `Event::set` on the client's Win32 event (`Event::set` takes the
//!   global wait lock, which must never be taken on the IO thread, and needs no
//!   TEB);
//! * no guest code ever runs on CoreAudio or helper threads;
//! * device-change listeners (device list, default output, per-device alive)
//!   run on the HAL's notification thread and only call the registered `fn()`
//!   (which posts to [`super::devnotify`]'s Win32 dispatcher thread).

use super::ring::Ring;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

/// One host output device as seen by the endpoint layer.
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    /// `AudioDeviceID` (0 = null device).
    pub id: u32,
    /// Stable unique id (CoreAudio device UID or `"aw2-null"`).
    pub uid: String,
    pub name: String,
    /// Nominal device rate.
    pub rate: u32,
    /// Output channels (sum over output streams).
    pub channels: u32,
    /// Current HAL IO buffer size, frames.
    pub io_frames: u32,
    /// Device latency + safety offset + IO buffer, frames.
    pub latency_frames: u32,
    /// Headphones / Bluetooth (PKEY_AudioEndpoint_FormFactor).
    pub headphones: bool,
    /// System default output at enumeration time.
    pub is_default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    CoreAudio,
    Null,
}

static FORCED: Mutex<Option<Backend>> = Mutex::new(None);
#[cfg(test)]
static FORCED_OUTPUT_DEVICES: Mutex<Option<Vec<DeviceInfo>>> = Mutex::new(None);
#[cfg(test)]
static FORCED_INPUT_DEVICES: Mutex<Option<Vec<DeviceInfo>>> = Mutex::new(None);

/// Force a backend (tests). `None` = automatic.
pub fn force_backend(b: Option<Backend>) {
    *FORCED.lock().unwrap() = b;
}

/// Override the enumerated output device list (tests only). `None` = automatic.
#[cfg(test)]
pub fn force_output_devices(devs: Option<Vec<DeviceInfo>>) {
    debug_assert!(
        super::audio_test_lock_held(),
        "audio::backend::force_output_devices called without audio::audio_test_lock()"
    );
    *FORCED_OUTPUT_DEVICES.lock().unwrap() = devs;
}

/// Override the enumerated capture/input device list (tests only). `None` = automatic.
#[cfg(test)]
pub fn force_input_devices(devs: Option<Vec<DeviceInfo>>) {
    debug_assert!(
        super::audio_test_lock_held(),
        "audio::backend::force_input_devices called without audio::audio_test_lock()"
    );
    *FORCED_INPUT_DEVICES.lock().unwrap() = devs;
}

fn parse_backend_value(val: Option<&str>) -> Option<Backend> {
    let s = val?.trim();
    if s.eq_ignore_ascii_case("null") {
        Some(Backend::Null)
    } else if s.eq_ignore_ascii_case("coreaudio") {
        Some(Backend::CoreAudio)
    } else {
        None
    }
}

fn resolve_env_backend(port_val: Option<&str>, legacy_val: Option<&str>) -> Option<Backend> {
    let chosen = port_val
        .filter(|s| !s.trim().is_empty())
        .or_else(|| legacy_val.filter(|s| !s.trim().is_empty()));
    parse_backend_value(chosen)
}

fn resolve_use_null_in_headless(
    port_backend: Option<&str>,
    legacy_backend: Option<&str>,
    port_headless: Option<&str>,
    legacy_headless: Option<&str>,
) -> bool {
    if let Some(b) = resolve_env_backend(port_backend, legacy_backend) {
        return b == Backend::Null;
    }
    port_headless.is_some_and(|v| v.trim() == "1")
        || legacy_headless.is_some_and(|v| v.trim() == "1")
}

/// Explicit backend requested via `PORT_AUDIO_BACKEND` (legacy alias `AW2_AUDIO_BACKEND`).
pub(crate) fn env_backend() -> Option<Backend> {
    let port_val = std::env::var("PORT_AUDIO_BACKEND").ok();
    let legacy_val = std::env::var("AW2_AUDIO_BACKEND").ok();
    resolve_env_backend(port_val.as_deref(), legacy_val.as_deref())
}

/// Whether middleware/spatial audio sinks (XAudio2, Spatial Audio, Bink2) should
/// route to the null output device instead of opening host CoreAudio hardware.
///
/// An explicit `PORT_AUDIO_BACKEND` / `AW2_AUDIO_BACKEND` override takes precedence
/// over `PORT_HEADLESS` / `AW2_HEADLESS`:
/// - `coreaudio` forces real CoreAudio output even in headless runs;
/// - `null` forces null output even in non-headless runs.
pub(crate) fn use_null_in_headless_mode() -> bool {
    let port_backend = std::env::var("PORT_AUDIO_BACKEND").ok();
    let legacy_backend = std::env::var("AW2_AUDIO_BACKEND").ok();
    let port_headless = std::env::var("PORT_HEADLESS").ok();
    let legacy_headless = std::env::var("AW2_HEADLESS").ok();
    resolve_use_null_in_headless(
        port_backend.as_deref(),
        legacy_backend.as_deref(),
        port_headless.as_deref(),
        legacy_headless.as_deref(),
    )
}

pub fn backend() -> Backend {
    if let Some(b) = *FORCED.lock().unwrap() {
        return b;
    }
    match env_backend() {
        Some(Backend::Null) => Backend::Null,
        Some(Backend::CoreAudio) | None if cfg!(any(target_os = "macos", target_os = "ios")) => {
            Backend::CoreAudio
        }
        _ => Backend::Null,
    }
}

pub fn null_device() -> DeviceInfo {
    DeviceInfo {
        id: 0,
        uid: "aw2-null".into(),
        name: "AW2 Null Output".into(),
        rate: 48000,
        channels: 2,
        io_frames: 512,
        latency_frames: 0,
        headphones: false,
        is_default: true,
    }
}

/// Fallback capture device when running headless, on the null backend, or when
/// no host CoreAudio input device is available.
pub fn null_capture_device() -> DeviceInfo {
    DeviceInfo {
        id: 0,
        uid: "port-null-capture".into(),
        name: "Default Microphone".into(),
        rate: 48000,
        channels: 2,
        io_frames: 512,
        latency_frames: 0,
        headphones: false,
        is_default: true,
    }
}

/// Synthetic 4-channel USB DualSense audio-haptics endpoint (`slot` = 0-based
/// USB DualSense index) used for tests and deterministic container pairing.
pub fn dualsense_usb_device(slot: u32) -> DeviceInfo {
    DeviceInfo {
        id: 0,
        uid: format!("dualsense-usb-audio-{slot}"),
        name: "Wireless Controller (DualSense USB)".into(),
        rate: 48000,
        channels: 4,
        io_frames: 512,
        latency_frames: 0,
        headphones: false,
        is_default: false,
    }
}

/// Output devices (default first). Falls back to the null device if the host
/// has none (or the backend is forced to null).
///
/// `AW2_AUDIO_DEVICE=<name substring | UID>` makes the first matching device
/// the default endpoint (bound explicitly via HALOutput, so it does not follow
/// system default-device changes). No match: logged, system default kept.
pub fn output_devices() -> Vec<DeviceInfo> {
    enumerate_output_devices(true).unwrap_or_else(|_| vec![null_device()])
}

/// Enumerate output endpoints without activating or reconfiguring the iOS
/// audio session. Keep the selected device and null-backend policy unchanged.
pub fn output_devices_preserving_session() -> Result<Vec<DeviceInfo>, String> {
    enumerate_output_devices(false)
}

fn enumerate_output_devices(_configure_session: bool) -> Result<Vec<DeviceInfo>, String> {
    #[cfg(test)]
    if let Some(devs) = FORCED_OUTPUT_DEVICES.lock().unwrap().clone() {
        return Ok(devs);
    }
    let mut v = match backend() {
        #[cfg(target_os = "macos")]
        Backend::CoreAudio => ca_sync(ca::output_devices),
        #[cfg(target_os = "ios")]
        Backend::CoreAudio => ca_sync(move || ca::output_devices(_configure_session))?,
        _ => Vec::new(),
    };
    let want_device = std::env::var("PORT_AUDIO_DEVICE")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("AW2_AUDIO_DEVICE").ok().filter(|s| !s.is_empty()));
    if let Some(want) = want_device {
        if !v.is_empty() {
            select_device(&mut v, &want);
        }
    }
    if v.is_empty() {
        v.push(null_device());
    }
    Ok(v)
}

/// Capture / input devices (default first). Queries CoreAudio default input
/// metadata read-only via `AudioObjectGetPropertyData` (never opens a capture
/// stream or triggers macOS microphone TCC prompts), falling back cleanly to
/// `"Default Microphone"` when headless, forced null, or unavailable.
pub fn input_devices() -> Vec<DeviceInfo> {
    #[cfg(test)]
    if let Some(devs) = FORCED_INPUT_DEVICES.lock().unwrap().clone() {
        return devs;
    }
    let headless = std::env::var("PORT_HEADLESS").is_ok_and(|v| v == "1")
        || std::env::var("AW2_HEADLESS").is_ok_and(|v| v == "1");
    let mut v = if headless {
        Vec::new()
    } else {
        match backend() {
            #[cfg(target_os = "macos")]
            Backend::CoreAudio => ca_sync(ca::input_devices),
            _ => Vec::new(),
        }
    };
    if v.is_empty() {
        v.push(null_capture_device());
    }
    v
}

/// Move the device matching `want` (exact UID, else case-insensitive name
/// substring) to the front as the only default.
pub fn select_device(v: &mut Vec<DeviceInfo>, want: &str) -> bool {
    let lw = want.to_lowercase();
    let pos = v.iter().position(|d| d.uid == want).or_else(|| v.iter().position(|d| d.name.to_lowercase().contains(&lw)));
    match pos {
        Some(i) => {
            let mut d = v.remove(i);
            let was_default = d.is_default;
            for o in v.iter_mut() {
                o.is_default = false;
            }
            // Keep DefaultOutput (follows switches) only if it already was the system default.
            d.is_default = was_default;
            log::info!(target: "audio", "AW2_AUDIO_DEVICE={want:?}: using '{}' ({})", d.name, d.uid);
            v.insert(0, d);
            true
        }
        None => {
            let names: Vec<&str> = v.iter().map(|d| d.name.as_str()).collect();
            log::warn!(target: "audio", "AW2_AUDIO_DEVICE={want:?} matches no output device (have {names:?}); keeping the system default");
            false
        }
    }
}

// ---------------------------------------------------------------------------
// CoreAudio control thread
// ---------------------------------------------------------------------------

type Job = Box<dyn FnOnce() + Send>;

thread_local! {
    static IN_CA_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Query CoreAudio HAL device master scalar volume `[0.0, 1.0]` when using the
/// CoreAudio backend on macOS (returns `None` on null/virtual/iOS devices).
pub fn device_volume_scalar(dev: &DeviceInfo, is_capture: bool) -> Option<f32> {
    if dev.id == 0 || backend() != Backend::CoreAudio {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let id = dev.id;
        ca_sync(move || ca::device_volume_scalar(id, is_capture))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = is_capture;
        None
    }
}

pub fn set_device_volume_scalar(dev: &DeviceInfo, is_capture: bool, scalar: f32) -> bool {
    if dev.id == 0 || backend() != Backend::CoreAudio {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        let id = dev.id;
        ca_sync(move || ca::set_device_volume_scalar(id, is_capture, scalar))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (is_capture, scalar);
        false
    }
}

pub fn device_channel_volume_scalar(dev: &DeviceInfo, is_capture: bool, channel: u32) -> Option<f32> {
    if dev.id == 0 || backend() != Backend::CoreAudio {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let id = dev.id;
        ca_sync(move || ca::device_channel_volume_scalar(id, is_capture, channel))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (is_capture, channel);
        None
    }
}

pub fn set_device_channel_volume_scalar(dev: &DeviceInfo, is_capture: bool, channel: u32, scalar: f32) -> bool {
    if dev.id == 0 || backend() != Backend::CoreAudio {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        let id = dev.id;
        ca_sync(move || ca::set_device_channel_volume_scalar(id, is_capture, channel, scalar))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (is_capture, channel, scalar);
        false
    }
}

pub fn device_mute(dev: &DeviceInfo, is_capture: bool) -> Option<bool> {
    if dev.id == 0 || backend() != Backend::CoreAudio {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let id = dev.id;
        ca_sync(move || ca::device_mute(id, is_capture))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = is_capture;
        None
    }
}

pub fn set_device_mute(dev: &DeviceInfo, is_capture: bool, mute: bool) -> bool {
    if dev.id == 0 || backend() != Backend::CoreAudio {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        let id = dev.id;
        ca_sync(move || ca::set_device_mute(id, is_capture, mute))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (is_capture, mute);
        false
    }
}

pub fn device_volume_range_db(dev: &DeviceInfo, is_capture: bool) -> Option<(f32, f32)> {
    if dev.id == 0 || backend() != Backend::CoreAudio {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let id = dev.id;
        ca_sync(move || ca::device_volume_range_db(id, is_capture))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = is_capture;
        None
    }
}

/// Query whether the endpoint's CoreAudio HAL device actually supports writable hardware
/// `(volume, mute)` controls. Returns `(false, false)` for Null/iOS/software-only endpoints.
pub fn device_hardware_volume_support(dev: &DeviceInfo, is_capture: bool, channels: u32) -> (bool, bool) {
    if dev.id == 0 || backend() != Backend::CoreAudio {
        return (false, false);
    }
    #[cfg(target_os = "macos")]
    {
        let id = dev.id;
        ca_sync(move || ca::device_hardware_volume_support(id, is_capture, channels))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (is_capture, channels);
        (false, false)
    }
}

/// Real-time safe channel-layout converter + linear resampler for loopback audio.
/// Converts interleaved float32 input `(src_rate, src_channels)` into `(dst_rate, dst_channels)`
/// using preallocated buffers so the CoreAudio IOProc never allocates on the realtime thread.
pub(crate) struct TapFormatConverter {
    src_rate: u32,
    src_channels: usize,
    dst_rate: u32,
    dst_channels: usize,
    /// Preallocated scratch buffer for channel-converted frames (`src_rate`, `dst_channels`).
    ch_buf: Vec<f32>,
    /// Preallocated scratch buffer for resampled output frames (`dst_rate`, `dst_channels`).
    out_buf: Vec<f32>,
    /// Exact rational input-frame cursor numerator in units of `1 / dst_rate` input frames
    /// (zero floating-point drift across arbitrary stream durations).
    phase_num: u64,
    /// Last channel-converted frame from the previous callback (for interpolation across boundaries).
    prev_frame: [f32; 8],
    has_prev: bool,
}

impl TapFormatConverter {
    pub(crate) fn new(src_rate: u32, src_channels: u32, dst_rate: u32, dst_channels: u32) -> Self {
        let sc = src_channels.clamp(1, 8) as usize;
        let dc = dst_channels.clamp(1, 8) as usize;
        Self {
            src_rate: src_rate.max(1),
            src_channels: sc,
            dst_rate: dst_rate.max(1),
            dst_channels: dc,
            ch_buf: Vec::with_capacity(4096 * dc),
            out_buf: Vec::with_capacity(8192 * dc),
            phase_num: 0,
            prev_frame: [0.0; 8],
            has_prev: false,
        }
    }

    #[inline]
    pub(crate) fn matches_src(&self, src_rate: u32, src_channels: u32) -> bool {
        self.src_rate == src_rate.max(1) && self.src_channels == src_channels.clamp(1, 8) as usize
    }

    #[inline]
    pub(crate) fn is_passthrough(&self) -> bool {
        self.src_rate == self.dst_rate && self.src_channels == self.dst_channels
    }

    /// Convert interleaved float32 input samples and return a slice of interleaved float32 output
    /// samples in `(dst_rate, dst_channels)`.
    pub(crate) fn convert<'a>(&'a mut self, input: &'a [f32]) -> &'a [f32] {
        if self.is_passthrough() {
            return input;
        }
        let sc = self.src_channels;
        let dc = self.dst_channels;
        let in_frames = input.len() / sc;
        if in_frames == 0 {
            return &[];
        }

        // Step 1: Channel conversion (src_channels -> dst_channels).
        let ch_src: &[f32] = if sc == dc {
            &input[..in_frames * sc]
        } else {
            self.ch_buf.clear();
            let cap_frames = self.ch_buf.capacity() / dc;
            let frames = in_frames.min(cap_frames);
            for f in 0..frames {
                let base = f * sc;
                if dc == 1 {
                    let mut sum = 0.0f32;
                    for c in 0..sc {
                        sum += input[base + c];
                    }
                    self.ch_buf.push(sum / sc as f32);
                } else if sc == 1 {
                    let s = input[base];
                    for c in 0..dc {
                        self.ch_buf.push(if c < 2 { s } else { 0.0 });
                    }
                } else {
                    for c in 0..dc {
                        self.ch_buf.push(if c < sc { input[base + c] } else { 0.0 });
                    }
                }
            }
            &self.ch_buf
        };

        if self.src_rate == self.dst_rate {
            return ch_src;
        }

        // Step 2: Exact-ratio linear resampling (src_rate -> dst_rate) without per-frame
        // division or heap allocation on the realtime thread.
        let src_frames = ch_src.len() / dc;
        if src_frames == 0 {
            return &[];
        }
        let sr = self.src_rate as u64;
        let dr = self.dst_rate as u64;
        let inv_dr = 1.0f32 / self.dst_rate as f32;
        let step_whole = (sr / dr) as usize;
        let step_rem = sr % dr;
        self.out_buf.clear();
        if !self.has_prev {
            for c in 0..dc {
                self.prev_frame[c] = ch_src[c];
            }
            self.has_prev = true;
        }

        let mut idx = (self.phase_num / dr) as usize;
        let mut rem = self.phase_num % dr;
        let out_cap = self.out_buf.capacity();
        while idx < src_frames && self.out_buf.len() + dc <= out_cap {
            let frac = rem as f32 * inv_dr;
            let s1_base = idx * dc;
            for c in 0..dc {
                let s0 = if idx == 0 {
                    self.prev_frame[c]
                } else {
                    ch_src[s1_base - dc + c]
                };
                let s1 = ch_src[s1_base + c];
                self.out_buf.push(s0 + (s1 - s0) * frac);
            }
            idx += step_whole;
            rem += step_rem;
            if rem >= dr {
                rem -= dr;
                idx += 1;
            }
        }
        if idx < src_frames {
            let need = (src_frames - idx) as u128 * dr as u128 - rem as u128;
            let steps = need.div_ceil(sr as u128);
            self.phase_num = (steps * sr as u128 - need) as u64;
        } else {
            self.phase_num = (idx - src_frames) as u64 * dr + rem;
        }
        let last_base = (src_frames - 1) * dc;
        for c in 0..dc {
            self.prev_frame[c] = ch_src[last_base + c];
        }
        &self.out_buf
    }
}

/// Optional live macOS 14.2+ CoreAudio Process Tap for system loopback capture.
pub struct LoopbackTap {
    #[cfg(target_os = "macos")]
    tap: Option<ca::ProcessTap>,
}

impl LoopbackTap {
    /// Attempt to open a macOS 14.2+ CoreAudio process tap feeding `ring` in `(target_rate, target_channels)`.
    /// Returns `None` when headless, on the Null backend, on iOS, on macOS < 14.2,
    /// or when audio-capture TCC permission is not granted (caller falls back to
    /// in-process WASAPI render loopback).
    pub fn try_open(dev: &DeviceInfo, ring: Arc<Ring>, target_rate: u32, target_channels: u32) -> Option<Self> {
        let headless = std::env::var("PORT_HEADLESS").is_ok_and(|v| v == "1")
            || std::env::var("AW2_HEADLESS").is_ok_and(|v| v == "1");
        if headless || dev.id == 0 || backend() != Backend::CoreAudio {
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            let uid = dev.uid.clone();
            match ca_sync(move || ca::ProcessTap::open(ring, Some(&uid), target_rate, target_channels)) {
                Ok(tap) => {
                    log::info!(target: "audio", "CoreAudio ProcessTap opened for loopback capture on '{}'", dev.name);
                    Some(Self { tap: Some(tap) })
                }
                Err(e) => {
                    log::debug!(target: "audio", "CoreAudio ProcessTap unavailable ({e}); using in-process WASAPI render loopback");
                    None
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (ring, target_rate, target_channels);
            None
        }
    }
}

impl Drop for LoopbackTap {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(t) = self.tap.take() {
            ca_sync(move || drop(t));
        }
    }
}

/// Run `f` on the dedicated host thread that owns all CoreAudio calls and wait
/// for its result. If already running on the CoreAudio control thread, runs
/// inline to prevent self-deadlock.
pub fn ca_sync<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    if IN_CA_THREAD.with(|c| c.get()) {
        return f();
    }
    // Shadow probe children: the worker thread is gone after fork (g3br: Wwise device
    // enumeration in a run crashed in libdispatch).
    crate::shadow::guard_host("coreaudio");
    static TX: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("aw2-coreaudio".into())
            .spawn(move || {
                IN_CA_THREAD.with(|c| c.set(true));
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .expect("spawn aw2-coreaudio thread");
        Mutex::new(tx)
    });
    let (rtx, rrx) = mpsc::sync_channel::<R>(1);
    let job: Job = Box::new(move || {
        let _ = rtx.send(f());
    });
    tx.lock().unwrap().send(job).expect("aw2-coreaudio thread is gone");
    rrx.recv().expect("aw2-coreaudio job panicked")
}

// ---------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------

/// Playback-side loopback feed attached to render/spatial `StreamShared` instances.
///
/// The playback consumer (CoreAudio RT callback or Null clock thread) feeds samples
/// strictly as playback consumes them from `StreamShared::ring`, ensuring unstarted
/// prefill or reset audio never leaks into fallback loopback capture.
pub struct LoopbackFeed {
    pub ep_id: String,
    pub source_id: u64,
    pub rate: u32,
    pub channels: u16,
    /// Lock-free SPSC ring filled by the realtime CoreAudio IO thread and drained by
    /// the non-RT `wwise-audio-pump` thread into `push_loopback_frames`.
    pub ring: Ring,
    /// True when `OutputStream::open` attached this feed automatically for a native
    /// middleware stream (`StreamShared::new`), so `StreamControl::start`/`stop` and
    /// `OutputStream::drop` drive its fallback loopback source registration lifecycle.
    pub(super) managed_by_stream: bool,
}

/// Lock-free per-channel stream gain state (`IAudioStreamVolume`), safe to read from
/// the realtime CoreAudio render callback without acquiring any mutex.
pub struct StreamChannelGain {
    count: AtomicU32,
    levels: [AtomicU32; 8],
}

impl StreamChannelGain {
    pub fn new(channels: usize) -> Arc<Self> {
        Arc::new(Self {
            count: AtomicU32::new(channels.clamp(1, 8) as u32),
            levels: std::array::from_fn(|_| AtomicU32::new(1.0f32.to_bits())),
        })
    }

    pub fn resize(&self, channels: usize) {
        let new_n = channels.clamp(1, 8);
        let old_n = self.count.swap(new_n as u32, Ordering::AcqRel) as usize;
        for slot in self.levels.iter().take(new_n).skip(old_n) {
            slot.store(1.0f32.to_bits(), Ordering::Release);
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.count.load(Ordering::Acquire) as usize
    }

    #[inline]
    pub fn get(&self, idx: usize) -> Option<f32> {
        if idx >= self.len() {
            return None;
        }
        Some(f32::from_bits(self.levels[idx].load(Ordering::Acquire)))
    }

    #[inline]
    pub fn set(&self, idx: usize, level: f32) -> bool {
        if idx >= self.len() {
            return false;
        }
        self.levels[idx].store(level.to_bits(), Ordering::Release);
        true
    }

    pub fn snapshot(&self) -> [f32; 8] {
        let mut out = [1.0f32; 8];
        let n = self.len().min(8);
        for (dst, src) in out.iter_mut().zip(self.levels.iter()).take(n) {
            *dst = f32::from_bits(src.load(Ordering::Acquire));
        }
        out
    }

    pub fn set_all(&self, vals: &[f32]) -> bool {
        let n = self.len();
        if vals.len() != n {
            return false;
        }
        for (dst, &v) in self.levels.iter().zip(vals.iter()).take(n) {
            dst.store(v.to_bits(), Ordering::Release);
        }
        true
    }
}

/// Lock-free playback gain chain evaluated at consumption time (CoreAudio RT callback and
/// Null clock thread) so `ISimpleAudioVolume`, `IAudioStreamVolume`, and software
/// `IAudioEndpointVolume` changes apply immediately to already-queued audio.
pub(super) struct PlaybackGain {
    session: Arc<super::mmdevapi::SessionState>,
    stream_ch: Arc<StreamChannelGain>,
    /// `true` when stream channels map 1:1 to ring channels; `false` when a pre-ring channel
    /// matrix already applied per-client-channel `stream_ch` gains before downmixing.
    apply_stream_ch: bool,
    ep_sw: Arc<super::mmdevapi::EndpointSwAtomic>,
}

impl PlaybackGain {
    pub(super) fn new(
        session: Arc<super::mmdevapi::SessionState>,
        stream_ch: Arc<StreamChannelGain>,
        apply_stream_ch: bool,
        ep_sw: Arc<super::mmdevapi::EndpointSwAtomic>,
    ) -> Self {
        Self {
            session,
            stream_ch,
            apply_stream_ch,
            ep_sw,
        }
    }

    /// Apply live session, stream-channel, and software endpoint gains in-place.
    /// Returns `true` when session/endpoint mute completely silences the buffer.
    #[inline]
    pub(super) fn apply(&self, samples: &mut [f32], channels: usize) -> bool {
        if self.ep_sw.sw_muted.load(Ordering::Acquire) {
            samples.fill(0.0);
            return true;
        }
        let master = self.session.effective_gain();
        if master == 0.0 {
            samples.fill(0.0);
            return true;
        }
        let ch = channels.max(1);
        let n = ch.min(8);
        let mut eff = [master; 8];
        let mut unity = (master - 1.0).abs() <= 1e-6;
        for c in 0..n {
            let mut g = master * f32::from_bits(self.ep_sw.sw_channels[c].load(Ordering::Acquire));
            if self.apply_stream_ch {
                g *= f32::from_bits(self.stream_ch.levels[c].load(Ordering::Acquire));
            }
            eff[c] = g;
            if (g - 1.0).abs() > 1e-6 {
                unity = false;
            }
        }
        if unity {
            return false;
        }
        for frame in samples.chunks_exact_mut(ch) {
            for (c, sample) in frame.iter_mut().enumerate() {
                let g = if c < 8 { eff[c] } else { master };
                *sample *= g;
            }
        }
        false
    }
}

/// State shared between the client, the IO callback and the pump thread.
pub struct StreamShared {
    pub ring: Ring,
    loopback: OnceLock<LoopbackFeed>,
    pub(super) gain: Option<PlaybackGain>,
    /// Endpoint software volume/mute handle attached by `OutputStream::open` for streams
    /// constructed without WASAPI session controls (DirectSound, XAudio2, FMOD, OpenAL, Bink).
    ep_sw: OnceLock<Arc<super::mmdevapi::EndpointSwAtomic>>,
    pub started: AtomicBool,
    /// Monotonic total frames rendered by the output backend while started (including
    /// zero-filled underrun periods), in the stream's sample rate.
    pub rendered_frames: AtomicU64,
    pub underrun_frames: AtomicU64,
    pub callbacks: AtomicU64,
    /// Largest slice the device pulled in one callback.
    pub max_slice: AtomicU64,
    /// Event signalled once per device IO cycle while started.
    pub event: Mutex<Option<Arc<crate::handles::Event>>>,
    /// Monotonic generation bumped on every `set_event`, allowing `wwise-audio-pump`
    /// to cache `Option<Arc<Event>>` lock-free across steady-state callbacks.
    event_gen: AtomicU64,
    /// Fast lock-free check for whether `SetEventHandle` has installed an event.
    pub has_event: AtomicBool,
    /// The endpoint went away (device removed / dead / format changed):
    /// every client call fails with AUDCLNT_E_DEVICE_INVALIDATED from now on.
    pub invalid: AtomicBool,
    /// Client-visible WASAPI buffer capacity (`GetBufferSize`) for render streams,
    /// or `0` for non-WASAPI streams. If CoreAudio's callback slice ever exceeds
    /// this value (e.g. macOS display sleep expanding the HAL slice to 4096 frames),
    /// `consumed()` invalidates the stream so the client re-initializes cleanly
    /// with a buffer sized for the larger hardware slice instead of permanently underrunning.
    pub advertised_buffer_frames: AtomicU32,
    /// Non-zero once CoreAudio delivered a slice exceeding `advertised_buffer_frames`;
    /// consumed by `wwise-audio-pump` to emit a one-shot warning outside the RT callback.
    slice_exceeded_buffer: AtomicU32,
    sema: Semaphore,
    quit: AtomicBool,
    /// Stream sample rate (set when opened) for diagnostic time conversions.
    pub diag_rate: AtomicU32,
    pub diag_stream_id: u32,
    /// Lock-free realtime-safe diagnostic counters (zero locks/allocs on IOProc).
    pub diag: StreamDiag,
}

/// Lock-free diagnostic telemetry for audio callback / pump / WASAPI client timing.
pub struct StreamDiag {
    pub last_cb_ns: AtomicU64,
    pub last_cb_gap_ns: AtomicU64,
    pub max_cb_gap_ns: AtomicU64,
    pub max_cb_dur_ns: AtomicU64,
    pub last_want: AtomicU32,
    pub last_got: AtomicU32,
    pub last_ring_before: AtomicU32,
    pub last_ring_after: AtomicU32,
    pub min_ring_win: AtomicU32,
    pub underrun_cbs: AtomicU64,
    pub consec_underrun_cbs: AtomicU32,
    pub underrun_start_ns: AtomicU64,
    pub underrun_ep_frames: AtomicU64,
    pub underrun_ep_max_slice: AtomicU32,
    pub last_sema_ns: AtomicU64,
    pub sema_signals: AtomicU64,
    pub pump_wakes: AtomicU64,
    pub pump_max_lat_ns: AtomicU64,
    pub pump_gt_5ms: AtomicU64,
    pub pump_gt_15ms: AtomicU64,
    pub pump_port: AtomicU32,
    pub event_sets: AtomicU64,
    pub event_already_sig: AtomicU64,
    pub last_pad_ns: AtomicU64,
    pub last_getbuf_ns: AtomicU64,
    pub last_submit_ns: AtomicU64,
    pub max_submit_gap_ns: AtomicU64,
    pub max_hold_ns: AtomicU64,
    pub pad_calls: AtomicU64,
    pub getbuf_calls: AtomicU64,
    pub submit_calls: AtomicU64,
    pub submit_silent_calls: AtomicU64,
    pub submit_zero_pcm_calls: AtomicU64,
    pub submit_nonzero_calls: AtomicU64,
    pub win_peak_bits: AtomicU32,
    pub pcm_silence_episodes: AtomicU32,
    pub getbuf_too_large: AtomicU64,
    pub last_reported_pad: AtomicU32,
    pub client_tid: AtomicU32,
    pub client_port: AtomicU32,
    pub starts: AtomicU32,
    pub stops: AtomicU32,
}

impl StreamDiag {
    fn new() -> Self {
        Self {
            last_cb_ns: AtomicU64::new(0),
            last_cb_gap_ns: AtomicU64::new(0),
            max_cb_gap_ns: AtomicU64::new(0),
            max_cb_dur_ns: AtomicU64::new(0),
            last_want: AtomicU32::new(0),
            last_got: AtomicU32::new(0),
            last_ring_before: AtomicU32::new(0),
            last_ring_after: AtomicU32::new(0),
            min_ring_win: AtomicU32::new(u32::MAX),
            underrun_cbs: AtomicU64::new(0),
            consec_underrun_cbs: AtomicU32::new(0),
            underrun_start_ns: AtomicU64::new(0),
            underrun_ep_frames: AtomicU64::new(0),
            underrun_ep_max_slice: AtomicU32::new(0),
            last_sema_ns: AtomicU64::new(0),
            sema_signals: AtomicU64::new(0),
            pump_wakes: AtomicU64::new(0),
            pump_max_lat_ns: AtomicU64::new(0),
            pump_gt_5ms: AtomicU64::new(0),
            pump_gt_15ms: AtomicU64::new(0),
            pump_port: AtomicU32::new(0),
            event_sets: AtomicU64::new(0),
            event_already_sig: AtomicU64::new(0),
            last_pad_ns: AtomicU64::new(0),
            last_getbuf_ns: AtomicU64::new(0),
            last_submit_ns: AtomicU64::new(0),
            max_submit_gap_ns: AtomicU64::new(0),
            max_hold_ns: AtomicU64::new(0),
            pad_calls: AtomicU64::new(0),
            getbuf_calls: AtomicU64::new(0),
            submit_calls: AtomicU64::new(0),
            submit_silent_calls: AtomicU64::new(0),
            submit_zero_pcm_calls: AtomicU64::new(0),
            submit_nonzero_calls: AtomicU64::new(0),
            win_peak_bits: AtomicU32::new(0),
            pcm_silence_episodes: AtomicU32::new(0),
            getbuf_too_large: AtomicU64::new(0),
            last_reported_pad: AtomicU32::new(0),
            client_tid: AtomicU32::new(0),
            client_port: AtomicU32::new(0),
            starts: AtomicU32::new(0),
            stops: AtomicU32::new(0),
        }
    }
}

static NEXT_DIAG_STREAM_ID: AtomicU32 = AtomicU32::new(1);
static HAL_OVERLOAD_COUNT: AtomicU64 = AtomicU64::new(0);

/// True when `PORT_AUDIO_RT=0` (or legacy `AW2_AUDIO_RT=0`) disables Mach real-time promotion.
/// Reads live env (`PORT_AUDIO_RT` takes precedence over `AW2_AUDIO_RT`) so tests can toggle it.
pub(crate) fn audio_rt_disabled() -> bool {
    let val = std::env::var("PORT_AUDIO_RT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("AW2_AUDIO_RT").ok().filter(|s| !s.trim().is_empty()));
    val.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off"))
}

/// Promote an internal audio helper thread (CoreAudio event pump or null clock) to
/// `QOS_CLASS_USER_INTERACTIVE (0)` and Mach `THREAD_TIME_CONSTRAINT_POLICY` matching
/// the device IO period so it is never starved behind Win32 `USER_INTERACTIVE (-2)` workers.
fn promote_audio_helper_rt(role: &str, period_ns: u64) {
    use crate::thread::sched;
    sched::promote_current_thread_interactive();
    if audio_rt_disabled() {
        return;
    }
    let p = period_ns.clamp(5_000_000, 45_000_000);
    let comp = (p / 4).clamp(1_000_000, 5_000_000);
    let cons = (p / 2).max(comp);
    let tc = sched::time_constraint_for(p, comp, cons);
    if let Err(kr) = sched::set_time_constraint(sched::current_port(), &tc) {
        log::debug!(target: "audio", "{role}: thread_policy_set(TIME_CONSTRAINT) failed: kern_return {kr}");
    }
}

/// Real-time `os_workgroup_t` tracking for macOS (CoreAudio HAL / AUHAL) and
/// iOS (RemoteIO `kAudioOutputUnitProperty_OSWorkgroup`).
///
/// ABI verified against `MacOSX27.3.sdk` and `iPhoneOS27.3.sdk` (`<os/workgroup_base.h>`):
/// `os_workgroup_join_token_s` is 40 bytes, 4-byte aligned (`uint32_t sig` + 36 opaque bytes).
/// Both `kAudioOutputUnitProperty_OSWorkgroup` (2015) and
/// `kAudioDevicePropertyIOThreadOSWorkgroup` (`'oswg'`) return a `+1` retained
/// `os_workgroup_t` owned by the caller and released with `os_release`.
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod workgroup {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::marker::PhantomData;
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    #[repr(C)]
    struct OsWorkgroupJoinToken {
        sig: u32,
        opaque: [u8; 36],
    }

    const _: () = assert!(std::mem::size_of::<OsWorkgroupJoinToken>() == 40);
    const _: () = assert!(std::mem::align_of::<OsWorkgroupJoinToken>() == 4);

    extern "C" {
        fn os_retain(object: *mut c_void) -> *mut c_void;
        fn os_release(object: *mut c_void);
        fn os_workgroup_join(wg: *mut c_void, token_out: *mut OsWorkgroupJoinToken) -> libc::c_int;
        fn os_workgroup_leave(wg: *mut c_void, token: *mut OsWorkgroupJoinToken);
    }

    /// Owned `+1` reference to an `os_workgroup_t` (released on drop via `os_release`).
    pub(super) struct WorkgroupRef(NonNull<c_void>);

    // `os_workgroup_t` is reference-counted and safe to share across threads for
    // joining/leaving; each thread owns its own join token.
    unsafe impl Send for WorkgroupRef {}
    unsafe impl Sync for WorkgroupRef {}

    impl WorkgroupRef {
        /// Adopt a `+1` retained `os_workgroup_t` returned by CoreAudio / AudioToolbox.
        #[inline]
        pub(super) unsafe fn from_retained(ptr: *mut c_void) -> Option<Self> {
            NonNull::new(ptr).map(Self)
        }

        #[inline]
        pub(super) fn as_ptr(&self) -> *mut c_void {
            self.0.as_ptr()
        }
    }

    impl Clone for WorkgroupRef {
        fn clone(&self) -> Self {
            unsafe {
                let p = os_retain(self.0.as_ptr());
                Self(NonNull::new_unchecked(p))
            }
        }
    }

    impl Drop for WorkgroupRef {
        fn drop(&mut self) {
            unsafe {
                os_release(self.0.as_ptr());
            }
        }
    }

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    static WORKGROUP_GEN: AtomicU64 = AtomicU64::new(0);
    static ACTIVE: Mutex<Vec<(u64, WorkgroupRef)>> = Mutex::new(Vec::new());

    pub(super) fn alloc_id() -> u64 {
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    }

    pub(super) fn register(id: u64, wg: WorkgroupRef) {
        let mut g = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        let prev_top = g.last().map(|(_, w)| w.as_ptr());
        if let Some(pos) = g.iter().position(|(k, _)| *k == id) {
            g[pos].1 = wg;
        } else {
            g.push((id, wg));
        }
        let new_top = g.last().map(|(_, w)| w.as_ptr());
        if new_top != prev_top {
            WORKGROUP_GEN.fetch_add(1, Ordering::Release);
        }
    }

    pub(super) fn unregister(id: u64) {
        let mut g = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        let prev_top = g.last().map(|(_, w)| w.as_ptr());
        if let Some(pos) = g.iter().position(|(k, _)| *k == id) {
            g.remove(pos);
        }
        let new_top = g.last().map(|(_, w)| w.as_ptr());
        if new_top != prev_top {
            WORKGROUP_GEN.fetch_add(1, Ordering::Release);
        }
    }

    pub(super) fn current() -> Option<WorkgroupRef> {
        ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).last().map(|(_, w)| w.clone())
    }

    #[inline]
    pub(crate) fn generation() -> u64 {
        WORKGROUP_GEN.load(Ordering::Acquire)
    }

    struct ActiveJoin {
        wg: WorkgroupRef,
        token: OsWorkgroupJoinToken,
        refs: usize,
    }

    impl Drop for ActiveJoin {
        fn drop(&mut self) {
            // SAFETY: `ActiveJoin` lives exclusively inside `THREAD_WG` TLS, so
            // `Drop` runs on the exact thread that joined (including on thread
            // exit if a guest never called `AvRevertMmThreadCharacteristics`).
            // Each thread joins at most one workgroup at a time, so leave order
            // is strictly LIFO, and `self.wg` stays retained until after leave.
            unsafe {
                os_workgroup_leave(self.wg.as_ptr(), &mut self.token);
            }
        }
    }

    thread_local! {
        static THREAD_WG: RefCell<Option<ActiveJoin>> = const { RefCell::new(None) };
    }

    /// Same-thread (`!Send`) RAII guard keeping the calling thread joined to
    /// the active CoreAudio `os_workgroup_t`. Re-entrant joins on the same
    /// thread are reference-counted so out-of-order `AvRevertMmThreadCharacteristics`
    /// calls never violate `os_workgroup_leave`'s LIFO requirement.
    pub(crate) struct AudioWorkgroupGuard {
        _not_send: PhantomData<*mut ()>,
    }

    impl Drop for AudioWorkgroupGuard {
        fn drop(&mut self) {
            let _ = THREAD_WG.try_with(|cell| {
                let mut slot = cell.borrow_mut();
                if let Some(active) = slot.as_mut() {
                    active.refs -= 1;
                    if active.refs == 0 {
                        *slot = None;
                    }
                }
            });
        }
    }

    pub(crate) fn join_current() -> Option<AudioWorkgroupGuard> {
        if super::audio_rt_disabled() {
            return None;
        }
        let target = current()?;
        THREAD_WG
            .try_with(|cell| {
                let mut slot = cell.borrow_mut();
                if let Some(active) = slot.as_mut() {
                    if active.wg.as_ptr() == target.as_ptr() {
                        active.refs += 1;
                        return Some(AudioWorkgroupGuard { _not_send: PhantomData });
                    }
                    // Already joined to a different workgroup; skip rather than
                    // triggering `EALREADY` or risking non-LIFO leave.
                    return None;
                }
                let mut token = OsWorkgroupJoinToken {
                    sig: 0,
                    opaque: [0; 36],
                };
                let rc = unsafe { os_workgroup_join(target.as_ptr(), &mut token) };
                if rc == 0 {
                    *slot = Some(ActiveJoin {
                        wg: target,
                        token,
                        refs: 1,
                    });
                    Some(AudioWorkgroupGuard { _not_send: PhantomData })
                } else {
                    log::debug!(target: "audio", "os_workgroup_join failed: errno {rc}");
                    None
                }
            })
            .ok()
            .flatten()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn current_thread_refs() -> usize {
        THREAD_WG
            .try_with(|cell| cell.borrow().as_ref().map_or(0, |a| a.refs))
            .unwrap_or(0)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod workgroup {
    pub(crate) struct AudioWorkgroupGuard;
    #[inline]
    pub(crate) fn generation() -> u64 {
        0
    }
    #[inline]
    pub(crate) fn join_current() -> Option<AudioWorkgroupGuard> {
        None
    }
}

pub(crate) use workgroup::AudioWorkgroupGuard;

/// Monotonic counter bumped whenever the active CoreAudio `os_workgroup_t` changes.
#[inline]
pub(crate) fn audio_workgroup_generation() -> u64 {
    workgroup::generation()
}

/// Join the calling real-time thread to the active CoreAudio `os_workgroup_t`,
/// returning a same-thread RAII guard that leaves on drop (or thread exit).
/// Returns `None` when no CoreAudio output unit is active, in headless/null
/// mode, or when `PORT_AUDIO_RT=0`.
#[inline]
pub(crate) fn join_audio_workgroup() -> Option<AudioWorkgroupGuard> {
    workgroup::join_current()
}

/// True when `PORT_AUDIO_VERBOSE=1` (or legacy `AW2_AUDIO_VERBOSE=1`) is set.
#[inline]
pub fn audio_verbose() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| {
        let val = std::env::var("PORT_AUDIO_VERBOSE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("AW2_AUDIO_VERBOSE").ok().filter(|s| !s.trim().is_empty()));
        val.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on"))
    })
}

enum DiagMsg {
    Snapshot {
        tag: &'static str,
        shared: Arc<StreamShared>,
        now_ns: u64,
        ep_dur_ns: u64,
        ep_frames: u64,
        ep_max_slice: u32,
        streak: u32,
        pump_lat_ns: u64,
        want_stack: bool,
    },
}

fn emit_diag(msg: DiagMsg) {
    static TX: OnceLock<mpsc::SyncSender<DiagMsg>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<DiagMsg>(256);
        let _ = std::thread::Builder::new()
            .name("audio-diag-log".into())
            .spawn(move || {
                while let Ok(m) = rx.recv() {
                    log_diag_msg(m);
                }
            });
        tx
    });
    let _ = tx.try_send(msg);
}

fn log_diag_msg(msg: DiagMsg) {
    let DiagMsg::Snapshot {
        tag,
        shared,
        now_ns,
        ep_dur_ns,
        ep_frames,
        ep_max_slice,
        streak,
        pump_lat_ns,
        want_stack,
    } = msg;
    let d = &shared.diag;
    let sid = shared.diag_stream_id;
    let rate = shared.diag_rate.load(Ordering::Relaxed).max(1);
    let cb_gap_ms = d.last_cb_gap_ns.load(Ordering::Relaxed) as f64 / 1e6;
    let max_cb_gap_ms = d.max_cb_gap_ns.load(Ordering::Relaxed) as f64 / 1e6;
    let max_cb_dur_us = d.max_cb_dur_ns.load(Ordering::Relaxed) as f64 / 1e3;
    let pump_ms = pump_lat_ns as f64 / 1e6;
    let max_pump_ms = d.pump_max_lat_ns.load(Ordering::Relaxed) as f64 / 1e6;
    let pump_gt5 = d.pump_gt_5ms.load(Ordering::Relaxed);
    let pump_gt15 = d.pump_gt_15ms.load(Ordering::Relaxed);
    let want = d.last_want.load(Ordering::Relaxed);
    let got = d.last_got.load(Ordering::Relaxed);
    let ring_before = d.last_ring_before.load(Ordering::Relaxed);
    let ring_after = d.last_ring_after.load(Ordering::Relaxed);
    let min_ring = if tag == "PERIODIC" {
        d.min_ring_win.swap(u32::MAX, Ordering::Relaxed)
    } else {
        d.min_ring_win.load(Ordering::Relaxed)
    };
    let min_ring_str = if min_ring == u32::MAX { -1i64 } else { min_ring as i64 };
    let ring_now = shared.ring.len();
    let cbs = shared.callbacks.load(Ordering::Relaxed);
    let under_cbs = d.underrun_cbs.load(Ordering::Relaxed);
    let under_frames = shared.underrun_frames.load(Ordering::Relaxed);
    let sema_sig = d.sema_signals.load(Ordering::Relaxed);
    let pump_wakes = d.pump_wakes.load(Ordering::Relaxed);
    let ev_sets = d.event_sets.load(Ordering::Relaxed);
    let ev_already = d.event_already_sig.load(Ordering::Relaxed);
    let getbuf_tl = d.getbuf_too_large.load(Ordering::Relaxed);
    let hal_over = HAL_OVERLOAD_COUNT.load(Ordering::Relaxed);
    let pport = d.pump_port.load(Ordering::Relaxed);
    let pump_rt = pport != 0 && crate::thread::sched::time_constraint(pport).is_some();
    let pad_ns = d.last_pad_ns.load(Ordering::Relaxed);
    let getbuf_ns = d.last_getbuf_ns.load(Ordering::Relaxed);
    let sub_ns = d.last_submit_ns.load(Ordering::Relaxed);
    let max_sub_gap_ms = d.max_submit_gap_ns.load(Ordering::Relaxed) as f64 / 1e6;
    let max_hold_ms = d.max_hold_ns.load(Ordering::Relaxed) as f64 / 1e6;
    let win_peak = if tag == "PERIODIC" {
        f32::from_bits(d.win_peak_bits.swap(0, Ordering::Relaxed))
    } else {
        f32::from_bits(d.win_peak_bits.load(Ordering::Relaxed))
    };
    let sub_nz = d.submit_nonzero_calls.load(Ordering::Relaxed);
    let sub_z = d.submit_zero_pcm_calls.load(Ordering::Relaxed);
    let sub_fl = d.submit_silent_calls.load(Ordering::Relaxed);
    let sil_eps = d.pcm_silence_episodes.load(Ordering::Relaxed);
    let since_pad = if pad_ns > 0 { now_ns.saturating_sub(pad_ns) as f64 / 1e6 } else { -1.0 };
    let since_gb = if getbuf_ns > 0 { now_ns.saturating_sub(getbuf_ns) as f64 / 1e6 } else { -1.0 };
    let since_sub = if sub_ns > 0 { now_ns.saturating_sub(sub_ns) as f64 / 1e6 } else { -1.0 };
    let last_pad = d.last_reported_pad.load(Ordering::Relaxed);
    let started = shared.started.load(Ordering::Relaxed);
    let invalid = shared.invalid.load(Ordering::Relaxed);
    let starts = d.starts.load(Ordering::Relaxed);
    let stops = d.stops.load(Ordering::Relaxed);
    let ev_info = match shared.event.try_lock().ok().and_then(|g| g.clone()) {
        Some(e) => {
            let (sig, slp, infl, cmp) = e.diag_state();
            format!("sig={sig} slp={slp} infl={infl} cmp={cmp}")
        }
        None => "none".to_string(),
    };
    let ctid = d.client_tid.load(Ordering::Relaxed);
    let cport = d.client_port.load(Ordering::Relaxed);
    let rt_info = if cport != 0 {
        match crate::thread::sched::time_constraint(cport) {
            Some(tc) => format!("RT(p={} c={} d={})", tc.period, tc.computation, tc.constraint),
            None => "NO-RT".to_string(),
        }
    } else {
        "n/a".to_string()
    };
    let mut act_info = String::from("n/a");
    let mut client_pt = 0usize;
    if ctid != 0 {
        if let Some(t) = crate::thread::find_by_tid(ctid) {
            let kind = crate::hitch::ActKind::from_u8(t.act_kind.load(Ordering::Acquire));
            let act_start = t.act_start_ns.load(Ordering::Relaxed);
            let act_arg = t.act_arg.load(Ordering::Relaxed);
            let act_ms = if kind != crate::hitch::ActKind::Idle && act_start != 0 {
                now_ns.saturating_sub(act_start) as f64 / 1e6
            } else {
                0.0
            };
            let susp = t.is_kernel_suspended();
            let prio = t.priority.load(Ordering::Relaxed);
            client_pt = t.pthread.load(Ordering::Relaxed);
            act_info = format!(
                "{}(arg={act_arg:#x}, {act_ms:.1}ms, prio={prio}, susp={susp})",
                kind.label()
            );
        }
    }
    let ep_ms = ep_dur_ns as f64 / 1e6;
    let miss_ms = ep_frames as f64 * 1000.0 / rate as f64;
    log::warn!(
        target: "audio",
        "[AUDIO-DIAG:{tag} s#{sid}] ep={ep_ms:.1}ms miss={ep_frames}f({miss_ms:.1}ms) streak={streak} ep_max_sl={ep_max_slice} \
         cb={got}/{want} ring={ring_before}->{ring_after}(min={min_ring_str} now={ring_now}) cb_gap={cb_gap_ms:.1}ms(max={max_cb_gap_ms:.1} dur_max={max_cb_dur_us:.0}us) \
         pump_lat={pump_ms:.2}ms(max={max_pump_ms:.2} >5ms={pump_gt5} >15ms={pump_gt15} rt={pump_rt}) sema={sema_sig} wakes={pump_wakes} ev_sets={ev_sets}(already={ev_already}) ev=({ev_info}) \
         client(tid=0x{ctid:x} {rt_info} act={act_info}) since_pad={since_pad:.1}ms since_gb={since_gb:.1}ms since_sub={since_sub:.1}ms \
         sub_gap_max={max_sub_gap_ms:.1}ms hold_max={max_hold_ms:.2}ms pcm(peak={win_peak:.4} nz={sub_nz} z={sub_z} fl={sub_fl} sil_eps={sil_eps}) \
         last_pad={last_pad} gb_2lg={getbuf_tl} hal_over={hal_over} tot_cbs={cbs} tot_under_cbs={under_cbs} tot_under_f={under_frames} st={started}/{invalid} starts={starts} stops={stops}"
    );
    if want_stack && client_pt != 0 {
        let mut lines = String::new();
        use std::fmt::Write as _;
        let _ = writeln!(lines, "[AUDIO-DIAG:STACK s#{sid}] client tid=0x{ctid:x} ({act_info}):");
        match unsafe { crate::crash::snapshot_thread(client_pt, 24) } {
            Ok(frames) => {
                for (i, pc) in frames.iter().enumerate() {
                    let _ = writeln!(lines, "  #{i:<2} {}", crate::symbolize(*pc as usize));
                }
            }
            Err(e) => {
                let _ = writeln!(lines, "  (snapshot failed: {e})");
            }
        }
        // Also report any concurrent threads currently in FileIo / PsoCompile / ResourceAlloc / LockWait
        for t in crate::thread::all_threads() {
            let tid = t.tid.load(Ordering::Relaxed) as u32;
            if tid == ctid {
                continue;
            }
            let k = crate::hitch::ActKind::from_u8(t.act_kind.load(Ordering::Acquire));
            if matches!(
                k,
                crate::hitch::ActKind::PsoCompile
                    | crate::hitch::ActKind::FileIo
                    | crate::hitch::ActKind::ResourceAlloc
                    | crate::hitch::ActKind::LockWait
            ) {
                let st = t.act_start_ns.load(Ordering::Relaxed);
                let dur = if st != 0 { now_ns.saturating_sub(st) as f64 / 1e6 } else { 0.0 };
                let arg = t.act_arg.load(Ordering::Relaxed);
                let _ = writeln!(lines, "  other tid=0x{tid:x} in {} (arg={arg:#x}, {dur:.1}ms)", k.label());
            }
        }
        log::warn!(target: "audio", "{lines}");
    }
}

static GLOBAL_UNDERRUN_FRAMES: AtomicU64 = AtomicU64::new(0);
static OVERSIZED_SLICE_DUR_NS: AtomicU64 = AtomicU64::new(0);
static OVERSIZED_SLICE_SEEN_NS: AtomicU64 = AtomicU64::new(0);
const OVERSIZED_SLICE_TTL_NS: u64 = 60_000_000_000;

/// Return and reset total CoreAudio underrun frames across all output streams
/// since the previous call (zero overhead when no underruns occur).
pub fn take_underrun_frames() -> u64 {
    GLOBAL_UNDERRUN_FRAMES.swap(0, Ordering::Relaxed)
}

/// Recent hardware callback slice duration (converted to frames at `rate`) when
/// CoreAudio temporarily expanded beyond a stream's advertised WASAPI buffer
/// (e.g. 4096-frame display-sleep slices on macOS). Expires after 60 s so normal
/// streams return to honest low-latency sizing once the display wakes.
pub(crate) fn recent_oversized_slice_frames(rate: u32) -> u32 {
    let seen = OVERSIZED_SLICE_SEEN_NS.load(Ordering::Acquire);
    if seen == 0 {
        return 0;
    }
    if crate::hitch::now_ns().saturating_sub(seen) > OVERSIZED_SLICE_TTL_NS {
        return 0;
    }
    let dur_ns = OVERSIZED_SLICE_DUR_NS.load(Ordering::Acquire);
    if dur_ns == 0 {
        return 0;
    }
    ((dur_ns as u128 * rate.max(1) as u128) / 1_000_000_000) as u32
}

#[cfg(test)]
pub(crate) fn clear_oversized_slice_for_test() {
    OVERSIZED_SLICE_DUR_NS.store(0, Ordering::Release);
    OVERSIZED_SLICE_SEEN_NS.store(0, Ordering::Release);
}

impl StreamShared {
    pub fn new(ring: Ring) -> Arc<StreamShared> {
        Arc::new(StreamShared {
            ring,
            loopback: OnceLock::new(),
            gain: None,
            ep_sw: OnceLock::new(),
            started: AtomicBool::new(false),
            rendered_frames: AtomicU64::new(0),
            underrun_frames: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            max_slice: AtomicU64::new(0),
            event: Mutex::new(None),
            event_gen: AtomicU64::new(0),
            has_event: AtomicBool::new(false),
            invalid: AtomicBool::new(false),
            advertised_buffer_frames: AtomicU32::new(0),
            slice_exceeded_buffer: AtomicU32::new(0),
            sema: Semaphore::new(),
            quit: AtomicBool::new(false),
            diag_rate: AtomicU32::new(48_000),
            diag_stream_id: NEXT_DIAG_STREAM_ID.fetch_add(1, Ordering::Relaxed),
            diag: StreamDiag::new(),
        })
    }

    pub(super) fn with_loopback(
        ring: Ring,
        ep_id: String,
        source_id: u64,
        rate: u32,
        channels: u16,
        gain: Option<PlaybackGain>,
    ) -> Arc<StreamShared> {
        let lb_cap = ring.capacity().max(8192);
        let lb_ring = Ring::new(lb_cap, channels.max(1) as usize);
        let loopback = OnceLock::new();
        let _ = loopback.set(LoopbackFeed {
            ep_id,
            source_id,
            rate,
            channels,
            ring: lb_ring,
            managed_by_stream: false,
        });
        Arc::new(StreamShared {
            ring,
            loopback,
            gain,
            ep_sw: OnceLock::new(),
            started: AtomicBool::new(false),
            rendered_frames: AtomicU64::new(0),
            underrun_frames: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            max_slice: AtomicU64::new(0),
            event: Mutex::new(None),
            event_gen: AtomicU64::new(0),
            has_event: AtomicBool::new(false),
            invalid: AtomicBool::new(false),
            advertised_buffer_frames: AtomicU32::new(0),
            slice_exceeded_buffer: AtomicU32::new(0),
            sema: Semaphore::new(),
            quit: AtomicBool::new(false),
            diag_rate: AtomicU32::new(rate),
            diag_stream_id: NEXT_DIAG_STREAM_ID.fetch_add(1, Ordering::Relaxed),
            diag: StreamDiag::new(),
        })
    }

    #[inline]
    pub(super) fn loopback(&self) -> Option<&LoopbackFeed> {
        self.loopback.get()
    }

    /// Consume one rendered hardware period into `out` (`want * channels` samples),
    /// apply playback gain/mute, and publish the complete rendered interval (including
    /// any muted frames or zero-filled underrun silence tail) to the loopback feed so
    /// cross-stream mixer positions stay synchronized across underruns.
    ///
    /// Returns `(got_frames, is_silent)`.
    pub(super) fn render_period(&self, out: &mut [f32], publish_direct: bool) -> (usize, bool) {
        let ch = self.ring.channels();
        let want = out.len() / ch;
        if audio_verbose() {
            let ring_before = self.ring.len() as u32;
            self.diag.last_ring_before.store(ring_before, Ordering::Relaxed);
            self.diag.min_ring_win.fetch_min(ring_before, Ordering::Relaxed);
        }
        let got = self.ring.pop_into(out);
        let is_silent = if got > 0 {
            self.apply_playback_gain(&mut out[..got * ch], ch)
        } else {
            true
        };
        if want > 0 {
            if let Some(lb) = self.loopback() {
                if super::audioclient::has_loopback_subscribers() {
                    let rendered = &out[..want * ch];
                    if publish_direct {
                        super::audioclient::push_loopback_frames(
                            &lb.ep_id,
                            lb.source_id,
                            rendered,
                            lb.rate,
                            lb.channels,
                        );
                    } else {
                        lb.ring.push(rendered);
                    }
                }
            }
        }
        (got, is_silent)
    }

    /// Lock-free realtime-safe gain application at playback consumption.
    /// Applies full WASAPI session + stream-channel + endpoint gains when `gain` is present,
    /// or endpoint software volume/mute (`ep_sw`) for native middleware output streams.
    #[inline]
    pub(super) fn apply_playback_gain(&self, samples: &mut [f32], channels: usize) -> bool {
        if let Some(g) = &self.gain {
            return g.apply(samples, channels);
        }
        let Some(ep_sw) = self.ep_sw.get() else {
            return false;
        };
        if ep_sw.sw_muted.load(Ordering::Acquire) {
            samples.fill(0.0);
            return true;
        }
        let ch = channels.max(1);
        let n = ch.min(8);
        let mut eff = [1.0f32; 8];
        let mut unity = true;
        for c in 0..n {
            let g = f32::from_bits(ep_sw.sw_channels[c].load(Ordering::Acquire));
            eff[c] = g;
            if (g - 1.0).abs() > 1e-6 {
                unity = false;
            }
        }
        if unity {
            return false;
        }
        for frame in samples.chunks_exact_mut(ch) {
            for (c, sample) in frame.iter_mut().enumerate() {
                if c < 8 {
                    *sample *= eff[c];
                }
            }
        }
        false
    }

    pub fn set_event(&self, ev: Arc<crate::handles::Event>) {
        *self.event.lock().unwrap() = Some(ev);
        self.event_gen.fetch_add(1, Ordering::Release);
        self.has_event.store(true, Ordering::Release);
    }

    /// Realtime-safe: the device consumed `frames` (got `got` of them).
    #[inline]
    pub fn consumed(&self, frames: usize, got: usize) {
        self.rendered_frames.fetch_add(frames as u64, Ordering::Release);
        let verbose = audio_verbose();
        let now = if verbose { crate::hitch::now_ns() } else { 0 };
        if verbose {
            let prev = self.diag.last_cb_ns.swap(now, Ordering::Relaxed);
            if prev != 0 {
                let gap = now.saturating_sub(prev);
                self.diag.last_cb_gap_ns.store(gap, Ordering::Relaxed);
                self.diag.max_cb_gap_ns.fetch_max(gap, Ordering::Relaxed);
            }
            self.diag.last_want.store(frames as u32, Ordering::Relaxed);
            self.diag.last_got.store(got as u32, Ordering::Relaxed);
            self.diag.last_ring_after.store(self.ring.len() as u32, Ordering::Relaxed);
        }
        if got < frames {
            let miss = (frames - got) as u64;
            self.underrun_frames.fetch_add(miss, Ordering::Relaxed);
            GLOBAL_UNDERRUN_FRAMES.fetch_add(miss, Ordering::Relaxed);
            if verbose {
                self.diag.underrun_cbs.fetch_add(1, Ordering::Relaxed);
                let streak = self.diag.consec_underrun_cbs.fetch_add(1, Ordering::Relaxed) + 1;
                if streak == 1 {
                    self.diag.underrun_start_ns.store(now, Ordering::Relaxed);
                    self.diag.underrun_ep_frames.store(miss, Ordering::Relaxed);
                    self.diag.underrun_ep_max_slice.store(frames as u32, Ordering::Relaxed);
                } else {
                    self.diag.underrun_ep_frames.fetch_add(miss, Ordering::Relaxed);
                    self.diag.underrun_ep_max_slice.fetch_max(frames as u32, Ordering::Relaxed);
                }
            }
        } else if verbose {
            self.diag.consec_underrun_cbs.store(0, Ordering::Relaxed);
        }
        self.max_slice.fetch_max(frames as u64, Ordering::Relaxed);
        let cap = self.advertised_buffer_frames.load(Ordering::Relaxed) as usize;
        if cap > 0 && frames > cap {
            let rate = self.diag_rate.load(Ordering::Relaxed).max(1) as u64;
            let dur_ns = (frames as u64).saturating_mul(1_000_000_000).div_ceil(rate);
            let now_ns = if now != 0 { now } else { crate::hitch::now_ns() };
            let prev_seen = OVERSIZED_SLICE_SEEN_NS.load(Ordering::Relaxed);
            if prev_seen == 0 || now_ns.saturating_sub(prev_seen) > OVERSIZED_SLICE_TTL_NS {
                OVERSIZED_SLICE_DUR_NS.store(dur_ns, Ordering::Release);
            } else {
                OVERSIZED_SLICE_DUR_NS.fetch_max(dur_ns, Ordering::Release);
            }
            OVERSIZED_SLICE_SEEN_NS.store(now_ns, Ordering::Release);
            self.slice_exceeded_buffer.store(frames as u32, Ordering::Release);
            self.invalid.store(true, Ordering::Release);
        }
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        let need_signal = verbose
            || self.has_event.load(Ordering::Acquire)
            || self.slice_exceeded_buffer.load(Ordering::Relaxed) != 0
            || self.invalid.load(Ordering::Acquire)
            || (super::audioclient::has_loopback_subscribers()
                && self.loopback.get().is_some_and(|lb| lb.ring.len() > 0));
        if need_signal {
            if verbose {
                self.diag.last_sema_ns.store(now, Ordering::Relaxed);
                self.diag.sema_signals.fetch_add(1, Ordering::Relaxed);
            }
            self.sema.signal();
        }
    }

    pub fn signal_event(&self) {
        let ev = self.event.lock().unwrap().clone();
        if let Some(e) = ev {
            let prev = e.set_returning_prev_with_context(crate::wait_trace::SignalContext::audio());
            if audio_verbose() {
                self.diag.event_sets.fetch_add(1, Ordering::Relaxed);
                if prev {
                    self.diag.event_already_sig.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

/// CoreAudio output unit wrapped so its disposal (`AudioOutputUnitStop` /
/// `AudioUnitUninitialize` / `AudioComponentInstanceDispose`) always runs on
/// the `aw2-coreaudio` control thread outside any client or backend mutex.
#[cfg(any(target_os = "macos", target_os = "ios"))]
struct ManagedUnit {
    handle: ca::Handle,
    unit: Option<ca::Unit>,
}

// All CoreAudio operations on `handle` / `unit` are serialized onto the single
// `aw2-coreaudio` thread via `ca_sync`, and `unit` is only touched on `Drop`.
#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe impl Send for ManagedUnit {}
#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe impl Sync for ManagedUnit {}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl ManagedUnit {
    fn new(unit: ca::Unit) -> Arc<Self> {
        let handle = unit.handle();
        Arc::new(Self { handle, unit: Some(unit) })
    }

    fn handle(&self) -> ca::Handle {
        self.handle
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl Drop for ManagedUnit {
    fn drop(&mut self) {
        if let Some(u) = self.unit.take() {
            ca_sync(move || drop(u));
        }
    }
}

/// Outer-mutex-free start/stop handle for an [`OutputStream`]. Cloning this
/// before dropping `ClientCore::st` lets `Start`/`Stop` call
/// `AudioOutputUnitStart`/`AudioOutputUnitStop` without holding any mutex
/// while keeping the underlying `AudioUnit` alive until the call returns.
#[derive(Clone)]
pub struct StreamControl {
    shared: Arc<StreamShared>,
    null_tick: Option<Arc<Mutex<()>>>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    unit: Option<Arc<ManagedUnit>>,
}

impl StreamControl {
    pub fn start(&self) -> Result<(), String> {
        self.shared.diag.starts.fetch_add(1, Ordering::Relaxed);
        self.shared.started.store(true, Ordering::Release);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if let Some(u) = &self.unit {
            let au = u.handle();
            if let Err(e) = ca_sync(move || ca::start(au)) {
                self.shared.started.store(false, Ordering::Release);
                return Err(e);
            }
        }
        if let Some(lb) = self.shared.loopback() {
            if lb.managed_by_stream {
                super::audioclient::set_loopback_source_started(&lb.ep_id, lb.source_id, true);
            }
        }
        Ok(())
    }

    pub fn stop(&self) {
        self.shared.diag.stops.fetch_add(1, Ordering::Relaxed);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if let Some(u) = &self.unit {
            let au = u.handle();
            ca_sync(move || ca::stop(au));
        }
        self.shared.started.store(false, Ordering::Release);
        // A null clock cycle may have observed started=true already. Drain
        // it before stop returns and callers can clear/reuse the SPSC ring.
        if let Some(tick) = &self.null_tick {
            drop(tick.lock().unwrap_or_else(|e| e.into_inner()));
        }
        if let Some(lb) = self.shared.loopback() {
            if lb.managed_by_stream {
                super::audioclient::set_loopback_source_started(&lb.ep_id, lb.source_id, false);
            }
        }
    }
}

/// A host stream. Dropping it stops and tears down the device unit and the
/// helper threads (no callbacks run afterwards).
pub struct OutputStream {
    shared: Arc<StreamShared>,
    pump: Option<std::thread::JoinHandle<()>>,
    clock: Option<std::thread::JoinHandle<()>>,
    null_tick: Option<Arc<Mutex<()>>>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    unit: Option<Arc<ManagedUnit>>,
    /// IO slice granted by the device (frames at the device rate).
    pub io_frames: u32,
    pub kind: Backend,
}

impl OutputStream {
    /// Open (but don't start) a stream of interleaved f32 at `rate`/`channels`.
    /// `io_request` = desired IO cycle in device frames.
    pub fn open(dev: &DeviceInfo, rate: u32, channels: u16, shared: Arc<StreamShared>, io_request: u32) -> Result<OutputStream, String> {
        Self::open_with_period(dev, rate, channels, shared, Some(io_request))
    }

    /// Open a client stream without requesting a hardware IO period or
    /// activating the iOS audio session. The null clock uses 10 ms of
    /// client frames. Use [`output_devices_preserving_session`] to enumerate.
    pub fn open_preserving_device_period(
        dev: &DeviceInfo,
        rate: u32,
        channels: u16,
        shared: Arc<StreamShared>,
    ) -> Result<OutputStream, String> {
        Self::open_with_period(dev, rate, channels, shared, None)
    }

    fn open_with_period(
        dev: &DeviceInfo,
        rate: u32,
        channels: u16,
        shared: Arc<StreamShared>,
        requested: Option<u32>,
    ) -> Result<OutputStream, String> {
        shared.diag_rate.store(rate.max(1), Ordering::Relaxed);
        let ep_id = super::mmdevapi::render_endpoint_id_for_uid(&dev.uid);
        if shared.gain.is_none() {
            let _ = shared.ep_sw.set(super::mmdevapi::endpoint_software_gain_handle(&ep_id));
        }
        if shared.loopback.get().is_none() {
            let lb_ch = shared.ring.channels().max(1);
            let lb_cap = shared.ring.capacity().max(8192);
            let lb_ring = Ring::new(lb_cap, lb_ch);
            let source_id = super::audioclient::alloc_loopback_source_id();
            let _ = shared.loopback.set(LoopbackFeed {
                ep_id,
                source_id,
                rate,
                channels: lb_ch as u16,
                ring: lb_ring,
                managed_by_stream: true,
            });
        }
        let kind = if dev.id == 0 { Backend::Null } else { backend() };
        let io_request = requested.unwrap_or_else(|| {
            if kind == Backend::Null { rate.div_ceil(100).max(1) } else { dev.io_frames }
        });
        let mut st = OutputStream {
            shared: shared.clone(),
            pump: None,
            clock: None,
            null_tick: None,
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            unit: None,
            io_frames: io_request,
            kind,
        };
        let (period_ns, expected_slice_client) = match kind {
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            Backend::CoreAudio => {
                let (id, def) = (dev.id, dev.is_default);
                let ca_shared = shared.clone();
                let (unit, granted) = ca_sync(move || {
                    ca::Unit::open(id, def, rate, channels, ca_shared, io_request, requested.is_some())
                })?;
                st.unit = Some(ManagedUnit::new(unit));
                st.io_frames = granted;
                let dev_rate = dev.rate.max(1) as u64;
                let p_ns = (granted.max(1) as u64) * 1_000_000_000u64 / dev_rate;
                let client_slice = ((granted as u64) * (rate.max(1) as u64)).div_ceil(dev_rate) as u32;
                (p_ns, client_slice)
            }
            _ => {
                let period = io_request.max(1) as usize;
                let p_ns = (period as u64) * 1_000_000_000u64 / (rate.max(1) as u64);
                let dur = std::time::Duration::from_nanos(p_ns);
                let s = shared.clone();
                let tick = Arc::new(Mutex::new(()));
                st.null_tick = Some(tick.clone());
                st.clock = Some(
                    std::thread::Builder::new()
                        .name("wwise-audio-null".into())
                        .spawn(move || {
                            promote_audio_helper_rt("wwise-audio-null", p_ns);
                            let ch = s.ring.channels();
                            let mut lb_buf = vec![0.0f32; period * ch];
                            let mut next = std::time::Instant::now();
                            while !s.quit.load(Ordering::Acquire) {
                                next += dur;
                                let now = std::time::Instant::now();
                                if next > now {
                                    std::thread::sleep(next - now);
                                } else if now - next > dur * 8 {
                                    next = now; // don't burst after a long stall
                                }
                                // Exclude stop from the flag check through both ring
                                // consumption and accounting. The clock never waits.
                                let Ok(_tick) = tick.try_lock() else { continue };
                                if s.started.load(Ordering::Acquire) {
                                    let got = if s.loopback().is_some()
                                        && super::audioclient::has_loopback_subscribers()
                                    {
                                        let (got, _silent) =
                                            s.render_period(&mut lb_buf[..period * ch], true);
                                        got
                                    } else {
                                        s.ring.discard(period)
                                    };
                                    s.consumed(period, got);
                                }
                            }
                        })
                        .map_err(|e| e.to_string())?,
                );
                (p_ns, period as u32)
            }
        };
        let pump = {
            let s = shared;
            std::thread::Builder::new()
                .name("wwise-audio-pump".into())
                .spawn(move || {
                    promote_audio_helper_rt("wwise-audio-pump", period_ns);
                    let mut wg_gen = if kind == Backend::CoreAudio { audio_workgroup_generation() } else { 0 };
                    let mut _wg_guard = if kind == Backend::CoreAudio { join_audio_workgroup() } else { None };
                    s.diag.pump_port.store(crate::thread::sched::current_port(), Ordering::Relaxed);
                    let mut cached_gen = 0u64;
                    let mut cached_event: Option<Arc<crate::handles::Event>> = None;
                    let mut lb_buf = Vec::<f32>::new();
                    let verbose = audio_verbose();
                    let mut in_underrun = false;
                    let mut ep_start_ns = 0u64;
                    let mut ep_last_log_ns = 0u64;
                    let mut ep_snapped = false;
                    let mut last_summary_ns = if verbose { crate::hitch::now_ns() } else { 0 };
                    let spike_gap_ns = period_ns.saturating_mul(2).max(25_000_000);
                    let spike_slice = expected_slice_client.saturating_add(128);
                    while !s.quit.load(Ordering::Acquire) {
                        if s.sema.wait() && !s.quit.load(Ordering::Acquire) {
                            if kind == Backend::CoreAudio {
                                let cur_gen = audio_workgroup_generation();
                                if cur_gen != wg_gen {
                                    _wg_guard = None;
                                    _wg_guard = join_audio_workgroup();
                                    wg_gen = cur_gen;
                                }
                            }
                            let wake_ns = if verbose { crate::hitch::now_ns() } else { 0 };
                            let ov = s.slice_exceeded_buffer.swap(0, Ordering::AcqRel);
                            if ov != 0 {
                                log::warn!(
                                    target: "audio",
                                    "CoreAudio slice ({ov} frames) exceeded advertised WASAPI buffer ({} frames) -> invalidating stream (AUDCLNT_E_DEVICE_INVALIDATED) for reconfiguration",
                                    s.advertised_buffer_frames.load(Ordering::Relaxed),
                                );
                            }
                            if s.started.load(Ordering::Acquire) || ov != 0 {
                                let gen = s.event_gen.load(Ordering::Acquire);
                                if gen != cached_gen {
                                    cached_event = s.event.lock().unwrap().clone();
                                    cached_gen = gen;
                                }
                                if let Some(ref e) = cached_event {
                                    let prev = e.set_returning_prev_with_context(crate::wait_trace::SignalContext::audio());
                                    if verbose {
                                        s.diag.event_sets.fetch_add(1, Ordering::Relaxed);
                                        if prev {
                                            s.diag.event_already_sig.fetch_add(1, Ordering::Relaxed);
                                        }
                                    }
                                }
                            }
                            if super::audioclient::has_loopback_subscribers() {
                                if let Some(lb) = s.loopback() {
                                    let ch = lb.ring.channels();
                                    loop {
                                        let avail = lb.ring.len();
                                        if avail == 0 {
                                            break;
                                        }
                                        let take = avail.min(4096);
                                        lb_buf.resize(take * ch, 0.0);
                                        let got = lb.ring.pop_into(&mut lb_buf[..take * ch]);
                                        if got == 0 {
                                            break;
                                        }
                                        super::audioclient::push_loopback_frames(
                                            &lb.ep_id,
                                            lb.source_id,
                                            &lb_buf[..got * ch],
                                            lb.rate,
                                            lb.channels,
                                        );
                                    }
                                }
                            }
                            if verbose {
                                let sig_ns = s.diag.last_sema_ns.load(Ordering::Relaxed);
                                let pump_lat = if sig_ns != 0 { wake_ns.saturating_sub(sig_ns) } else { 0 };
                                s.diag.pump_wakes.fetch_add(1, Ordering::Relaxed);
                                s.diag.pump_max_lat_ns.fetch_max(pump_lat, Ordering::Relaxed);
                                if pump_lat >= 5_000_000 {
                                    s.diag.pump_gt_5ms.fetch_add(1, Ordering::Relaxed);
                                }
                                if pump_lat >= 15_000_000 {
                                    s.diag.pump_gt_15ms.fetch_add(1, Ordering::Relaxed);
                                }
                                let streak = s.diag.consec_underrun_cbs.load(Ordering::Relaxed);
                                if streak > 0 {
                                    let ep_frames = s.diag.underrun_ep_frames.load(Ordering::Relaxed);
                                    let ep_max_sl = s.diag.underrun_ep_max_slice.load(Ordering::Relaxed);
                                    if !in_underrun {
                                        in_underrun = true;
                                        ep_start_ns = s.diag.underrun_start_ns.load(Ordering::Relaxed);
                                        if ep_start_ns == 0 {
                                            ep_start_ns = wake_ns;
                                        }
                                        ep_last_log_ns = wake_ns;
                                        ep_snapped = false;
                                        emit_diag(DiagMsg::Snapshot {
                                            tag: "UNDERRUN_START",
                                            shared: s.clone(),
                                            now_ns: wake_ns,
                                            ep_dur_ns: wake_ns.saturating_sub(ep_start_ns),
                                            ep_frames,
                                            ep_max_slice: ep_max_sl,
                                            streak,
                                            pump_lat_ns: pump_lat,
                                            want_stack: false,
                                        });
                                    } else {
                                        let ep_dur = wake_ns.saturating_sub(ep_start_ns);
                                        let need_stack = !ep_snapped && ep_dur >= 120_000_000;
                                        if need_stack || wake_ns.saturating_sub(ep_last_log_ns) >= 250_000_000 {
                                            ep_last_log_ns = wake_ns;
                                            if need_stack {
                                                ep_snapped = true;
                                            }
                                            emit_diag(DiagMsg::Snapshot {
                                                tag: "UNDERRUN_ONGOING",
                                                shared: s.clone(),
                                                now_ns: wake_ns,
                                                ep_dur_ns: ep_dur,
                                                ep_frames,
                                                ep_max_slice: ep_max_sl,
                                                streak,
                                                pump_lat_ns: pump_lat,
                                                want_stack: need_stack,
                                            });
                                        }
                                    }
                                } else if in_underrun {
                                    let ep_dur = wake_ns.saturating_sub(ep_start_ns);
                                    let ep_frames = s.diag.underrun_ep_frames.load(Ordering::Relaxed);
                                    let ep_max_sl = s.diag.underrun_ep_max_slice.load(Ordering::Relaxed);
                                    in_underrun = false;
                                    emit_diag(DiagMsg::Snapshot {
                                        tag: "UNDERRUN_END",
                                        shared: s.clone(),
                                        now_ns: wake_ns,
                                        ep_dur_ns: ep_dur,
                                        ep_frames,
                                        ep_max_slice: ep_max_sl,
                                        streak: 0,
                                        pump_lat_ns: pump_lat,
                                        want_stack: false,
                                    });
                                } else if pump_lat >= 5_000_000
                                    || s.diag.last_cb_gap_ns.load(Ordering::Relaxed) >= spike_gap_ns
                                    || s.diag.last_want.load(Ordering::Relaxed) > spike_slice
                                {
                                    emit_diag(DiagMsg::Snapshot {
                                        tag: "TIMING_SPIKE",
                                        shared: s.clone(),
                                        now_ns: wake_ns,
                                        ep_dur_ns: 0,
                                        ep_frames: 0,
                                        ep_max_slice: 0,
                                        streak: 0,
                                        pump_lat_ns: pump_lat,
                                        want_stack: false,
                                    });
                                } else if wake_ns.saturating_sub(last_summary_ns) >= 15_000_000_000 {
                                    last_summary_ns = wake_ns;
                                    emit_diag(DiagMsg::Snapshot {
                                        tag: "PERIODIC",
                                        shared: s.clone(),
                                        now_ns: wake_ns,
                                        ep_dur_ns: 0,
                                        ep_frames: 0,
                                        ep_max_slice: 0,
                                        streak: 0,
                                        pump_lat_ns: pump_lat,
                                        want_stack: false,
                                    });
                                }
                            }
                        }
                    }
                })
                .map_err(|e| e.to_string())?
        };
        st.pump = Some(pump);
        Ok(st)
    }

    pub fn control(&self) -> StreamControl {
        StreamControl {
            shared: self.shared.clone(),
            null_tick: self.null_tick.clone(),
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            unit: self.unit.clone(),
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.control().start()
    }

    pub fn stop(&mut self) {
        self.control().stop()
    }
}

impl Drop for OutputStream {
    fn drop(&mut self) {
        self.stop();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        drop(self.unit.take()); // disposes the AU on aw2-coreaudio once the last Arc drops
        self.shared.quit.store(true, Ordering::Release);
        self.shared.sema.signal();
        if let Some(t) = self.clock.take() {
            let _ = t.join();
        }
        if let Some(t) = self.pump.take() {
            let _ = t.join();
        }
        if let Some(lb) = self.shared.loopback() {
            if lb.managed_by_stream {
                super::audioclient::unregister_loopback_source(&lb.ep_id, lb.source_id);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Mach semaphore (semaphore_signal is safe on realtime threads; no
// CoreFoundation / libdispatch involved).
// ---------------------------------------------------------------------------

extern "C" {
    static mach_task_self_: u32;
    fn semaphore_create(task: u32, sem: *mut u32, policy: i32, value: i32) -> i32;
    fn semaphore_destroy(task: u32, sem: u32) -> i32;
    fn semaphore_signal(sem: u32) -> i32;
    fn semaphore_wait(sem: u32) -> i32;
}

struct Semaphore(u32);

impl Semaphore {
    fn new() -> Semaphore {
        let mut s = 0u32;
        let kr = unsafe { semaphore_create(mach_task_self_, &mut s, 0 /* SYNC_POLICY_FIFO */, 0) };
        assert_eq!(kr, 0, "semaphore_create failed: {kr}");
        Semaphore(s)
    }
    #[inline]
    fn signal(&self) {
        unsafe { semaphore_signal(self.0) };
    }
    /// Block until signalled (returns false on interruption/abort).
    fn wait(&self) -> bool {
        unsafe { semaphore_wait(self.0) == 0 }
    }
}

impl Drop for Semaphore {
    fn drop(&mut self) {
        unsafe { semaphore_destroy(mach_task_self_, self.0) };
    }
}

// ---------------------------------------------------------------------------
// CoreAudio FFI (subset). Constants are FourCCs from CoreAudio/AudioHardware*.h
// and AudioUnit/AudioUnitProperties.h. Everything in here runs on the
// aw2-coreaudio control thread, except `render` (CoreAudio IO thread).
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod ca {
    use super::*;
    use std::ffi::c_void;

    type OSStatus = i32;
    type AudioObjectID = u32;
    type CFStringRef = *const c_void;
    pub type AudioUnit = *mut c_void;
    type AudioComponent = *mut c_void;

    const fn fourcc(s: &[u8; 4]) -> u32 {
        ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | s[3] as u32
    }

    const kAudioObjectSystemObject: AudioObjectID = 1;
    const kAudioObjectPropertyScopeGlobal: u32 = fourcc(b"glob");
    const kAudioDevicePropertyScopeInput: u32 = fourcc(b"inpt");
    const kAudioDevicePropertyScopeOutput: u32 = fourcc(b"outp");
    const kAudioObjectPropertyElementMain: u32 = 0;
    const kAudioHardwarePropertyDevices: u32 = fourcc(b"dev#");
    const kAudioHardwarePropertyDefaultInputDevice: u32 = fourcc(b"dIn ");
    const kAudioHardwarePropertyDefaultOutputDevice: u32 = fourcc(b"dOut");
    const kAudioHardwarePropertyRunLoop: u32 = fourcc(b"rnlp");
    const kAudioDevicePropertyDeviceIsAlive: u32 = fourcc(b"livn");
    const kAudioDevicePropertyStreamConfiguration: u32 = fourcc(b"slay");
    const kAudioDevicePropertyNominalSampleRate: u32 = fourcc(b"nsrt");
    const kAudioDevicePropertyDeviceUID: u32 = fourcc(b"uid ");
    const kAudioObjectPropertyName: u32 = fourcc(b"lnam");
    const kAudioDevicePropertyBufferFrameSize: u32 = fourcc(b"fsiz");
    const kAudioDevicePropertyIOThreadOSWorkgroup: u32 = fourcc(b"oswg");
    const kAudioDevicePropertyProcessorOverload: u32 = fourcc(b"over");
    const kAudioDevicePropertyLatency: u32 = fourcc(b"ltnc");
    const kAudioDevicePropertySafetyOffset: u32 = fourcc(b"saft");
    const kAudioDevicePropertyDataSource: u32 = fourcc(b"ssrc");
    const kAudioDevicePropertyTransportType: u32 = fourcc(b"tran");
    const kAudioDeviceTransportTypeBluetooth: u32 = fourcc(b"blue");
    const kIOAudioOutputPortSubTypeHeadphones: u32 = fourcc(b"hdpn");
    const kAudioHardwareServiceDeviceProperty_VirtualMainVolume: u32 = fourcc(b"vmvc");
    const kAudioDevicePropertyVolumeScalar: u32 = fourcc(b"volm");
    const kAudioDevicePropertyMute: u32 = fourcc(b"mute");
    const kAudioDevicePropertyVolumeRangeDecibels: u32 = fourcc(b"vdb#");
    const kAudioDevicePropertyStreamFormat: u32 = fourcc(b"sfmt");
    const kAudioTapPropertyFormat: u32 = fourcc(b"tfmt");

    const kAudioUnitType_Output: u32 = fourcc(b"auou");
    const kAudioUnitSubType_HALOutput: u32 = fourcc(b"ahal");
    const kAudioUnitSubType_DefaultOutput: u32 = fourcc(b"def ");
    const kAudioUnitManufacturer_Apple: u32 = fourcc(b"appl");
    const kAudioOutputUnitProperty_CurrentDevice: u32 = 2000;
    const kAudioOutputUnitProperty_OSWorkgroup: u32 = 2015;
    const kAudioUnitProperty_StreamFormat: u32 = 8;
    const kAudioUnitProperty_SetRenderCallback: u32 = 23;
    const kAudioUnitProperty_MaximumFramesPerSlice: u32 = 14;
    const kAudioUnitScope_Global: u32 = 0;
    const kAudioUnitScope_Input: u32 = 1;
    const kAudioFormatLinearPCM: u32 = fourcc(b"lpcm");
    const kAudioFormatFlagIsFloat: u32 = 1;
    const kAudioFormatFlagIsPacked: u32 = 8;
    const kAudioFormatFlagIsNonInterleaved: u32 = 1 << 5;
    const kAudioUnitRenderAction_OutputIsSilence: u32 = 1 << 4;
    const kCFStringEncodingUTF8: u32 = 0x0800_0100;

    /// Slice limit (CoreAudio raises the slice to 4096 when the display sleeps).
    pub const MAX_SLICE: u32 = 4096;

    #[repr(C)]
    struct AudioObjectPropertyAddress {
        mSelector: u32,
        mScope: u32,
        mElement: u32,
    }

    #[repr(C)]
    struct AudioComponentDescription {
        componentType: u32,
        componentSubType: u32,
        componentManufacturer: u32,
        componentFlags: u32,
        componentFlagsMask: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct AudioStreamBasicDescription {
        mSampleRate: f64,
        mFormatID: u32,
        mFormatFlags: u32,
        mBytesPerPacket: u32,
        mFramesPerPacket: u32,
        mBytesPerFrame: u32,
        mChannelsPerFrame: u32,
        mBitsPerChannel: u32,
        mReserved: u32,
    }

    #[repr(C)]
    struct AudioBuffer {
        mNumberChannels: u32,
        mDataByteSize: u32,
        mData: *mut c_void,
    }

    #[repr(C)]
    struct AudioBufferList {
        mNumberBuffers: u32,
        mBuffers: [AudioBuffer; 1],
    }

    type AURenderCallback =
        unsafe extern "C" fn(refcon: *mut c_void, flags: *mut u32, ts: *const c_void, bus: u32, frames: u32, data: *mut AudioBufferList) -> OSStatus;

    #[repr(C)]
    struct AURenderCallbackStruct {
        inputProc: AURenderCallback,
        inputProcRefCon: *mut c_void,
    }

    type ListenerProc = unsafe extern "C" fn(id: AudioObjectID, n: u32, addrs: *const AudioObjectPropertyAddress, client: *mut c_void) -> OSStatus;

    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectHasProperty(id: AudioObjectID, addr: *const AudioObjectPropertyAddress) -> u8;
        fn AudioObjectIsPropertySettable(
            id: AudioObjectID,
            addr: *const AudioObjectPropertyAddress,
            is_settable: *mut u8,
        ) -> OSStatus;
        fn AudioObjectAddPropertyListener(id: AudioObjectID, addr: *const AudioObjectPropertyAddress, proc_: ListenerProc, client: *mut c_void) -> OSStatus;
        fn AudioObjectRemovePropertyListener(id: AudioObjectID, addr: *const AudioObjectPropertyAddress, proc_: ListenerProc, client: *mut c_void) -> OSStatus;
        fn AudioObjectSetPropertyData(
            id: AudioObjectID,
            addr: *const AudioObjectPropertyAddress,
            qsize: u32,
            qdata: *const c_void,
            size: u32,
            data: *const c_void,
        ) -> OSStatus;
        fn AudioObjectGetPropertyDataSize(id: AudioObjectID, addr: *const AudioObjectPropertyAddress, qsize: u32, qdata: *const c_void, size: *mut u32) -> OSStatus;
        fn AudioObjectGetPropertyData(
            id: AudioObjectID,
            addr: *const AudioObjectPropertyAddress,
            qsize: u32,
            qdata: *const c_void,
            size: *mut u32,
            data: *mut c_void,
        ) -> OSStatus;
    }

    #[link(name = "AudioToolbox", kind = "framework")]
    extern "C" {
        fn AudioComponentFindNext(c: AudioComponent, desc: *const AudioComponentDescription) -> AudioComponent;
        fn AudioComponentInstanceNew(c: AudioComponent, out: *mut AudioUnit) -> OSStatus;
        fn AudioComponentInstanceDispose(u: AudioUnit) -> OSStatus;
        fn AudioUnitSetProperty(u: AudioUnit, id: u32, scope: u32, elem: u32, data: *const c_void, size: u32) -> OSStatus;
        fn AudioUnitGetProperty(u: AudioUnit, id: u32, scope: u32, elem: u32, data: *mut c_void, size: *mut u32) -> OSStatus;
        fn AudioUnitInitialize(u: AudioUnit) -> OSStatus;
        fn AudioUnitUninitialize(u: AudioUnit) -> OSStatus;
        fn AudioOutputUnitStart(u: AudioUnit) -> OSStatus;
        fn AudioOutputUnitStop(u: AudioUnit) -> OSStatus;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringGetCString(s: CFStringRef, buf: *mut u8, size: isize, enc: u32) -> u8;
        fn CFRelease(o: *const c_void);
    }

    fn addr(sel: u32, scope: u32) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress { mSelector: sel, mScope: scope, mElement: kAudioObjectPropertyElementMain }
    }

    unsafe fn get<T: Default>(id: AudioObjectID, sel: u32, scope: u32) -> Option<T> {
        let a = addr(sel, scope);
        let mut v = T::default();
        let mut size = std::mem::size_of::<T>() as u32;
        let st = AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut size, &mut v as *mut T as *mut c_void);
        (st == 0).then_some(v)
    }

    unsafe fn get_bytes(id: AudioObjectID, sel: u32, scope: u32) -> Option<Vec<u8>> {
        let a = addr(sel, scope);
        let mut size = 0u32;
        if AudioObjectGetPropertyDataSize(id, &a, 0, std::ptr::null(), &mut size) != 0 {
            return None;
        }
        // u64-backed for AudioBufferList alignment.
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        if AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut size, buf.as_mut_ptr() as *mut c_void) != 0 {
            return None;
        }
        let bytes = std::slice::from_raw_parts(buf.as_ptr() as *const u8, size as usize);
        Some(bytes.to_vec())
    }

    unsafe fn get_string(id: AudioObjectID, sel: u32) -> Option<String> {
        let a = addr(sel, kAudioObjectPropertyScopeGlobal);
        let mut s: CFStringRef = std::ptr::null();
        let mut size = std::mem::size_of::<CFStringRef>() as u32;
        if AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut size, &mut s as *mut _ as *mut c_void) != 0 || s.is_null() {
            return None;
        }
        let mut buf = vec![0u8; 1024];
        let ok = CFStringGetCString(s, buf.as_mut_ptr(), buf.len() as isize, kCFStringEncodingUTF8) != 0;
        CFRelease(s);
        if !ok {
            return None;
        }
        let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..n]).into_owned())
    }

    unsafe fn stream_channels(id: AudioObjectID, scope: u32) -> u32 {
        let Some(b) = get_bytes(id, kAudioDevicePropertyStreamConfiguration, scope) else { return 0 };
        if b.len() < 4 {
            return 0;
        }
        let n = u32::from_ne_bytes(b[0..4].try_into().unwrap()) as usize;
        // AudioBufferList: u32 count, pad to 8, then {u32 ch, u32 size, ptr} x n.
        (0..n)
            .filter_map(|i| b.get(8 + i * 16..12 + i * 16))
            .map(|c| u32::from_ne_bytes(c.try_into().unwrap()))
            .sum()
    }

    pub fn default_output() -> Option<u32> {
        unsafe { get::<u32>(kAudioObjectSystemObject, kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyScopeGlobal) }.filter(|&d| d != 0)
    }

    pub fn default_input() -> Option<u32> {
        unsafe { get::<u32>(kAudioObjectSystemObject, kAudioHardwarePropertyDefaultInputDevice, kAudioObjectPropertyScopeGlobal) }.filter(|&d| d != 0)
    }

    /// Read-only metadata query for the host CoreAudio default input device.
    /// Never opens an input AudioUnit or IO proc, so macOS TCC microphone
    /// permission prompts are never triggered.
    pub fn input_devices() -> Vec<DeviceInfo> {
        let mut v = Vec::new();
        unsafe {
            let Some(id) = default_input() else {
                return v;
            };
            if get::<u32>(id, kAudioDevicePropertyDeviceIsAlive, kAudioObjectPropertyScopeGlobal) == Some(0) {
                return v;
            }
            let ch = stream_channels(id, kAudioDevicePropertyScopeInput);
            if ch == 0 {
                return v;
            }
            let rate = get::<f64>(id, kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal).unwrap_or(48000.0);
            let io = get::<u32>(id, kAudioDevicePropertyBufferFrameSize, kAudioObjectPropertyScopeGlobal).unwrap_or(512);
            let lat = get::<u32>(id, kAudioDevicePropertyLatency, kAudioDevicePropertyScopeInput).unwrap_or(0)
                + get::<u32>(id, kAudioDevicePropertySafetyOffset, kAudioDevicePropertyScopeInput).unwrap_or(0)
                + io;
            v.push(DeviceInfo {
                id,
                uid: get_string(id, kAudioDevicePropertyDeviceUID).unwrap_or_else(|| format!("coreaudio-in-{id}")),
                name: get_string(id, kAudioObjectPropertyName).unwrap_or_else(|| "Default Microphone".into()),
                rate: rate.round() as u32,
                channels: ch,
                io_frames: io,
                latency_frames: lat,
                headphones: false,
                is_default: true,
            });
        }
        v
    }

    pub fn output_devices() -> Vec<DeviceInfo> {
        let mut v = Vec::new();
        unsafe {
            let Some(b) = get_bytes(kAudioObjectSystemObject, kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal) else {
                log::warn!(target: "audio", "CoreAudio: cannot list devices");
                return v;
            };
            let def = default_output();
            let mut ids = Vec::new();
            for c in b.chunks_exact(4) {
                let id = u32::from_ne_bytes(c.try_into().unwrap());
                let ch = stream_channels(id, kAudioDevicePropertyScopeOutput);
                if ch == 0 {
                    continue;
                }
                ids.push(id);
                if get::<u32>(id, kAudioDevicePropertyDeviceIsAlive, kAudioObjectPropertyScopeGlobal) == Some(0) {
                    continue; // going away; its 'dev#' notification follows
                }
                let rate = get::<f64>(id, kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal).unwrap_or(48000.0);
                let io = get::<u32>(id, kAudioDevicePropertyBufferFrameSize, kAudioObjectPropertyScopeGlobal).unwrap_or(512);
                let lat = get::<u32>(id, kAudioDevicePropertyLatency, kAudioDevicePropertyScopeOutput).unwrap_or(0)
                    + get::<u32>(id, kAudioDevicePropertySafetyOffset, kAudioDevicePropertyScopeOutput).unwrap_or(0)
                    + io;
                let transport = get::<u32>(id, kAudioDevicePropertyTransportType, kAudioObjectPropertyScopeGlobal).unwrap_or(0);
                let source = get::<u32>(id, kAudioDevicePropertyDataSource, kAudioDevicePropertyScopeOutput).unwrap_or(0);
                let info = DeviceInfo {
                    id,
                    uid: get_string(id, kAudioDevicePropertyDeviceUID).unwrap_or_else(|| format!("coreaudio-{id}")),
                    name: get_string(id, kAudioObjectPropertyName).unwrap_or_else(|| format!("Audio device {id}")),
                    rate: rate.round() as u32,
                    channels: ch,
                    io_frames: io,
                    latency_frames: lat,
                    headphones: source == kIOAudioOutputPortSubTypeHeadphones || transport == kAudioDeviceTransportTypeBluetooth,
                    is_default: Some(id) == def,
                };
                if info.is_default {
                    v.insert(0, info);
                } else {
                    v.push(info);
                }
            }
            if WATCHING.load(Ordering::Relaxed) {
                sync_alive_listeners(&ids);
            }
        }
        v
    }

    // -- device-change listeners -------------------------------------------

    static ON_CHANGE: OnceLock<fn()> = OnceLock::new();
    static WATCHING: AtomicBool = AtomicBool::new(false);
    /// Devices with a 'livn' listener (control thread only).
    static ALIVE_WATCHED: Mutex<Vec<AudioObjectID>> = Mutex::new(Vec::new());

    /// HAL notification thread: only forwards to the registered hook.
    unsafe extern "C" fn listener(_id: AudioObjectID, _n: u32, _addrs: *const AudioObjectPropertyAddress, _client: *mut c_void) -> OSStatus {
        if let Some(f) = ON_CHANGE.get() {
            f();
        }
        0
    }

    fn sync_alive_listeners(ids: &[AudioObjectID]) {
        let a = addr(kAudioDevicePropertyDeviceIsAlive, kAudioObjectPropertyScopeGlobal);
        let (to_remove, to_add): (Vec<AudioObjectID>, Vec<AudioObjectID>) = {
            let w = ALIVE_WATCHED.lock().unwrap();
            let rem = w.iter().copied().filter(|id| !ids.contains(id)).collect();
            let add = ids.iter().copied().filter(|id| !w.contains(id)).collect();
            (rem, add)
        };
        // Never hold ALIVE_WATCHED across CoreAudio HAL listener add/remove calls.
        for id in &to_remove {
            unsafe { AudioObjectRemovePropertyListener(*id, &a, listener, std::ptr::null_mut()) }; // fails harmlessly if the device is gone
        }
        let mut added = Vec::new();
        for id in to_add {
            if unsafe { AudioObjectAddPropertyListener(id, &a, listener, std::ptr::null_mut()) } == 0 {
                added.push(id);
            }
        }
        let mut w = ALIVE_WATCHED.lock().unwrap();
        w.retain(|id| !to_remove.contains(id));
        for id in added {
            if !w.contains(&id) {
                w.push(id);
            }
        }
    }

    /// Install the device-list, default-output and per-device alive listeners
    /// (once); `f` runs on the HAL notification thread for every change.
    pub fn watch(f: fn()) -> Result<(), String> {
        if ON_CHANGE.set(f).is_err() {
            return Ok(());
        }
        unsafe {
            // Deliver on the HAL's own thread instead of the main run loop
            // (which nobody runs in the loader).
            let rl: *const c_void = std::ptr::null();
            let a = addr(kAudioHardwarePropertyRunLoop, kAudioObjectPropertyScopeGlobal);
            let st = AudioObjectSetPropertyData(kAudioObjectSystemObject, &a, 0, std::ptr::null(), std::mem::size_of_val(&rl) as u32, &rl as *const _ as *const c_void);
            if st != 0 {
                log::debug!(target: "audio", "CoreAudio: set kAudioHardwarePropertyRunLoop = NULL failed ({st}); notifications may need a run loop");
            }
            for sel in [kAudioHardwarePropertyDevices, kAudioHardwarePropertyDefaultOutputDevice] {
                check(AudioObjectAddPropertyListener(kAudioObjectSystemObject, &addr(sel, kAudioObjectPropertyScopeGlobal), listener, std::ptr::null_mut()), "AudioObjectAddPropertyListener")?;
            }
        }
        WATCHING.store(true, Ordering::Relaxed);
        let _ = output_devices(); // installs the alive listeners
        Ok(())
    }

    /// Make `id` the system default output device.
    pub fn set_default_output(id: AudioObjectID) -> Result<(), String> {
        let a = addr(kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyScopeGlobal);
        check(unsafe { AudioObjectSetPropertyData(kAudioObjectSystemObject, &a, 0, std::ptr::null(), 4, &id as *const u32 as *const c_void) }, "set DefaultOutputDevice")
    }

    /// Query CoreAudio HAL device master scalar volume `[0.0, 1.0]`.
    pub fn device_volume_scalar(id: AudioObjectID, is_capture: bool) -> Option<f32> {
        let scope = if is_capture { kAudioDevicePropertyScopeInput } else { kAudioDevicePropertyScopeOutput };
        unsafe {
            get::<f32>(id, kAudioHardwareServiceDeviceProperty_VirtualMainVolume, scope)
                .or_else(|| get::<f32>(id, kAudioDevicePropertyVolumeScalar, scope))
                .map(|v| v.clamp(0.0, 1.0))
        }
    }

    /// Set CoreAudio HAL device master scalar volume `[0.0, 1.0]`.
    pub fn set_device_volume_scalar(id: AudioObjectID, is_capture: bool, scalar: f32) -> bool {
        let scope = if is_capture { kAudioDevicePropertyScopeInput } else { kAudioDevicePropertyScopeOutput };
        let v = scalar.clamp(0.0, 1.0);
        unsafe {
            let a_vm = addr(kAudioHardwareServiceDeviceProperty_VirtualMainVolume, scope);
            if AudioObjectSetPropertyData(id, &a_vm, 0, std::ptr::null(), 4, &v as *const f32 as *const c_void) == 0 {
                return true;
            }
            let a_vs = addr(kAudioDevicePropertyVolumeScalar, scope);
            AudioObjectSetPropertyData(id, &a_vs, 0, std::ptr::null(), 4, &v as *const f32 as *const c_void) == 0
        }
    }

    /// Query CoreAudio HAL per-channel scalar volume `[0.0, 1.0]` (`channel` is 0-based -> CoreAudio element `channel + 1`).
    pub fn device_channel_volume_scalar(id: AudioObjectID, is_capture: bool, channel: u32) -> Option<f32> {
        let scope = if is_capture { kAudioDevicePropertyScopeInput } else { kAudioDevicePropertyScopeOutput };
        let a = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyVolumeScalar,
            mScope: scope,
            mElement: channel.saturating_add(1),
        };
        let mut v: f32 = 0.0;
        let mut n = std::mem::size_of::<f32>() as u32;
        if unsafe { AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut n, &mut v as *mut f32 as *mut c_void) } == 0
            && n == 4
        {
            Some(v.clamp(0.0, 1.0))
        } else {
            None
        }
    }

    /// Set CoreAudio HAL per-channel scalar volume `[0.0, 1.0]` (`channel` is 0-based -> CoreAudio element `channel + 1`).
    pub fn set_device_channel_volume_scalar(id: AudioObjectID, is_capture: bool, channel: u32, scalar: f32) -> bool {
        let scope = if is_capture { kAudioDevicePropertyScopeInput } else { kAudioDevicePropertyScopeOutput };
        let a = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyVolumeScalar,
            mScope: scope,
            mElement: channel.saturating_add(1),
        };
        let v = scalar.clamp(0.0, 1.0);
        unsafe { AudioObjectSetPropertyData(id, &a, 0, std::ptr::null(), 4, &v as *const f32 as *const c_void) == 0 }
    }

    /// Query CoreAudio HAL device mute flag.
    pub fn device_mute(id: AudioObjectID, is_capture: bool) -> Option<bool> {
        let scope = if is_capture { kAudioDevicePropertyScopeInput } else { kAudioDevicePropertyScopeOutput };
        unsafe { get::<u32>(id, kAudioDevicePropertyMute, scope).map(|m| m != 0) }
    }

    /// Set CoreAudio HAL device mute flag.
    pub fn set_device_mute(id: AudioObjectID, is_capture: bool, mute: bool) -> bool {
        let scope = if is_capture { kAudioDevicePropertyScopeInput } else { kAudioDevicePropertyScopeOutput };
        let m: u32 = u32::from(mute);
        let a = addr(kAudioDevicePropertyMute, scope);
        unsafe { AudioObjectSetPropertyData(id, &a, 0, std::ptr::null(), 4, &m as *const u32 as *const c_void) == 0 }
    }

    /// Query CoreAudio HAL device decibel range `(min_db, max_db)`.
    pub fn device_volume_range_db(id: AudioObjectID, is_capture: bool) -> Option<(f32, f32)> {
        #[repr(C)]
        #[derive(Default)]
        struct AudioValueRange {
            min: f64,
            max: f64,
        }
        let scope = if is_capture { kAudioDevicePropertyScopeInput } else { kAudioDevicePropertyScopeOutput };
        unsafe {
            let r = get::<AudioValueRange>(id, kAudioDevicePropertyVolumeRangeDecibels, scope)?;
            if r.min.is_finite() && r.max.is_finite() && r.max > r.min {
                Some((r.min as f32, r.max as f32))
            } else {
                None
            }
        }
    }

    /// Check whether a CoreAudio HAL property exists and is writable for `(id, selector, scope, element)`.
    unsafe fn property_is_settable(id: AudioObjectID, selector: u32, scope: u32, element: u32) -> bool {
        let a = AudioObjectPropertyAddress {
            mSelector: selector,
            mScope: scope,
            mElement: element,
        };
        if AudioObjectHasProperty(id, &a) == 0 {
            return false;
        }
        let mut settable: u8 = 0;
        AudioObjectIsPropertySettable(id, &a, &mut settable) == 0 && settable != 0
    }

    /// Query whether CoreAudio HAL exposes writable hardware `(volume, mute)` controls on `id`.
    pub fn device_hardware_volume_support(id: AudioObjectID, is_capture: bool, channels: u32) -> (bool, bool) {
        let scope = if is_capture { kAudioDevicePropertyScopeInput } else { kAudioDevicePropertyScopeOutput };
        unsafe {
            let mut hw_vol = property_is_settable(id, kAudioHardwareServiceDeviceProperty_VirtualMainVolume, scope, 0)
                || property_is_settable(id, kAudioDevicePropertyVolumeScalar, scope, 0);
            if !hw_vol {
                for ch in 1..=channels.clamp(1, 8) {
                    if property_is_settable(id, kAudioDevicePropertyVolumeScalar, scope, ch) {
                        hw_vol = true;
                        break;
                    }
                }
            }
            let hw_mute = property_is_settable(id, kAudioDevicePropertyMute, scope, 0);
            (hw_vol, hw_mute)
        }
    }

    struct TapIoCtx {
        ring: Arc<Ring>,
        converter: TapFormatConverter,
        non_interleaved: bool,
        src_channels: usize,
        interleave_buf: Vec<f32>,
    }

    /// Construct a `CATapDescription` scoped to `device_uid` (stream 0) when a specific
    /// output endpoint UID is supplied, or a stereo global tap when `device_uid` is `None`.
    /// Returns a retained Objective-C `CATapDescription*` that the caller must `release`.
    pub(super) unsafe fn build_tap_description(
        device_uid: Option<&str>,
    ) -> Result<*mut objc2::runtime::AnyObject, String> {
        use objc2::msg_send;
        use objc2::runtime::{AnyClass, AnyObject};
        use objc2_foundation::{NSArray, NSString};

        let Some(cls) = AnyClass::get(c"CATapDescription") else {
            return Err("CATapDescription class unavailable (requires macOS 14.2+)".into());
        };
        let alloc_obj: *mut AnyObject = msg_send![cls, alloc];
        if alloc_obj.is_null() {
            return Err("CATapDescription alloc returned null".into());
        }
        let empty_arr = NSArray::<AnyObject>::new();
        let tap_desc: *mut AnyObject = match device_uid {
            Some(uid) => {
                if uid.is_empty() || uid == "aw2-null" {
                    let _: () = msg_send![alloc_obj, release];
                    return Err("ProcessTap requires a valid output device UID".into());
                }
                let uid_ns = NSString::from_str(uid);
                msg_send![
                    alloc_obj,
                    initExcludingProcesses: &*empty_arr,
                    andDeviceUID: &*uid_ns,
                    withStream: 0isize
                ]
            }
            None => msg_send![alloc_obj, initStereoGlobalTapButExcludeProcesses: &*empty_arr],
        };
        if tap_desc.is_null() {
            return Err("CATapDescription init returned null".into());
        }
        Ok(tap_desc)
    }

    /// macOS 14.2+ CoreAudio Process Tap (`AudioHardwareCreateProcessTap` + private
    /// aggregate device + IOProc) for system/endpoint loopback capture.
    /// Dynamically resolved via `dlsym` so older macOS versions degrade cleanly.
    pub struct ProcessTap {
        tap_id: AudioObjectID,
        agg_id: AudioObjectID,
        io_proc_id: *mut c_void,
        /// Heap-allocated context owned by `ProcessTap` and freed strictly AFTER
        /// `AudioDeviceStop` and `AudioDeviceDestroyIOProcID` in `Drop`.
        ctx: *mut TapIoCtx,
        destroy_tap_fn: unsafe extern "C" fn(AudioObjectID) -> OSStatus,
        destroy_agg_fn: unsafe extern "C" fn(AudioObjectID) -> OSStatus,
        stop_fn: unsafe extern "C" fn(AudioObjectID, *mut c_void) -> OSStatus,
        destroy_ioproc_fn: unsafe extern "C" fn(AudioObjectID, *mut c_void) -> OSStatus,
    }
    unsafe impl Send for ProcessTap {}

    impl ProcessTap {
        pub fn open(
            ring: Arc<Ring>,
            device_uid: Option<&str>,
            target_rate: u32,
            target_channels: u32,
        ) -> Result<Self, String> {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;
            use objc2_foundation::NSString;

            type CreateTapFn = unsafe extern "C" fn(*const AnyObject, *mut AudioObjectID) -> OSStatus;
            type DestroyTapFn = unsafe extern "C" fn(AudioObjectID) -> OSStatus;
            type CreateAggFn = unsafe extern "C" fn(*const c_void, *mut AudioObjectID) -> OSStatus;
            type DestroyAggFn = unsafe extern "C" fn(AudioObjectID) -> OSStatus;
            type IOProc = unsafe extern "C" fn(
                AudioObjectID,
                *const c_void,
                *const AudioBufferList,
                *const c_void,
                *mut AudioBufferList,
                *const c_void,
                *mut c_void,
            ) -> OSStatus;
            type CreateIOProcFn = unsafe extern "C" fn(AudioObjectID, IOProc, *mut c_void, *mut *mut c_void) -> OSStatus;
            type DestroyIOProcFn = unsafe extern "C" fn(AudioObjectID, *mut c_void) -> OSStatus;
            type StartStopFn = unsafe extern "C" fn(AudioObjectID, *mut c_void) -> OSStatus;

            unsafe extern "C" fn tap_ioproc(
                _dev: AudioObjectID,
                _now: *const c_void,
                in_data: *const AudioBufferList,
                _in_time: *const c_void,
                _out_data: *mut AudioBufferList,
                _out_time: *const c_void,
                client_data: *mut c_void,
            ) -> OSStatus {
                if in_data.is_null() || client_data.is_null() {
                    return 0;
                }
                let ctx = &mut *(client_data as *mut TapIoCtx);
                let nbufs = (*in_data).mNumberBuffers as usize;
                if nbufs == 0 {
                    return 0;
                }
                if ctx.non_interleaved {
                    let ch = ctx.src_channels.min(nbufs);
                    let bufs = std::slice::from_raw_parts((*in_data).mBuffers.as_ptr(), ch);
                    let frames = bufs
                        .iter()
                        .map(|b| if b.mData.is_null() { 0 } else { (b.mDataByteSize / 4) as usize })
                        .min()
                        .unwrap_or(0);
                    let cap_frames = ctx.interleave_buf.capacity() / ch.max(1);
                    let frames = frames.min(cap_frames);
                    if frames == 0 {
                        return 0;
                    }
                    ctx.interleave_buf.clear();
                    for f in 0..frames {
                        for b in bufs.iter() {
                            let s = *(b.mData as *const f32).add(f);
                            ctx.interleave_buf.push(s);
                        }
                    }
                    let converted = ctx.converter.convert(&ctx.interleave_buf);
                    if !converted.is_empty() {
                        ctx.ring.push(converted);
                    }
                } else {
                    let b0 = &(*in_data).mBuffers[0];
                    if !b0.mData.is_null() && b0.mDataByteSize >= 4 {
                        let samples = std::slice::from_raw_parts(
                            b0.mData as *const f32,
                            (b0.mDataByteSize / 4) as usize,
                        );
                        let converted = ctx.converter.convert(samples);
                        if !converted.is_empty() {
                            ctx.ring.push(converted);
                        }
                    }
                }
                0
            }

            unsafe {
                let sym = |name: &std::ffi::CStr| -> Result<*mut c_void, String> {
                    let p = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
                    if p.is_null() {
                        Err(format!("CoreAudio symbol {:?} unavailable", name))
                    } else {
                        Ok(p)
                    }
                };
                let create_tap: CreateTapFn = std::mem::transmute(sym(c"AudioHardwareCreateProcessTap")?);
                let destroy_tap: DestroyTapFn = std::mem::transmute(sym(c"AudioHardwareDestroyProcessTap")?);
                let create_agg: CreateAggFn = std::mem::transmute(sym(c"AudioHardwareCreateAggregateDevice")?);
                let destroy_agg: DestroyAggFn = std::mem::transmute(sym(c"AudioHardwareDestroyAggregateDevice")?);
                let create_ioproc: CreateIOProcFn = std::mem::transmute(sym(c"AudioDeviceCreateIOProcID")?);
                let destroy_ioproc: DestroyIOProcFn = std::mem::transmute(sym(c"AudioDeviceDestroyIOProcID")?);
                let start_dev: StartStopFn = std::mem::transmute(sym(c"AudioDeviceStart")?);
                let stop_dev: StartStopFn = std::mem::transmute(sym(c"AudioDeviceStop")?);

                let tap_desc = build_tap_description(device_uid)?;
                let tap_uuid: *mut AnyObject = msg_send![tap_desc, UUID];
                let tap_uid_ns: *mut NSString = msg_send![tap_uuid, UUIDString];
                let tap_uid = if !tap_uid_ns.is_null() {
                    (*tap_uid_ns).to_string()
                } else {
                    String::new()
                };

                let mut tap_id: AudioObjectID = 0;
                let st = create_tap(tap_desc, &mut tap_id);
                let _: () = msg_send![tap_desc, release];
                check(st, "AudioHardwareCreateProcessTap")?;
                if tap_uid.is_empty() {
                    let _ = destroy_tap(tap_id);
                    return Err("CATapDescription UUID empty".into());
                }

                // Create a private aggregate device hosting the process tap.
                #[link(name = "CoreFoundation", kind = "framework")]
                extern "C" {
                    static kCFTypeDictionaryKeyCallBacks: u8;
                    static kCFTypeDictionaryValueCallBacks: u8;
                    static kCFTypeArrayCallBacks: u8;
                    fn CFStringCreateWithCString(alloc: *const c_void, s: *const std::ffi::c_char, enc: u32) -> CFStringRef;
                    fn CFNumberCreate(alloc: *const c_void, ty: isize, v: *const c_void) -> *const c_void;
                    fn CFDictionaryCreate(alloc: *const c_void, k: *const *const c_void, v: *const *const c_void, n: isize, kcb: *const u8, vcb: *const u8) -> *const c_void;
                    fn CFArrayCreate(alloc: *const c_void, v: *const *const c_void, n: isize, cb: *const u8) -> *const c_void;
                }
                let cfstr = |s: &str| -> CFStringRef {
                    let c = std::ffi::CString::new(s).unwrap();
                    CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), kCFStringEncodingUTF8)
                };
                let make_dict = |kv: &[(&str, *const c_void)]| -> *const c_void {
                    let k: Vec<*const c_void> = kv.iter().map(|(k, _)| cfstr(k)).collect();
                    let v: Vec<*const c_void> = kv.iter().map(|(_, v)| *v).collect();
                    let d = CFDictionaryCreate(
                        std::ptr::null(),
                        k.as_ptr(),
                        v.as_ptr(),
                        kv.len() as isize,
                        &kCFTypeDictionaryKeyCallBacks,
                        &kCFTypeDictionaryValueCallBacks,
                    );
                    for p in k.into_iter().chain(v) {
                        CFRelease(p);
                    }
                    d
                };

                let one = 1i32;
                let tap_entry = make_dict(&[("uid", cfstr(&tap_uid))]);
                let tap_list = CFArrayCreate(std::ptr::null(), &tap_entry, 1, &kCFTypeArrayCallBacks);
                CFRelease(tap_entry);
                let agg_uid = format!("port-factory-tap-{}-{}", std::process::id(), tap_id);
                let mut kvs: Vec<(&str, *const c_void)> = vec![
                    ("uid", cfstr(&agg_uid)),
                    ("name", cfstr("Port Factory Loopback Tap")),
                    ("private", CFNumberCreate(std::ptr::null(), 3, &one as *const i32 as *const c_void)),
                    ("tapautostart", CFNumberCreate(std::ptr::null(), 3, &one as *const i32 as *const c_void)),
                    ("taps", tap_list),
                ];
                if let Some(uid) = device_uid {
                    if !uid.is_empty() && uid != "aw2-null" {
                        kvs.push(("master", cfstr(uid)));
                    }
                }
                let desc = make_dict(&kvs);
                let mut agg_id: AudioObjectID = 0;
                let st2 = create_agg(desc, &mut agg_id);
                CFRelease(desc);
                if st2 != 0 {
                    let _ = destroy_tap(tap_id);
                    return Err(format!("AudioHardwareCreateAggregateDevice for tap failed: {st2}"));
                }

                // Query actual ProcessTap stream format (rate, channels, interleaved vs planar, float32)
                // so the IOProc converts channel layout and resamples into the client's capture format.
                let tap_asbd = get::<AudioStreamBasicDescription>(tap_id, kAudioTapPropertyFormat, kAudioObjectPropertyScopeGlobal)
                    .or_else(|| get::<AudioStreamBasicDescription>(agg_id, kAudioDevicePropertyStreamFormat, kAudioDevicePropertyScopeInput));
                let (src_rate, src_channels, non_interleaved) = match tap_asbd {
                    Some(asbd) => {
                        let is_f32 = asbd.mFormatID == kAudioFormatLinearPCM
                            && (asbd.mFormatFlags & kAudioFormatFlagIsFloat) != 0
                            && asbd.mBitsPerChannel == 32;
                        if !is_f32 || asbd.mChannelsPerFrame == 0 || asbd.mChannelsPerFrame > 8 || asbd.mSampleRate <= 0.0 {
                            let _ = destroy_agg(agg_id);
                            let _ = destroy_tap(tap_id);
                            return Err(format!(
                                "ProcessTap unsupported stream format (fmt={:#x}, bits={}, ch={}, rate={})",
                                asbd.mFormatID, asbd.mBitsPerChannel, asbd.mChannelsPerFrame, asbd.mSampleRate
                            ));
                        }
                        (
                            asbd.mSampleRate.round() as u32,
                            asbd.mChannelsPerFrame,
                            (asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0,
                        )
                    }
                    None => (48_000, 2, false),
                };

                let ctx = Box::into_raw(Box::new(TapIoCtx {
                    ring,
                    converter: TapFormatConverter::new(src_rate, src_channels, target_rate, target_channels),
                    non_interleaved,
                    src_channels: src_channels.clamp(1, 8) as usize,
                    interleave_buf: Vec::with_capacity(4096 * src_channels.clamp(1, 8) as usize),
                }));

                let mut io_proc_id: *mut c_void = std::ptr::null_mut();
                let st3 = create_ioproc(agg_id, tap_ioproc, ctx as *mut c_void, &mut io_proc_id);
                if st3 != 0 {
                    drop(Box::from_raw(ctx));
                    let _ = destroy_agg(agg_id);
                    let _ = destroy_tap(tap_id);
                    return Err(format!("AudioDeviceCreateIOProcID failed: {st3}"));
                }
                let st4 = start_dev(agg_id, io_proc_id);
                if st4 != 0 {
                    let _ = destroy_ioproc(agg_id, io_proc_id);
                    drop(Box::from_raw(ctx));
                    let _ = destroy_agg(agg_id);
                    let _ = destroy_tap(tap_id);
                    return Err(format!("AudioDeviceStart(tap) failed: {st4}"));
                }
                Ok(Self {
                    tap_id,
                    agg_id,
                    io_proc_id,
                    ctx,
                    destroy_tap_fn: destroy_tap,
                    destroy_agg_fn: destroy_agg,
                    stop_fn: stop_dev,
                    destroy_ioproc_fn: destroy_ioproc,
                })
            }
        }
    }

    impl Drop for ProcessTap {
        fn drop(&mut self) {
            unsafe {
                let _ = (self.stop_fn)(self.agg_id, self.io_proc_id);
                let _ = (self.destroy_ioproc_fn)(self.agg_id, self.io_proc_id);
                let _ = (self.destroy_agg_fn)(self.agg_id);
                let _ = (self.destroy_tap_fn)(self.tap_id);
                if !self.ctx.is_null() {
                    drop(Box::from_raw(self.ctx));
                    self.ctx = std::ptr::null_mut();
                }
            }
        }
    }

    /// Process-private aggregate devices (tests: a hot-pluggable device that
    /// exists only for this process and disappears with it).
    #[cfg(test)]
    pub mod aggregate {
        use super::*;

        #[link(name = "CoreAudio", kind = "framework")]
        extern "C" {
            fn AudioHardwareCreateAggregateDevice(desc: *const c_void, out: *mut AudioObjectID) -> OSStatus;
            fn AudioHardwareDestroyAggregateDevice(id: AudioObjectID) -> OSStatus;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            static kCFTypeDictionaryKeyCallBacks: u8;
            static kCFTypeDictionaryValueCallBacks: u8;
            static kCFTypeArrayCallBacks: u8;
            fn CFStringCreateWithCString(alloc: *const c_void, s: *const std::ffi::c_char, enc: u32) -> CFStringRef;
            fn CFNumberCreate(alloc: *const c_void, ty: isize, v: *const c_void) -> *const c_void;
            fn CFDictionaryCreate(alloc: *const c_void, k: *const *const c_void, v: *const *const c_void, n: isize, kcb: *const u8, vcb: *const u8) -> *const c_void;
            fn CFArrayCreate(alloc: *const c_void, v: *const *const c_void, n: isize, cb: *const u8) -> *const c_void;
        }

        unsafe fn cfstr(s: &str) -> CFStringRef {
            let c = std::ffi::CString::new(s).unwrap();
            CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), kCFStringEncodingUTF8)
        }

        unsafe fn dict(kv: &[(&str, *const c_void)]) -> *const c_void {
            let k: Vec<*const c_void> = kv.iter().map(|(k, _)| cfstr(k)).collect();
            let v: Vec<*const c_void> = kv.iter().map(|(_, v)| *v).collect();
            let d = CFDictionaryCreate(std::ptr::null(), k.as_ptr(), v.as_ptr(), kv.len() as isize, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
            for p in k.into_iter().chain(v) {
                CFRelease(p);
            }
            d
        }

        /// Create a private aggregate device wrapping the device with UID `sub_uid`.
        pub fn create(uid: &str, name: &str, sub_uid: &str) -> Result<AudioObjectID, String> {
            unsafe {
                let one = 1i32;
                let sub = dict(&[("uid", cfstr(sub_uid))]);
                let subs = CFArrayCreate(std::ptr::null(), &sub, 1, &kCFTypeArrayCallBacks);
                CFRelease(sub);
                let desc = dict(&[
                    ("uid", cfstr(uid)),
                    ("name", cfstr(name)),
                    ("private", CFNumberCreate(std::ptr::null(), 3 /* kCFNumberSInt32Type */, &one as *const i32 as *const c_void)),
                    ("subdevices", subs),
                    ("master", cfstr(sub_uid)),
                ]);
                let mut id = 0;
                let st = AudioHardwareCreateAggregateDevice(desc, &mut id);
                CFRelease(desc);
                check(st, "AudioHardwareCreateAggregateDevice")?;
                Ok(id)
            }
        }

        pub fn destroy(id: AudioObjectID) -> Result<(), String> {
            check(unsafe { AudioHardwareDestroyAggregateDevice(id) }, "AudioHardwareDestroyAggregateDevice")
        }
    }

    /// HAL notification thread: tracks CoreAudio hardware IO cycle overloads (`'over'`).
    unsafe extern "C" fn overload_listener(
        id: AudioObjectID,
        _n: u32,
        _addrs: *const AudioObjectPropertyAddress,
        _client: *mut c_void,
    ) -> OSStatus {
        let n = HAL_OVERLOAD_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        log::warn!(target: "audio", "[AUDIO-DIAG:HAL_OVERLOAD dev={id}] CoreAudio processor overload #{n}");
        0
    }

    /// An output unit. Created, started, stopped and disposed on the control thread.
    pub struct Unit {
        au: AudioUnit,
        dev: u32,
        use_default: bool,
        wg_id: u64,
        overload_dev: Option<AudioObjectID>,
        _shared: Arc<StreamShared>,
    }
    unsafe impl Send for Unit {}

    #[derive(Clone, Copy)]
    pub struct Handle {
        au: AudioUnit,
        dev: u32,
        use_default: bool,
        wg_id: u64,
    }
    unsafe impl Send for Handle {}

    unsafe fn query_unit_workgroup(au: AudioUnit, dev: u32, use_default: bool) -> Option<workgroup::WorkgroupRef> {
        let mut wg: *mut c_void = std::ptr::null_mut();
        let mut sz = std::mem::size_of::<*mut c_void>() as u32;
        if AudioUnitGetProperty(
            au,
            kAudioOutputUnitProperty_OSWorkgroup,
            kAudioUnitScope_Global,
            0,
            &mut wg as *mut *mut c_void as *mut c_void,
            &mut sz,
        ) == 0
        {
            if let Some(r) = workgroup::WorkgroupRef::from_retained(wg) {
                return Some(r);
            }
        }
        let target_dev = if !use_default && dev != 0 {
            Some(dev)
        } else {
            let mut cur_dev: u32 = 0;
            let mut dsz = 4u32;
            if AudioUnitGetProperty(
                au,
                kAudioOutputUnitProperty_CurrentDevice,
                kAudioUnitScope_Global,
                0,
                &mut cur_dev as *mut u32 as *mut c_void,
                &mut dsz,
            ) == 0
                && cur_dev != 0
            {
                Some(cur_dev)
            } else {
                default_output()
            }
        }?;
        let mut hal_wg: *mut c_void = std::ptr::null_mut();
        let mut hsz = std::mem::size_of::<*mut c_void>() as u32;
        let a = addr(kAudioDevicePropertyIOThreadOSWorkgroup, kAudioObjectPropertyScopeGlobal);
        if AudioObjectGetPropertyData(
            target_dev,
            &a,
            0,
            std::ptr::null(),
            &mut hsz,
            &mut hal_wg as *mut *mut c_void as *mut c_void,
        ) == 0
        {
            workgroup::WorkgroupRef::from_retained(hal_wg)
        } else {
            None
        }
    }

    unsafe extern "C" fn render(refcon: *mut c_void, flags: *mut u32, _ts: *const c_void, _bus: u32, frames: u32, data: *mut AudioBufferList) -> OSStatus {
        let s = &*(refcon as *const StreamShared);
        let b = &mut (*data).mBuffers[0];
        if b.mData.is_null() {
            return 0;
        }
        let ch = s.ring.channels();
        let max_frames = (b.mDataByteSize as usize) / (4 * ch);
        let want = (frames as usize).min(max_frames);
        if want == 0 {
            return 0;
        }
        let out = std::slice::from_raw_parts_mut(b.mData as *mut f32, want * ch);
        if !s.started.load(Ordering::Acquire) {
            out.fill(0.0);
            *flags |= kAudioUnitRenderAction_OutputIsSilence;
            return 0;
        }
        let verbose = audio_verbose();
        let t0 = if verbose { crate::hitch::now_ns() } else { 0 };
        let (got, is_silent) = s.render_period(out, false);
        if is_silent {
            *flags |= kAudioUnitRenderAction_OutputIsSilence;
        } else {
            *flags &= !kAudioUnitRenderAction_OutputIsSilence;
        }
        s.consumed(want, got);
        if verbose {
            let dur = crate::hitch::now_ns().saturating_sub(t0);
            s.diag.max_cb_dur_ns.fetch_max(dur, Ordering::Relaxed);
        }
        0
    }

    fn check(st: OSStatus, what: &str) -> Result<(), String> {
        if st == 0 {
            return Ok(());
        }
        let b = (st as u32).to_be_bytes();
        let cc = if b.iter().all(|c| c.is_ascii_graphic()) { format!(" '{}'", String::from_utf8_lossy(&b)) } else { String::new() };
        Err(format!("{what} failed: OSStatus {st}{cc}"))
    }

    impl Unit {
        /// Returns the unit and the IO slice granted by the device.
        pub fn open(
            dev: u32,
            use_default: bool,
            rate: u32,
            channels: u16,
            shared: Arc<StreamShared>,
            io_request: u32,
            configure_device: bool,
        ) -> Result<(Unit, u32), String> {
            unsafe {
                let desc = AudioComponentDescription {
                    componentType: kAudioUnitType_Output,
                    componentSubType: if use_default { kAudioUnitSubType_DefaultOutput } else { kAudioUnitSubType_HALOutput },
                    componentManufacturer: kAudioUnitManufacturer_Apple,
                    componentFlags: 0,
                    componentFlagsMask: 0,
                };
                let comp = AudioComponentFindNext(std::ptr::null_mut(), &desc);
                if comp.is_null() {
                    return Err("output AudioComponent not found".into());
                }
                let mut au: AudioUnit = std::ptr::null_mut();
                check(AudioComponentInstanceNew(comp, &mut au), "AudioComponentInstanceNew")?;
                let refcon = Arc::as_ptr(&shared) as *mut c_void;
                let mut u = Unit { au, dev, use_default, wg_id: workgroup::alloc_id(), overload_dev: None, _shared: shared }; // disposes on early return
                let set = |id: u32, scope: u32, data: *const c_void, size: usize, what: &str| check(AudioUnitSetProperty(au, id, scope, 0, data, size as u32), what);
                if !use_default {
                    set(kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, &dev as *const u32 as *const c_void, 4, "set CurrentDevice")?;
                }
                let asbd = AudioStreamBasicDescription {
                    mSampleRate: rate as f64,
                    mFormatID: kAudioFormatLinearPCM,
                    mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
                    mBytesPerPacket: 4 * channels as u32,
                    mFramesPerPacket: 1,
                    mBytesPerFrame: 4 * channels as u32,
                    mChannelsPerFrame: channels as u32,
                    mBitsPerChannel: 32,
                    mReserved: 0,
                };
                set(kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, &asbd as *const _ as *const c_void, std::mem::size_of_val(&asbd), "set StreamFormat")?;
                // BufferFrameSize affects the shared device, unlike the
                // stream format and maximum slice of this particular unit.
                if configure_device {
                    if let Err(e) = set(kAudioDevicePropertyBufferFrameSize, kAudioUnitScope_Global, &io_request as *const u32 as *const c_void, 4, "set BufferFrameSize") {
                        log::debug!(target: "audio", "{e} (ignored)");
                    }
                }
                let mut granted = io_request;
                let mut sz = 4u32;
                if AudioUnitGetProperty(au, kAudioDevicePropertyBufferFrameSize, kAudioUnitScope_Global, 0, &mut granted as *mut u32 as *mut c_void, &mut sz) != 0 {
                    granted = io_request;
                }
                if !configure_device && granted == 0 {
                    return Err("CoreAudio output device has no usable IO period".into());
                }
                let maxf = MAX_SLICE;
                if let Err(e) = set(kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, &maxf as *const u32 as *const c_void, 4, "set MaximumFramesPerSlice") {
                    log::debug!(target: "audio", "{e} (ignored)");
                }
                let cb = AURenderCallbackStruct { inputProc: render, inputProcRefCon: refcon };
                set(kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, &cb as *const _ as *const c_void, std::mem::size_of_val(&cb), "set RenderCallback")?;
                check(AudioUnitInitialize(au), "AudioUnitInitialize")?;
                if let Some(wg) = query_unit_workgroup(au, dev, use_default) {
                    workgroup::register(u.wg_id, wg);
                }
                if audio_verbose() && dev != 0 {
                    let ov_addr = addr(kAudioDevicePropertyProcessorOverload, kAudioObjectPropertyScopeGlobal);
                    if AudioObjectAddPropertyListener(dev, &ov_addr, overload_listener, std::ptr::null_mut()) == 0 {
                        u.overload_dev = Some(dev);
                    }
                }
                log::info!(
                    target: "audio",
                    "CoreAudio: {} unit{}: client {rate} Hz {channels} ch float32, IO slice {granted} frames ({} {io_request})",
                    if use_default { "DefaultOutput" } else { "HALOutput" },
                    if use_default { String::new() } else { format!(" on device {dev}") },
                    if configure_device { "requested" } else { "enumerated" },
                );
                Ok((u, granted))
            }
        }

        pub fn handle(&self) -> Handle {
            Handle {
                au: self.au,
                dev: self.dev,
                use_default: self.use_default,
                wg_id: self.wg_id,
            }
        }
    }

    pub fn start(h: Handle) -> Result<(), String> {
        check(unsafe { AudioOutputUnitStart(h.au) }, "AudioOutputUnitStart")?;
        if let Some(wg) = unsafe { query_unit_workgroup(h.au, h.dev, h.use_default) } {
            workgroup::register(h.wg_id, wg);
        }
        Ok(())
    }

    pub fn stop(h: Handle) {
        unsafe { AudioOutputUnitStop(h.au) };
    }

    impl Drop for Unit {
        fn drop(&mut self) {
            workgroup::unregister(self.wg_id);
            unsafe {
                if let Some(dev) = self.overload_dev.take() {
                    let ov_addr = addr(kAudioDevicePropertyProcessorOverload, kAudioObjectPropertyScopeGlobal);
                    let _ = AudioObjectRemovePropertyListener(dev, &ov_addr, overload_listener, std::ptr::null_mut());
                }
                AudioOutputUnitStop(self.au);
                AudioUnitUninitialize(self.au);
                AudioComponentInstanceDispose(self.au);
            }
        }
    }
}

#[cfg(target_os = "ios")]
pub fn set_session_active(active: bool) {
    ca_sync(move || ca::session_active(active));
}

#[cfg(target_os = "ios")]
mod ca {
    use super::*;
    use std::ffi::c_void;

    type OSStatus = i32;
    pub type AudioUnit = *mut c_void;
    type AudioComponent = *mut c_void;

    const fn fourcc(s: &[u8; 4]) -> u32 {
        ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | s[3] as u32
    }

    const kAudioUnitType_Output: u32 = fourcc(b"auou");
    const kAudioUnitSubType_RemoteIO: u32 = fourcc(b"rioc");
    const kAudioUnitManufacturer_Apple: u32 = fourcc(b"appl");
    const kAudioUnitProperty_StreamFormat: u32 = 8;
    const kAudioUnitProperty_SetRenderCallback: u32 = 23;
    const kAudioUnitProperty_MaximumFramesPerSlice: u32 = 14;
    const kAudioOutputUnitProperty_EnableIO: u32 = 2003;
    const kAudioOutputUnitProperty_OSWorkgroup: u32 = 2015;
    const kAudioUnitScope_Global: u32 = 0;
    const kAudioUnitScope_Input: u32 = 1;
    const kAudioUnitScope_Output: u32 = 2;
    const kAudioFormatLinearPCM: u32 = fourcc(b"lpcm");
    const kAudioFormatFlagIsFloat: u32 = 1;
    const kAudioFormatFlagIsPacked: u32 = 8;
    const kAudioUnitRenderAction_OutputIsSilence: u32 = 1 << 4;

    pub const MAX_SLICE: u32 = 4096;

    #[repr(C)]
    struct AudioComponentDescription {
        componentType: u32,
        componentSubType: u32,
        componentManufacturer: u32,
        componentFlags: u32,
        componentFlagsMask: u32,
    }

    #[repr(C)]
    struct AudioStreamBasicDescription {
        mSampleRate: f64,
        mFormatID: u32,
        mFormatFlags: u32,
        mBytesPerPacket: u32,
        mFramesPerPacket: u32,
        mBytesPerFrame: u32,
        mChannelsPerFrame: u32,
        mBitsPerChannel: u32,
        mReserved: u32,
    }

    #[repr(C)]
    struct AudioBuffer {
        mNumberChannels: u32,
        mDataByteSize: u32,
        mData: *mut c_void,
    }

    #[repr(C)]
    struct AudioBufferList {
        mNumberBuffers: u32,
        mBuffers: [AudioBuffer; 1],
    }

    type AURenderCallback =
        unsafe extern "C" fn(refcon: *mut c_void, flags: *mut u32, ts: *const c_void, bus: u32, frames: u32, data: *mut AudioBufferList) -> OSStatus;

    #[repr(C)]
    struct AURenderCallbackStruct {
        inputProc: AURenderCallback,
        inputProcRefCon: *mut c_void,
    }

    #[link(name = "AudioToolbox", kind = "framework")]
    extern "C" {
        fn AudioComponentFindNext(c: AudioComponent, desc: *const AudioComponentDescription) -> AudioComponent;
        fn AudioComponentInstanceNew(c: AudioComponent, out: *mut AudioUnit) -> OSStatus;
        fn AudioComponentInstanceDispose(u: AudioUnit) -> OSStatus;
        fn AudioUnitSetProperty(u: AudioUnit, id: u32, scope: u32, elem: u32, data: *const c_void, size: u32) -> OSStatus;
        fn AudioUnitGetProperty(u: AudioUnit, id: u32, scope: u32, elem: u32, data: *mut c_void, size: *mut u32) -> OSStatus;
        fn AudioUnitInitialize(u: AudioUnit) -> OSStatus;
        fn AudioUnitUninitialize(u: AudioUnit) -> OSStatus;
        fn AudioOutputUnitStart(u: AudioUnit) -> OSStatus;
        fn AudioOutputUnitStop(u: AudioUnit) -> OSStatus;
    }

    #[link(name = "AVFAudio", kind = "framework")]
    extern "C" {}

    fn audio_session_timing(configure: bool) -> Result<(u32, u32), String> {
        use objc2::msg_send;
        use objc2::runtime::{AnyClass, AnyObject, Bool};
        use objc2_foundation::NSString;

        unsafe {
            let Some(cls) = AnyClass::get(c"AVAudioSession") else {
                return Err("AVAudioSession is unavailable".into());
            };
            let session: *mut AnyObject = msg_send![cls, sharedInstance];
            if session.is_null() {
                return Err("AVAudioSession has no shared instance".into());
            }
            if configure {
                let cat = NSString::from_str("AVAudioSessionCategoryPlayback");
                let mut err: *mut AnyObject = std::ptr::null_mut();
                let _: Bool = msg_send![session, setCategory: &*cat, error: &mut err];
                let mut err2: *mut AnyObject = std::ptr::null_mut();
                let _: Bool = msg_send![session, setActive: Bool::YES, error: &mut err2];
            }
            let sr: f64 = msg_send![session, sampleRate];
            let io_dur: f64 = msg_send![session, IOBufferDuration];
            if !configure {
                let frames = (io_dur * sr).round();
                if !sr.is_finite() || !(8000.0..=u32::MAX as f64).contains(&sr)
                    || !(1.0..=u32::MAX as f64).contains(&frames)
                {
                    return Err("AVAudioSession has no usable sample rate or IO period".into());
                }
                return Ok((sr.round() as u32, frames as u32));
            }
            let rate = if sr.is_finite() && sr >= 8000.0 { sr.round() as u32 } else { 48000 };
            let io_frames = if io_dur.is_finite() && io_dur > 0.0 {
                (io_dur * rate as f64).round().clamp(128.0, 2048.0) as u32
            } else {
                512
            };
            Ok((rate, io_frames))
        }
    }

    fn session_timing(configure: bool) -> Result<(u32, u32), String> {
        // Preserve the existing fallback for callers that configure the
        // session. A read-only caller must see an unavailable session.
        match audio_session_timing(configure) {
            Err(_) if configure => Ok((48000, 512)),
            result => result,
        }
    }

    pub fn output_devices(configure: bool) -> Result<Vec<DeviceInfo>, String> {
        let (rate, io_frames) = session_timing(configure)?;
        Ok(vec![DeviceInfo {
            id: 1,
            uid: "ios-remoteio-default".into(),
            name: "iOS Audio Output".into(),
            rate,
            channels: 2,
            io_frames,
            latency_frames: io_frames,
            headphones: false,
            is_default: true,
        }])
    }

    pub struct Unit {
        au: AudioUnit,
        wg_id: u64,
        _shared: Arc<StreamShared>,
    }
    unsafe impl Send for Unit {}

    #[derive(Clone, Copy)]
    pub struct Handle {
        au: AudioUnit,
        wg_id: u64,
    }
    unsafe impl Send for Handle {}

    unsafe fn query_unit_workgroup(au: AudioUnit) -> Option<workgroup::WorkgroupRef> {
        let mut wg: *mut c_void = std::ptr::null_mut();
        let mut sz = std::mem::size_of::<*mut c_void>() as u32;
        if AudioUnitGetProperty(
            au,
            kAudioOutputUnitProperty_OSWorkgroup,
            kAudioUnitScope_Global,
            0,
            &mut wg as *mut *mut c_void as *mut c_void,
            &mut sz,
        ) == 0
        {
            workgroup::WorkgroupRef::from_retained(wg)
        } else {
            None
        }
    }

    unsafe extern "C" fn render(refcon: *mut c_void, flags: *mut u32, _ts: *const c_void, _bus: u32, frames: u32, data: *mut AudioBufferList) -> OSStatus {
        let s = &*(refcon as *const StreamShared);
        let b = &mut (*data).mBuffers[0];
        if b.mData.is_null() {
            return 0;
        }
        let ch = s.ring.channels();
        let max_frames = (b.mDataByteSize as usize) / (4 * ch);
        let want = (frames as usize).min(max_frames);
        if want == 0 {
            return 0;
        }
        let out = std::slice::from_raw_parts_mut(b.mData as *mut f32, want * ch);
        if !s.started.load(Ordering::Acquire) {
            out.fill(0.0);
            *flags |= kAudioUnitRenderAction_OutputIsSilence;
            return 0;
        }
        let verbose = audio_verbose();
        let t0 = if verbose { crate::hitch::now_ns() } else { 0 };
        let (got, is_silent) = s.render_period(out, false);
        if is_silent {
            *flags |= kAudioUnitRenderAction_OutputIsSilence;
        } else {
            *flags &= !kAudioUnitRenderAction_OutputIsSilence;
        }
        s.consumed(want, got);
        if verbose {
            let dur = crate::hitch::now_ns().saturating_sub(t0);
            s.diag.max_cb_dur_ns.fetch_max(dur, Ordering::Relaxed);
        }
        0
    }

    fn check(st: OSStatus, what: &str) -> Result<(), String> {
        if st == 0 {
            return Ok(());
        }
        Err(format!("{what} failed: OSStatus {st}"))
    }

    impl Unit {
        pub fn open(
            _dev: u32,
            _use_default: bool,
            rate: u32,
            channels: u16,
            shared: Arc<StreamShared>,
            io_request: u32,
            configure_device: bool,
        ) -> Result<(Unit, u32), String> {
            let (_session_rate, granted) = session_timing(configure_device)?;
            unsafe {
                let desc = AudioComponentDescription {
                    componentType: kAudioUnitType_Output,
                    componentSubType: kAudioUnitSubType_RemoteIO,
                    componentManufacturer: kAudioUnitManufacturer_Apple,
                    componentFlags: 0,
                    componentFlagsMask: 0,
                };
                let comp = AudioComponentFindNext(std::ptr::null_mut(), &desc);
                if comp.is_null() {
                    return Err("RemoteIO AudioComponent not found".into());
                }
                let mut au: AudioUnit = std::ptr::null_mut();
                check(AudioComponentInstanceNew(comp, &mut au), "AudioComponentInstanceNew")?;
                let refcon = Arc::as_ptr(&shared) as *mut c_void;
                let u = Unit { au, wg_id: workgroup::alloc_id(), _shared: shared };
                let enable: u32 = 1;
                let _ = AudioUnitSetProperty(au, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Output, 0, &enable as *const u32 as *const c_void, 4);
                let asbd = AudioStreamBasicDescription {
                    mSampleRate: rate as f64,
                    mFormatID: kAudioFormatLinearPCM,
                    mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
                    mBytesPerPacket: 4 * channels as u32,
                    mFramesPerPacket: 1,
                    mBytesPerFrame: 4 * channels as u32,
                    mChannelsPerFrame: channels as u32,
                    mBitsPerChannel: 32,
                    mReserved: 0,
                };
                check(
                    AudioUnitSetProperty(au, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &asbd as *const _ as *const c_void, std::mem::size_of_val(&asbd) as u32),
                    "set StreamFormat",
                )?;
                let maxf = MAX_SLICE;
                let _ = AudioUnitSetProperty(au, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maxf as *const u32 as *const c_void, 4);
                let cb = AURenderCallbackStruct { inputProc: render, inputProcRefCon: refcon };
                check(
                    AudioUnitSetProperty(au, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &cb as *const _ as *const c_void, std::mem::size_of_val(&cb) as u32),
                    "set RenderCallback",
                )?;
                check(AudioUnitInitialize(au), "AudioUnitInitialize")?;
                if let Some(wg) = query_unit_workgroup(au) {
                    workgroup::register(u.wg_id, wg);
                }
                let slice = if granted > 0 { granted } else { io_request.max(128) };
                log::info!(target: "audio", "CoreAudio(iOS RemoteIO): client {rate} Hz {channels} ch float32, IO slice {slice} frames");
                Ok((u, slice))
            }
        }

        pub fn handle(&self) -> Handle {
            Handle { au: self.au, wg_id: self.wg_id }
        }
    }

    // All Unit operations, including Drop, run on the CoreAudio control thread.
    // Track requested playback separately from transient session availability.
    thread_local! {
        static PLAYING: std::cell::RefCell<Vec<(AudioUnit, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
        static PAUSED: Cell<bool> = const { Cell::new(false) };
    }

    pub fn session_active(active: bool) {
        PAUSED.set(!active);
        PLAYING.with_borrow(|units| {
            for &(unit, wg_id) in units {
                let status = unsafe {
                    if active { AudioOutputUnitStart(unit) } else { AudioOutputUnitStop(unit) }
                };
                if status != 0 {
                    log::warn!("RemoteIO session change failed: {status}");
                } else if active {
                    if let Some(wg) = unsafe { query_unit_workgroup(unit) } {
                        workgroup::register(wg_id, wg);
                    }
                }
            }
        });
    }

    pub fn start(h: Handle) -> Result<(), String> {
        if !PAUSED.get() {
            check(unsafe { AudioOutputUnitStart(h.au) }, "AudioOutputUnitStart")?;
            if let Some(wg) = unsafe { query_unit_workgroup(h.au) } {
                workgroup::register(h.wg_id, wg);
            }
        }
        PLAYING.with_borrow_mut(|units| {
            if !units.iter().any(|&(u, _)| u == h.au) {
                units.push((h.au, h.wg_id));
            }
        });
        Ok(())
    }

    pub fn stop(h: Handle) {
        PLAYING.with_borrow_mut(|units| units.retain(|&(u, _)| u != h.au));
        unsafe { AudioOutputUnitStop(h.au) };
    }

    impl Drop for Unit {
        fn drop(&mut self) {
            workgroup::unregister(self.wg_id);
            stop(self.handle());
            unsafe {
                AudioUnitUninitialize(self.au);
                AudioComponentInstanceDispose(self.au);
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use ca::MAX_SLICE;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub const MAX_SLICE: u32 = 4096;

#[cfg(target_os = "macos")]
pub fn default_output_device() -> Option<u32> {
    ca_sync(ca::default_output)
}

/// Call `f` (on a CoreAudio notification thread) whenever the device list,
/// the default output device or a device's alive state changes. CoreAudio
/// backend only; the hook can be installed once per process.
pub fn watch_device_changes(f: fn()) -> Result<(), String> {
    match backend() {
        #[cfg(target_os = "macos")]
        Backend::CoreAudio => ca_sync(move || ca::watch(f)),
        _ => {
            let _ = f;
            Err("no device-change events on this audio backend".into())
        }
    }
}

/// Make the CoreAudio device `id` the system default output (tests / tools).
#[cfg(target_os = "macos")]
pub fn set_default_output_device(id: u32) -> Result<(), String> {
    ca_sync(move || ca::set_default_output(id))
}

#[cfg(all(test, target_os = "macos"))]
pub fn create_private_aggregate(uid: &str, name: &str, sub_uid: &str) -> Result<u32, String> {
    let (uid, name, sub) = (uid.to_string(), name.to_string(), sub_uid.to_string());
    ca_sync(move || ca::aggregate::create(&uid, &name, &sub))
}

#[cfg(all(test, target_os = "macos"))]
pub fn destroy_private_aggregate(id: u32) -> Result<(), String> {
    ca_sync(move || ca::aggregate::destroy(id))
}

#[cfg(all(test, any(target_os = "macos", target_os = "ios")))]
pub(crate) struct TestAudioWorkgroup {
    id: u64,
}

#[cfg(all(test, any(target_os = "macos", target_os = "ios")))]
impl Drop for TestAudioWorkgroup {
    fn drop(&mut self) {
        workgroup::unregister(self.id);
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "ios")))]
pub(crate) fn register_test_audio_workgroup(name: &std::ffi::CStr) -> Option<TestAudioWorkgroup> {
    #[link(name = "AudioToolbox", kind = "framework")]
    extern "C" {
        fn AudioWorkIntervalCreate(
            name: *const libc::c_char,
            clock: u32,
            attr: *mut std::ffi::c_void,
        ) -> *mut std::ffi::c_void;
    }
    const OS_CLOCK_MACH_ABSOLUTE_TIME: u32 = 32;
    let ptr = unsafe { AudioWorkIntervalCreate(name.as_ptr(), OS_CLOCK_MACH_ABSOLUTE_TIME, std::ptr::null_mut()) };
    let wg = unsafe { workgroup::WorkgroupRef::from_retained(ptr)? };
    let id = workgroup::alloc_id();
    workgroup::register(id, wg);
    Some(TestAudioWorkgroup { id })
}

#[cfg(all(test, any(target_os = "macos", target_os = "ios")))]
pub(crate) fn audio_workgroup_thread_refs() -> usize {
    workgroup::current_thread_refs()
}

#[cfg(test)]
mod null_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn null_preserving_stream_uses_client_period_without_changing_explicit_requests() {
        let _audio = crate::audio::audio_test_lock();
        force_backend(Some(Backend::Null));
        let device = output_devices_preserving_session().unwrap().remove(0);
        assert_eq!(device.id, 0);
        for rate in [1000, 44_100, 192_000] {
            let shared = StreamShared::new(Ring::new(8192, 2));
            let stream = OutputStream::open_preserving_device_period(&device, rate, 2, shared.clone()).unwrap();
            assert_eq!(stream.kind, Backend::Null);
            assert_eq!(stream.io_frames, rate.div_ceil(100));
            assert!(!shared.started.load(Ordering::Acquire));
        }
        let shared = StreamShared::new(Ring::new(8192, 2));
        let stream = OutputStream::open(&device, 48_000, 2, shared, 321).unwrap();
        assert_eq!(stream.io_frames, 321);
    }

    #[test]
    fn null_stop_waits_for_pending_tick_before_reset() {
        let _audio = crate::audio::audio_test_lock();
        force_backend(Some(Backend::Null));
        let shared = StreamShared::new(Ring::new(256, 2));
        let stream = OutputStream::open(&null_device(), 48_000, 2, shared.clone(), 48).unwrap();
        assert_eq!(stream.kind, Backend::Null);
        let control = stream.control();
        let tick = stream.null_tick.as_ref().unwrap().lock().unwrap();
        assert_eq!(shared.ring.push(&[0.25; 192]), 96);
        control.start().unwrap();
        // Model a tick that has already observed started=true and has not
        // yet published its read index. A caller may clear the ring as soon
        // as stop() returns, so the entire old tick must finish first.
        let (tx, rx) = mpsc::channel();
        let reset = shared.clone();
        let worker = std::thread::spawn(move || {
            control.stop();
            reset.ring.clear();
            let _ = tx.send(());
        });
        let until = Instant::now() + Duration::from_secs(5);
        while shared.started.load(Ordering::Acquire) && Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(!shared.started.load(Ordering::Acquire));
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(25)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        assert_eq!(shared.ring.discard(48), 48);
        drop(tick);
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        worker.join().unwrap();
        assert_eq!(shared.ring.consumed(), 96);
        assert!(shared.ring.is_empty());

        // The real null clock must still drain newly submitted audio.
        assert_eq!(shared.ring.push(&[0.5; 96]), 48);
        let control = stream.control();
        control.start().unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !shared.ring.is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        control.stop();
        assert_eq!(shared.ring.consumed(), 144);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tap_tests {
    use super::ca;
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    use objc2_foundation::NSString;

    #[test]
    fn process_tap_description_scopes_to_selected_endpoint_uid() {
        unsafe {
            let desc = match ca::build_tap_description(Some("BuiltInSpeakerDevice")) {
                Ok(d) => d,
                Err(e) if e.contains("unavailable") => return,
                Err(e) => panic!("unexpected error building device-scoped tap: {e}"),
            };
            let uid_ns: *mut NSString = msg_send![desc, deviceUID];
            assert!(!uid_ns.is_null(), "device-scoped CATapDescription must set deviceUID");
            assert_eq!((*uid_ns).to_string(), "BuiltInSpeakerDevice");
            let stream_num: *mut AnyObject = msg_send![desc, stream];
            assert!(!stream_num.is_null(), "device-scoped CATapDescription must set stream");
            let stream_idx: isize = msg_send![stream_num, integerValue];
            assert_eq!(stream_idx, 0);
            let exclusive: Bool = msg_send![desc, isExclusive];
            assert!(exclusive.as_bool());
            let _: () = msg_send![desc, release];

            // Reject invalid/null endpoint UIDs rather than silently creating a global tap.
            assert!(ca::build_tap_description(Some("")).is_err());
            assert!(ca::build_tap_description(Some("aw2-null")).is_err());

            // Explicit None builds an unscoped global tap.
            let global = ca::build_tap_description(None).expect("global tap description");
            let global_uid: *mut NSString = msg_send![global, deviceUID];
            assert!(global_uid.is_null(), "global CATapDescription should have nil deviceUID");
            let _: () = msg_send![global, release];
        }
    }

    #[test]
    fn middleware_stream_shared_applies_endpoint_software_mute_and_channel_gains() {
        let _audio_guard = crate::audio::audio_test_lock();
        super::force_backend(Some(super::Backend::Null));
        crate::audio::mmdevapi::reset_endpoint_software_gains_for_test();

        let dev = super::null_device();
        let ep_id = crate::audio::mmdevapi::render_endpoint_id_for_uid(&dev.uid);
        let ep_sw = crate::audio::mmdevapi::endpoint_software_gain_handle(&ep_id);
        let shared = super::StreamShared::new(super::Ring::new(512, 2));
        let _out = super::OutputStream::open(&dev, 48_000, 2, shared.clone(), 128).unwrap();

        // Channel software gains apply directly to middleware streams constructed via StreamShared::new.
        ep_sw.sw_channels[0].store(0.25f32.to_bits(), std::sync::atomic::Ordering::Release);
        ep_sw.sw_channels[1].store(0.5f32.to_bits(), std::sync::atomic::Ordering::Release);
        let mut samples = [0.8f32, 0.8, -0.4, 0.4];
        assert!(!shared.apply_playback_gain(&mut samples, 2));
        assert!((samples[0] - 0.2).abs() < 1e-5);
        assert!((samples[1] - 0.4).abs() < 1e-5);
        assert!((samples[2] + 0.1).abs() < 1e-5);
        assert!((samples[3] - 0.2).abs() < 1e-5);

        // Endpoint software mute silences middleware output completely.
        ep_sw.sw_muted.store(true, std::sync::atomic::Ordering::Release);
        assert!(shared.apply_playback_gain(&mut samples, 2));
        assert!(samples.iter().all(|&s| s == 0.0));

        crate::audio::mmdevapi::reset_endpoint_software_gains_for_test();
    }

    #[test]
    fn port_audio_backend_precedence_and_headless_override() {
        assert_eq!(super::resolve_env_backend(None, None), None);
        assert_eq!(super::resolve_env_backend(Some("null"), None), Some(super::Backend::Null));
        assert_eq!(super::resolve_env_backend(Some("CoreAudio"), None), Some(super::Backend::CoreAudio));
        assert_eq!(super::resolve_env_backend(None, Some("null")), Some(super::Backend::Null));
        // PORT_AUDIO_BACKEND overrides legacy AW2_AUDIO_BACKEND; empty PORT falls back.
        assert_eq!(
            super::resolve_env_backend(Some("coreaudio"), Some("null")),
            Some(super::Backend::CoreAudio)
        );
        assert_eq!(
            super::resolve_env_backend(Some("   "), Some("null")),
            Some(super::Backend::Null)
        );

        // Headless defaults to Null unless explicitly overridden with coreaudio.
        assert!(!super::resolve_use_null_in_headless(None, None, None, None));
        assert!(super::resolve_use_null_in_headless(None, None, Some("1"), None));
        assert!(super::resolve_use_null_in_headless(None, None, None, Some("1")));
        assert!(!super::resolve_use_null_in_headless(Some("coreaudio"), None, Some("1"), None));
        assert!(!super::resolve_use_null_in_headless(None, Some("coreaudio"), Some("1"), None));
        assert!(super::resolve_use_null_in_headless(Some("null"), None, Some("0"), None));
        assert!(super::resolve_use_null_in_headless(Some("null"), Some("coreaudio"), None, None));
    }

    #[test]
    fn os_workgroup_join_leave_refcounts_and_is_none_when_inactive() {
        let _audio_guard = crate::audio::audio_test_lock();
        super::force_backend(Some(super::Backend::Null));

        // With no active CoreAudio output unit, joining returns None cleanly.
        assert!(super::join_audio_workgroup().is_none());

        // Register a real AudioToolbox workgroup interval and verify same-thread
        // join, re-entrant refcounting, out-of-order drop, and clean thread exit.
        let wg = super::register_test_audio_workgroup(c"port-factory-test-wg")
            .expect("AudioWorkIntervalCreate should succeed on macOS");

        std::thread::spawn(|| {
            if !super::audio_rt_disabled() {
                super::promote_audio_helper_rt("wg-test", 10_000_000);
                let g1 = super::join_audio_workgroup().expect("join real os_workgroup on RT thread");
                assert_eq!(super::audio_workgroup_thread_refs(), 1);
                let g2 = super::join_audio_workgroup().expect("re-entrant join bumps refcount");
                assert_eq!(super::audio_workgroup_thread_refs(), 2);
                // Out-of-order drop must stay safe (decrements 2 -> 1 without leaving).
                drop(g1);
                assert_eq!(super::audio_workgroup_thread_refs(), 1);
                drop(g2);
                assert_eq!(super::audio_workgroup_thread_refs(), 0);

                // Forgetting g3 leaves ActiveJoin in THREAD_WG, whose TLS Drop must
                // still call os_workgroup_leave cleanly before the thread exits.
                let g3 = super::join_audio_workgroup().expect("re-join after leave");
                std::mem::forget(g3);
            }
        })
        .join()
        .unwrap();

        // Dropping `wg` unregisters it so subsequent joins return None.
        drop(wg);
        assert!(super::join_audio_workgroup().is_none());
    }
}
