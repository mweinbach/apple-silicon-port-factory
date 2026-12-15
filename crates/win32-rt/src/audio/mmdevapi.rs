//! mmdevapi: `IMMDeviceEnumerator`, `IMMDeviceCollection`, `IMMDevice`,
//! `IMMEndpoint` over the host output and capture devices ([`super::backend`]).
//!
//! Render endpoints have Windows ids `{0.0.0.00000000}.{GUID}` and capture
//! endpoints have `{0.0.1.00000000}.{GUID}` with GUIDs derived from the host
//! device UID, so they are stable across runs (AK hashes them with FNV into
//! device ids).
//!
//! `IMMNotificationClient`s registered here are driven by
//! [`super::devnotify`] (CoreAudio device-list / default-device / alive
//! listeners).

use super::backend::{self, DeviceInfo};
use super::com::*;
use super::format::{default_mask, WaveFormat};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub const eRender: u32 = 0;
pub const eCapture: u32 = 1;
pub const eAll: u32 = 2;
pub const DEVICE_STATE_ACTIVE: u32 = 1;
pub const DEVICE_STATE_NOTPRESENT: u32 = 4;
pub const DEVICE_STATEMASK_ALL: u32 = 0xF;

/// Deterministic Windows container GUID shared between a USB DualSense HID
/// device node (`misc::setupapi`) and its USB audio-haptics endpoint
/// (`audio::mmdevapi`).
pub fn dualsense_usb_container_id(slot: u32) -> GUID {
    GUID::new(
        0xD5E0_054C,
        0x0CE6,
        0x4000 | ((slot as u16) & 0x0FFF),
        [0x80, 0x54, 0x43, 0x0C, 0xE6, 0x00, (slot >> 8) as u8, slot as u8],
    )
}

/// Format a `GUID` as `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` (matching
/// `ole32!StringFromGUID2` and `SPDRP_BASE_CONTAINERID`).
pub fn format_guid(g: &GUID) -> String {
    format!("{g:?}")
}

/// True if a CoreAudio/virtual `DeviceInfo` represents a USB DualSense
/// controller's audio-haptics endpoint.
pub fn is_dualsense_audio_device(info: &DeviceInfo) -> bool {
    let name = info.name.to_ascii_lowercase();
    let uid = info.uid.to_ascii_lowercase();
    name.contains("dualsense")
        || uid.contains("dualsense")
        || (uid.contains("054c") && (uid.contains("0ce6") || uid.contains("0df2")))
        || (name.contains("wireless controller") && info.channels == 4)
}

/// One render or capture endpoint.
pub struct Endpoint {
    pub flow: u32,
    pub info: DeviceInfo,
    pub id: String,
    pub guid: GUID,
    pub container_id: GUID,
}

fn fnv64(seed: u64, s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn guid_from(s: &str) -> GUID {
    let a = fnv64(0x6177_3261_7564_696f, s).to_le_bytes();
    let b = fnv64(0x1234_5678_9abc_def0, s).to_le_bytes();
    let mut d4 = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
    d4[0] = (d4[0] & 0x3F) | 0x80; // RFC 4122 variant
    GUID::new(
        u32::from_le_bytes([a[0], a[1], a[2], a[3]]),
        u16::from_le_bytes([a[4], a[5]]),
        (u16::from_le_bytes([a[6], a[7]]) & 0x0FFF) | 0x5000, // name-based
        d4,
    )
}

/// Compute the deterministic Windows render endpoint ID (`{0.0.0.00000000}.{guid}`)
/// corresponding to a host `DeviceInfo::uid`.
pub(crate) fn render_endpoint_id_for_uid(uid: &str) -> String {
    let guid = guid_from(uid);
    format!("{{0.0.0.00000000}}.{guid:?}").to_ascii_lowercase()
}

/// Shared-mode mix channel count for a render endpoint (`DeviceInfo`), honoring
/// `AW2_AUDIO_CHANNELS` and exposing 4 channels for USB DualSense audio-haptics endpoints.
pub(crate) fn render_mix_channels(info: &DeviceInfo) -> u16 {
    let mappable = |c: u32| matches!(c, 1 | 2 | 4 | 6 | 8);
    match std::env::var("AW2_AUDIO_CHANNELS").as_deref() {
        Ok("device") if mappable(info.channels) => info.channels as u16,
        Ok(s) => match s.parse::<u32>() {
            Ok(c) if mappable(c) => c as u16,
            _ => 2,
        },
        Err(_) if is_dualsense_audio_device(info) && info.channels >= 4 => 4,
        Err(_) => 2,
    }
}

impl Endpoint {
    pub fn new(info: DeviceInfo) -> Endpoint {
        Self::new_with_slot(info, None)
    }

    pub fn new_with_slot(info: DeviceInfo, dualsense_slot: Option<u32>) -> Endpoint {
        let guid = guid_from(&info.uid);
        let container_id = match dualsense_slot {
            Some(slot) => dualsense_usb_container_id(slot),
            None if is_dualsense_audio_device(&info) => dualsense_usb_container_id(0),
            None => guid_from(&format!("container:{}", info.uid)),
        };
        let id = format!("{{0.0.0.00000000}}.{guid:?}").to_ascii_lowercase();
        Endpoint { flow: eRender, info, id, guid, container_id }
    }

    pub fn new_capture(info: DeviceInfo) -> Endpoint {
        Self::new_capture_with_slot(info, None)
    }

    pub fn new_capture_with_slot(info: DeviceInfo, dualsense_slot: Option<u32>) -> Endpoint {
        let guid = guid_from(&format!("capture:{}", info.uid));
        let container_id = match dualsense_slot {
            Some(slot) => dualsense_usb_container_id(slot),
            None if is_dualsense_audio_device(&info) => dualsense_usb_container_id(0),
            None => guid_from(&format!("container:capture:{}", info.uid)),
        };
        let id = format!("{{0.0.1.00000000}}.{guid:?}").to_ascii_lowercase();
        Endpoint { flow: eCapture, info, id, guid, container_id }
    }

    pub fn is_capture(&self) -> bool {
        self.flow == eCapture
    }

    /// Shared-mode mix format channel count. Default **stereo** whatever the
    /// device has (AUHAL maps channel n to device channel n). Capture endpoints
    /// expose mono if the device has 1 channel, else stereo. USB DualSense
    /// audio-haptics endpoints expose 4 channels (headphone L/R + haptics L/R).
    /// With `AW2_AUDIO_CHANNELS=device` the device's own count is used when
    /// Wwise can map it (1/2/4/6/8 -> mono/stereo/quad/5.1/7.1, `FUN_141654e50`);
    /// an explicit `AW2_AUDIO_CHANNELS=1|2|4|6|8` forces a count.
    pub fn mix_channels(&self) -> u16 {
        if self.flow == eCapture {
            return if self.info.channels == 1 { 1 } else { 2 };
        }
        render_mix_channels(&self.info)
    }

    /// Shared-mode mix format rate. Default **48 kHz** (Wwise's engine rate,
    /// `DAT_1438152ac`), so Wwise never needs AUTOCONVERTPCM or its own SRC and
    /// its output reaches the tap bit-exact; AUHAL resamples to the device.
    /// `AW2_AUDIO_RATE=device` (or a number) overrides for render endpoints.
    pub fn mix_rate(&self) -> u32 {
        if self.flow == eCapture {
            return 48000;
        }
        match std::env::var("AW2_AUDIO_RATE").as_deref() {
            Ok("device") => self.info.rate,
            Ok(s) => s.parse::<u32>().ok().filter(|r| (8000..=192_000).contains(r)).unwrap_or(48000),
            Err(_) => 48000,
        }
    }

    pub fn mix_format(&self) -> WaveFormat {
        let ch = self.mix_channels();
        WaveFormat::float_mix(self.mix_rate(), ch, default_mask(ch))
    }

    /// Windows style "Speakers (Device Name)" / "Headphones (...)" / "Microphone (...)".
    pub fn friendly_name(&self) -> String {
        let kind = if self.flow == eCapture {
            "Microphone"
        } else if self.info.headphones {
            "Headphones"
        } else {
            "Speakers"
        };
        format!("{kind} ({})", self.info.name)
    }
}

static ENDPOINTS: Mutex<Vec<Arc<Endpoint>>> = Mutex::new(Vec::new());
static CAPTURE_ENDPOINTS: Mutex<Vec<Arc<Endpoint>>> = Mutex::new(Vec::new());

/// Re-scan host render devices (default first). Existing `Arc<Endpoint>`s stay valid.
pub fn refresh() -> Vec<Arc<Endpoint>> {
    refresh_with(backend::output_devices())
}

/// Replace the render endpoint list with `devs` (default first).
pub fn refresh_with(mut devs: Vec<DeviceInfo>) -> Vec<Arc<Endpoint>> {
    // Endpoints the notification layer reported as removed stay hidden until
    // it reports them back (only differs from the host list while a removal
    // is simulated, `AW2_AUDIO_SIMULATE_UNPLUG`).
    devs.retain(|d| super::devnotify::endpoint_present(&Endpoint::new(d.clone()).id));
    let mut g = ENDPOINTS.lock().unwrap();
    let mut out = Vec::with_capacity(devs.len());
    let mut ds_slot = 0u32;
    for d in devs {
        let slot = if is_dualsense_audio_device(&d) {
            let s = ds_slot;
            ds_slot += 1;
            Some(s)
        } else {
            None
        };
        let ep = Endpoint::new_with_slot(d.clone(), slot);
        // `is_default` picks the AU flavour (DefaultOutput follows switches),
        // so a device that stopped/started being the default gets a new Endpoint.
        let reuse = g
            .iter()
            .find(|e| {
                e.info.uid == d.uid
                    && e.info.id == d.id
                    && e.info.rate == d.rate
                    && e.info.channels == d.channels
                    && e.info.is_default == d.is_default
                    && e.container_id == ep.container_id
            })
            .cloned();
        out.push(reuse.unwrap_or_else(|| {
            log::info!(target: "audio", "endpoint '{}' ({} Hz, {} ch, uid {}) -> {}", d.name, d.rate, d.channels, d.uid, ep.id);
            Arc::new(ep)
        }));
    }
    *g = out.clone();
    out
}

/// Re-scan host capture devices (default first).
pub fn refresh_capture() -> Vec<Arc<Endpoint>> {
    refresh_capture_with(backend::input_devices())
}

/// Replace the capture endpoint list with `devs` (default first).
pub fn refresh_capture_with(mut devs: Vec<DeviceInfo>) -> Vec<Arc<Endpoint>> {
    devs.retain(|d| super::devnotify::endpoint_present(&Endpoint::new_capture(d.clone()).id));
    let mut g = CAPTURE_ENDPOINTS.lock().unwrap();
    let mut out = Vec::with_capacity(devs.len());
    let mut ds_slot = 0u32;
    for d in devs {
        let slot = if is_dualsense_audio_device(&d) {
            let s = ds_slot;
            ds_slot += 1;
            Some(s)
        } else {
            None
        };
        let ep = Endpoint::new_capture_with_slot(d.clone(), slot);
        let reuse = g
            .iter()
            .find(|e| {
                e.info.uid == d.uid
                    && e.info.id == d.id
                    && e.info.rate == d.rate
                    && e.info.channels == d.channels
                    && e.info.is_default == d.is_default
                    && e.container_id == ep.container_id
            })
            .cloned();
        out.push(reuse.unwrap_or_else(|| {
            log::info!(target: "audio", "capture endpoint '{}' ({} Hz, {} ch, uid {}) -> {}", d.name, d.rate, d.channels, d.uid, ep.id);
            Arc::new(ep)
        }));
    }
    *g = out.clone();
    out
}

pub fn endpoints() -> Vec<Arc<Endpoint>> {
    let g = ENDPOINTS.lock().unwrap();
    if !g.is_empty() {
        return g.clone();
    }
    drop(g);
    refresh()
}

pub fn capture_endpoints() -> Vec<Arc<Endpoint>> {
    let g = CAPTURE_ENDPOINTS.lock().unwrap();
    if !g.is_empty() {
        return g.clone();
    }
    drop(g);
    refresh_capture()
}

pub fn all_endpoints() -> Vec<Arc<Endpoint>> {
    let mut v = endpoints();
    v.extend(capture_endpoints());
    v
}

// ---------------------------------------------------------------------------
// IMMDeviceEnumerator
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct IMMDeviceEnumeratorVtbl {
    qi: unsafe extern "win64" fn(*mut EnumObj, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut EnumObj) -> u32,
    release: unsafe extern "win64" fn(*mut EnumObj) -> u32,
    enum_audio_endpoints: unsafe extern "win64" fn(*mut EnumObj, u32, u32, *mut *mut CollObj) -> HRESULT,
    get_default_audio_endpoint: unsafe extern "win64" fn(*mut EnumObj, u32, u32, *mut *mut DeviceObj) -> HRESULT,
    get_device: unsafe extern "win64" fn(*mut EnumObj, *const u16, *mut *mut DeviceObj) -> HRESULT,
    register_cb: unsafe extern "win64" fn(*mut EnumObj, *mut c_void) -> HRESULT,
    unregister_cb: unsafe extern "win64" fn(*mut EnumObj, *mut c_void) -> HRESULT,
}

pub type EnumObj = ComObj<IMMDeviceEnumeratorVtbl, ()>;

/// Registered `IMMNotificationClient`s (guest pointers, AddRef'd).
pub(super) static NOTIFY_CLIENTS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

mod enumerator {
    use super::*;
    crate::com_iunknown!(EnumObj, [IID_IMMDeviceEnumerator]);

    pub unsafe extern "win64" fn enum_audio_endpoints(_t: *mut EnumObj, flow: u32, mask: u32, out: *mut *mut CollObj) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(out, std::ptr::null_mut());
        if flow > eAll || mask & !DEVICE_STATEMASK_ALL != 0 || mask == 0 {
            return E_INVALIDARG;
        }
        let list = if mask & DEVICE_STATE_ACTIVE == 0 {
            Vec::new()
        } else {
            match flow {
                eRender => refresh(),
                eCapture => refresh_capture(),
                eAll => {
                    let mut v = refresh();
                    v.extend(refresh_capture());
                    v
                }
                _ => Vec::new(),
            }
        };
        log::debug!(target: "audio", "EnumAudioEndpoints(flow {flow}, mask {mask:#x}) -> {} endpoint(s)", list.len());
        std::ptr::write_unaligned(out, CollObj::create(&COLL_VTBL, list));
        S_OK
    }

    pub unsafe extern "win64" fn get_default_audio_endpoint(_t: *mut EnumObj, flow: u32, role: u32, out: *mut *mut DeviceObj) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(out, std::ptr::null_mut());
        if (flow != eRender && flow != eCapture) || role > 2 {
            return E_INVALIDARG;
        }
        let first = if flow == eCapture {
            refresh_capture().into_iter().next()
        } else {
            refresh().into_iter().next()
        };
        match first {
            Some(ep) => {
                log::debug!(
                    target: "audio",
                    "GetDefaultAudioEndpoint({}, role {role}) -> {} '{}'",
                    if flow == eCapture { "capture" } else { "render" },
                    ep.id,
                    ep.info.name
                );
                std::ptr::write_unaligned(out, cached_device(ep));
                S_OK
            }
            None => E_NOTFOUND,
        }
    }

    pub unsafe extern "win64" fn get_device(_t: *mut EnumObj, id: *const u16, out: *mut *mut DeviceObj) -> HRESULT {
        if out.is_null() || id.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(out, std::ptr::null_mut());
        let s = crate::strings::from_wide(id).to_ascii_lowercase();
        let found = endpoints()
            .into_iter()
            .chain(capture_endpoints())
            .chain(refresh())
            .chain(refresh_capture())
            .find(|e| e.id == s);
        match found {
            Some(ep) => {
                std::ptr::write_unaligned(out, cached_device(ep));
                S_OK
            }
            None => {
                log::info!(target: "audio", "GetDevice({s}) -> E_NOTFOUND");
                E_NOTFOUND
            }
        }
    }

    /// Call IUnknown::AddRef (slot 1) or Release (slot 2) on a guest object.
    unsafe fn unknown_call(obj: *mut c_void, slot: usize) -> u32 {
        let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
        let method = std::ptr::read_unaligned(vtbl.add(slot));
        crate::call_guest8(method, obj as u64, 0, 0, 0, 0, 0, 0, 0) as u32
    }

    pub unsafe extern "win64" fn register_cb(_t: *mut EnumObj, cb: *mut c_void) -> HRESULT {
        if cb.is_null() {
            return E_POINTER;
        }
        unknown_call(cb, 1);
        NOTIFY_CLIENTS.lock().unwrap().push(cb as usize);
        log::info!(target: "audio", "IMMNotificationClient {cb:p} registered");
        super::super::devnotify::start();
        S_OK
    }

    pub unsafe extern "win64" fn unregister_cb(_t: *mut EnumObj, cb: *mut c_void) -> HRESULT {
        if cb.is_null() {
            return E_POINTER;
        }
        let found = {
            let mut g = NOTIFY_CLIENTS.lock().unwrap();
            g.iter().position(|&p| p == cb as usize).map(|i| g.remove(i))
        };
        match found {
            Some(_) => {
                unknown_call(cb, 2);
                S_OK
            }
            None => E_NOTFOUND,
        }
    }
}

static ENUM_VTBL: IMMDeviceEnumeratorVtbl = IMMDeviceEnumeratorVtbl {
    qi: enumerator::qi,
    add_ref: enumerator::add_ref,
    release: enumerator::release,
    enum_audio_endpoints: enumerator::enum_audio_endpoints,
    get_default_audio_endpoint: enumerator::get_default_audio_endpoint,
    get_device: enumerator::get_device,
    register_cb: enumerator::register_cb,
    unregister_cb: enumerator::unregister_cb,
};

/// `CoCreateInstance(CLSID_MMDeviceEnumerator, ...)`.
pub unsafe fn create_enumerator(iid: &GUID, out: *mut *mut c_void) -> HRESULT {
    super::devnotify::start();
    let obj = EnumObj::create(&ENUM_VTBL, ());
    let hr = enumerator::qi(obj, iid, out);
    EnumObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IMMDeviceCollection
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct IMMDeviceCollectionVtbl {
    qi: unsafe extern "win64" fn(*mut CollObj, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut CollObj) -> u32,
    release: unsafe extern "win64" fn(*mut CollObj) -> u32,
    get_count: unsafe extern "win64" fn(*mut CollObj, *mut u32) -> HRESULT,
    item: unsafe extern "win64" fn(*mut CollObj, u32, *mut *mut DeviceObj) -> HRESULT,
}

pub type CollObj = ComObj<IMMDeviceCollectionVtbl, Vec<Arc<Endpoint>>>;

mod collection {
    use super::*;
    crate::com_iunknown!(CollObj, [IID_IMMDeviceCollection]);

    pub unsafe extern "win64" fn get_count(this: *mut CollObj, n: *mut u32) -> HRESULT {
        write_out(n, CollObj::inner(this).len() as u32)
    }
    pub unsafe extern "win64" fn item(this: *mut CollObj, i: u32, out: *mut *mut DeviceObj) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(out, std::ptr::null_mut());
        match CollObj::inner(this).get(i as usize) {
            Some(ep) => {
                std::ptr::write_unaligned(out, cached_device(ep.clone()));
                S_OK
            }
            None => E_INVALIDARG,
        }
    }
}

static COLL_VTBL: IMMDeviceCollectionVtbl = IMMDeviceCollectionVtbl {
    qi: collection::qi,
    add_ref: collection::add_ref,
    release: collection::release,
    get_count: collection::get_count,
    item: collection::item,
};

// ---------------------------------------------------------------------------
// IMMDevice (+ IMMEndpoint on a secondary vtable)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct IMMDeviceVtbl {
    qi: unsafe extern "win64" fn(*mut DeviceObj, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut DeviceObj) -> u32,
    release: unsafe extern "win64" fn(*mut DeviceObj) -> u32,
    activate: unsafe extern "win64" fn(*mut DeviceObj, *const GUID, u32, *const u8, *mut *mut c_void) -> HRESULT,
    open_property_store: unsafe extern "win64" fn(*mut DeviceObj, u32, *mut *mut c_void) -> HRESULT,
    get_id: unsafe extern "win64" fn(*mut DeviceObj, *mut *mut u16) -> HRESULT,
    get_state: unsafe extern "win64" fn(*mut DeviceObj, *mut u32) -> HRESULT,
}

#[repr(C)]
pub struct IMMEndpointVtbl {
    qi: unsafe extern "win64" fn(*mut *const IMMEndpointVtbl, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut *const IMMEndpointVtbl) -> u32,
    release: unsafe extern "win64" fn(*mut *const IMMEndpointVtbl) -> u32,
    get_data_flow: unsafe extern "win64" fn(*mut *const IMMEndpointVtbl, *mut u32) -> HRESULT,
}

#[repr(C)]
pub struct DeviceInner {
    endpoint_vtbl: *const IMMEndpointVtbl,
    pub ep: Arc<Endpoint>,
}
unsafe impl Send for DeviceInner {}
unsafe impl Sync for DeviceInner {}

// This interface needs a final Release serialized with weak lookups. A
// ComObj alias would also expose the generic, unsynchronized final Release.
#[repr(C)]
pub struct DeviceObj {
    vtbl: &'static IMMDeviceVtbl,
    refs: AtomicU32,
    inner: DeviceInner,
}

impl DeviceObj {
    fn allocate(ep: Arc<Endpoint>) -> *mut Self {
        Box::into_raw(Box::new(Self {
            vtbl: &DEVICE_VTBL,
            refs: AtomicU32::new(1),
            inner: DeviceInner { endpoint_vtbl: &ENDPOINT_VTBL, ep },
        }))
    }

    pub unsafe fn inner<'a>(this: *mut Self) -> &'a DeviceInner {
        &(*this).inner
    }

    pub unsafe fn add_ref(this: *mut Self) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let mut cache = DEVICE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let left = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let key = Arc::as_ptr(&(*this).inner.ep) as usize;
            if cache.by_key.get(&key).is_some_and(|e| e.ptr == this as usize) {
                cache.by_key.remove(&key);
            }
            drop(cache);
            drop(Box::from_raw(this));
        }
        left
    }
}

const DEVICE_INNER_OFFSET: usize = std::mem::offset_of!(DeviceObj, inner);
const ENDPOINT_IFACE_OFFSET: usize = DEVICE_INNER_OFFSET + std::mem::offset_of!(DeviceInner, endpoint_vtbl);

/// Maximum number of weak-to-live `DeviceObj` identity entries retained in
/// [`DEVICE_CACHE`]. Evicting an entry only removes the cache mapping; live
/// caller COM references stay valid and keep their own refcounts.
const MAX_DEVICE_CACHE_ENTRIES: usize = 256;

#[derive(Clone, Copy)]
struct DeviceCacheEntry {
    ptr: usize,
    last_used: u64,
}

#[derive(Default)]
struct DeviceIdentityCache {
    clock: u64,
    // Each live DeviceObj holds the Arc, so addresses cannot be reused
    // until Release removes the mapping. Replug creates a new Arc.
    by_key: std::collections::HashMap<usize, DeviceCacheEntry>,
}

/// Leaf lock protecting the weak-to-live `DeviceObj` identity cache.
/// Never hold this lock across callbacks, vtable registration, or `Drop` of
/// `DeviceObj` / `Endpoint`.
static DEVICE_CACHE: std::sync::LazyLock<Mutex<DeviceIdentityCache>> =
    std::sync::LazyLock::new(|| Mutex::new(DeviceIdentityCache::default()));

fn ensure_device_vtbls_registered() {
    register_vtbl_struct(&DEVICE_VTBL);
    register_vtbl_struct(&ENDPOINT_VTBL);
}

fn cached_device(ep: Arc<Endpoint>) -> *mut DeviceObj {
    let key = Arc::as_ptr(&ep) as usize;
    ensure_device_vtbls_registered();

    let mut cache = DEVICE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.clock = cache.clock.wrapping_add(1);
    let last_used = cache.clock;
    if let Some(entry) = cache.by_key.get_mut(&key) {
        entry.last_used = last_used;
        let obj = entry.ptr as *mut DeviceObj;
        // Release cannot drop the last reference while this lock is held.
        unsafe { DeviceObj::add_ref(obj) };
        return obj;
    }
    if cache.by_key.len() >= MAX_DEVICE_CACHE_ENTRIES {
        if let Some((&oldest, _)) = cache.by_key.iter().min_by_key(|(_, e)| e.last_used) {
            cache.by_key.remove(&oldest);
        }
    }
    let dev = DeviceObj::allocate(ep);
    cache.by_key.insert(key, DeviceCacheEntry { ptr: dev as usize, last_used });
    dev
}

/// Purge all cached weak-to-live `IMMDevice` COM identities without altering
/// live caller refcounts or underlying endpoint / volume / session state.
pub(crate) fn purge_device_cache() {
    let mut cache = DEVICE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.by_key.clear();
}

pub fn new_device(ep: Arc<Endpoint>) -> *mut DeviceObj {
    ensure_device_vtbls_registered();
    DeviceObj::allocate(ep)
}

mod device {
    use super::*;

    pub unsafe extern "win64" fn qi(this: *mut DeviceObj, riid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(out, std::ptr::null_mut());
        if this.is_null() {
            return E_POINTER;
        }
        let Some(iid) = GUID::read(riid) else { return E_POINTER };
        if iid == IID_IUnknown || iid == IID_IMMDevice {
            DeviceObj::add_ref(this);
            std::ptr::write_unaligned(out, this as *mut c_void);
            S_OK
        } else if iid == IID_IMMEndpoint {
            DeviceObj::add_ref(this);
            std::ptr::write_unaligned(out, (this as *mut u8).add(ENDPOINT_IFACE_OFFSET) as *mut c_void);
            S_OK
        } else {
            crate::com::warn_qi_failed_once("IMMDevice", &crate::com::Guid::from_win_guid(iid));
            E_NOINTERFACE
        }
    }
    pub unsafe extern "win64" fn add_ref(this: *mut DeviceObj) -> u32 {
        if this.is_null() {
            return 0;
        }
        DeviceObj::add_ref(this)
    }
    pub unsafe extern "win64" fn release(this: *mut DeviceObj) -> u32 {
        DeviceObj::release(this)
    }

    pub unsafe extern "win64" fn activate(this: *mut DeviceObj, riid: *const GUID, ctx: u32, _params: *const u8, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(out, std::ptr::null_mut());
        let Some(iid) = GUID::read(riid) else { return E_POINTER };
        let ep = DeviceObj::inner(this).ep.clone();
        if iid == IID_IAudioClient || iid == IID_IAudioClient2 || iid == IID_IAudioClient3 {
            log::debug!(target: "audio", "IMMDevice::Activate(IAudioClient {iid:?}, ctx {ctx:#x}) on '{}'", ep.info.name);
            std::ptr::write_unaligned(out, super::super::audioclient::new_client(ep) as *mut c_void);
            return S_OK;
        }
        if iid == IID_IAudioSessionManager || iid == IID_IAudioSessionManager2 {
            log::debug!(target: "audio", "IMMDevice::Activate(IAudioSessionManager2, ctx {ctx:#x}) on '{}'", ep.info.name);
            std::ptr::write_unaligned(out, super::new_session_manager(ep) as *mut c_void);
            return S_OK;
        }
        if iid == IID_ISpatialAudioClient {
            log::debug!(target: "audio", "IMMDevice::Activate(ISpatialAudioClient, ctx {ctx:#x}) on '{}'", ep.info.name);
            return super::super::spatial::create_spatial_audio_client(ep, out);
        }
        if iid == IID_IAudioEndpointVolume {
            log::debug!(target: "audio", "IMMDevice::Activate(IAudioEndpointVolume, ctx {ctx:#x}) on '{}'", ep.info.name);
            std::ptr::write_unaligned(out, super::new_endpoint_volume(ep) as *mut c_void);
            return S_OK;
        }
        // Standard COM behavior: IMMDevice::Activate returns E_NOINTERFACE for
        // interfaces not supported by this endpoint (Microsoft Learn: IMMDevice::Activate).
        crate::com::warn_qi_failed_once("IMMDevice::Activate", &crate::com::Guid::from_win_guid(iid));
        E_NOINTERFACE
    }

    pub unsafe extern "win64" fn open_property_store(this: *mut DeviceObj, access: u32, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(out, std::ptr::null_mut());
        if access != 0 {
            // STGM_WRITE / STGM_READWRITE need admin rights on Windows too.
            return E_ACCESSDENIED;
        }
        std::ptr::write_unaligned(out, super::super::propsys::new_store(DeviceObj::inner(this).ep.clone()) as *mut c_void);
        S_OK
    }

    pub unsafe extern "win64" fn get_id(this: *mut DeviceObj, out: *mut *mut u16) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let p = co_wstr(&DeviceObj::inner(this).ep.id);
        std::ptr::write_unaligned(out, p);
        if p.is_null() {
            E_OUTOFMEMORY
        } else {
            S_OK
        }
    }

    pub unsafe extern "win64" fn get_state(this: *mut DeviceObj, out: *mut u32) -> HRESULT {
        let present = super::super::devnotify::endpoint_present(&DeviceObj::inner(this).ep.id);
        write_out(out, if present { DEVICE_STATE_ACTIVE } else { DEVICE_STATE_NOTPRESENT })
    }

    unsafe fn outer(this: *mut *const IMMEndpointVtbl) -> *mut DeviceObj {
        (this as *mut u8).sub(ENDPOINT_IFACE_OFFSET) as *mut DeviceObj
    }
    pub unsafe extern "win64" fn ep_qi(this: *mut *const IMMEndpointVtbl, riid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if this.is_null() {
            if !out.is_null() {
                std::ptr::write_unaligned(out, std::ptr::null_mut());
            }
            return E_POINTER;
        }
        qi(outer(this), riid, out)
    }
    pub unsafe extern "win64" fn ep_add_ref(this: *mut *const IMMEndpointVtbl) -> u32 {
        if this.is_null() {
            return 0;
        }
        DeviceObj::add_ref(outer(this))
    }
    pub unsafe extern "win64" fn ep_release(this: *mut *const IMMEndpointVtbl) -> u32 {
        if this.is_null() {
            return 0;
        }
        DeviceObj::release(outer(this))
    }
    pub unsafe extern "win64" fn ep_get_data_flow(this: *mut *const IMMEndpointVtbl, out: *mut u32) -> HRESULT {
        write_out(out, DeviceObj::inner(outer(this)).ep.flow)
    }
}

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

static DEVICE_VTBL: IMMDeviceVtbl = IMMDeviceVtbl {
    qi: device::qi,
    add_ref: device::add_ref,
    release: device::release,
    activate: device::activate,
    open_property_store: device::open_property_store,
    get_id: device::get_id,
    get_state: device::get_state,
};

static ENDPOINT_VTBL: IMMEndpointVtbl = IMMEndpointVtbl {
    qi: device::ep_qi,
    add_ref: device::ep_add_ref,
    release: device::ep_release,
    get_data_flow: device::ep_get_data_flow,
};

// ---------------------------------------------------------------------------
// IAudioSessionManager / IAudioSessionManager2 + IAudioSessionControl2 + ISimpleAudioVolume
// ---------------------------------------------------------------------------

const GUID_NULL: GUID = GUID::new(0, 0, 0, [0; 8]);

type SessionKey = (String, (u32, u16, u16, [u8; 8]));

static SESSIONS: std::sync::LazyLock<Mutex<std::collections::HashMap<SessionKey, Arc<SessionState>>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

pub(super) struct SessionState {
    pub(super) ep: Arc<Endpoint>,
    pub(super) session_guid: GUID,
    volume_bits: AtomicU32, // f32::to_bits (default 1.0)
    muted: std::sync::atomic::AtomicBool,
    display_name: Mutex<String>,
    icon_path: Mutex<String>,
    grouping: Mutex<GUID>,
}

impl SessionState {
    pub(super) fn get_or_create(ep: Arc<Endpoint>, session_guid: Option<GUID>) -> Arc<Self> {
        let guid = session_guid.unwrap_or(GUID_NULL);
        let key = (ep.id.clone(), (guid.data1, guid.data2, guid.data3, guid.data4));
        let mut map = SESSIONS.lock().unwrap();
        map.entry(key)
            .or_insert_with(|| {
                Arc::new(Self {
                    ep,
                    session_guid: guid,
                    volume_bits: AtomicU32::new(1.0f32.to_bits()),
                    muted: std::sync::atomic::AtomicBool::new(false),
                    display_name: Mutex::new(String::new()),
                    icon_path: Mutex::new(String::new()),
                    grouping: Mutex::new(GUID_NULL),
                })
            })
            .clone()
    }

    #[inline]
    pub(super) fn effective_gain(&self) -> f32 {
        if self.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            f32::from_bits(self.volume_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
        }
    }
}

pub(super) fn new_session_control(st: Arc<SessionState>) -> *mut c_void {
    SessionControlObj::create(&SESSION_CTRL_VTBL, st) as *mut c_void
}

pub(super) fn new_simple_audio_volume(st: Arc<SessionState>) -> *mut c_void {
    SimpleVolumeObj::create(simple_vol::vtbl(), st) as *mut c_void
}

#[repr(C)]
struct IAudioSessionManager2Vtbl {
    qi: unsafe extern "win64" fn(*mut SessionManagerObj, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut SessionManagerObj) -> u32,
    release: unsafe extern "win64" fn(*mut SessionManagerObj) -> u32,
    get_audio_session_control: unsafe extern "win64" fn(*mut SessionManagerObj, *const GUID, u32, *mut *mut c_void) -> HRESULT,
    get_simple_audio_volume: unsafe extern "win64" fn(*mut SessionManagerObj, *const GUID, u32, *mut *mut c_void) -> HRESULT,
    get_session_enumerator: unsafe extern "win64" fn(*mut SessionManagerObj, *mut *mut c_void) -> HRESULT,
    register_session_notification: unsafe extern "win64" fn(*mut SessionManagerObj, *mut c_void) -> HRESULT,
    unregister_session_notification: unsafe extern "win64" fn(*mut SessionManagerObj, *mut c_void) -> HRESULT,
    register_duck_notification: unsafe extern "win64" fn(*mut SessionManagerObj, *const u16, *mut c_void) -> HRESULT,
    unregister_duck_notification: unsafe extern "win64" fn(*mut SessionManagerObj, *mut c_void) -> HRESULT,
}

type SessionManagerObj = ComObj<IAudioSessionManager2Vtbl, Arc<Endpoint>>;

mod session_mgr {
    use super::*;
    com_iunknown!(SessionManagerObj, [IID_IAudioSessionManager, IID_IAudioSessionManager2]);

    pub unsafe extern "win64" fn get_audio_session_control(
        this: *mut SessionManagerObj,
        guid: *const GUID,
        _flags: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let ep = SessionManagerObj::inner(this).clone();
        let st = SessionState::get_or_create(ep, GUID::read(guid));
        std::ptr::write_unaligned(out, SessionControlObj::create(&SESSION_CTRL_VTBL, st) as *mut c_void);
        S_OK
    }

    pub unsafe extern "win64" fn get_simple_audio_volume(
        this: *mut SessionManagerObj,
        guid: *const GUID,
        _flags: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let ep = SessionManagerObj::inner(this).clone();
        let st = SessionState::get_or_create(ep, GUID::read(guid));
        std::ptr::write_unaligned(out, super::new_simple_audio_volume(st));
        S_OK
    }

    pub unsafe extern "win64" fn get_session_enumerator(_this: *mut SessionManagerObj, out: *mut *mut c_void) -> HRESULT {
        if !out.is_null() {
            std::ptr::write_unaligned(out, std::ptr::null_mut());
        }
        E_NOTIMPL
    }

    pub unsafe extern "win64" fn ok1(_this: *mut SessionManagerObj, _a: *mut c_void) -> HRESULT {
        S_OK
    }

    pub unsafe extern "win64" fn ok2(_this: *mut SessionManagerObj, _a: *const u16, _b: *mut c_void) -> HRESULT {
        S_OK
    }
}

static SESSION_MGR_VTBL: IAudioSessionManager2Vtbl = IAudioSessionManager2Vtbl {
    qi: session_mgr::qi,
    add_ref: session_mgr::add_ref,
    release: session_mgr::release,
    get_audio_session_control: session_mgr::get_audio_session_control,
    get_simple_audio_volume: session_mgr::get_simple_audio_volume,
    get_session_enumerator: session_mgr::get_session_enumerator,
    register_session_notification: session_mgr::ok1,
    unregister_session_notification: session_mgr::ok1,
    register_duck_notification: session_mgr::ok2,
    unregister_duck_notification: session_mgr::ok1,
};

fn new_session_manager(ep: Arc<Endpoint>) -> *mut SessionManagerObj {
    SessionManagerObj::create(&SESSION_MGR_VTBL, ep)
}

#[repr(C)]
struct IAudioSessionControl2Vtbl {
    qi: unsafe extern "win64" fn(*mut SessionControlObj, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut SessionControlObj) -> u32,
    release: unsafe extern "win64" fn(*mut SessionControlObj) -> u32,
    get_state: unsafe extern "win64" fn(*mut SessionControlObj, *mut u32) -> HRESULT,
    get_display_name: unsafe extern "win64" fn(*mut SessionControlObj, *mut *mut u16) -> HRESULT,
    set_display_name: unsafe extern "win64" fn(*mut SessionControlObj, *const u16, *const GUID) -> HRESULT,
    get_icon_path: unsafe extern "win64" fn(*mut SessionControlObj, *mut *mut u16) -> HRESULT,
    set_icon_path: unsafe extern "win64" fn(*mut SessionControlObj, *const u16, *const GUID) -> HRESULT,
    get_grouping_param: unsafe extern "win64" fn(*mut SessionControlObj, *mut GUID) -> HRESULT,
    set_grouping_param: unsafe extern "win64" fn(*mut SessionControlObj, *const GUID, *const GUID) -> HRESULT,
    register_notif: unsafe extern "win64" fn(*mut SessionControlObj, *mut c_void) -> HRESULT,
    unregister_notif: unsafe extern "win64" fn(*mut SessionControlObj, *mut c_void) -> HRESULT,
    get_session_id: unsafe extern "win64" fn(*mut SessionControlObj, *mut *mut u16) -> HRESULT,
    get_session_instance_id: unsafe extern "win64" fn(*mut SessionControlObj, *mut *mut u16) -> HRESULT,
    get_process_id: unsafe extern "win64" fn(*mut SessionControlObj, *mut u32) -> HRESULT,
    is_system_sounds: unsafe extern "win64" fn(*mut SessionControlObj) -> HRESULT,
    set_ducking_pref: unsafe extern "win64" fn(*mut SessionControlObj, BOOL) -> HRESULT,
}

type SessionControlObj = ComObj<IAudioSessionControl2Vtbl, Arc<SessionState>>;

mod session_ctrl {
    use super::*;
    com_iunknown!(SessionControlObj, [IID_IAudioSessionControl, IID_IAudioSessionControl2]);

    pub unsafe extern "win64" fn get_state(_this: *mut SessionControlObj, out: *mut u32) -> HRESULT {
        write_out(out, 1) // AudioSessionStateActive
    }
    pub unsafe extern "win64" fn get_display_name(this: *mut SessionControlObj, out: *mut *mut u16) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let s = SessionControlObj::inner(this).display_name.lock().unwrap().clone();
        std::ptr::write_unaligned(out, co_wstr(&s));
        S_OK
    }
    pub unsafe extern "win64" fn set_display_name(this: *mut SessionControlObj, val: *const u16, _ctx: *const GUID) -> HRESULT {
        let s = if val.is_null() { String::new() } else { crate::strings::from_wide(val) };
        *SessionControlObj::inner(this).display_name.lock().unwrap() = s;
        S_OK
    }
    pub unsafe extern "win64" fn get_icon_path(this: *mut SessionControlObj, out: *mut *mut u16) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let s = SessionControlObj::inner(this).icon_path.lock().unwrap().clone();
        std::ptr::write_unaligned(out, co_wstr(&s));
        S_OK
    }
    pub unsafe extern "win64" fn set_icon_path(this: *mut SessionControlObj, val: *const u16, _ctx: *const GUID) -> HRESULT {
        let s = if val.is_null() { String::new() } else { crate::strings::from_wide(val) };
        *SessionControlObj::inner(this).icon_path.lock().unwrap() = s;
        S_OK
    }
    pub unsafe extern "win64" fn get_grouping_param(this: *mut SessionControlObj, out: *mut GUID) -> HRESULT {
        write_out(out, *SessionControlObj::inner(this).grouping.lock().unwrap())
    }
    pub unsafe extern "win64" fn set_grouping_param(this: *mut SessionControlObj, val: *const GUID, _ctx: *const GUID) -> HRESULT {
        if let Some(g) = GUID::read(val) {
            *SessionControlObj::inner(this).grouping.lock().unwrap() = g;
        }
        S_OK
    }
    pub unsafe extern "win64" fn ok1(_this: *mut SessionControlObj, _a: *mut c_void) -> HRESULT {
        S_OK
    }
    pub unsafe extern "win64" fn get_session_id(this: *mut SessionControlObj, out: *mut *mut u16) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let st = SessionControlObj::inner(this);
        let id = if st.session_guid == GUID_NULL {
            format!("{}|session", st.ep.id)
        } else {
            format!("{}|session|{}", st.ep.id, format_guid(&st.session_guid))
        };
        std::ptr::write_unaligned(out, co_wstr(&id));
        S_OK
    }
    pub unsafe extern "win64" fn get_session_instance_id(this: *mut SessionControlObj, out: *mut *mut u16) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let st = SessionControlObj::inner(this);
        let id = if st.session_guid == GUID_NULL {
            format!("{}|session|{}", st.ep.id, std::process::id())
        } else {
            format!("{}|session|{}|{}", st.ep.id, format_guid(&st.session_guid), std::process::id())
        };
        std::ptr::write_unaligned(out, co_wstr(&id));
        S_OK
    }
    pub unsafe extern "win64" fn get_process_id(_this: *mut SessionControlObj, out: *mut u32) -> HRESULT {
        write_out(out, std::process::id())
    }
    pub unsafe extern "win64" fn is_system_sounds(_this: *mut SessionControlObj) -> HRESULT {
        1 // S_FALSE
    }
    pub unsafe extern "win64" fn set_ducking_pref(_this: *mut SessionControlObj, _opt_out: BOOL) -> HRESULT {
        S_OK
    }
}

static SESSION_CTRL_VTBL: IAudioSessionControl2Vtbl = IAudioSessionControl2Vtbl {
    qi: session_ctrl::qi,
    add_ref: session_ctrl::add_ref,
    release: session_ctrl::release,
    get_state: session_ctrl::get_state,
    get_display_name: session_ctrl::get_display_name,
    set_display_name: session_ctrl::set_display_name,
    get_icon_path: session_ctrl::get_icon_path,
    set_icon_path: session_ctrl::set_icon_path,
    get_grouping_param: session_ctrl::get_grouping_param,
    set_grouping_param: session_ctrl::set_grouping_param,
    register_notif: session_ctrl::ok1,
    unregister_notif: session_ctrl::ok1,
    get_session_id: session_ctrl::get_session_id,
    get_session_instance_id: session_ctrl::get_session_instance_id,
    get_process_id: session_ctrl::get_process_id,
    is_system_sounds: session_ctrl::is_system_sounds,
    set_ducking_pref: session_ctrl::set_ducking_pref,
};

#[repr(C)]
struct ISimpleAudioVolumeVtbl([usize; 7]);

type SimpleVolumeObj = ComObj<ISimpleAudioVolumeVtbl, Arc<SessionState>>;

mod simple_vol {
    use super::*;
    com_iunknown!(SimpleVolumeObj, [IID_ISimpleAudioVolume]);

    pub unsafe extern "win64" fn set_master_volume(this: *mut SimpleVolumeObj, level: f32, _ctx: *const GUID) -> HRESULT {
        if !level.is_finite() || !(0.0..=1.0).contains(&level) {
            return E_INVALIDARG;
        }
        SimpleVolumeObj::inner(this).volume_bits.store(level.to_bits(), Ordering::Relaxed);
        S_OK
    }
    crate::win64_bridge!(fn set_master_volume(*mut SimpleVolumeObj, f32, *const GUID) -> HRESULT);

    pub unsafe extern "win64" fn get_master_volume(this: *mut SimpleVolumeObj, out: *mut f32) -> HRESULT {
        let v = f32::from_bits(SimpleVolumeObj::inner(this).volume_bits.load(Ordering::Relaxed));
        write_out(out, v)
    }
    pub unsafe extern "win64" fn set_mute(this: *mut SimpleVolumeObj, mute: BOOL, _ctx: *const GUID) -> HRESULT {
        SimpleVolumeObj::inner(this).muted.store(mute != 0, Ordering::Relaxed);
        S_OK
    }
    pub unsafe extern "win64" fn get_mute(this: *mut SimpleVolumeObj, out: *mut BOOL) -> HRESULT {
        let m = SimpleVolumeObj::inner(this).muted.load(Ordering::Relaxed);
        write_out(out, if m { TRUE } else { FALSE })
    }

    pub fn vtbl() -> &'static ISimpleAudioVolumeVtbl {
        static V: std::sync::OnceLock<ISimpleAudioVolumeVtbl> = std::sync::OnceLock::new();
        V.get_or_init(|| {
            let slots = [
                qi as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                crate::bridge_entry!(set_master_volume) as usize,
                get_master_volume as *const () as usize,
                set_mute as *const () as usize,
                get_mute as *const () as usize,
            ];
            for &a in &slots {
                crate::register_native_va(a as u64, a);
            }
            ISimpleAudioVolumeVtbl(slots)
        })
    }
}

// ---------------------------------------------------------------------------
// IAudioEndpointVolume (backed by CoreAudio HAL volume/mute on macOS)
// ---------------------------------------------------------------------------

const ENDPOINT_HARDWARE_SUPPORT_VOLUME: u32 = 0x1;
const ENDPOINT_HARDWARE_SUPPORT_MUTE: u32 = 0x2;
const ENDPOINT_VOLUME_STEPS: u32 = 64;
const DEFAULT_MIN_DB: f32 = -65.25;
const DEFAULT_MAX_DB: f32 = 0.0;
const DEFAULT_STEP_DB: f32 = 0.5;

unsafe fn com_slot(obj: usize, i: usize) -> usize {
    if obj == 0 {
        return 0;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return 0;
    }
    std::ptr::read_unaligned(vtbl.add(i))
}

unsafe fn com_add_ref(obj: usize) {
    let f = com_slot(obj, 1);
    if f != 0 {
        crate::call_guest8(f, obj as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn com_release(obj: usize) {
    let f = com_slot(obj, 2);
    if f != 0 {
        crate::call_guest8(f, obj as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

/// Owned COM reference to a registered `IAudioEndpointVolumeCallback*`.
///
/// Wrapped in `Arc` inside `EndpointSoftwareGain::callbacks`: registration calls
/// `AddRef` once, in-flight notification dispatches clone the `Arc` under the lock,
/// and the COM `Release` executes only when the last `Arc` drops outside all locks
/// (after both unregistration and every in-flight `OnNotify` have completed).
struct RegisteredCallback(usize);

impl Drop for RegisteredCallback {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_release(self.0) };
        }
    }
}

/// Shared per-endpoint fallback volume/mute control state and software render attenuation.
///
/// Shared across all `IAudioEndpointVolume` activations on the same endpoint ID so muting or
/// adjusting volume on one COM instance is immediately observed by all other instances, while
/// `sw_*` fields avoid double-attenuating channels that CoreAudio HAL already controls in hardware.
/// Lock-free mirror of an endpoint's software fallback mute & per-channel amplitude gains,
/// safe to read directly from the realtime CoreAudio IO callback without taking any mutex.
pub(super) struct EndpointSwAtomic {
    pub(super) sw_muted: AtomicBool,
    pub(super) sw_channels: [AtomicU32; 8],
}

impl Default for EndpointSwAtomic {
    fn default() -> Self {
        Self {
            sw_muted: AtomicBool::new(false),
            sw_channels: std::array::from_fn(|_| AtomicU32::new(1.0f32.to_bits())),
        }
    }
}

#[derive(Clone)]
struct EndpointSoftwareGain {
    /// Whether `logical_channels` has been seeded from explicit setters or HAL master volume.
    channels_initialized: bool,
    /// Logical fallback control values (audio-tapered scalars in `[0.0, 1.0]`, used by getters
    /// when CoreAudio HAL lacks that control).
    logical_master: f32,
    logical_muted: bool,
    logical_channels: [f32; 8],
    /// Linear amplitude gain already applied by CoreAudio HAL master volume, if any.
    hw_master_gain: Option<f32>,
    /// Software mute (`false` when hardware HAL already applies mute).
    sw_muted: bool,
    /// Per-channel linear amplitude multipliers applied in software (`1.0` when handled by HAL).
    /// Master software attenuation is folded directly into `sw_channels` so subsequent
    /// per-channel writes never double-apply master attenuation.
    sw_channels: [f32; 8],
    /// Lock-free atomic mirror read by playback consumers (`PlaybackGain::apply`).
    atomic: Arc<EndpointSwAtomic>,
    /// Registered `IAudioEndpointVolumeCallback*` references shared across activations on this endpoint.
    callbacks: Vec<Arc<RegisteredCallback>>,
}

impl Default for EndpointSoftwareGain {
    fn default() -> Self {
        Self {
            channels_initialized: false,
            logical_master: 1.0,
            logical_muted: false,
            logical_channels: [1.0; 8],
            hw_master_gain: None,
            sw_muted: false,
            sw_channels: [1.0; 8],
            atomic: Arc::new(EndpointSwAtomic::default()),
            callbacks: Vec::new(),
        }
    }
}

static ENDPOINT_SW_GAINS: std::sync::LazyLock<Mutex<std::collections::HashMap<String, EndpointSoftwareGain>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Serializes read-modify-HAL-write volume mutations so concurrent master/channel setters
/// never interleave out of order while keeping `ENDPOINT_SW_GAINS` free of HAL I/O.
static ENDPOINT_VOL_OP_LOCK: Mutex<()> = Mutex::new(());

/// Return the shared lock-free software gain handle for `ep_id` so render/spatial playback
/// consumers apply live `IAudioEndpointVolume` updates without acquiring any mutex.
pub(super) fn endpoint_software_gain_handle(ep_id: &str) -> Arc<EndpointSwAtomic> {
    let mut map = ENDPOINT_SW_GAINS.lock().unwrap();
    map.entry(ep_id.to_string()).or_default().atomic.clone()
}

fn read_endpoint_sw_state<R>(ep_id: &str, f: impl FnOnce(&EndpointSoftwareGain) -> R) -> R {
    let map = ENDPOINT_SW_GAINS.lock().unwrap();
    if let Some(g) = map.get(ep_id) {
        f(g)
    } else {
        f(&EndpointSoftwareGain::default())
    }
}

fn update_endpoint_sw_gain(ep_id: &str, f: impl FnOnce(&mut EndpointSoftwareGain)) {
    let mut map = ENDPOINT_SW_GAINS.lock().unwrap();
    let entry = map.entry(ep_id.to_string()).or_default();
    f(entry);
    entry.atomic.sw_muted.store(entry.sw_muted, Ordering::Release);
    for (dst, &src) in entry.atomic.sw_channels.iter().zip(entry.sw_channels.iter()) {
        dst.store(src.to_bits(), Ordering::Release);
    }
}

#[cfg(test)]
pub(super) fn reset_endpoint_software_gains_for_test() {
    debug_assert!(
        super::audio_test_lock_held(),
        "audio::mmdevapi::reset_endpoint_software_gains_for_test called without audio::audio_test_lock()"
    );
    let dropped = std::mem::take(&mut *ENDPOINT_SW_GAINS.lock().unwrap());
    for g in dropped.values() {
        g.atomic.sw_muted.store(false, Ordering::Release);
        for dst in &g.atomic.sw_channels {
            dst.store(1.0f32.to_bits(), Ordering::Release);
        }
    }
    drop(dropped);
}

#[cfg(test)]
pub(super) fn reset_sessions_for_test() {
    debug_assert!(
        super::audio_test_lock_held(),
        "audio::mmdevapi::reset_sessions_for_test called without audio::audio_test_lock()"
    );
    SESSIONS.lock().unwrap().clear();
}

struct EndpointVolumeState {
    ep: Arc<Endpoint>,
    channel_count: usize,
    min_db: f32,
    max_db: f32,
}

impl EndpointVolumeState {
    fn new(ep: Arc<Endpoint>) -> Arc<Self> {
        let is_cap = ep.is_capture();
        let (min_db, max_db) =
            backend::device_volume_range_db(&ep.info, is_cap).unwrap_or((DEFAULT_MIN_DB, DEFAULT_MAX_DB));
        let channel_count = ep.mix_format().channels.clamp(1, 8) as usize;
        Arc::new(Self {
            ep,
            channel_count,
            min_db,
            max_db,
        })
    }

    fn scalar_to_db(&self, scalar: f32) -> f32 {
        let s = scalar.clamp(0.0, 1.0);
        self.min_db + s * (self.max_db - self.min_db)
    }

    fn db_to_scalar(&self, db: f32) -> f32 {
        let span = (self.max_db - self.min_db).max(1e-3);
        ((db - self.min_db) / span).clamp(0.0, 1.0)
    }

    /// Convert an audio-tapered endpoint scalar `[0.0, 1.0]` to its linear PCM amplitude gain.
    /// `0.0` silences completely; positive values convert the corresponding dB level via `10^(dB / 20)`.
    fn scalar_to_amplitude_gain(&self, scalar: f32) -> f32 {
        let s = scalar.clamp(0.0, 1.0);
        if s <= 0.0 {
            0.0
        } else {
            10.0f32.powf(self.scalar_to_db(s) / 20.0).max(0.0)
        }
    }

    fn current_master_scalar(&self) -> f32 {
        if let Some(v) = backend::device_volume_scalar(&self.ep.info, self.ep.is_capture()) {
            v
        } else {
            read_endpoint_sw_state(&self.ep.id, |g| g.logical_master)
        }
    }

    fn set_master_scalar(&self, scalar: f32) {
        self.apply_master_scalar_with(scalar, |s| {
            backend::set_device_volume_scalar(&self.ep.info, self.ep.is_capture(), s)
        });
    }

    fn apply_master_scalar_with(&self, scalar: f32, set_hw_master: impl FnOnce(f32) -> bool) {
        let _op_guard = ENDPOINT_VOL_OP_LOCK.lock().unwrap();
        let s = scalar.clamp(0.0, 1.0);
        let gain = self.scalar_to_amplitude_gain(s);
        let hw_ok = set_hw_master(s);
        update_endpoint_sw_gain(&self.ep.id, |g| {
            g.channels_initialized = true;
            g.logical_master = s;
            g.logical_channels = [s; 8];
            g.hw_master_gain = if hw_ok { Some(gain) } else { None };
            // If CoreAudio hardware applied master volume, avoid double-attenuation in software;
            // otherwise fold the linear amplitude gain directly into each channel slot.
            g.sw_channels = if hw_ok { [1.0; 8] } else { [gain; 8] };
        });
    }

    fn current_channel_scalar(&self, ch: usize) -> Option<f32> {
        if ch >= self.channel_count {
            return None;
        }
        if let Some(v) = backend::device_channel_volume_scalar(&self.ep.info, self.ep.is_capture(), ch as u32) {
            Some(v)
        } else {
            let (initialized, val) =
                read_endpoint_sw_state(&self.ep.id, |g| (g.channels_initialized, g.logical_channels[ch]));
            if initialized {
                Some(val)
            } else {
                Some(backend::device_volume_scalar(&self.ep.info, self.ep.is_capture()).unwrap_or(val))
            }
        }
    }

    fn set_channel_scalar(&self, ch: usize, scalar: f32) -> bool {
        self.apply_channel_scalar_with(
            ch,
            scalar,
            || backend::device_volume_scalar(&self.ep.info, self.ep.is_capture()),
            |s| backend::set_device_volume_scalar(&self.ep.info, self.ep.is_capture(), s),
            |c, s| backend::set_device_channel_volume_scalar(&self.ep.info, self.ep.is_capture(), c, s),
        )
    }

    fn apply_channel_scalar_with(
        &self,
        ch: usize,
        scalar: f32,
        get_hw_master: impl FnOnce() -> Option<f32>,
        set_hw_master: impl FnOnce(f32) -> bool,
        set_hw_channel: impl FnOnce(u32, f32) -> bool,
    ) -> bool {
        if ch >= self.channel_count {
            return false;
        }
        let _op_guard = ENDPOINT_VOL_OP_LOCK.lock().unwrap();
        let s = scalar.clamp(0.0, 1.0);
        let hw_ch_ok = set_hw_channel(ch as u32, s);
        let n_ch = self.channel_count;
        if hw_ch_ok {
            update_endpoint_sw_gain(&self.ep.id, |g| {
                g.channels_initialized = true;
                g.logical_channels[ch] = s;
                g.logical_master = g.logical_channels[..n_ch]
                    .iter()
                    .copied()
                    .fold(0.0f32, f32::max);
                g.sw_channels[ch] = 1.0;
            });
            return true;
        }

        // CoreAudio HAL has no per-channel volume on this endpoint. If HAL controls master
        // volume, rebalance HAL master to `max(logical_channels[..n_ch])` and compute each
        // channel's software gain relative to that master so raising any channel above a lower
        // (or zero) hardware master succeeds accurately while other channels keep their exact gain.
        let current_hw_master = get_hw_master();
        let (target_master_scalar, had_hw_master) = {
            let mut map = ENDPOINT_SW_GAINS.lock().unwrap();
            let g = map.entry(self.ep.id.clone()).or_default();
            if !g.channels_initialized {
                if let Some(hw_s) = current_hw_master {
                    g.logical_master = hw_s;
                    g.logical_channels = [hw_s; 8];
                    g.hw_master_gain = Some(self.scalar_to_amplitude_gain(hw_s));
                }
                g.channels_initialized = true;
            }
            g.logical_channels[ch] = s;
            let new_master = g.logical_channels[..n_ch]
                .iter()
                .copied()
                .fold(0.0f32, f32::max);
            g.logical_master = new_master;
            (new_master, g.hw_master_gain.is_some() || current_hw_master.is_some())
        };

        let hw_master_ok = if had_hw_master {
            set_hw_master(target_master_scalar)
        } else {
            false
        };
        let target_master_gain = self.scalar_to_amplitude_gain(target_master_scalar);
        update_endpoint_sw_gain(&self.ep.id, |g| {
            let eff_hw_gain = if had_hw_master && hw_master_ok {
                g.hw_master_gain = Some(target_master_gain);
                Some(target_master_gain)
            } else if had_hw_master {
                current_hw_master
                    .map(|v| self.scalar_to_amplitude_gain(v))
                    .or(g.hw_master_gain)
            } else {
                g.hw_master_gain = None;
                None
            };
            for i in 0..n_ch {
                let ch_gain = self.scalar_to_amplitude_gain(g.logical_channels[i]);
                g.sw_channels[i] = match eff_hw_gain {
                    Some(hm) if hm > 1e-6 => (ch_gain / hm).clamp(0.0, 1.0),
                    Some(_) => 0.0,
                    None => ch_gain,
                };
            }
            for i in n_ch..8 {
                g.sw_channels[i] = if eff_hw_gain.is_some() { 1.0 } else { target_master_gain };
            }
        });
        true
    }

    fn current_mute(&self) -> bool {
        if let Some(m) = backend::device_mute(&self.ep.info, self.ep.is_capture()) {
            m
        } else {
            read_endpoint_sw_state(&self.ep.id, |g| g.logical_muted)
        }
    }

    fn set_mute(&self, mute: bool) {
        let hw_ok = backend::set_device_mute(&self.ep.info, self.ep.is_capture(), mute);
        update_endpoint_sw_gain(&self.ep.id, |g| {
            g.logical_muted = mute;
            g.sw_muted = if hw_ok { false } else { mute };
        });
    }

    fn hardware_support_mask_from(hw_volume: bool, hw_mute: bool) -> u32 {
        let mut mask = 0u32;
        if hw_volume {
            mask |= ENDPOINT_HARDWARE_SUPPORT_VOLUME;
        }
        if hw_mute {
            mask |= ENDPOINT_HARDWARE_SUPPORT_MUTE;
        }
        mask
    }

    fn hardware_support_mask(&self) -> u32 {
        let (hw_vol, hw_mute) = backend::device_hardware_volume_support(
            &self.ep.info,
            self.ep.is_capture(),
            self.channel_count as u32,
        );
        Self::hardware_support_mask_from(hw_vol, hw_mute)
    }

    /// Dispatch `IAudioEndpointVolumeCallback::OnNotify(PAUDIO_VOLUME_NOTIFICATION_DATA)`
    /// to every callback registered for this endpoint without holding any lock.
    unsafe fn notify_callbacks(&self, ctx_guid: *const GUID) {
        let cbs: Vec<Arc<RegisteredCallback>> = read_endpoint_sw_state(&self.ep.id, |g| g.callbacks.clone());
        if cbs.is_empty() {
            return;
        }
        let guid = if ctx_guid.is_null() {
            GUID_NULL
        } else {
            std::ptr::read_unaligned(ctx_guid)
        };
        let muted: BOOL = if self.current_mute() { TRUE } else { FALSE };
        let master = self.current_master_scalar();
        let n_ch = self.channel_count.clamp(1, 8);
        // AUDIO_VOLUME_NOTIFICATION_DATA:
        // +0: GUID guidEventContext (16)
        // +16: BOOL bMuted (4)
        // +20: float fMasterVolume (4)
        // +24: UINT nChannels (4)
        // +28: float afChannelVolumes[nChannels] (4 * nChannels)
        #[repr(C)]
        struct AudioVolumeNotificationData {
            guid_event_context: GUID,
            b_muted: BOOL,
            f_master_volume: f32,
            n_channels: u32,
            af_channel_volumes: [f32; 8],
        }
        let mut ch_vols = [master; 8];
        for (i, slot) in ch_vols.iter_mut().enumerate().take(n_ch) {
            *slot = self.current_channel_scalar(i).unwrap_or(master);
        }
        let data = AudioVolumeNotificationData {
            guid_event_context: guid,
            b_muted: muted,
            f_master_volume: master,
            n_channels: n_ch as u32,
            af_channel_volumes: ch_vols,
        };
        let data_ptr = &data as *const AudioVolumeNotificationData as u64;
        for cb in cbs {
            let p = cb.0;
            let on_notify = com_slot(p, 3);
            if on_notify != 0 {
                crate::call_guest8(on_notify, p as u64, data_ptr, 0, 0, 0, 0, 0, 0);
            }
            // `cb` drops here outside all locks; if unregistered while in flight,
            // its owned COM reference is released only now after `OnNotify` returns.
        }
    }
}

#[repr(C)]
struct IAudioEndpointVolumeVtbl([usize; 21]);

type EndpointVolumeObj = ComObj<IAudioEndpointVolumeVtbl, Arc<EndpointVolumeState>>;

fn new_endpoint_volume(ep: Arc<Endpoint>) -> *mut EndpointVolumeObj {
    EndpointVolumeObj::create(endpoint_vol::vtbl(), EndpointVolumeState::new(ep))
}

mod endpoint_vol {
    use super::*;
    com_iunknown!(EndpointVolumeObj, [IID_IAudioEndpointVolume]);

    pub unsafe extern "win64" fn register_notify(this: *mut EndpointVolumeObj, cb: *mut c_void) -> HRESULT {
        if cb.is_null() {
            return E_POINTER;
        }
        let ep_id = EndpointVolumeObj::inner(this).ep.id.clone();
        let p = cb as usize;
        // Acquire the COM reference before taking ENDPOINT_SW_GAINS so we never
        // invoke guest code while holding the registry lock.
        com_add_ref(p);
        let duplicate = {
            let mut map = ENDPOINT_SW_GAINS.lock().unwrap();
            let entry = map.entry(ep_id).or_default();
            if entry.callbacks.iter().any(|c| c.0 == p) {
                true
            } else {
                entry.callbacks.push(Arc::new(RegisteredCallback(p)));
                false
            }
        };
        if duplicate {
            com_release(p);
        }
        S_OK
    }

    pub unsafe extern "win64" fn unregister_notify(this: *mut EndpointVolumeObj, cb: *mut c_void) -> HRESULT {
        if cb.is_null() {
            return E_POINTER;
        }
        let ep_id = &EndpointVolumeObj::inner(this).ep.id;
        let p = cb as usize;
        let removed = {
            let mut map = ENDPOINT_SW_GAINS.lock().unwrap();
            let Some(entry) = map.get_mut(ep_id) else {
                return E_NOTFOUND;
            };
            entry
                .callbacks
                .iter()
                .position(|c| c.0 == p)
                .map(|pos| entry.callbacks.remove(pos))
        };
        match removed {
            Some(cb_arc) => {
                // Drop outside the lock: releases the COM ref now if idle, or defers
                // Release until the last in-flight `notify_callbacks` finishes.
                drop(cb_arc);
                S_OK
            }
            None => E_NOTFOUND,
        }
    }

    pub unsafe extern "win64" fn get_channel_count(this: *mut EndpointVolumeObj, out: *mut u32) -> HRESULT {
        let n = EndpointVolumeObj::inner(this).channel_count as u32;
        write_out(out, n)
    }

    pub unsafe extern "win64" fn set_master_volume_db(this: *mut EndpointVolumeObj, db: f32, ctx: *const GUID) -> HRESULT {
        let st = EndpointVolumeObj::inner(this);
        if !db.is_finite() || db < st.min_db - 1e-3 || db > st.max_db + 1e-3 {
            return E_INVALIDARG;
        }
        st.set_master_scalar(st.db_to_scalar(db));
        st.notify_callbacks(ctx);
        S_OK
    }
    crate::win64_bridge!(fn set_master_volume_db(*mut EndpointVolumeObj, f32, *const GUID) -> HRESULT);

    pub unsafe extern "win64" fn set_master_volume_scalar(this: *mut EndpointVolumeObj, level: f32, ctx: *const GUID) -> HRESULT {
        if !level.is_finite() || !(0.0..=1.0).contains(&level) {
            return E_INVALIDARG;
        }
        let st = EndpointVolumeObj::inner(this);
        st.set_master_scalar(level);
        st.notify_callbacks(ctx);
        S_OK
    }
    crate::win64_bridge!(fn set_master_volume_scalar(*mut EndpointVolumeObj, f32, *const GUID) -> HRESULT);

    pub unsafe extern "win64" fn get_master_volume_db(this: *mut EndpointVolumeObj, out: *mut f32) -> HRESULT {
        let st = EndpointVolumeObj::inner(this);
        write_out(out, st.scalar_to_db(st.current_master_scalar()))
    }

    pub unsafe extern "win64" fn get_master_volume_scalar(this: *mut EndpointVolumeObj, out: *mut f32) -> HRESULT {
        let st = EndpointVolumeObj::inner(this);
        write_out(out, st.current_master_scalar())
    }

    pub unsafe extern "win64" fn set_channel_volume_db(this: *mut EndpointVolumeObj, ch: u32, db: f32, ctx: *const GUID) -> HRESULT {
        let st = EndpointVolumeObj::inner(this);
        if !db.is_finite() || db < st.min_db - 1e-3 || db > st.max_db + 1e-3 {
            return E_INVALIDARG;
        }
        if !st.set_channel_scalar(ch as usize, st.db_to_scalar(db)) {
            return E_INVALIDARG;
        }
        st.notify_callbacks(ctx);
        S_OK
    }
    crate::win64_bridge!(fn set_channel_volume_db(*mut EndpointVolumeObj, u32, f32, *const GUID) -> HRESULT);

    pub unsafe extern "win64" fn set_channel_volume_scalar(this: *mut EndpointVolumeObj, ch: u32, level: f32, ctx: *const GUID) -> HRESULT {
        if !level.is_finite() || !(0.0..=1.0).contains(&level) {
            return E_INVALIDARG;
        }
        let st = EndpointVolumeObj::inner(this);
        if !st.set_channel_scalar(ch as usize, level) {
            return E_INVALIDARG;
        }
        st.notify_callbacks(ctx);
        S_OK
    }
    crate::win64_bridge!(fn set_channel_volume_scalar(*mut EndpointVolumeObj, u32, f32, *const GUID) -> HRESULT);

    pub unsafe extern "win64" fn get_channel_volume_db(this: *mut EndpointVolumeObj, ch: u32, out: *mut f32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let st = EndpointVolumeObj::inner(this);
        let Some(s) = st.current_channel_scalar(ch as usize) else {
            return E_INVALIDARG;
        };
        write_out(out, st.scalar_to_db(s))
    }

    pub unsafe extern "win64" fn get_channel_volume_scalar(this: *mut EndpointVolumeObj, ch: u32, out: *mut f32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let st = EndpointVolumeObj::inner(this);
        let Some(s) = st.current_channel_scalar(ch as usize) else {
            return E_INVALIDARG;
        };
        write_out(out, s)
    }

    pub unsafe extern "win64" fn set_mute(this: *mut EndpointVolumeObj, mute: BOOL, ctx: *const GUID) -> HRESULT {
        let st = EndpointVolumeObj::inner(this);
        st.set_mute(mute != 0);
        st.notify_callbacks(ctx);
        S_OK
    }

    pub unsafe extern "win64" fn get_mute(this: *mut EndpointVolumeObj, out: *mut BOOL) -> HRESULT {
        let m = EndpointVolumeObj::inner(this).current_mute();
        write_out(out, if m { TRUE } else { FALSE })
    }

    pub unsafe extern "win64" fn get_volume_step_info(this: *mut EndpointVolumeObj, step_out: *mut u32, count_out: *mut u32) -> HRESULT {
        if step_out.is_null() && count_out.is_null() {
            return E_POINTER;
        }
        let s = EndpointVolumeObj::inner(this).current_master_scalar();
        let step = (s * ENDPOINT_VOLUME_STEPS as f32).round().clamp(0.0, ENDPOINT_VOLUME_STEPS as f32) as u32;
        if !step_out.is_null() {
            std::ptr::write_unaligned(step_out, step);
        }
        if !count_out.is_null() {
            std::ptr::write_unaligned(count_out, ENDPOINT_VOLUME_STEPS);
        }
        S_OK
    }

    pub unsafe extern "win64" fn volume_step_up(this: *mut EndpointVolumeObj, ctx: *const GUID) -> HRESULT {
        let st = EndpointVolumeObj::inner(this);
        let next = (st.current_master_scalar() + 1.0 / ENDPOINT_VOLUME_STEPS as f32).min(1.0);
        st.set_master_scalar(next);
        st.notify_callbacks(ctx);
        S_OK
    }

    pub unsafe extern "win64" fn volume_step_down(this: *mut EndpointVolumeObj, ctx: *const GUID) -> HRESULT {
        let st = EndpointVolumeObj::inner(this);
        let next = (st.current_master_scalar() - 1.0 / ENDPOINT_VOLUME_STEPS as f32).max(0.0);
        st.set_master_scalar(next);
        st.notify_callbacks(ctx);
        S_OK
    }

    pub unsafe extern "win64" fn query_hardware_support(this: *mut EndpointVolumeObj, out: *mut u32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let mask = EndpointVolumeObj::inner(this).hardware_support_mask();
        write_out(out, mask)
    }

    pub unsafe extern "win64" fn get_volume_range(
        this: *mut EndpointVolumeObj,
        min_out: *mut f32,
        max_out: *mut f32,
        inc_out: *mut f32,
    ) -> HRESULT {
        if min_out.is_null() || max_out.is_null() || inc_out.is_null() {
            return E_POINTER;
        }
        let st = EndpointVolumeObj::inner(this);
        std::ptr::write_unaligned(min_out, st.min_db);
        std::ptr::write_unaligned(max_out, st.max_db);
        std::ptr::write_unaligned(inc_out, DEFAULT_STEP_DB);
        S_OK
    }

    pub fn vtbl() -> &'static IAudioEndpointVolumeVtbl {
        static V: std::sync::OnceLock<IAudioEndpointVolumeVtbl> = std::sync::OnceLock::new();
        V.get_or_init(|| {
            let slots = [
                qi as *const () as usize,                                 // 0
                add_ref as *const () as usize,                            // 1
                release as *const () as usize,                            // 2
                register_notify as *const () as usize,                    // 3
                unregister_notify as *const () as usize,                  // 4
                get_channel_count as *const () as usize,                  // 5
                crate::bridge_entry!(set_master_volume_db) as usize,      // 6
                crate::bridge_entry!(set_master_volume_scalar) as usize,  // 7
                get_master_volume_db as *const () as usize,               // 8
                get_master_volume_scalar as *const () as usize,           // 9
                crate::bridge_entry!(set_channel_volume_db) as usize,     // 10
                crate::bridge_entry!(set_channel_volume_scalar) as usize, // 11
                get_channel_volume_db as *const () as usize,              // 12
                get_channel_volume_scalar as *const () as usize,          // 13
                set_mute as *const () as usize,                           // 14
                get_mute as *const () as usize,                           // 15
                get_volume_step_info as *const () as usize,               // 16
                volume_step_up as *const () as usize,                     // 17
                volume_step_down as *const () as usize,                   // 18
                query_hardware_support as *const () as usize,             // 19
                get_volume_range as *const () as usize,                   // 20
            ];
            for &a in &slots {
                crate::register_native_va(a as u64, a);
            }
            IAudioEndpointVolumeVtbl(slots)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoint_ids_are_stable_and_windows_shaped() {
        let a = Endpoint::new(backend::null_device());
        let b = Endpoint::new(backend::null_device());
        assert_eq!(a.id, b.id);
        assert!(a.id.starts_with("{0.0.0.00000000}.{") && a.id.ends_with('}'), "{}", a.id);
        assert_eq!(a.id.len(), "{0.0.0.00000000}.".len() + 38);
        assert_ne!(a.guid, a.container_id);
        assert_eq!(a.flow, eRender);
        assert_eq!(a.mix_format().channels, 2);

        let c = Endpoint::new_capture(backend::null_capture_device());
        assert!(c.id.starts_with("{0.0.1.00000000}.{") && c.id.ends_with('}'), "{}", c.id);
        assert_eq!(c.id.len(), "{0.0.1.00000000}.".len() + 38);
        assert_eq!(c.flow, eCapture);
        assert_eq!(c.mix_format().rate, 48000);
        assert_eq!(c.mix_format().channels, 2);

        let ds = Endpoint::new(backend::dualsense_usb_device(0));
        assert_eq!(ds.container_id, dualsense_usb_container_id(0));
        assert_eq!(format_guid(&ds.container_id).len(), 38);
        assert_eq!(ds.mix_format().channels, 4);
    }

    #[test]
    fn channel_volume_rebalances_hal_master_and_software_gains_above_prior_master() {
        let _audio_lock = crate::audio::audio_test_lock();
        reset_endpoint_software_gains_for_test();
        let ep = Arc::new(Endpoint::new(backend::null_device()));
        let st = EndpointVolumeState::new(ep.clone());
        let sw_atomic = endpoint_software_gain_handle(&ep.id);
        let hw_master = std::cell::Cell::new(1.0f32);

        let effective = |hw_s: f32, ch: usize| -> f32 {
            let sw = f32::from_bits(sw_atomic.sw_channels[ch].load(Ordering::Acquire));
            st.scalar_to_amplitude_gain(hw_s) * sw
        };

        // 1. SetMaster(0.0) followed by SetChannel(0, 1.0) on a HAL-master-only endpoint:
        //    HAL master must rise to 1.0 so ch 0 reaches full unity gain while ch 1 stays silent.
        st.apply_master_scalar_with(0.0, |s| {
            hw_master.set(s);
            true
        });
        assert_eq!(hw_master.get(), 0.0);
        assert!(st.apply_channel_scalar_with(
            0,
            1.0,
            || Some(hw_master.get()),
            |s| {
                hw_master.set(s);
                true
            },
            |_, _| false,
        ));
        assert!(
            (hw_master.get() - 1.0).abs() < 1e-6,
            "HAL master must rise to 1.0, got {}",
            hw_master.get()
        );
        assert!(
            (effective(hw_master.get(), 0) - 1.0).abs() < 1e-6,
            "channel 0 must reach unity amplitude, got {}",
            effective(hw_master.get(), 0)
        );
        assert!(
            effective(hw_master.get(), 1).abs() < 1e-6,
            "channel 1 must stay silenced at 0.0, got {}",
            effective(hw_master.get(), 1)
        );

        // 2. Nonzero HAL master (0.5) followed by raising channel 0 to 0.9:
        //    HAL master rises to 0.9; ch 0 reaches gain(0.9) and ch 1 stays at gain(0.5).
        st.apply_master_scalar_with(0.5, |s| {
            hw_master.set(s);
            true
        });
        assert!((hw_master.get() - 0.5).abs() < 1e-6);
        assert!(st.apply_channel_scalar_with(
            0,
            0.9,
            || Some(hw_master.get()),
            |s| {
                hw_master.set(s);
                true
            },
            |_, _| false,
        ));
        assert!((hw_master.get() - 0.9).abs() < 1e-6);
        let want0 = st.scalar_to_amplitude_gain(0.9);
        let want1 = st.scalar_to_amplitude_gain(0.5);
        assert!((effective(hw_master.get(), 0) - want0).abs() < 1e-5);
        assert!((effective(hw_master.get(), 1) - want1).abs() < 1e-5);

        // 3. Lowering channel 0 below channel 1 (to 0.25) lowers HAL master to max(0.25, 0.5) = 0.5
        //    while keeping both channels at their exact target gains.
        assert!(st.apply_channel_scalar_with(
            0,
            0.25,
            || Some(hw_master.get()),
            |s| {
                hw_master.set(s);
                true
            },
            |_, _| false,
        ));
        assert!((hw_master.get() - 0.5).abs() < 1e-6);
        let want0_low = st.scalar_to_amplitude_gain(0.25);
        assert!((effective(hw_master.get(), 0) - want0_low).abs() < 1e-5);
        assert!((effective(hw_master.get(), 1) - want1).abs() < 1e-5);

        // 4. Fresh uninitialized endpoint with HAL master at 0.4: setting channel 0 to 0.8 must
        //    preserve channel 1 at 0.4 (not default 1.0) and raise HAL master to 0.8.
        reset_endpoint_software_gains_for_test();
        let sw_atomic2 = endpoint_software_gain_handle(&ep.id);
        hw_master.set(0.4);
        assert!(st.apply_channel_scalar_with(
            0,
            0.8,
            || Some(hw_master.get()),
            |s| {
                hw_master.set(s);
                true
            },
            |_, _| false,
        ));
        assert!((hw_master.get() - 0.8).abs() < 1e-6);
        let eff2 = |ch: usize| -> f32 {
            let sw = f32::from_bits(sw_atomic2.sw_channels[ch].load(Ordering::Acquire));
            st.scalar_to_amplitude_gain(hw_master.get()) * sw
        };
        assert!((eff2(0) - st.scalar_to_amplitude_gain(0.8)).abs() < 1e-5);
        assert!((eff2(1) - st.scalar_to_amplitude_gain(0.4)).abs() < 1e-5);

        reset_endpoint_software_gains_for_test();
    }

    #[test]
    fn query_hardware_support_reflects_actual_hal_capabilities() {
        let _audio_guard = super::super::audio_test_lock();

        // Pure capability mask mapping covers every combination cleanly.
        assert_eq!(EndpointVolumeState::hardware_support_mask_from(false, false), 0);
        assert_eq!(
            EndpointVolumeState::hardware_support_mask_from(true, false),
            ENDPOINT_HARDWARE_SUPPORT_VOLUME
        );
        assert_eq!(
            EndpointVolumeState::hardware_support_mask_from(false, true),
            ENDPOINT_HARDWARE_SUPPORT_MUTE
        );
        assert_eq!(
            EndpointVolumeState::hardware_support_mask_from(true, true),
            ENDPOINT_HARDWARE_SUPPORT_VOLUME | ENDPOINT_HARDWARE_SUPPORT_MUTE
        );

        // Software-only / null endpoint must report 0 (no hardware volume/mute controls),
        // even when CoreAudio is the active backend.
        backend::force_backend(Some(backend::Backend::Null));
        let null_ep = Arc::new(Endpoint::new(backend::null_device()));
        let null_st = EndpointVolumeState::new(null_ep.clone());
        assert_eq!(null_st.hardware_support_mask(), 0);

        #[cfg(target_os = "macos")]
        {
            backend::force_backend(Some(backend::Backend::CoreAudio));
            assert_eq!(
                null_st.hardware_support_mask(),
                0,
                "null/software-only endpoint must still report 0 under CoreAudio backend"
            );
            for dev in backend::output_devices() {
                let ep = Arc::new(Endpoint::new(dev.clone()));
                let st = EndpointVolumeState::new(ep);
                let (hw_vol, hw_mute) =
                    backend::device_hardware_volume_support(&dev, false, st.channel_count as u32);
                let expected = EndpointVolumeState::hardware_support_mask_from(hw_vol, hw_mute);
                assert_eq!(st.hardware_support_mask(), expected);
                if dev.id == 0 {
                    assert_eq!(expected, 0);
                }
                if hw_vol {
                    let has_any_vol = backend::device_volume_scalar(&dev, false).is_some()
                        || (0..st.channel_count as u32)
                            .any(|ch| backend::device_channel_volume_scalar(&dev, false, ch).is_some());
                    assert!(
                        has_any_vol,
                        "endpoint '{}' reported ENDPOINT_HARDWARE_SUPPORT_VOLUME without readable HAL volume",
                        dev.name
                    );
                }
                if hw_mute {
                    assert!(
                        backend::device_mute(&dev, false).is_some(),
                        "endpoint '{}' reported ENDPOINT_HARDWARE_SUPPORT_MUTE without readable HAL mute",
                        dev.name
                    );
                }
            }
            for dev in backend::input_devices() {
                let ep = Arc::new(Endpoint::new_capture(dev.clone()));
                let st = EndpointVolumeState::new(ep);
                let (hw_vol, hw_mute) =
                    backend::device_hardware_volume_support(&dev, true, st.channel_count as u32);
                assert_eq!(
                    st.hardware_support_mask(),
                    EndpointVolumeState::hardware_support_mask_from(hw_vol, hw_mute)
                );
            }
            backend::force_backend(None);
        }
    }

    fn device_cache_len() -> usize {
        let cache = DEVICE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.by_key.len()
    }

    #[test]
    fn device_identity_cache_shares_live_identity_and_preserves_single_caller_release_zero() {
        let _audio_lock = crate::audio::audio_test_lock();
        super::super::devnotify::clear_removed_for_test();
        backend::force_backend(Some(backend::Backend::Null));
        purge_device_cache();
        let render_eps = refresh();
        let capture_eps = refresh_capture();
        assert_eq!(render_eps.len(), 1);
        assert_eq!(capture_eps.len(), 1);

        unsafe {
            let en = EnumObj::create(&ENUM_VTBL, ());

            // Single caller must observe Release() == 0 and immediate cache cleanup.
            let mut single: *mut DeviceObj = std::ptr::null_mut();
            assert_eq!(enumerator::get_default_audio_endpoint(en, eRender, 0, &mut single), S_OK);
            assert!(!single.is_null());
            assert_eq!(device_cache_len(), 1);
            assert_eq!(device::release(single), 0);
            assert_eq!(device_cache_len(), 0);

            // Live identity is shared across GetDefaultAudioEndpoint, GetDevice, and collection Item.
            let mut d_def: *mut DeviceObj = std::ptr::null_mut();
            assert_eq!(enumerator::get_default_audio_endpoint(en, eRender, 0, &mut d_def), S_OK);
            let render_id_w = crate::strings::to_wide_z(&render_eps[0].id);
            let mut d_by_id: *mut DeviceObj = std::ptr::null_mut();
            assert_eq!(enumerator::get_device(en, render_id_w.as_ptr(), &mut d_by_id), S_OK);
            let mut coll: *mut CollObj = std::ptr::null_mut();
            assert_eq!(
                enumerator::enum_audio_endpoints(en, eRender, DEVICE_STATEMASK_ALL, &mut coll),
                S_OK
            );
            let mut d_item: *mut DeviceObj = std::ptr::null_mut();
            assert_eq!(collection::item(coll, 0, &mut d_item), S_OK);

            assert_eq!(d_def, d_by_id);
            assert_eq!(d_def, d_item);
            assert_eq!(device_cache_len(), 1);

            // Both IMMDevice::Release and IMMEndpoint::Release share the serialized release path.
            assert_eq!(device::release(d_item), 2);
            assert_eq!(device::release(d_by_id), 1);
            let mut ep_raw: *mut c_void = std::ptr::null_mut();
            assert_eq!(device::qi(d_def, &IID_IMMEndpoint, &mut ep_raw), S_OK);
            assert!(!ep_raw.is_null());
            assert_eq!(device::release(d_def), 1);
            assert_eq!(device_cache_len(), 1);
            assert_eq!(device::ep_release(ep_raw as *mut *const IMMEndpointVtbl), 0);
            assert_eq!(device_cache_len(), 0);
            assert_eq!(collection::release(coll), 0);

            // Capture endpoints also share identity and drop cleanly to 0.
            let mut c_def: *mut DeviceObj = std::ptr::null_mut();
            assert_eq!(enumerator::get_default_audio_endpoint(en, eCapture, 0, &mut c_def), S_OK);
            let cap_id_w = crate::strings::to_wide_z(&capture_eps[0].id);
            let mut c_by_id: *mut DeviceObj = std::ptr::null_mut();
            assert_eq!(enumerator::get_device(en, cap_id_w.as_ptr(), &mut c_by_id), S_OK);
            assert_eq!(c_def, c_by_id);
            assert_eq!(device_cache_len(), 1);
            assert_eq!(device::release(c_by_id), 1);
            assert_eq!(device::release(c_def), 0);
            assert_eq!(device_cache_len(), 0);

            assert_eq!(EnumObj::release(en), 0);
        }

        backend::force_backend(None);
    }

    #[test]
    fn purge_device_cache_detaches_live_identities_without_clearing_endpoint_state() {
        let _audio_lock = crate::audio::audio_test_lock();
        super::super::devnotify::clear_removed_for_test();
        reset_endpoint_software_gains_for_test();
        reset_sessions_for_test();
        backend::force_backend(Some(backend::Backend::Null));
        purge_device_cache();
        let eps = refresh();
        assert_eq!(eps.len(), 1);
        let ep_id = eps[0].id.clone();

        update_endpoint_sw_gain(&ep_id, |g| {
            g.logical_muted = true;
            g.sw_muted = true;
        });

        unsafe {
            let en = EnumObj::create(&ENUM_VTBL, ());
            let mut d1: *mut DeviceObj = std::ptr::null_mut();
            assert_eq!(enumerator::get_default_audio_endpoint(en, eRender, 0, &mut d1), S_OK);
            assert_eq!(device_cache_len(), 1);

            purge_device_cache();
            assert_eq!(device_cache_len(), 0);

            // Underlying endpoint registry and endpoint volume state remain intact.
            assert_eq!(endpoints().len(), 1);
            assert_eq!(endpoints()[0].id, ep_id);
            assert!(read_endpoint_sw_state(&ep_id, |g| g.logical_muted && g.sw_muted));

            // Subsequent lookups allocate a fresh DeviceObj identity while d1 stays valid.
            let id_w = crate::strings::to_wide_z(&ep_id);
            let mut d2: *mut DeviceObj = std::ptr::null_mut();
            assert_eq!(enumerator::get_device(en, id_w.as_ptr(), &mut d2), S_OK);
            assert_ne!(d2, d1);
            assert_eq!(device_cache_len(), 1);

            let mut state = 0u32;
            assert_eq!(device::get_state(d1, &mut state), S_OK);
            assert_eq!(state, DEVICE_STATE_ACTIVE);

            // Releasing the pre-purge object returns 0 and must not evict d2.
            assert_eq!(device::release(d1), 0);
            assert_eq!(device_cache_len(), 1);

            let mut d3: *mut DeviceObj = std::ptr::null_mut();
            assert_eq!(enumerator::get_default_audio_endpoint(en, eRender, 0, &mut d3), S_OK);
            assert_eq!(d3, d2);
            assert_eq!(device::release(d3), 1);
            assert_eq!(device::release(d2), 0);
            assert_eq!(device_cache_len(), 0);

            assert_eq!(EnumObj::release(en), 0);
        }

        reset_endpoint_software_gains_for_test();
        reset_sessions_for_test();
        backend::force_backend(None);
    }

    #[test]
    fn device_identity_cache_direct_release_and_bounded_eviction_are_safe() {
        let _audio_lock = crate::audio::audio_test_lock();
        super::super::devnotify::clear_removed_for_test();
        backend::force_backend(Some(backend::Backend::Null));
        purge_device_cache();

        unsafe {
            // Direct release must unlink just like the two COM entry points.
            let ep = Arc::new(Endpoint::new(backend::null_device()));
            let d1 = cached_device(ep.clone());
            assert_eq!(device_cache_len(), 1);
            assert_eq!(DeviceObj::release(d1), 0);
            assert_eq!(device_cache_len(), 0);

            let d2 = cached_device(ep);
            assert_eq!(device_cache_len(), 1);
            let replugged = cached_device(Arc::new(Endpoint::new(backend::null_device())));
            assert_ne!(d2, replugged);
            assert_eq!(device::release(replugged), 0);
            assert_eq!(device::release(d2), 0);
            assert_eq!(device_cache_len(), 0);

            // Bounded capacity evicts oldest mappings without freeing live callers.
            let total = MAX_DEVICE_CACHE_ENTRIES + 16;
            let mut eps = Vec::with_capacity(total);
            let mut live = Vec::with_capacity(total);
            for i in 0..total {
                let info = backend::DeviceInfo {
                    uid: format!("cache-bound-{i}"),
                    name: format!("Cache Bound {i}"),
                    is_default: false,
                    ..backend::null_device()
                };
                let e = Arc::new(Endpoint::new(info));
                let dev = cached_device(e.clone());
                eps.push(e);
                live.push(dev);
                assert!(device_cache_len() <= MAX_DEVICE_CACHE_ENTRIES);
            }
            assert_eq!(device_cache_len(), MAX_DEVICE_CACHE_ENTRIES);

            // Earliest entry was evicted: new lookup creates a distinct object while old stays live.
            let fresh0 = cached_device(eps[0].clone());
            assert_ne!(fresh0, live[0]);
            assert_eq!(device::release(fresh0), 0);

            for (i, dev) in live.into_iter().enumerate() {
                let rem = if i % 2 == 0 {
                    device::release(dev)
                } else {
                    DeviceObj::release(dev)
                };
                assert_eq!(rem, 0);
            }
            assert_eq!(device_cache_len(), 0);
        }

        backend::force_backend(None);
    }

    #[test]
    fn device_identity_cache_concurrent_lookup_release_and_purge_no_resurrection() {
        let _audio_lock = crate::audio::audio_test_lock();
        super::super::devnotify::clear_removed_for_test();
        backend::force_backend(Some(backend::Backend::Null));
        purge_device_cache();

        let ep = Arc::new(Endpoint::new(backend::null_device()));
        let stop = Arc::new(AtomicBool::new(false));

        let stop_purge = stop.clone();
        let purger = std::thread::spawn(move || {
            while !stop_purge.load(Ordering::Relaxed) {
                purge_device_cache();
                std::thread::yield_now();
            }
        });

        let mut workers = Vec::new();
        for tid in 0..4usize {
            let ep_w = ep.clone();
            workers.push(std::thread::spawn(move || {
                for iter in 0..200usize {
                    unsafe {
                        let d = cached_device(ep_w.clone());
                        assert!(!d.is_null());
                        let mut state = 0u32;
                        assert_eq!(device::get_state(d, &mut state), S_OK);
                        assert_eq!(state, DEVICE_STATE_ACTIVE);
                        match (tid + iter) % 3 {
                            0 => {
                                let _ = device::release(d);
                            }
                            1 => {
                                let mut ep_raw: *mut c_void = std::ptr::null_mut();
                                assert_eq!(device::qi(d, &IID_IMMEndpoint, &mut ep_raw), S_OK);
                                assert!(device::release(d) >= 1);
                                let _ = device::ep_release(ep_raw as *mut *const IMMEndpointVtbl);
                            }
                            _ => {
                                let _ = DeviceObj::release(d);
                            }
                        }
                    }
                }
            }));
        }

        for w in workers {
            w.join().unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        purger.join().unwrap();

        assert_eq!(device_cache_len(), 0);
        backend::force_backend(None);
    }
}
