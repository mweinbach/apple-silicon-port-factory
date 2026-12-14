//! hid.dll and the HID device layer (`\\?\hid#...` device handles).
//!
//! Devices come from a platform backend (macOS: IOHIDManager in
//! `macos::hidmgr`, game controllers only) and are listed by setupapi under
//! `GUID_DEVINTERFACE_HID`. Opening a device path with `CreateFileW` gives a
//! [`HidHandle`] kernel object; kernel32's `ReadFile`/`WriteFile`/`CancelIo[Ex]`
//! dispatch to [`read_file`]/[`write_file`]/[`cancel_io`] for it.
//!
//! Semantics follow hidclass.sys:
//! * every handle has its own ring of the 32 most recent input reports
//!   (the default `HidD_SetNumInputBuffers` size); `ReadFile` returns one
//!   report of exactly `InputReportByteLength` bytes, report ID first (0 when
//!   the device has no report IDs);
//! * an overlapped `ReadFile` with a queued report completes synchronously
//!   (TRUE, OVERLAPPED filled, event set); otherwise it returns
//!   `ERROR_IO_PENDING` with `Internal = STATUS_PENDING` and is completed by
//!   the next input report, `CancelIo[Ex]` (`STATUS_CANCELLED`), device
//!   removal (`STATUS_DEVICE_NOT_CONNECTED`) or closing the handle;
//! * an overlapped `WriteFile` (output report) is queued to the backend and
//!   completes asynchronously the same way;
//! * `HidD_GetFeature`/`HidD_SetFeature` are synchronous.
//!
//! Completions may run on a native backend thread: they write the guest
//! buffer, `InternalHigh`, then `Internal` (release), then set the event.
//! The guest buffer stays owned by the request until it is completed or
//! cancelled, as on Windows.
//!
//! Preparsed data is built from the device's real report descriptor
//! ([`parse`]), so `HidP_GetCaps`/`HidP_GetValueCaps` give what Windows
//! would for the same descriptor.

mod indexed;
mod keyboard;
pub mod parse;
mod physical;

use crate::handles::{self, Event, Guarded, KObject, WaitGuard, Waitable};
use crate::kernel32::file::OVERLAPPED;
use crate::types::*;
use parse::{Caps, HIDP_FEATURE, HIDP_INPUT, HIDP_OUTPUT};
use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::Duration;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const HIDP_STATUS_SUCCESS: NTSTATUS = 0x0011_0000;
const HIDP_STATUS_INVALID_PREPARSED_DATA: NTSTATUS = 0xC011_0001u32 as i32;
const HIDP_STATUS_INVALID_REPORT_TYPE: NTSTATUS = 0xC011_0002u32 as i32;
const HIDP_STATUS_INVALID_REPORT_LENGTH: NTSTATUS = 0xC011_0003u32 as i32;
const HIDP_STATUS_USAGE_NOT_FOUND: NTSTATUS = 0xC011_0004u32 as i32;
const HIDP_STATUS_VALUE_OUT_OF_RANGE: NTSTATUS = 0xC011_0005u32 as i32;
const HIDP_STATUS_BAD_LOG_PHY_VALUES: NTSTATUS = 0xC011_0006u32 as i32;
const HIDP_STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC011_0007u32 as i32;
const HIDP_STATUS_INCOMPATIBLE_REPORT_ID: NTSTATUS = 0xC011_000Au32 as i32;
const HIDP_STATUS_NOT_VALUE_ARRAY: NTSTATUS = 0xC011_000Bu32 as i32;
const HIDP_STATUS_IS_VALUE_ARRAY: NTSTATUS = 0xC011_000Cu32 as i32;
const HIDP_STATUS_BUTTON_NOT_PRESSED: NTSTATUS = 0xC011_000Fu32 as i32;
const HIDP_STATUS_REPORT_DOES_NOT_EXIST: NTSTATUS = 0xC011_0010u32 as i32;

pub const STATUS_SUCCESS: usize = 0;
pub const STATUS_PENDING: usize = 0x103;
pub const STATUS_CANCELLED: usize = 0xC000_0120;
pub const STATUS_DEVICE_NOT_CONNECTED: usize = 0xC000_009D;
pub const STATUS_IO_DEVICE_ERROR: usize = 0xC000_0185;

const ERROR_INVALID_USER_BUFFER: u32 = 1784;
const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_SEM_TIMEOUT: u32 = 121;
const ERROR_IO_DEVICE: u32 = 1117;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const FILE_READ_DATA: u32 = 1;
const FILE_WRITE_DATA: u32 = 2;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

/// Input reports buffered per handle (hidclass default).
const INPUT_BUFFERS: usize = 32;
/// Upper bound for synchronous feature / non-overlapped requests.
const SYNC_TIMEOUT: Duration = Duration::from_secs(5);

/// GUID_DEVINTERFACE_HID {4D1E55B2-F16F-11CF-88CB-001111000030}.
pub const GUID_DEVINTERFACE_HID: [u8; 16] = [0xB2, 0x55, 0x1E, 0x4D, 0x6F, 0xF1, 0xCF, 0x11, 0x88, 0xCB, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30];

// ---------------------------------------------------------------------------
// Backend interface and device registry
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportType {
    Input = 0,
    Output = 1,
    Feature = 2,
}

/// Completion callback: Ok(bytes) or Err(NTSTATUS).
pub type GetDone = Box<dyn FnOnce(Result<Vec<u8>, usize>) + Send>;
pub type SetDone = Box<dyn FnOnce(Result<usize, usize>) + Send>;

/// A platform HID transport. Callbacks run exactly once, on any thread.
pub trait Backend: Send + Sync {
    /// Resolve a string descriptor by its transport's actual index. IOHID
    /// exposes USB's standard string indices on the parent registry entry.
    fn indexed_string(&self, desc: &DeviceDesc, index: u8) -> Option<String> {
        indexed::usb_string(desc, index)
    }
    /// Return the optional physical descriptor bytes, or a Win32 error.
    /// The report descriptor and preparsed collection data are distinct.
    fn physical_descriptor(&self, desc: &DeviceDesc, capacity: usize) -> Result<Vec<u8>, u32> {
        physical::read(desc, capacity)
    }
    /// Return an optional opaque MS OS 1.0 Genre descriptor. There is no
    /// published format and the device's HID report bytes are unrelated.
    fn ms_genre_descriptor(&self, _desc: &DeviceDesc, _capacity: usize) -> Result<Vec<u8>, u32> {
        Err(err::ERROR_NOT_SUPPORTED)
    }
    /// Read a report. `id` is the report ID (0 = unnumbered); the result may
    /// or may not start with the report ID ([`windows_layout`] decides).
    fn get_report(&self, dev: u64, ty: ReportType, id: u8, len: usize, done: GetDone);
    /// Send a report given in Windows layout (`data[0]` = report ID).
    fn set_report(&self, dev: u64, ty: ReportType, data: Vec<u8>, done: SetDone);
}

/// What a backend knows about a device.
#[derive(Clone, Debug, Default)]
pub struct DeviceDesc {
    /// Backend-unique, stable while connected (macOS: registry entry ID).
    pub id: u64,
    pub vendor_id: u16,
    pub product_id: u16,
    pub version: u16,
    pub bluetooth: bool,
    /// Port / location, used for the instance path and container ID.
    pub location: u32,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    pub report_descriptor: Vec<u8>,
    /// True when macOS `GameController.framework` natively claims this HID device
    /// (`+[GCController supportsHIDDevice:]` or `GCSyntheticDevice`), cached once on arrival.
    pub gc_supported: bool,
}

pub struct Device {
    pub desc: DeviceDesc,
    pub caps: Arc<Caps>,
    /// `\\?\hid#...#{4d1e55b2-...}` (lowercase).
    pub path: String,
    /// Device instance number for setupapi (`DevInst`).
    pub inst: u32,
    connected: AtomicBool,
    readers: Mutex<Vec<Weak<HidHandle>>>,
    /// Most recent normalized Windows-layout input report per report ID.
    last_input_reports: Mutex<HashMap<u8, Vec<u8>>>,
}

impl Device {
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// Snapshot of the latest normalized Windows-layout input reports, keyed by report ID.
    pub fn last_input_reports_snapshot(&self) -> HashMap<u8, Vec<u8>> {
        self.last_input_reports.lock().unwrap().clone()
    }

    /// `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}` stable for this device and
    /// port (SPDRP_BASE_CONTAINERID).
    pub fn container_id(&self) -> String {
        let d = &self.desc;
        let a = 0xa2c0_0000u32 ^ d.location;
        format!(
            "{{{:08x}-{:04x}-{:04x}-{:04x}-{:04x}{:08x}}}",
            a,
            d.vendor_id,
            d.product_id,
            0x8000 | (d.bluetooth as u16) << 12 | (d.version & 0x0fff),
            (d.id >> 32) as u16,
            d.id as u32
        )
    }
}

struct Registry {
    devices: Vec<Arc<Device>>,
    next_inst: u32,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry { devices: Vec::new(), next_inst: 1 }))
}

static BACKEND: Mutex<Option<Arc<dyn Backend>>> = Mutex::new(None);

pub fn set_backend(b: Arc<dyn Backend>) {
    *BACKEND.lock().unwrap() = Some(b);
}

fn backend() -> Option<Arc<dyn Backend>> {
    BACKEND.lock().unwrap().clone()
}

fn make_path(d: &DeviceDesc) -> String {
    const IFACE: &str = "{4d1e55b2-f16f-11cf-88cb-001111000030}";
    if d.bluetooth {
        format!(
            "\\\\?\\hid#{{00001124-0000-1000-8000-00805f9b34fb}}_vid&0002{:04x}_pid&{:04x}#9&{:08x}&0&0000#{IFACE}",
            d.vendor_id, d.product_id, d.id as u32 ^ d.location
        )
    } else {
        format!("\\\\?\\hid#vid_{:04x}&pid_{:04x}#8&{:08x}&0&0000#{IFACE}", d.vendor_id, d.product_id, d.id as u32 ^ d.location)
    }
}

/// Backend: a device appeared. Returns false if its descriptor is unusable.
pub fn device_added(desc: DeviceDesc) -> bool {
    let caps = match parse::parse(&desc.report_descriptor) {
        Ok(c) if c.report_len.iter().any(|&l| l != 0) => c,
        Ok(_) => {
            log::warn!("hid: {:04x}:{:04x} has no reports in its descriptor; not exposed", desc.vendor_id, desc.product_id);
            return false;
        }
        Err(e) => {
            log::warn!("hid: {:04x}:{:04x} report descriptor unparsable ({e}); not exposed", desc.vendor_id, desc.product_id);
            return false;
        }
    };
    let mut r = registry().lock().unwrap();
    if r.devices.iter().any(|d| d.desc.id == desc.id) {
        return true;
    }
    let inst = r.next_inst;
    r.next_inst += 1;
    let path = make_path(&desc);
    log::info!(
        "hid: device {:04x}:{:04x} {:?} ({}) in {} out {} feat {} -> {path}",
        desc.vendor_id,
        desc.product_id,
        desc.product.as_deref().unwrap_or("?"),
        if desc.bluetooth { "Bluetooth" } else { "USB" },
        caps.report_len[0],
        caps.report_len[1],
        caps.report_len[2]
    );
    let usage_page = caps.usage_page;
    let usage = caps.usage;
    let dev = Arc::new(Device {
        desc,
        caps: Arc::new(caps),
        path,
        inst,
        connected: AtomicBool::new(true),
        readers: Mutex::new(Vec::new()),
        last_input_reports: Mutex::new(HashMap::new()),
    });
    r.devices.push(Arc::clone(&dev));
    drop(r);
    crate::misc::winmm::on_joy_topology_changed();
    crate::user32::misc::notify_device_change(true);
    crate::user32::input::notify_raw_hid_device_change(inst, usage_page, usage, true);
    crate::misc::setupapi::notify_hid_change(&dev, true);
    true
}

/// Backend: a device went away. Pending reads fail with
/// STATUS_DEVICE_NOT_CONNECTED; open handles stay valid but every request
/// fails with ERROR_DEVICE_NOT_CONNECTED.
pub fn device_removed(id: u64) {
    let dev = {
        let mut r = registry().lock().unwrap();
        let Some(pos) = r.devices.iter().position(|d| d.desc.id == id) else { return };
        r.devices.remove(pos)
    };
    log::info!("hid: device {:04x}:{:04x} removed ({})", dev.desc.vendor_id, dev.desc.product_id, dev.path);
    dev.connected.store(false, Ordering::Release);
    let readers: Vec<_> = dev.readers.lock().unwrap().drain(..).filter_map(|w| w.upgrade()).collect();
    for h in readers {
        h.fail_all(STATUS_DEVICE_NOT_CONNECTED);
    }
    crate::misc::winmm::on_joy_topology_changed();
    crate::user32::misc::notify_device_change(false);
    crate::user32::input::notify_raw_hid_device_change(dev.inst, dev.caps.usage_page, dev.caps.usage, false);
    crate::misc::setupapi::notify_hid_change(&dev, false);
}

/// Windows layout of a report: `[report ID (0 if unnumbered), payload..]`,
/// exactly `len` bytes (zero padded). `data` may or may not start with the
/// report ID; the descriptor's report length decides.
pub fn windows_layout(caps: &Caps, t: usize, id: u8, data: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    if len == 0 {
        return out;
    }
    let expect = caps.report_bits.get(&(t, id)).map(|b| b.div_ceil(8) as usize);
    let has_id = caps.uses_report_ids && data.first() == Some(&id) && expect.map_or(true, |e| data.len() > e);
    let payload = if has_id { &data[1..] } else { data };
    out[0] = if caps.uses_report_ids { id } else { 0 };
    let n = payload.len().min(len - 1);
    out[1..1 + n].copy_from_slice(&payload[..n]);
    out
}

/// Backend: an input report arrived (`data` with or without the leading
/// report ID byte).
pub fn input_report(id: u64, report_id: u8, data: &[u8]) {
    let dev = registry().lock().unwrap().devices.iter().find(|d| d.desc.id == id).cloned();
    let Some(dev) = dev else { return };
    let len = dev.caps.report_len[HIDP_INPUT] as usize;
    if len == 0 {
        return;
    }
    let buf = windows_layout(&dev.caps, HIDP_INPUT, report_id, data, len);
    dev.last_input_reports
        .lock()
        .unwrap()
        .insert(buf[0], buf.clone());
    let readers: Vec<Arc<HidHandle>> = {
        let mut rs = dev.readers.lock().unwrap();
        rs.retain(|w| w.strong_count() > 0);
        rs.iter().filter_map(|w| w.upgrade()).collect()
    };
    for h in readers {
        h.deliver(&buf);
    }
    crate::user32::input::native_raw_hid(dev.inst, dev.caps.usage_page, dev.caps.usage, &buf);
}

/// Connected devices, in arrival order.
pub fn devices() -> Vec<Arc<Device>> {
    registry().lock().unwrap().devices.clone()
}

/// Atomically snapshot currently connected devices along with the highest
/// `Device::inst` assigned so far (for deduplicating initial `RIDEV_DEVNOTIFY`
/// arrivals against concurrent `device_added` callbacks).
pub fn devices_with_max_inst() -> (Vec<Arc<Device>>, u32) {
    let r = registry().lock().unwrap();
    (r.devices.clone(), r.next_inst.saturating_sub(1))
}

/// Look up a currently connected HID device by its stable instance number (`Device::inst`).
pub fn device_by_inst(inst: u32) -> Option<Arc<Device>> {
    registry().lock().unwrap().devices.iter().find(|d| d.inst == inst && d.connected()).cloned()
}

/// Is a Sony (054C) game controller exposed through the HID path? Then the
/// game's own pad library drives it, and XInput must not report it too.
pub fn exposes_sony_pad() -> bool {
    registry().lock().unwrap().devices.iter().any(|d| d.desc.vendor_id == 0x054c)
}

/// Start the platform backend (idempotent; waits briefly for the initial
/// device scan). Disabled with `AW2_HID=0`.
pub fn ensure_started() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        if std::env::var("AW2_HID").is_ok_and(|v| v == "0") {
            log::info!("hid: disabled by AW2_HID=0");
            return;
        }
        #[cfg(not(test))]
        crate::macos::hidmgr::start();
    });
}

// ---------------------------------------------------------------------------
// Device handles
// ---------------------------------------------------------------------------

enum PendingKind {
    Read { buf: usize, len: u32 },
    Write,
}

struct Pending {
    token: u64,
    ov: usize,
    kind: PendingKind,
    event: Option<Arc<Event>>,
}

struct HState {
    queue: VecDeque<Vec<u8>>,
    max_buffers: usize,
    config_cookie: u64,
    pending: VecDeque<Pending>,
    next_token: u64,
}

impl Default for HState {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            max_buffers: INPUT_BUFFERS,
            config_cookie: 0,
            pending: VecDeque::new(),
            next_token: 0,
        }
    }
}

pub struct HidHandle {
    pub dev: Arc<Device>,
    access: u32,
    overlapped: bool,
    st: Mutex<HState>,
    cv: Condvar,
    /// File-object signal state (used when an OVERLAPPED has no event).
    signaled: Guarded<bool>,
}

impl KObject for HidHandle {
    fn type_name(&self) -> &'static str {
        "HidDevice"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

impl Waitable for HidHandle {
    fn is_signaled(&self, g: &WaitGuard, _tid: u32) -> bool {
        *self.signaled.get(g)
    }
    fn acquire(&self, _g: &WaitGuard, _tid: u32) -> bool {
        false
    }
}

impl Drop for HidHandle {
    fn drop(&mut self) {
        // Closing the last handle cancels its outstanding I/O.
        let pend: Vec<Pending> = self.st.get_mut().map(|s| s.pending.drain(..).collect()).unwrap_or_default();
        for p in pend {
            unsafe { finish(p.ov, STATUS_CANCELLED, 0, p.event.as_ref(), None) };
        }
    }
}

/// Complete an OVERLAPPED: buffer already written by the caller.
unsafe fn finish(ov: usize, status: usize, n: usize, event: Option<&Arc<Event>>, file: Option<&HidHandle>) {
    let o = ov as *mut OVERLAPPED;
    std::ptr::write_volatile(&mut (*o).internal_high, n);
    AtomicUsize::from_ptr(&mut (*o).internal).store(status, Ordering::Release);
    match event {
        Some(e) => e.set(),
        None => {
            if let Some(h) = file {
                let g = handles::wait_lock();
                *h.signaled.get(&g) = true;
                drop(g);
                handles::notify_waiters();
            }
        }
    }
}

/// Resolve and reset the OVERLAPPED's event (Windows resets it when the
/// operation starts) and mark the request pending.
unsafe fn start_overlapped(ov: *mut OVERLAPPED, h: &HidHandle) -> Option<Arc<Event>> {
    let ev = (*ov).h_event;
    let event = if ev.is_null() { None } else { handles::get_as::<Event>((ev as usize & !1) as HANDLE) };
    match &event {
        Some(e) => e.reset(),
        None => {
            let g = handles::wait_lock();
            *h.signaled.get(&g) = false;
        }
    }
    (*ov).internal_high = 0;
    AtomicUsize::from_ptr(&mut (*ov).internal).store(STATUS_PENDING, Ordering::Release);
    event
}

impl HidHandle {
    fn can_read(&self) -> bool {
        self.access & (GENERIC_READ | GENERIC_ALL | FILE_READ_DATA) != 0
    }
    fn can_write(&self) -> bool {
        self.access & (GENERIC_WRITE | GENERIC_ALL | FILE_WRITE_DATA) != 0
    }

    /// A normalized input report (exactly InputReportByteLength bytes).
    fn deliver(&self, rep: &[u8]) {
        let mut st = self.st.lock().unwrap();
        if let Some(i) = st.pending.iter().position(|p| matches!(p.kind, PendingKind::Read { .. })) {
            let p = st.pending.remove(i).unwrap();
            drop(st);
            if let PendingKind::Read { buf, len } = p.kind {
                let n = rep.len().min(len as usize);
                unsafe {
                    std::ptr::copy_nonoverlapping(rep.as_ptr(), buf as *mut u8, n);
                    finish(p.ov, STATUS_SUCCESS, n, p.event.as_ref(), Some(self));
                }
            }
            return;
        }
        let cap = st.max_buffers.max(2);
        while st.queue.len() >= cap {
            st.queue.pop_front();
        }
        st.queue.push_back(rep.to_vec());
        drop(st);
        self.cv.notify_all();
    }

    fn fail_all(&self, status: usize) {
        let pend: Vec<Pending> = self.st.lock().unwrap().pending.drain(..).collect();
        for p in pend {
            unsafe { finish(p.ov, status, 0, p.event.as_ref(), Some(self)) };
        }
        self.cv.notify_all();
    }

    fn complete_token(&self, token: u64, status: usize, n: usize) {
        let mut st = self.st.lock().unwrap();
        let Some(i) = st.pending.iter().position(|p| p.token == token) else { return };
        let p = st.pending.remove(i).unwrap();
        drop(st);
        unsafe { finish(p.ov, status, n, p.event.as_ref(), Some(self)) };
    }
}

fn hid_handle(h: HANDLE) -> Option<Arc<HidHandle>> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return None;
    }
    handles::get_as::<HidHandle>(h)
}

fn set_err(e: u32) {
    crate::teb::set_last_error(e);
}

/// Wait for a callback-style result, bounded by [`SYNC_TIMEOUT`].
fn wait_result<T: Send + 'static>(start: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> Option<T> {
    let slot = Arc::new((Mutex::new(None::<T>), Condvar::new()));
    let s2 = slot.clone();
    start(Box::new(move |v| {
        *s2.0.lock().unwrap() = Some(v);
        s2.1.notify_all();
    }));
    let (m, cv) = &*slot;
    let g = m.lock().unwrap();
    let (mut g, _) = cv.wait_timeout_while(g, SYNC_TIMEOUT, |v| v.is_none()).unwrap();
    g.take()
}

fn status_to_error(s: usize) -> u32 {
    match s {
        STATUS_CANCELLED => 995,
        STATUS_DEVICE_NOT_CONNECTED => ERROR_DEVICE_NOT_CONNECTED,
        STATUS_IO_DEVICE_ERROR => ERROR_IO_DEVICE,
        _ => ERROR_GEN_FAILURE,
    }
}

// ---------------------------------------------------------------------------
// kernel32 hooks
// ---------------------------------------------------------------------------

/// `CreateFileW` on a HID device path. None = not a HID path.
pub fn create_file(name: &str, access: u32, flags: u32) -> Option<HANDLE> {
    let lower = name.to_ascii_lowercase();
    if !(lower.starts_with("\\\\?\\hid#") || lower.starts_with("\\\\.\\hid#")) {
        return None;
    }
    let key = lower.replacen("\\\\.\\", "\\\\?\\", 1);
    let dev = registry().lock().unwrap().devices.iter().find(|d| d.path == key).cloned();
    let Some(dev) = dev else {
        log::debug!("CreateFileW({name:?}): no such HID device");
        set_err(err::ERROR_FILE_NOT_FOUND);
        return Some(INVALID_HANDLE_VALUE);
    };
    let h = Arc::new(HidHandle {
        dev: dev.clone(),
        access,
        overlapped: flags & FILE_FLAG_OVERLAPPED != 0,
        st: Mutex::new(HState::default()),
        cv: Condvar::new(),
        signaled: Guarded::new(false),
    });
    if h.can_read() {
        dev.readers.lock().unwrap().push(Arc::downgrade(&h));
    }
    let handle = handles::insert(h);
    log::debug!("CreateFileW({name:?}, {access:#x}, flags {flags:#x}) -> HID handle {handle:p}");
    set_err(0);
    Some(handle)
}

/// `ReadFile` on a HID handle: one input report.
pub unsafe fn read_file(h: HANDLE, buf: *mut std::ffi::c_void, n: u32, read: *mut u32, ov: *mut OVERLAPPED) -> Option<BOOL> {
    let hh = hid_handle(h)?;
    if !read.is_null() {
        std::ptr::write_unaligned(read, 0);
    }
    if !hh.can_read() {
        set_err(err::ERROR_ACCESS_DENIED);
        return Some(FALSE);
    }
    if !hh.dev.connected() {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return Some(FALSE);
    }
    let need = hh.dev.caps.report_len[HIDP_INPUT] as u32;
    if need == 0 {
        set_err(err::ERROR_INVALID_FUNCTION);
        return Some(FALSE);
    }
    if n < need || buf.is_null() {
        set_err(ERROR_INVALID_USER_BUFFER);
        return Some(FALSE);
    }
    let mut st = hh.st.lock().unwrap();
    if ov.is_null() {
        // Synchronous read: wait for the next report (or removal).
        loop {
            if let Some(rep) = st.queue.pop_front() {
                std::ptr::copy_nonoverlapping(rep.as_ptr(), buf as *mut u8, rep.len());
                if !read.is_null() {
                    std::ptr::write_unaligned(read, rep.len() as u32);
                }
                return Some(TRUE);
            }
            if !hh.dev.connected() {
                set_err(ERROR_DEVICE_NOT_CONNECTED);
                return Some(FALSE);
            }
            st = hh.cv.wait_timeout(st, Duration::from_millis(250)).unwrap().0;
        }
    }
    if let Some(rep) = st.queue.pop_front() {
        drop(st);
        std::ptr::copy_nonoverlapping(rep.as_ptr(), buf as *mut u8, rep.len());
        if !read.is_null() {
            std::ptr::write_unaligned(read, rep.len() as u32);
        }
        let event = start_overlapped(ov, &hh);
        finish(ov as usize, STATUS_SUCCESS, rep.len(), event.as_ref(), Some(&hh));
        return Some(TRUE);
    }
    let event = start_overlapped(ov, &hh);
    let token = st.next_token;
    st.next_token += 1;
    st.pending.push_back(Pending { token, ov: ov as usize, kind: PendingKind::Read { buf: buf as usize, len: n }, event });
    drop(st);
    let _ = hh.overlapped;
    set_err(err::ERROR_IO_PENDING);
    Some(FALSE)
}

/// `WriteFile` on a HID handle: one output report (`buf[0]` = report ID).
pub unsafe fn write_file(h: HANDLE, buf: *const std::ffi::c_void, n: u32, written: *mut u32, ov: *mut OVERLAPPED) -> Option<BOOL> {
    let hh = hid_handle(h)?;
    if !written.is_null() {
        std::ptr::write_unaligned(written, 0);
    }
    if !hh.can_write() {
        set_err(err::ERROR_ACCESS_DENIED);
        return Some(FALSE);
    }
    if !hh.dev.connected() {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return Some(FALSE);
    }
    if hh.dev.caps.report_len[HIDP_OUTPUT] == 0 {
        set_err(err::ERROR_INVALID_FUNCTION);
        return Some(FALSE);
    }
    if n == 0 || buf.is_null() {
        set_err(ERROR_INVALID_USER_BUFFER);
        return Some(FALSE);
    }
    let Some(be) = backend() else {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return Some(FALSE);
    };
    let data = std::slice::from_raw_parts(buf as *const u8, n as usize).to_vec();
    let dev_id = hh.dev.desc.id;
    if ov.is_null() {
        let r = wait_result(|done| be.set_report(dev_id, ReportType::Output, data, done));
        return Some(match r {
            Some(Ok(k)) => {
                if !written.is_null() {
                    std::ptr::write_unaligned(written, k as u32);
                }
                TRUE
            }
            Some(Err(s)) => {
                set_err(status_to_error(s));
                FALSE
            }
            None => {
                set_err(ERROR_SEM_TIMEOUT);
                FALSE
            }
        });
    }
    let event = start_overlapped(ov, &hh);
    let token = {
        let mut st = hh.st.lock().unwrap();
        let t = st.next_token;
        st.next_token += 1;
        st.pending.push_back(Pending { token: t, ov: ov as usize, kind: PendingKind::Write, event });
        t
    };
    let weak = Arc::downgrade(&hh);
    be.set_report(
        dev_id,
        ReportType::Output,
        data,
        Box::new(move |r| {
            if let Some(h) = weak.upgrade() {
                match r {
                    Ok(k) => h.complete_token(token, STATUS_SUCCESS, k),
                    Err(s) => h.complete_token(token, s, 0),
                }
            }
        }),
    );
    set_err(err::ERROR_IO_PENDING);
    Some(FALSE)
}

/// `CancelIo` (`ex == false`, cancels everything on the handle) /
/// `CancelIoEx` (`ov` NULL = everything).
pub unsafe fn cancel_io(h: HANDLE, ov: *mut OVERLAPPED, ex: bool) -> Option<BOOL> {
    let hh = hid_handle(h)?;
    let matched: Vec<Pending> = {
        let mut st = hh.st.lock().unwrap();
        if ov.is_null() {
            st.pending.drain(..).collect()
        } else {
            let (m, keep): (Vec<_>, Vec<_>) = st.pending.drain(..).partition(|p| p.ov == ov as usize);
            st.pending = keep.into();
            m
        }
    };
    if matched.is_empty() {
        if ex {
            set_err(err::ERROR_NOT_FOUND);
            return Some(FALSE);
        }
        return Some(TRUE);
    }
    for p in matched {
        finish(p.ov, STATUS_CANCELLED, 0, p.event.as_ref(), Some(&hh));
    }
    Some(TRUE)
}

// ---------------------------------------------------------------------------
// HidD_*
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn HidD_GetHidGuid(guid: *mut u8) {
    if !guid.is_null() {
        std::ptr::copy_nonoverlapping(GUID_DEVINTERFACE_HID.as_ptr(), guid, 16);
    }
}

/// HIDD_ATTRIBUTES { ULONG Size; USHORT VendorID, ProductID, VersionNumber; }
pub unsafe extern "win64" fn HidD_GetAttributes(h: HANDLE, attr: *mut u8) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    if attr.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let d = &hh.dev.desc;
    (attr as *mut u32).write_unaligned(12);
    (attr.add(4) as *mut u16).write_unaligned(d.vendor_id);
    (attr.add(6) as *mut u16).write_unaligned(d.product_id);
    (attr.add(8) as *mut u16).write_unaligned(d.version);
    1
}

/// Preparsed data blobs handed out by `HidD_GetPreparsedData` (validated on use).
fn preparsed() -> &'static Mutex<HashSet<usize>> {
    static P: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Self-describing 16-byte header written into caller-allocated buffers by
/// `GetRawInputDeviceInfo(RIDI_PREPARSEDDATA)` so `HidP_*` can inspect them
/// without requiring `HidD_FreePreparsedData`.
const RAW_PREPARSED_MAGIC: [u8; 8] = *b"HidP RAW";
pub const RAW_PREPARSED_SIZE: usize = 16;

fn raw_preparsed() -> &'static Mutex<HashMap<u64, Arc<Caps>>> {
    static RP: OnceLock<Mutex<HashMap<u64, Arc<Caps>>>> = OnceLock::new();
    RP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Build the flat `RIDI_PREPARSEDDATA` blob for a connected HID device.
pub fn raw_preparsed_bytes(dev: &Device) -> [u8; RAW_PREPARSED_SIZE] {
    let token = dev.inst as u64;
    raw_preparsed().lock().unwrap().insert(token, dev.caps.clone());
    let mut out = [0u8; RAW_PREPARSED_SIZE];
    out[0..8].copy_from_slice(&RAW_PREPARSED_MAGIC);
    out[8..16].copy_from_slice(&token.to_le_bytes());
    out
}

struct Preparsed {
    _magic: [u8; 8],
    caps: Arc<Caps>,
}

fn with_preparsed<R>(pp: *const u8, f: impl FnOnce(&Caps) -> R) -> Option<R> {
    if pp.is_null() {
        return None;
    }
    {
        let registry = preparsed().lock().unwrap();
        if registry.contains(&(pp as usize)) {
            // HidD_FreePreparsedData can run concurrently. Retain the parsed
            // descriptor before releasing the allocation registry lock.
            let caps = unsafe { (*pp.cast::<Preparsed>()).caps.clone() };
            drop(registry);
            return Some(f(&caps));
        }
    }
    if (pp as usize) < 0x10000 {
        return None;
    }
    let caps = {
        let map = raw_preparsed().lock().unwrap();
        if map.is_empty() {
            return None;
        }
        let hdr = unsafe { std::ptr::read_unaligned(pp as *const [u8; RAW_PREPARSED_SIZE]) };
        if hdr[0..8] != RAW_PREPARSED_MAGIC {
            return None;
        }
        let token = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
        map.get(&token).cloned()?
    };
    Some(f(&caps))
}

pub unsafe extern "win64" fn HidD_GetPreparsedData(h: HANDLE, out: *mut *mut u8) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let p = Box::into_raw(Box::new(Preparsed { _magic: *b"HidP KDR", caps: hh.dev.caps.clone() })) as *mut u8;
    preparsed().lock().unwrap().insert(p as usize);
    std::ptr::write_unaligned(out, p);
    1
}

pub unsafe extern "win64" fn HidD_FreePreparsedData(pp: *mut u8) -> BOOLEAN {
    if preparsed().lock().unwrap().remove(&(pp as usize)) {
        drop(Box::from_raw(pp as *mut Preparsed));
        1
    } else {
        set_err(err::ERROR_INVALID_PARAMETER);
        0
    }
}

pub unsafe extern "win64" fn HidD_GetFeature(h: HANDLE, buf: *mut u8, len: u32) -> BOOLEAN {
    sync_get(h, ReportType::Feature, buf, len)
}

pub unsafe extern "win64" fn HidD_GetInputReport(h: HANDLE, buf: *mut u8, len: u32) -> BOOLEAN {
    sync_get(h, ReportType::Input, buf, len)
}

unsafe fn sync_get(h: HANDLE, ty: ReportType, buf: *mut u8, len: u32) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    if buf.is_null() || len == 0 {
        set_err(ERROR_INVALID_USER_BUFFER);
        return 0;
    }
    if !hh.dev.connected() {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return 0;
    }
    let Some(be) = backend() else {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return 0;
    };
    let id = *buf;
    let dev = hh.dev.desc.id;
    match wait_result(|done| be.get_report(dev, ty, id, len as usize, done)) {
        Some(Ok(data)) => {
            let out = windows_layout(&hh.dev.caps, ty as usize, id, &data, len as usize);
            std::ptr::copy_nonoverlapping(out.as_ptr(), buf, out.len());
            1
        }
        Some(Err(s)) => {
            log::debug!("hid: get {ty:?} report {id:#x} failed: status {s:#x}");
            set_err(status_to_error(s));
            0
        }
        None => {
            set_err(ERROR_SEM_TIMEOUT);
            0
        }
    }
}

pub unsafe extern "win64" fn HidD_SetFeature(h: HANDLE, buf: *const u8, len: u32) -> BOOLEAN {
    sync_set(h, ReportType::Feature, buf, len)
}

pub unsafe extern "win64" fn HidD_SetOutputReport(h: HANDLE, buf: *const u8, len: u32) -> BOOLEAN {
    sync_set(h, ReportType::Output, buf, len)
}

unsafe fn sync_set(h: HANDLE, ty: ReportType, buf: *const u8, len: u32) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    if buf.is_null() || len == 0 {
        set_err(ERROR_INVALID_USER_BUFFER);
        return 0;
    }
    if !hh.dev.connected() {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return 0;
    }
    let Some(be) = backend() else {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return 0;
    };
    let data = std::slice::from_raw_parts(buf, len as usize).to_vec();
    let dev = hh.dev.desc.id;
    match wait_result(|done| be.set_report(dev, ty, data, done)) {
        Some(Ok(_)) => 1,
        Some(Err(s)) => {
            set_err(status_to_error(s));
            0
        }
        None => {
            set_err(ERROR_SEM_TIMEOUT);
            0
        }
    }
}

unsafe fn put_string(h: HANDLE, buf: *mut u16, bytes: u32, pick: impl FnOnce(&DeviceDesc) -> Option<String>) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    if !hh.dev.connected() {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return 0;
    }
    if buf.is_null() || bytes < 2 {
        set_err(ERROR_INVALID_USER_BUFFER);
        return 0;
    }
    // Hidsdi requires the complete, terminated string or no writes. The
    // length is in bytes and is capped at 4093 by the HID transport.
    if bytes > 4093 {
        set_err(ERROR_GEN_FAILURE);
        return 0;
    }
    let label = pick(&hh.dev.desc);
    if !hh.dev.connected() {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return 0;
    }
    let Some(s) = label.filter(|s| !s.is_empty() && !s.contains('\0')) else {
        set_err(ERROR_GEN_FAILURE);
        return 0;
    };
    let capacity = (bytes / 2) as usize;
    let w: Vec<u16> = s.encode_utf16().chain([0]).take(capacity + 1).collect();
    if w.len() > capacity {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if crate::kernel32::memory::inaccessible(buf as usize, w.len() * 2, true).is_some() {
        set_err(ERROR_INVALID_USER_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, buf as *mut u8, w.len() * 2);
    1
}

/// Wine 12.0-rc2 dlls/hid/hidd.c, Copyright 2006 Kevin Koltzau and
/// 2015 Aric Stewart, LGPL-2.1-or-later. Synchronous even for overlapped
/// handles. Keep backend writes off guest memory until the transfer succeeds.
pub unsafe extern "win64" fn HidD_GetPhysicalDescriptor(
    h: HANDLE,
    buf: *mut std::ffi::c_void,
    bytes: u32,
) -> BOOLEAN {
    optional_descriptor(h, buf, bytes, true)
}

/// hidsdi.h and Microsoft Learn IOCTL_HID_GET_MS_GENRE_DESCRIPTOR. Transfer
/// only provider-supplied bytes. The default Apple backend has no such data.
pub unsafe extern "win64" fn HidD_GetMsGenreDescriptor(
    h: HANDLE,
    buf: *mut std::ffi::c_void,
    bytes: u32,
) -> BOOLEAN {
    optional_descriptor(h, buf, bytes, false)
}

unsafe fn optional_descriptor(
    h: HANDLE,
    buf: *mut std::ffi::c_void,
    bytes: u32,
    physical: bool,
) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    if !hh.dev.connected() {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return 0;
    }
    if buf.is_null() {
        set_err(ERROR_INVALID_USER_BUFFER);
        return 0;
    }
    let minimum = if physical { 3 } else { 1 };
    if (bytes as usize) < minimum {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if crate::kernel32::memory::inaccessible(buf as usize, minimum, true).is_some() {
        set_err(ERROR_INVALID_USER_BUFFER);
        return 0;
    }
    let capacity = bytes as usize;
    let result = backend().ok_or(err::ERROR_NOT_SUPPORTED).and_then(|be| {
        if physical {
            be.physical_descriptor(&hh.dev.desc, capacity)
        } else {
            be.ms_genre_descriptor(&hh.dev.desc, capacity)
        }
    });
    if !hh.dev.connected() {
        set_err(ERROR_DEVICE_NOT_CONNECTED);
        return 0;
    }
    let data = match result {
        Ok(data) => data,
        Err(error) => {
            set_err(error);
            return 0;
        }
    };
    if data.len() < minimum || (physical && data.len() % 2 == 0) {
        set_err(err::ERROR_INVALID_DATA);
        return 0;
    }
    if data.len() > capacity {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if crate::kernel32::memory::inaccessible(buf as usize, data.len(), true).is_some() {
        set_err(ERROR_INVALID_USER_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), buf.cast(), data.len());
    1
}

/// Wine 12.0-rc2 dlls/hid/hid.spec. Never infer an index from a label.
pub unsafe extern "win64" fn HidD_GetIndexedString(
    h: HANDLE,
    index: u32,
    buf: *mut u16,
    bytes: u32,
) -> BOOLEAN {
    put_string(h, buf, bytes, |desc| {
        let index = u8::try_from(index).ok().filter(|&index| index != 0)?;
        backend()?.indexed_string(desc, index)
    })
}

pub unsafe extern "win64" fn HidD_GetManufacturerString(h: HANDLE, buf: *mut u16, bytes: u32) -> BOOLEAN {
    put_string(h, buf, bytes, |d| d.manufacturer.clone())
}
pub unsafe extern "win64" fn HidD_GetProductString(h: HANDLE, buf: *mut u16, bytes: u32) -> BOOLEAN {
    put_string(h, buf, bytes, |d| d.product.clone())
}
pub unsafe extern "win64" fn HidD_GetSerialNumberString(h: HANDLE, buf: *mut u16, bytes: u32) -> BOOLEAN {
    put_string(h, buf, bytes, |d| d.serial.clone())
}

pub unsafe extern "win64" fn HidD_FlushQueue(h: HANDLE) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    hh.st.lock().unwrap().queue.clear();
    1
}

pub unsafe extern "win64" fn HidD_GetNumInputBuffers(h: HANDLE, n: *mut u32) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    if n.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let count = hh.st.lock().unwrap().max_buffers as u32;
    std::ptr::write_unaligned(n, count);
    1
}

// HIDD_CONFIGURATION (hidsdi.h, pack 4) is an opaque pointer-sized
// cookie followed by HID_DRIVER_CONFIG (hidclass.h). Its Size field covers
// the two ULONGs passed to the HID driver, excluding the user-mode cookie.
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct HidConfiguration {
    cookie: u64,
    size: u32,
    ring_buffer_size: u32,
}
const _: () = assert!(std::mem::size_of::<HidConfiguration>() == 16);
const DRIVER_CONFIG_SIZE: u32 = 8;

pub unsafe extern "win64" fn HidD_GetConfiguration(
    h: HANDLE,
    config: *mut HidConfiguration,
    length: u32,
) -> BOOLEAN {
    static NEXT_COOKIE: AtomicU64 = AtomicU64::new(1);
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    if config.is_null() || length < std::mem::size_of::<HidConfiguration>() as u32 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut st = hh.st.lock().unwrap();
    if st.config_cookie == 0 {
        // A client must read the configuration before changing it. Keep the
        // token opaque and tied to this open file, without exposing a host VA.
        st.config_cookie = NEXT_COOKIE.fetch_add(1, Ordering::Relaxed);
    }
    config.write_unaligned(HidConfiguration {
        cookie: st.config_cookie,
        size: DRIVER_CONFIG_SIZE,
        ring_buffer_size: st.max_buffers as u32,
    });
    1
}

pub unsafe extern "win64" fn HidD_SetConfiguration(
    h: HANDLE,
    config: *const HidConfiguration,
    length: u32,
) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    if config.is_null() || length < std::mem::size_of::<HidConfiguration>() as u32 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let config = config.read_unaligned();
    let mut st = hh.st.lock().unwrap();
    if config.cookie == 0 || config.cookie != st.config_cookie || config.size != DRIVER_CONFIG_SIZE {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    resize_input_buffers(&mut st, config.ring_buffer_size)
}

pub unsafe extern "win64" fn HidD_SetNumInputBuffers(h: HANDLE, n: u32) -> BOOLEAN {
    let Some(hh) = hid_handle(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    let mut st = hh.st.lock().unwrap();
    resize_input_buffers(&mut st, n)
}

/// Undocumented HID greeting helper (`hid.dll!HidD_Hello`, ReactOS `dll/win32/hid/hid.c`).
/// Copies up to `min(7, buffer_length)` bytes of `"Hello\n\0"` and returns `7`.
pub unsafe extern "win64" fn HidD_Hello(buffer: *mut u8, buffer_length: u32) -> u32 {
    const HELLO: &[u8; 7] = b"Hello\n\0";
    if buffer.is_null() {
        if buffer_length > 0 {
            set_err(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
        return HELLO.len() as u32;
    }
    let copy_len = (buffer_length as usize).min(HELLO.len());
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(HELLO.as_ptr(), buffer, copy_len);
    }
    HELLO.len() as u32
}

fn resize_input_buffers(st: &mut HState, n: u32) -> BOOLEAN {
    if !(2..=512).contains(&n) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    st.max_buffers = n as usize;
    while st.queue.len() > st.max_buffers {
        st.queue.pop_front();
    }
    1
}

// ---------------------------------------------------------------------------
// HidP_* (Based on Wine 11.23 dlls/hid/hidp.c, LGPL-2.1-or-later)
// ---------------------------------------------------------------------------

const HIDP_STATUS_DATA_INDEX_NOT_FOUND: NTSTATUS = 0xC011_000Du32 as i32;

/// Extract `bit_count` LSB-first bits starting at `start_bit` in `report` into `dst`.
/// `dst` is zeroed first; out-of-range bits read as 0.
fn extract_bits(report: &[u8], start_bit: usize, bit_count: usize, dst: &mut [u8]) {
    dst.fill(0);
    let max_bits = dst.len().saturating_mul(8);
    let count = bit_count.min(max_bits);
    for i in 0..count {
        let src_bit = start_bit + i;
        let sb = src_bit / 8;
        if sb < report.len() && (report[sb] & (1u8 << (src_bit & 7))) != 0 {
            dst[i / 8] |= 1u8 << (i & 7);
        }
    }
}

/// Insert `bit_count` LSB-first bits from `src` into `report` starting at `start_bit`.
fn insert_bits(report: &mut [u8], start_bit: usize, bit_count: usize, src: &[u8]) {
    let max_bits = src.len().saturating_mul(8);
    let count = bit_count.min(max_bits);
    for i in 0..count {
        let dst_bit = start_bit + i;
        let db = dst_bit / 8;
        if db >= report.len() {
            break;
        }
        let bit_val = (src[i / 8] >> (i & 7)) & 1;
        let mask = 1u8 << (dst_bit & 7);
        if bit_val != 0 {
            report[db] |= mask;
        } else {
            report[db] &= !mask;
        }
    }
}

fn extract_u32(report: &[u8], start_bit: usize, bit_count: usize) -> u32 {
    let mut tmp = [0u8; 4];
    extract_bits(report, start_bit, bit_count.min(32), &mut tmp);
    u32::from_le_bytes(tmp)
}

fn insert_u32(report: &mut [u8], start_bit: usize, bit_count: usize, val: u32) {
    insert_bits(report, start_bit, bit_count.min(32), &val.to_le_bytes());
}

fn sign_extend_hid(value: u32, bit_size: u16, logical_min: i32) -> i64 {
    if bit_size == 0 {
        return 0;
    }
    if bit_size == 1 || logical_min >= 0 {
        return value as i64;
    }
    if bit_size >= 32 {
        return value as i32 as i64;
    }
    let shift = 32 - bit_size as u32;
    (((value << shift) as i32) >> shift) as i64
}

/// Extract the logical value at `elem_idx` within `cap` from a normalized Windows-layout
/// HID input report (`report[0] == cap.report_id`). Supports single, ranged, and multi-count
/// (`report_count > 1`) `ValueCap`s.
pub(crate) fn extract_input_value_at(
    cap: &parse::ValueCap,
    elem_idx: usize,
    report: &[u8],
) -> Option<i64> {
    if report.first().copied() != Some(cap.report_id) || cap.bit_size == 0 {
        return None;
    }
    let max_elems = if cap.is_range {
        cap.usage_max.saturating_sub(cap.usage_min) as usize + 1
    } else {
        (cap.report_count as usize).max(1)
    };
    if elem_idx >= max_elems {
        return None;
    }
    let start = (cap.start_byte as usize) * 8
        + cap.start_bit as usize
        + elem_idx * (cap.bit_size as usize);
    if start + (cap.bit_size as usize) > report.len() * 8 {
        return None;
    }
    let raw = extract_u32(report, start, cap.bit_size as usize);
    Some(sign_extend_hid(raw, cap.bit_size, cap.logical_min))
}

/// Extract pressed Button Page (`0x09`) usages `1..=32` from the device's latest input reports
/// into a 32-bit `JOY_BUTTON1..JOY_BUTTON32` mask.
pub(crate) fn extract_input_buttons_mask(
    caps: &parse::Caps,
    reports: &HashMap<u8, Vec<u8>>,
) -> u32 {
    let mut mask = 0u32;
    for cap in &caps.buttons[HIDP_INPUT] {
        if cap.usage_page != 0x09 || cap.bit_size == 0 {
            continue;
        }
        let Some(report) = reports.get(&cap.report_id) else {
            continue;
        };
        let base = (cap.start_byte as usize) * 8 + cap.start_bit as usize;
        let bits = cap.bit_size as usize;
        if cap.is_array {
            for i in 0..cap.report_count as usize {
                let off = base + i * bits;
                if off + bits > report.len() * 8 {
                    break;
                }
                let val = extract_u32(report, off, bits);
                if val >= cap.array_index_min && val <= cap.array_index_max {
                    let usage = cap
                        .usage_min
                        .saturating_add((val - cap.array_index_min) as u16);
                    if (1..=32).contains(&usage) {
                        mask |= 1u32 << (usage - 1);
                    }
                }
            }
        } else if cap.is_range {
            let count = cap.usage_max.saturating_sub(cap.usage_min) as usize + 1;
            for i in 0..count {
                let off = base + i * bits;
                if off + bits > report.len() * 8 {
                    break;
                }
                if extract_u32(report, off, bits) != 0 {
                    let usage = cap.usage_min.saturating_add(i as u16);
                    if (1..=32).contains(&usage) {
                        mask |= 1u32 << (usage - 1);
                    }
                }
            }
        } else if (1..=32).contains(&cap.usage_min) && base + bits <= report.len() * 8 {
            if extract_u32(report, base, bits) != 0 {
                mask |= 1u32 << (cap.usage_min - 1);
            }
        }
    }
    mask
}

fn cap_has_usage(cap: &parse::ValueCap) -> bool {
    cap.usage_min != 0 || cap.usage_max != 0
}

fn cap_bit_origin(cap: &parse::ValueCap) -> usize {
    (cap.start_byte as usize) * 8 + cap.start_bit as usize
}

fn cap_matches(cap: &parse::ValueCap, usage_page: Option<u16>, link_collection: u16, usage: Option<u16>) -> bool {
    if !cap_has_usage(cap) {
        return false;
    }
    if let Some(up) = usage_page {
        if cap.usage_page != up {
            return false;
        }
    }
    // hidpi.h reserves zero for any collection and USHORT_MAX for the root.
    let link = if link_collection == u16::MAX { 0 } else { link_collection };
    if link_collection != 0 && cap.link_collection != link {
        return false;
    }
    if let Some(u) = usage {
        if u < cap.usage_min || u > cap.usage_max {
            return false;
        }
    }
    true
}

fn validate_report(caps: &Caps, ty: u32, report_len: u32) -> Result<usize, NTSTATUS> {
    let t = ty as usize;
    if t > HIDP_FEATURE {
        return Err(HIDP_STATUS_INVALID_REPORT_TYPE);
    }
    if report_len == 0 || report_len as usize != caps.report_len[t] as usize {
        return Err(HIDP_STATUS_INVALID_REPORT_LENGTH);
    }
    Ok(t)
}

fn find_value_cap<'a>(
    caps: &'a Caps,
    t: usize,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    report_id: u8,
    require_array: bool,
) -> Result<&'a parse::ValueCap, NTSTATUS> {
    let mut incompatible = false;
    for cap in &caps.values[t] {
        if !cap_matches(cap, Some(usage_page), link_collection, Some(usage)) {
            continue;
        }
        if cap.report_id != report_id {
            incompatible = true;
            continue;
        }
        if require_array && (cap.is_range || cap.report_count <= 1) {
            return Err(HIDP_STATUS_NOT_VALUE_ARRAY);
        }
        return Ok(cap);
    }
    if incompatible {
        Err(HIDP_STATUS_INCOMPATIBLE_REPORT_ID)
    } else {
        Err(HIDP_STATUS_USAGE_NOT_FOUND)
    }
}

pub unsafe extern "win64" fn HidP_GetCaps(pp: *const u8, caps: *mut u8) -> NTSTATUS {
    if caps.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    match with_preparsed(pp, |c| c.to_hidp_caps()) {
        Some(raw) => {
            std::ptr::copy_nonoverlapping(raw.as_ptr(), caps, raw.len());
            HIDP_STATUS_SUCCESS
        }
        None => HIDP_STATUS_INVALID_PREPARSED_DATA,
    }
}

/// WDK HIDP_EXTENDED_ATTRIBUTES is packed to 4 bytes, even on Win64.
/// Data starts at offset 12 and contains variable-length HIDP_UNKNOWN_TOKEN
/// records. Short buffers receive the prefix that fits, including the total
/// token count, so the client can allocate and retry.
pub unsafe extern "win64" fn HidP_GetExtendedAttributes(
    ty: u32,
    data_index: u16,
    pp: *const u8,
    attributes: *mut u8,
    length: *mut u32,
) -> NTSTATUS {
    let t = ty as usize;
    if t > HIDP_FEATURE {
        return HIDP_STATUS_INVALID_REPORT_TYPE;
    }
    if length.is_null() || crate::kernel32::memory::inaccessible(length as usize, 4, true).is_some() {
        return HIDP_STATUS_BUFFER_TOO_SMALL;
    }
    with_preparsed(pp, |caps| {
        let cap = caps.values[t].iter().chain(&caps.buttons[t]).find(|cap| {
            (cap.data_index_min..=cap.data_index_max).contains(&data_index)
        });
        let Some(cap) = cap else { return HIDP_STATUS_DATA_INDEX_NOT_FOUND };
        let tokens = &cap.unknown_globals;
        // Global tags C..F are the four reserved tags in a short HID item.
        let mut encoded = [0u8; 12 + 4 * 8];
        let required = (12 + tokens.len() * 8).max(16);
        let capacity = length.read_unaligned() as usize;
        length.write_unaligned(required as u32);
        if attributes.is_null() || crate::kernel32::memory::inaccessible(
            attributes as usize, capacity.min(required), true,
        ).is_some() {
            return HIDP_STATUS_BUFFER_TOO_SMALL;
        }
        encoded[0] = tokens.len() as u8;
        if !tokens.is_empty() && capacity >= 12 {
            encoded[4..12].copy_from_slice(&(attributes.add(12) as u64).to_le_bytes());
        }
        for (item, &(prefix, payload)) in encoded[12..].chunks_exact_mut(8).zip(tokens) {
            item[0] = prefix;
            item[4..8].copy_from_slice(&payload.to_le_bytes());
        }
        std::ptr::copy_nonoverlapping(encoded.as_ptr(), attributes, capacity.min(required));
        if capacity < required { HIDP_STATUS_BUFFER_TOO_SMALL } else { HIDP_STATUS_SUCCESS }
    }).unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

unsafe fn get_specific_caps_list(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    out: *mut u8,
    count: *mut u16,
    pp: *const u8,
    buttons: bool,
) -> NTSTATUS {
    let t = ty as usize;
    if t > HIDP_FEATURE {
        return HIDP_STATUS_INVALID_REPORT_TYPE;
    }
    if count.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    let up_filter = if usage_page == 0 { None } else { Some(usage_page) };
    let u_filter = if usage == 0 { None } else { Some(usage) };
    let r = with_preparsed(pp, |c| {
        let list = if buttons { &c.buttons[t] } else { &c.values[t] };
        let matching: Vec<&parse::ValueCap> = list.iter().filter(|cap| cap_matches(cap, up_filter, link_collection, u_filter)).collect();
        if matching.is_empty() {
            std::ptr::write_unaligned(count, 0);
            return HIDP_STATUS_USAGE_NOT_FOUND;
        }
        let room = std::ptr::read_unaligned(count) as usize;
        let to_copy = if out.is_null() { 0 } else { matching.len().min(room) };
        for (i, cap) in matching.iter().take(to_copy).enumerate() {
            let raw = if buttons { cap.to_hidp_button_caps() } else { cap.to_hidp_value_caps() };
            std::ptr::copy_nonoverlapping(raw.as_ptr(), out.add(i * 72), 72);
        }
        std::ptr::write_unaligned(count, matching.len() as u16);
        if matching.len() > room || out.is_null() {
            HIDP_STATUS_BUFFER_TOO_SMALL
        } else {
            HIDP_STATUS_SUCCESS
        }
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_GetSpecificValueCaps(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    out: *mut u8,
    count: *mut u16,
    pp: *const u8,
) -> NTSTATUS {
    get_specific_caps_list(ty, usage_page, link_collection, usage, out, count, pp, false)
}

pub unsafe extern "win64" fn HidP_GetSpecificButtonCaps(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    out: *mut u8,
    count: *mut u16,
    pp: *const u8,
) -> NTSTATUS {
    get_specific_caps_list(ty, usage_page, link_collection, usage, out, count, pp, true)
}

pub unsafe extern "win64" fn HidP_GetValueCaps(ty: u32, out: *mut u8, count: *mut u16, pp: *const u8) -> NTSTATUS {
    HidP_GetSpecificValueCaps(ty, 0, 0, 0, out, count, pp)
}

pub unsafe extern "win64" fn HidP_GetButtonCaps(ty: u32, out: *mut u8, count: *mut u16, pp: *const u8) -> NTSTATUS {
    HidP_GetSpecificButtonCaps(ty, 0, 0, 0, out, count, pp)
}

pub unsafe extern "win64" fn HidP_GetLinkCollectionNodes(nodes: *mut u8, nodes_len: *mut u32, pp: *const u8) -> NTSTATUS {
    if nodes_len.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    let r = with_preparsed(pp, |c| {
        let cap = std::ptr::read_unaligned(nodes_len) as usize;
        let count = c.link_nodes.len();
        std::ptr::write_unaligned(nodes_len, count as u32);
        if cap < count || nodes.is_null() {
            return HIDP_STATUS_BUFFER_TOO_SMALL;
        }
        for (i, node) in c.link_nodes.iter().enumerate() {
            let raw = node.to_hidp_link_collection_node();
            std::ptr::copy_nonoverlapping(raw.as_ptr(), nodes.add(i * 24), 24);
        }
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_InitializeReportForID(
    ty: u32,
    report_id: u8,
    pp: *const u8,
    report: *mut u8,
    report_len: u32,
) -> NTSTATUS {
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let exists = c.buttons[t]
            .iter()
            .chain(c.values[t].iter())
            .any(|cap| cap.report_id == report_id && cap_has_usage(cap));
        if !exists {
            return HIDP_STATUS_REPORT_DOES_NOT_EXIST;
        }
        std::ptr::write_bytes(report, 0, report_len as usize);
        *report = report_id;
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

/// A usage list can terminate before its declared capacity. Honor an early
/// zero even if the next page is inaccessible, without reading past that page.
unsafe fn read_usage_list(list: *const u16, length: u32) -> Option<Vec<u16>> {
    let bytes = (length as usize).checked_mul(2)?;
    let readable = crate::kernel32::memory::inaccessible(list as usize, bytes, false)
        .map_or(bytes, |end| end.saturating_sub(list as usize));
    let mut values = Vec::new();
    for i in 0..readable / 2 {
        let usage = list.add(i).read_unaligned();
        if usage == 0 {
            return Some(values);
        }
        values.try_reserve(1).ok()?;
        values.push(usage);
    }
    (readable == bytes).then_some(values)
}

/// Compare two zero-delimited usage lists as specified by the WDK. Wine
/// 12.0-rc2's dlls/hid/hid.spec still lists this export as a stub.
pub unsafe extern "win64" fn HidP_UsageListDifference(
    previous: *const u16,
    current: *const u16,
    breaks: *mut u16,
    makes: *mut u16,
    length: u32,
) -> NTSTATUS {
    if length == 0 {
        return HIDP_STATUS_SUCCESS;
    }
    const INVALID: NTSTATUS = 0xC000_000Du32 as i32; // STATUS_INVALID_PARAMETER
    let Some(bytes) = (length as usize).checked_mul(2) else { return INVALID };
    if previous.is_null() || current.is_null() || breaks.is_null() || makes.is_null()
        || crate::kernel32::memory::inaccessible(breaks as usize, bytes, true).is_some()
        || crate::kernel32::memory::inaccessible(makes as usize, bytes, true).is_some()
    {
        return INVALID;
    }
    // Snapshot both inputs before writing. The caller can alias input and output.
    let Some(previous) = read_usage_list(previous, length) else { return INVALID };
    let Some(current) = read_usage_list(current, length) else { return INVALID };
    for (from, other, out) in [(&previous, &current, breaks), (&current, &previous, makes)] {
        let present: HashSet<_> = other.iter().copied().collect();
        let mut written = 0;
        for &usage in from {
            if !present.contains(&usage) {
                out.add(written).write_unaligned(usage);
                written += 1;
            }
        }
        out.add(written).cast::<u8>().write_bytes(0, 2 * (length as usize - written));
    }
    HIDP_STATUS_SUCCESS
}

/// Win64 entry point from Wine 12.0-rc2 dlls/hid/hid.spec. The implementation
/// follows the WDK translation contract (upstream returns STATUS_NOT_IMPLEMENTED).
pub unsafe extern "win64" fn HidP_TranslateUsagesToI8042ScanCodes(
    changed: *const u16,
    length: u32,
    action: u32,
    modifiers: *mut u32,
    insert_codes: usize,
    context: *mut std::ffi::c_void,
) -> NTSTATUS {
    keyboard::translate(changed, length, action, modifiers, insert_codes, context)
}

pub unsafe extern "win64" fn HidP_MaxUsageListLength(ty: u32, usage_page: u16, pp: *const u8) -> u32 {
    let t = ty as usize;
    if t > HIDP_FEATURE {
        return 0;
    }
    let up_filter = if usage_page == 0 { None } else { Some(usage_page) };
    with_preparsed(pp, |c| {
        c.buttons[t]
            .iter()
            .filter(|cap| cap_matches(cap, up_filter, 0, None))
            .map(|cap| cap.report_count as u32)
            .sum()
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn HidP_MaxDataListLength(ty: u32, pp: *const u8) -> u32 {
    let t = ty as usize;
    if t > HIDP_FEATURE {
        return 0;
    }
    with_preparsed(pp, |c| {
        let btn: u32 = c.buttons[t].iter().filter(|cap| cap_has_usage(cap)).map(|cap| cap.report_count as u32).sum();
        let val: u32 = c.values[t]
            .iter()
            .filter(|cap| cap_has_usage(cap))
            .map(|cap| if cap.is_range { (cap.usage_max - cap.usage_min) as u32 + 1 } else { 1 })
            .sum();
        btn + val
    })
    .unwrap_or(0)
}

fn collect_active_buttons(cap: &parse::ValueCap, report: &[u8], out: &mut Vec<(u16, u16, u16)>) {
    let origin = cap_bit_origin(cap);
    if cap.is_array {
        let elem_bits = cap.bit_size as usize;
        if elem_bits == 0 {
            return;
        }
        for slot in 0..cap.report_count as usize {
            let idx = extract_u32(report, origin + slot * elem_bits, elem_bits);
            if idx != 0 && idx >= cap.array_index_min && idx <= cap.array_index_max {
                let delta = (idx - cap.array_index_min) as u16;
                let usage = cap.usage_min.wrapping_add(delta);
                let data_idx = cap.data_index_min.wrapping_add(delta);
                out.push((cap.usage_page, usage, data_idx));
            }
        }
    } else {
        let count = (cap.usage_max - cap.usage_min) as usize + 1;
        for k in 0..count {
            let bit = origin + k;
            let byte = bit / 8;
            if byte < report.len() && (report[byte] & (1u8 << (bit & 7))) != 0 {
                let usage = cap.usage_min + k as u16;
                let data_idx = cap.data_index_min + k as u16;
                out.push((cap.usage_page, usage, data_idx));
            }
        }
    }
}

unsafe fn get_usages_common(
    ty: u32,
    usage_page: Option<u16>,
    link_collection: u16,
    usage_length: *mut u32,
    pp: *const u8,
    report: *const u8,
    report_len: u32,
) -> Result<(Vec<(u16, u16)>, usize), NTSTATUS> {
    if usage_length.is_null() {
        return Err(HIDP_STATUS_INVALID_PREPARSED_DATA);
    }
    if report.is_null() || report_len == 0 {
        return Err(HIDP_STATUS_INVALID_REPORT_LENGTH);
    }
    let cap_len = std::ptr::read_unaligned(usage_length) as usize;
    let rep = std::slice::from_raw_parts(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = validate_report(c, ty, report_len)?;
        let report_id = rep[0];
        let mut matched_any = false;
        let mut incompatible = false;
        let mut found: Vec<(u16, u16, u16)> = Vec::new();
        for cap in &c.buttons[t] {
            if !cap_matches(cap, usage_page, link_collection, None) {
                continue;
            }
            if cap.report_id != report_id {
                incompatible = true;
                continue;
            }
            matched_any = true;
            collect_active_buttons(cap, rep, &mut found);
        }
        if !matched_any {
            std::ptr::write_unaligned(usage_length, 0);
            return Err(if incompatible { HIDP_STATUS_INCOMPATIBLE_REPORT_ID } else { HIDP_STATUS_USAGE_NOT_FOUND });
        }
        let pairs: Vec<(u16, u16)> = found.into_iter().map(|(up, u, _)| (up, u)).collect();
        std::ptr::write_unaligned(usage_length, pairs.len() as u32);
        Ok((pairs, cap_len))
    });
    match r {
        Some(res) => res,
        None => Err(HIDP_STATUS_INVALID_PREPARSED_DATA),
    }
}

// Windows 11 hidpi.h calls repeated variable buttons a "button array".
// A HID Data,Array main item is different: it contains usage selectors.
// HIDP_BUTTON_ARRAY_DATA has a four-byte stride (USHORT, BOOLEAN, padding).
const HIDP_STATUS_NOT_BUTTON_ARRAY: NTSTATUS = 0xc011_0021u32 as i32;
const HIDP_STATUS_DATA_INDEX_OUT_OF_RANGE: NTSTATUS = 0xc011_000eu32 as i32;

unsafe fn button_array(
    ty: u32,
    page: u16,
    collection: u16,
    usage: u16,
    pp: *const u8,
    report: *const u8,
    length: u32,
    writable: bool,
) -> Result<(usize, u16), NTSTATUS> {
    if ty > HIDP_FEATURE as u32 {
        return Err(HIDP_STATUS_INVALID_REPORT_TYPE);
    }
    with_preparsed(pp, |caps| {
        if caps.report_len[ty as usize] == 0 {
            return Err(HIDP_STATUS_REPORT_DOES_NOT_EXIST);
        }
        let t = validate_report(caps, ty, length)?;
        if report.is_null() || crate::kernel32::memory::inaccessible(
            report as usize, length as usize, writable,
        ).is_some() {
            return Err(HIDP_STATUS_INVALID_REPORT_LENGTH);
        }
        let id = report.read();
        let mut status = HIDP_STATUS_USAGE_NOT_FOUND;
        for cap in caps.buttons[t].iter().chain(&caps.values[t]) {
            if !cap_matches(cap, Some(page), collection, Some(usage)) {
                continue;
            }
            if cap.report_id != id {
                if status == HIDP_STATUS_USAGE_NOT_FOUND {
                    status = HIDP_STATUS_INCOMPATIBLE_REPORT_ID;
                }
                continue;
            }
            if cap.is_range || cap.is_array || cap.bit_size != 1 || cap.report_count <= 1 {
                status = HIDP_STATUS_NOT_BUTTON_ARRAY;
                continue;
            }
            let start = cap_bit_origin(cap);
            if start + cap.report_count as usize > length as usize * 8 {
                return Err(HIDP_STATUS_INVALID_REPORT_LENGTH);
            }
            return Ok((start, cap.report_count));
        }
        Err(status)
    })
    .unwrap_or(Err(HIDP_STATUS_INVALID_PREPARSED_DATA))
}

pub unsafe extern "win64" fn HidP_GetButtonArray(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    data: *mut u8,
    count: *mut u16,
    pp: *const u8,
    report: *const u8,
    report_len: u32,
) -> NTSTATUS {
    if count.is_null() || crate::kernel32::memory::inaccessible(count as usize, 2, true).is_some() {
        return HIDP_STATUS_BUFFER_TOO_SMALL;
    }
    let (start, fields) = match button_array(ty, usage_page, link_collection, usage, pp, report, report_len, false) {
        Ok(range) => range,
        Err(status) => return status,
    };
    let capacity = count.read_unaligned();
    let mut active = Vec::new();
    for index in 0..fields {
        let bit = start + index as usize;
        if report.add(bit / 8).read() & (1 << (bit & 7)) != 0 {
            active.push(index);
        }
    }
    count.write_unaligned(active.len() as u16);
    if active.len() > capacity as usize
        || (!active.is_empty() && data.is_null())
        || crate::kernel32::memory::inaccessible(data as usize, active.len() * 4, true).is_some()
    {
        return HIDP_STATUS_BUFFER_TOO_SMALL;
    }
    for (i, index) in active.into_iter().enumerate() {
        let item = data.add(i * 4);
        item.cast::<u16>().write_unaligned(index);
        item.add(2).write(1);
    }
    HIDP_STATUS_SUCCESS
}

pub unsafe extern "win64" fn HidP_SetButtonArray(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    data: *const u8,
    count: u16,
    pp: *const u8,
    report: *mut u8,
    report_len: u32,
) -> NTSTATUS {
    if ty != HIDP_OUTPUT as u32 && ty != HIDP_FEATURE as u32 {
        return HIDP_STATUS_INVALID_REPORT_TYPE;
    }
    if count != 0 && (data.is_null()
        || crate::kernel32::memory::inaccessible(data as usize, count as usize * 4, false).is_some())
    {
        return HIDP_STATUS_BUFFER_TOO_SMALL;
    }
    let (start, fields) = match button_array(ty, usage_page, link_collection, usage, pp, report, report_len, true) {
        Ok(range) => range,
        Err(status) => return status,
    };
    // Stage the whole request before updating any report bits. In particular,
    // a bad final index must not commit a partially changed report.
    let mut updates = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let item = data.add(i * 4);
        let index = item.cast::<u16>().read_unaligned();
        if index >= fields {
            return HIDP_STATUS_DATA_INDEX_OUT_OF_RANGE;
        }
        updates.push((start + index as usize, item.add(2).read() != 0));
    }
    for (bit, on) in updates {
        let byte = report.add(bit / 8);
        let mask = 1u8 << (bit & 7);
        let current = byte.read();
        byte.write(if on { current | mask } else { current & !mask });
    }
    HIDP_STATUS_SUCCESS
}

pub unsafe extern "win64" fn HidP_GetUsages(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage_list: *mut u16,
    usage_length: *mut u32,
    pp: *const u8,
    report: *const u8,
    report_len: u32,
) -> NTSTATUS {
    let (pairs, room) = match get_usages_common(ty, Some(usage_page), link_collection, usage_length, pp, report, report_len) {
        Ok(v) => v,
        Err(st) => return st,
    };
    let n = if usage_list.is_null() { 0 } else { pairs.len().min(room) };
    for (i, &(_, u)) in pairs.iter().take(n).enumerate() {
        std::ptr::write_unaligned(usage_list.add(i), u);
    }
    if pairs.len() > room || (usage_list.is_null() && !pairs.is_empty()) {
        HIDP_STATUS_BUFFER_TOO_SMALL
    } else {
        HIDP_STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn HidP_GetUsagesEx(
    ty: u32,
    link_collection: u16,
    button_list: *mut u8,
    usage_length: *mut u32,
    pp: *const u8,
    report: *const u8,
    report_len: u32,
) -> NTSTATUS {
    let (pairs, room) = match get_usages_common(ty, None, link_collection, usage_length, pp, report, report_len) {
        Ok(v) => v,
        Err(st) => return st,
    };
    let n = if button_list.is_null() { 0 } else { pairs.len().min(room) };
    for (i, &(up, u)) in pairs.iter().take(n).enumerate() {
        let mut entry = [0u8; 4];
        entry[0..2].copy_from_slice(&u.to_le_bytes());
        entry[2..4].copy_from_slice(&up.to_le_bytes());
        std::ptr::copy_nonoverlapping(entry.as_ptr(), button_list.add(i * 4), 4);
    }
    if pairs.len() > room || (button_list.is_null() && !pairs.is_empty()) {
        HIDP_STATUS_BUFFER_TOO_SMALL
    } else {
        HIDP_STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn HidP_SetUsages(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage_list: *const u16,
    usage_length: *mut u32,
    pp: *const u8,
    report: *mut u8,
    report_len: u32,
) -> NTSTATUS {
    if usage_length.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let count = std::ptr::read_unaligned(usage_length) as usize;
    if count > 0 && usage_list.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    let rep = std::slice::from_raw_parts_mut(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let report_id = rep[0];
        for i in 0..count {
            let u = std::ptr::read_unaligned(usage_list.add(i));
            let mut incompatible = false;
            let mut found_cap: Option<&parse::ValueCap> = None;
            for cap in &c.buttons[t] {
                if !cap_matches(cap, Some(usage_page), link_collection, Some(u)) {
                    continue;
                }
                if cap.report_id != report_id {
                    incompatible = true;
                    continue;
                }
                found_cap = Some(cap);
                break;
            }
            let Some(cap) = found_cap else {
                std::ptr::write_unaligned(usage_length, i as u32);
                return if incompatible { HIDP_STATUS_INCOMPATIBLE_REPORT_ID } else { HIDP_STATUS_USAGE_NOT_FOUND };
            };
            let origin = cap_bit_origin(cap);
            if cap.is_array {
                let elem_bits = cap.bit_size as usize;
                let selector = cap.array_index_min + (u - cap.usage_min) as u32;
                let mut placed = false;
                for slot in 0..cap.report_count as usize {
                    let cur = extract_u32(rep, origin + slot * elem_bits, elem_bits);
                    if cur == 0 {
                        insert_u32(rep, origin + slot * elem_bits, elem_bits, selector);
                        placed = true;
                        break;
                    }
                }
                if !placed {
                    std::ptr::write_unaligned(usage_length, i as u32);
                    return HIDP_STATUS_BUFFER_TOO_SMALL;
                }
            } else {
                let bit = origin + (u - cap.usage_min) as usize;
                if bit / 8 < rep.len() {
                    rep[bit / 8] |= 1u8 << (bit & 7);
                }
            }
        }
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_UnsetUsages(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage_list: *const u16,
    usage_length: *mut u32,
    pp: *const u8,
    report: *mut u8,
    report_len: u32,
) -> NTSTATUS {
    if usage_length.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let count = std::ptr::read_unaligned(usage_length) as usize;
    if count > 0 && usage_list.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    let rep = std::slice::from_raw_parts_mut(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let report_id = rep[0];
        let mut any_pressed = false;
        for i in 0..count {
            let u = std::ptr::read_unaligned(usage_list.add(i));
            let mut incompatible = false;
            let mut found_cap: Option<&parse::ValueCap> = None;
            for cap in &c.buttons[t] {
                if !cap_matches(cap, Some(usage_page), link_collection, Some(u)) {
                    continue;
                }
                if cap.report_id != report_id {
                    incompatible = true;
                    continue;
                }
                found_cap = Some(cap);
                break;
            }
            let Some(cap) = found_cap else {
                std::ptr::write_unaligned(usage_length, i as u32);
                return if incompatible { HIDP_STATUS_INCOMPATIBLE_REPORT_ID } else { HIDP_STATUS_USAGE_NOT_FOUND };
            };
            let origin = cap_bit_origin(cap);
            if cap.is_array {
                let elem_bits = cap.bit_size as usize;
                let selector = cap.array_index_min + (u - cap.usage_min) as u32;
                for slot in 0..cap.report_count as usize {
                    let cur = extract_u32(rep, origin + slot * elem_bits, elem_bits);
                    if cur == selector {
                        insert_u32(rep, origin + slot * elem_bits, elem_bits, 0);
                        any_pressed = true;
                        break;
                    }
                }
            } else {
                let bit = origin + (u - cap.usage_min) as usize;
                if bit / 8 < rep.len() {
                    let mask = 1u8 << (bit & 7);
                    if rep[bit / 8] & mask != 0 {
                        any_pressed = true;
                        rep[bit / 8] &= !mask;
                    }
                }
            }
        }
        if count > 0 && !any_pressed {
            HIDP_STATUS_BUTTON_NOT_PRESSED
        } else {
            HIDP_STATUS_SUCCESS
        }
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_GetUsageValue(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    usage_value: *mut u32,
    pp: *const u8,
    report: *const u8,
    report_len: u32,
) -> NTSTATUS {
    if usage_value.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let rep = std::slice::from_raw_parts(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let cap = match find_value_cap(c, t, usage_page, link_collection, usage, rep[0], false) {
            Ok(cap) => cap,
            Err(st) => return st,
        };
        let bit_count = cap.bit_size as usize;
        if bit_count.div_ceil(8) > 4 {
            return HIDP_STATUS_BUFFER_TOO_SMALL;
        }
        let bit_off = cap_bit_origin(cap) + ((usage - cap.usage_min) as usize) * bit_count;
        let val = extract_u32(rep, bit_off, bit_count);
        std::ptr::write_unaligned(usage_value, val);
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_GetScaledUsageValue(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    usage_value: *mut i32,
    pp: *const u8,
    report: *const u8,
    report_len: u32,
) -> NTSTATUS {
    if usage_value.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    // Windows zeroes *UsageValue upfront so failure paths leave 0.
    std::ptr::write_unaligned(usage_value, 0);
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let rep = std::slice::from_raw_parts(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let cap = match find_value_cap(c, t, usage_page, link_collection, usage, rep[0], false) {
            Ok(cap) => cap,
            Err(st) => return st,
        };
        let bit_count = cap.bit_size as usize;
        if bit_count.div_ceil(8) > 4 {
            return HIDP_STATUS_BUFFER_TOO_SMALL;
        }
        let bit_off = cap_bit_origin(cap) + ((usage - cap.usage_min) as usize) * bit_count;
        let raw = extract_u32(rep, bit_off, bit_count);
        let signed = sign_extend_hid(raw, cap.bit_size, cap.logical_min);
        if cap.logical_min > cap.logical_max || cap.physical_min > cap.physical_max {
            return HIDP_STATUS_BAD_LOG_PHY_VALUES;
        }
        if signed < cap.logical_min as i64 || signed > cap.logical_max as i64 {
            return HIDP_STATUS_VALUE_OUT_OF_RANGE;
        }
        let out_val = if cap.physical_min == 0 && cap.physical_max == 0 {
            signed as i32
        } else {
            let lspan = cap.logical_max as i128 - cap.logical_min as i128;
            if lspan == 0 {
                cap.physical_min
            } else {
                let pspan = cap.physical_max as i128 - cap.physical_min as i128;
                let num = (signed as i128 - cap.logical_min as i128) * pspan;
                let scaled = if num >= 0 { (num + lspan / 2) / lspan } else { (num - lspan / 2) / lspan };
                (cap.physical_min as i128 + scaled) as i32
            }
        };
        std::ptr::write_unaligned(usage_value, out_val);
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_GetUsageValueArray(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    usage_value: *mut u8,
    usage_value_byte_len: u16,
    pp: *const u8,
    report: *const u8,
    report_len: u32,
) -> NTSTATUS {
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let rep = std::slice::from_raw_parts(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let cap = match find_value_cap(c, t, usage_page, link_collection, usage, rep[0], true) {
            Ok(cap) => cap,
            Err(st) => return st,
        };
        let bit_count = (cap.bit_size as usize) * (cap.report_count as usize);
        if bit_count.div_ceil(8) > usage_value_byte_len as usize || usage_value.is_null() {
            return HIDP_STATUS_BUFFER_TOO_SMALL;
        }
        let dst = std::slice::from_raw_parts_mut(usage_value, usage_value_byte_len as usize);
        extract_bits(rep, cap_bit_origin(cap), bit_count, dst);
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_SetUsageValue(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    usage_value: u32,
    pp: *const u8,
    report: *mut u8,
    report_len: u32,
) -> NTSTATUS {
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let rep = std::slice::from_raw_parts_mut(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let cap = match find_value_cap(c, t, usage_page, link_collection, usage, rep[0], false) {
            Ok(cap) => cap,
            Err(st) => return st,
        };
        let bit_count = cap.bit_size as usize;
        if bit_count.div_ceil(8) > 4 {
            return HIDP_STATUS_BUFFER_TOO_SMALL;
        }
        let bit_off = cap_bit_origin(cap) + ((usage - cap.usage_min) as usize) * bit_count;
        insert_u32(rep, bit_off, bit_count, usage_value);
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_SetScaledUsageValue(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    usage_value: i32,
    pp: *const u8,
    report: *mut u8,
    report_len: u32,
) -> NTSTATUS {
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let rep = std::slice::from_raw_parts_mut(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let cap = match find_value_cap(c, t, usage_page, link_collection, usage, rep[0], false) {
            Ok(cap) => cap,
            Err(st) => return st,
        };
        if cap.logical_min > cap.logical_max || cap.physical_min > cap.physical_max {
            return HIDP_STATUS_BAD_LOG_PHY_VALUES;
        }
        let bit_count = cap.bit_size as usize;
        if bit_count.div_ceil(8) > 4 {
            return HIDP_STATUS_BUFFER_TOO_SMALL;
        }
        let logical = if cap.physical_min == 0 && cap.physical_max == 0 {
            usage_value
        } else {
            let pspan = cap.physical_max as i128 - cap.physical_min as i128;
            if pspan == 0 {
                return HIDP_STATUS_BAD_LOG_PHY_VALUES;
            }
            let lspan = cap.logical_max as i128 - cap.logical_min as i128;
            let num = (usage_value as i128 - cap.physical_min as i128) * lspan;
            let scaled = if num >= 0 { (num + pspan / 2) / pspan } else { (num - pspan / 2) / pspan };
            (cap.logical_min as i128 + scaled) as i32
        };
        let bit_off = cap_bit_origin(cap) + ((usage - cap.usage_min) as usize) * bit_count;
        insert_u32(rep, bit_off, bit_count, logical as u32);
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_SetUsageValueArray(
    ty: u32,
    usage_page: u16,
    link_collection: u16,
    usage: u16,
    usage_value: *const u8,
    usage_value_byte_len: u16,
    pp: *const u8,
    report: *mut u8,
    report_len: u32,
) -> NTSTATUS {
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let rep = std::slice::from_raw_parts_mut(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let cap = match find_value_cap(c, t, usage_page, link_collection, usage, rep[0], true) {
            Ok(cap) => cap,
            Err(st) => return st,
        };
        let bit_count = (cap.bit_size as usize) * (cap.report_count as usize);
        if bit_count.div_ceil(8) > usage_value_byte_len as usize || usage_value.is_null() {
            return HIDP_STATUS_BUFFER_TOO_SMALL;
        }
        let src = std::slice::from_raw_parts(usage_value, usage_value_byte_len as usize);
        insert_bits(rep, cap_bit_origin(cap), bit_count, src);
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_GetData(
    ty: u32,
    data_list: *mut u8,
    data_length: *mut u32,
    pp: *const u8,
    report: *const u8,
    report_len: u32,
) -> NTSTATUS {
    if data_length.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let room = std::ptr::read_unaligned(data_length) as usize;
    let rep = std::slice::from_raw_parts(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        let report_id = rep[0];
        let mut matched_any = false;
        let mut incompatible = false;
        // Collect (data_index, raw_value) pairs in declaration order.
        let mut items: Vec<(u16, u32)> = Vec::new();
        for cap in &c.buttons[t] {
            if !cap_has_usage(cap) {
                continue;
            }
            if cap.report_id != report_id {
                incompatible = true;
                continue;
            }
            matched_any = true;
            if cap.bit_size == 0 {
                continue;
            }
            let mut active = Vec::new();
            collect_active_buttons(cap, rep, &mut active);
            for (_, _, di) in active {
                items.push((di, 1));
            }
        }
        for cap in &c.values[t] {
            if !cap_has_usage(cap) {
                continue;
            }
            if cap.report_id != report_id {
                incompatible = true;
                continue;
            }
            matched_any = true;
            if cap.bit_size == 0 {
                continue;
            }
            let bit_count = cap.bit_size as usize;
            if cap.is_range {
                if bit_count.div_ceil(8) > 4 {
                    return HIDP_STATUS_BUFFER_TOO_SMALL;
                }
                let origin = cap_bit_origin(cap);
                for k in 0..=(cap.usage_max - cap.usage_min) {
                    let val = extract_u32(rep, origin + (k as usize) * bit_count, bit_count);
                    items.push((cap.data_index_min + k, val));
                }
            } else if cap.report_count == 1 {
                if bit_count.div_ceil(8) > 4 {
                    return HIDP_STATUS_BUFFER_TOO_SMALL;
                }
                let val = extract_u32(rep, cap_bit_origin(cap), bit_count);
                items.push((cap.data_index_min, val));
            }
        }
        if !matched_any {
            std::ptr::write_unaligned(data_length, 0);
            return if incompatible { HIDP_STATUS_INCOMPATIBLE_REPORT_ID } else { HIDP_STATUS_USAGE_NOT_FOUND };
        }
        items.sort_by_key(|&(di, _)| di);
        std::ptr::write_unaligned(data_length, items.len() as u32);
        let to_write = if data_list.is_null() { 0 } else { items.len().min(room) };
        for (i, &(di, val)) in items.iter().take(to_write).enumerate() {
            // HIDP_DATA (8 bytes): USHORT DataIndex, USHORT Reserved, ULONG RawValue / BOOLEAN On.
            let mut raw = [0u8; 8];
            raw[0..2].copy_from_slice(&di.to_le_bytes());
            raw[4..8].copy_from_slice(&val.to_le_bytes());
            std::ptr::copy_nonoverlapping(raw.as_ptr(), data_list.add(i * 8), 8);
        }
        if items.len() > room || (data_list.is_null() && !items.is_empty()) {
            HIDP_STATUS_BUFFER_TOO_SMALL
        } else {
            HIDP_STATUS_SUCCESS
        }
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

pub unsafe extern "win64" fn HidP_SetData(
    ty: u32,
    data_list: *const u8,
    data_length: *mut u32,
    pp: *const u8,
    report: *mut u8,
    report_len: u32,
) -> NTSTATUS {
    if data_length.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    if report.is_null() || report_len == 0 {
        return HIDP_STATUS_INVALID_REPORT_LENGTH;
    }
    let count = std::ptr::read_unaligned(data_length) as usize;
    if count > 0 && data_list.is_null() {
        return HIDP_STATUS_INVALID_PREPARSED_DATA;
    }
    let rep = std::slice::from_raw_parts_mut(report, report_len as usize);
    let r = with_preparsed(pp, |c| {
        let t = match validate_report(c, ty, report_len) {
            Ok(t) => t,
            Err(st) => return st,
        };
        if count == 0 {
            std::ptr::write_unaligned(data_length, 0);
            return HIDP_STATUS_REPORT_DOES_NOT_EXIST;
        }
        let report_id = rep[0];
        for i in 0..count {
            let mut entry = [0u8; 8];
            std::ptr::copy_nonoverlapping(data_list.add(i * 8), entry.as_mut_ptr(), 8);
            let di = u16::from_le_bytes([entry[0], entry[1]]);
            let raw_val = u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]);
            let on = entry[4] != 0;

            let mut incompatible = false;
            let mut found_btn: Option<&parse::ValueCap> = None;
            let mut found_val: Option<&parse::ValueCap> = None;
            for cap in &c.buttons[t] {
                if !cap_has_usage(cap) || di < cap.data_index_min || di > cap.data_index_max {
                    continue;
                }
                if cap.report_id != report_id {
                    incompatible = true;
                    continue;
                }
                found_btn = Some(cap);
                break;
            }
            if found_btn.is_none() {
                for cap in &c.values[t] {
                    if !cap_has_usage(cap) || di < cap.data_index_min || di > cap.data_index_max {
                        continue;
                    }
                    if cap.report_id != report_id {
                        incompatible = true;
                        continue;
                    }
                    found_val = Some(cap);
                    break;
                }
            }
            if let Some(cap) = found_btn {
                let origin = cap_bit_origin(cap);
                if cap.is_array {
                    let elem_bits = cap.bit_size as usize;
                    let lookup = cap.array_index_min + (di - cap.data_index_min) as u32;
                    let slots = cap.report_count as usize;
                    if raw_val != 0 {
                        let mut placed = false;
                        for slot in 0..slots {
                            let cur = extract_u32(rep, origin + slot * elem_bits, elem_bits);
                            if cur == 0 {
                                insert_u32(rep, origin + slot * elem_bits, elem_bits, lookup);
                                placed = true;
                                break;
                            }
                        }
                        if !placed {
                            std::ptr::write_unaligned(data_length, i as u32);
                            return HIDP_STATUS_BUFFER_TOO_SMALL;
                        }
                    } else {
                        let mut found_slot: Option<usize> = None;
                        for slot in 0..slots {
                            let cur = extract_u32(rep, origin + slot * elem_bits, elem_bits);
                            if cur == lookup {
                                found_slot = Some(slot);
                                break;
                            }
                        }
                        let Some(slot) = found_slot else {
                            std::ptr::write_unaligned(data_length, i as u32);
                            return HIDP_STATUS_BUTTON_NOT_PRESSED;
                        };
                        for s in slot..slots - 1 {
                            let next = extract_u32(rep, origin + (s + 1) * elem_bits, elem_bits);
                            insert_u32(rep, origin + s * elem_bits, elem_bits, next);
                        }
                        insert_u32(rep, origin + (slots - 1) * elem_bits, elem_bits, 0);
                    }
                } else {
                    let bit = origin + (di - cap.data_index_min) as usize;
                    if bit / 8 < rep.len() {
                        let mask = 1u8 << (bit & 7);
                        if on {
                            rep[bit / 8] |= mask;
                        } else if rep[bit / 8] & mask == 0 {
                            std::ptr::write_unaligned(data_length, i as u32);
                            return HIDP_STATUS_BUTTON_NOT_PRESSED;
                        } else {
                            rep[bit / 8] &= !mask;
                        }
                    }
                }
            } else if let Some(cap) = found_val {
                if !cap.is_range && cap.report_count > 1 {
                    std::ptr::write_unaligned(data_length, i as u32);
                    return HIDP_STATUS_IS_VALUE_ARRAY;
                }
                let bit_count = cap.bit_size as usize;
                if bit_count.div_ceil(8) > 4 {
                    std::ptr::write_unaligned(data_length, i as u32);
                    return HIDP_STATUS_BUFFER_TOO_SMALL;
                }
                let bit_off = cap_bit_origin(cap) + ((di - cap.data_index_min) as usize) * bit_count;
                insert_u32(rep, bit_off, bit_count, raw_val);
            } else {
                std::ptr::write_unaligned(data_length, i as u32);
                return if incompatible { HIDP_STATUS_INCOMPATIBLE_REPORT_ID } else { HIDP_STATUS_DATA_INDEX_NOT_FOUND };
            }
        }
        std::ptr::write_unaligned(data_length, count as u32);
        HIDP_STATUS_SUCCESS
    });
    r.unwrap_or(HIDP_STATUS_INVALID_PREPARSED_DATA)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::kernel32::file::{CancelIoEx, CreateFileW, GetOverlappedResult, GetOverlappedResultEx, ReadFile, WriteFile};
    use crate::kernel32::threads::CloseHandle;

    #[test]
    fn usage_difference_preserves_order_and_stops_at_zero() {
        unsafe {
            let mut a = [0xA5u8; 14];
            let mut b = [0xA5u8; 14];
            let prev = a.as_mut_ptr().add(1).cast::<u16>();
            let curr = b.as_mut_ptr().add(1).cast::<u16>();
            for (i, usage) in [9, 3, 2, 7, 0, 5].into_iter().enumerate() {
                prev.add(i).write_unaligned(usage);
            }
            for (i, usage) in [5, 7, 3, 4, 0, 9].into_iter().enumerate() {
                curr.add(i).write_unaligned(usage);
            }
            assert_eq!(HidP_UsageListDifference(prev, curr, prev, curr, 6), HIDP_STATUS_SUCCESS);
            assert_eq!(&a, &[0xA5, 9, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xA5]);
            assert_eq!(&b, &[0xA5, 5, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xA5]);

            let null = std::ptr::null_mut();
            assert_eq!(HidP_UsageListDifference(null, null, null, null, 0), HIDP_STATUS_SUCCESS);
            assert!(HidP_UsageListDifference(prev, curr, null, curr, 1) < 0);
            let before = (a, b);
            assert!(HidP_UsageListDifference(prev, curr, prev, curr, u32::MAX) < 0);
            assert!(HidP_UsageListDifference(usize::MAX as *const u16, curr, prev, curr, 2) < 0);
            assert_eq!((a, b), before);
            // No terminator when all slots are used.
            let mut breaks = [0; 2];
            let mut makes = [0; 2];
            assert_eq!(
                HidP_UsageListDifference(prev, curr, breaks.as_mut_ptr(), makes.as_mut_ptr(), 2),
                HIDP_STATUS_SUCCESS
            );
            assert_eq!(breaks, [9, 2]);
            assert_eq!(makes, [5, 4]);
            for name in ["HidP_UsageListDifference", "HidP_TranslateUsagesToI8042ScanCodes"] {
                assert!(crate::lookup("hid.dll", name).is_some());
            }
        }
    }

    /// Test backend: features answered from a table, output reports recorded
    /// and completed from another thread after a short delay.
    pub(crate) struct FakeBackend {
        pub sent: Mutex<Vec<(ReportType, Vec<u8>)>>,
        physical: Mutex<Option<Vec<u8>>>,
        genre: Mutex<Option<Vec<u8>>>,
    }

    pub(crate) struct BackendGuard(Option<Arc<dyn Backend>>);

    /// Acquire after TEST_SERIAL, before the first fixture. Drop the displaced
    /// backend outside its mutex so cleanup cannot reenter with the lock held.
    #[must_use]
    pub(crate) fn preserve_backend() -> BackendGuard {
        BackendGuard(backend())
    }

    impl Drop for BackendGuard {
        fn drop(&mut self) {
            let displaced = {
                let mut slot = BACKEND.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut *slot, self.0.take())
            };
            drop(displaced);
        }
    }

    impl Backend for FakeBackend {
        fn physical_descriptor(&self, _: &DeviceDesc, _: usize) -> Result<Vec<u8>, u32> {
            self.physical.lock().unwrap().clone().ok_or(err::ERROR_NOT_SUPPORTED)
        }
        fn ms_genre_descriptor(&self, _: &DeviceDesc, _: usize) -> Result<Vec<u8>, u32> {
            self.genre.lock().unwrap().clone().ok_or(err::ERROR_NOT_SUPPORTED)
        }
        fn indexed_string(&self, desc: &DeviceDesc, index: u8) -> Option<String> {
            // Intentionally non-sequential indices and no serial descriptor.
            indexed::select(desc, [Some(7), Some(42), None], Some((23, "音 🎮".into())), index)
        }
        fn get_report(&self, _dev: u64, ty: ReportType, id: u8, len: usize, done: GetDone) {
            if ty == ReportType::Feature && id == 0x09 {
                let mut r = vec![0u8; 20];
                r[0] = 0x09;
                r[1..7].copy_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
                r.truncate(len);
                done(Ok(r));
            } else {
                done(Err(STATUS_IO_DEVICE_ERROR));
            }
        }
        fn set_report(&self, _dev: u64, ty: ReportType, data: Vec<u8>, done: SetDone) {
            let n = data.len();
            self.sent.lock().unwrap().push((ty, data));
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                done(Ok(n));
            });
        }
    }

    pub(crate) fn install_fake_dualsense(id: u64) -> Arc<FakeBackend> {
        let be = Arc::new(FakeBackend {
            sent: Mutex::new(Vec::new()),
            physical: Mutex::new(None),
            genre: Mutex::new(None),
        });
        set_backend(be.clone());
        assert!(device_added(DeviceDesc {
            id,
            vendor_id: 0x054c,
            product_id: 0x0ce6,
            version: 0x0100,
            bluetooth: false,
            location: 0x0011_0000,
            manufacturer: Some("Sony Interactive Entertainment".into()),
            product: Some("DualSense Wireless Controller".into()),
            serial: None,
            report_descriptor: parse::tests::dualsense_usb(),
            gc_supported: true,
        }));
        be
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn new_ov(ev: HANDLE) -> OVERLAPPED {
        OVERLAPPED { internal: 0, internal_high: 0, offset: 0, offset_high: 0, h_event: ev }
    }

    #[test]
    fn physical_descriptor_is_distinct_and_does_not_partially_write() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        const ID: u64 = 0xd5_1920;
        let _backend = preserve_backend();
        let be = install_fake_dualsense(ID);
        let dev = devices().into_iter().find(|d| d.desc.id == ID).unwrap();
        unsafe {
            let get: unsafe extern "win64" fn(HANDLE, *mut std::ffi::c_void, u32) -> BOOLEAN =
                HidD_GetPhysicalDescriptor;
            assert_eq!(crate::lookup("hid.dll", "HidD_GetPhysicalDescriptor"), Some(get as *const ()));
            let mut raw = [0xadu8; 9];
            let buf = raw.as_mut_ptr().add(1).cast();
            assert_eq!(get(INVALID_HANDLE_VALUE, buf, 7), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            let h = CreateFileW(
                wide(&dev.path).as_ptr(), 0, 3, std::ptr::null_mut(), 3,
                FILE_FLAG_OVERLAPPED, std::ptr::null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(get(h, std::ptr::null_mut(), 5), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);
            assert_eq!(get(h, usize::MAX as *mut _, 5), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);
            assert_eq!(get(h, buf, 2), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            // The ordinary report descriptor does not supply any physical
            // mappings. Inject the optional bytes only for this transfer.
            assert_eq!(get(h, buf, 7), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(raw, [0xad; 9]);
            for malformed in [vec![], vec![0x20], vec![0x20, 1, 0, 2]] {
                *be.physical.lock().unwrap() = Some(malformed);
                assert_eq!(get(h, buf, 7), 0);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
                assert_eq!(raw, [0xad; 9]);
            }
            *be.physical.lock().unwrap() = Some(vec![0x20, 1, 0, 2, 0]);
            assert_eq!(get(h, buf, 4), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(raw, [0xad; 9]);
            assert_eq!(get(h, buf, 7), 1);
            assert_eq!(raw, [0xad, 0x20, 1, 0, 2, 0, 0xad, 0xad, 0xad]);
            raw.fill(0xcc);
            let genre = HidD_GetMsGenreDescriptor;
            assert_eq!(crate::lookup("hid.dll", "HidD_GetMsGenreDescriptor"), Some(genre as *const ()));
            assert_eq!(genre(h, buf, 7), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            *be.genre.lock().unwrap() = Some(vec![0x81, 0x00, 0x1e, 0x4c]);
            assert_eq!(genre(h, buf, 3), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(raw, [0xcc; 9]);
            assert_eq!(genre(h, buf, 7), 1);
            assert_eq!(raw, [0xcc, 0x81, 0x00, 0x1e, 0x4c, 0xcc, 0xcc, 0xcc, 0xcc]);
            raw.fill(0xcc);
            assert_eq!(put_string(h, buf.cast(), 7, |_| Some("A\0B".into())), 0);
            assert_eq!(crate::teb::last_error(), ERROR_GEN_FAILURE);
            assert_eq!(put_string(h, buf.cast(), 7, |device| {
                device_removed(device.id);
                Some("AB".into())
            }), 0);
            assert_eq!(crate::teb::last_error(), ERROR_DEVICE_NOT_CONNECTED);
            assert_eq!(get(h, buf, 7), 0);
            assert_eq!(crate::teb::last_error(), ERROR_DEVICE_NOT_CONNECTED);
            assert_eq!(raw, [0xcc; 9]);
            assert_ne!(CloseHandle(h), 0);
        }
    }

    #[test]
    fn dualsense_handle_queries_io_and_cancel() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _backend = preserve_backend();
        let be = install_fake_dualsense(0xD5_0001);
        let dev = devices().into_iter().find(|d| d.desc.id == 0xD5_0001).unwrap();
        unsafe {
            let path = wide(&dev.path.to_uppercase().replace("\\\\?\\HID#", "\\\\?\\hid#"));
            let h = CreateFileW(path.as_ptr(), GENERIC_READ | GENERIC_WRITE, 3, std::ptr::null_mut(), 3, FILE_FLAG_OVERLAPPED, std::ptr::null_mut());
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let mut attr = [0u8; 12];
            attr[0] = 12;
            assert_eq!(HidD_GetAttributes(h, attr.as_mut_ptr()), 1);
            assert_eq!(u16::from_le_bytes([attr[4], attr[5]]), 0x054c);
            assert_eq!(u16::from_le_bytes([attr[6], attr[7]]), 0x0ce6);

            // Preparsed data / caps as the game's pad library reads them.
            let mut pp = std::ptr::null_mut();
            assert_eq!(HidD_GetPreparsedData(h, &mut pp), 1);
            let mut caps = [0u8; 64];
            assert_eq!(HidP_GetCaps(pp, caps.as_mut_ptr()), HIDP_STATUS_SUCCESS);
            let nfeat = u16::from_le_bytes([caps[60], caps[61]]);
            let mut vc = vec![0u8; 72 * nfeat as usize];
            let mut cnt = nfeat;
            assert_eq!(HidP_GetValueCaps(2, vc.as_mut_ptr(), &mut cnt, pp), HIDP_STATUS_SUCCESS);
            assert!(vc.chunks(72).any(|c| c[0..2] == [0x00, 0xff] && c[2] == 0x85 && c[20] == 2 && c[56] == 0x2d));
            assert_eq!(HidD_FreePreparsedData(pp), 1);
            assert_eq!(HidD_FreePreparsedData(pp), 0, "double free is rejected");

            // Feature 0x09: pairing MAC.
            let mut f = [0u8; 20];
            f[0] = 0x09;
            assert_eq!(HidD_GetFeature(h, f.as_mut_ptr(), 20), 1);
            assert_eq!(&f[1..7], &[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
            let mut s = [0u16; 129];
            assert_eq!(HidD_GetProductString(h, s.as_mut_ptr(), 258), 1);
            assert_eq!(String::from_utf16_lossy(&s[..29]), "DualSense Wireless Controller");
            assert_eq!(HidD_GetSerialNumberString(h, s.as_mut_ptr(), 258), 0);
            let mut guarded = [0xacu8; 62];
            let unaligned = guarded.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(HidD_GetProductString(h, unaligned, 59), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(HidD_GetProductString(h, unaligned, 4094), 0);
            assert_eq!(HidD_GetProductString(h, usize::MAX as *mut u16, 60), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);
            assert_eq!(guarded, [0xac; 62]);
            assert_eq!(HidD_GetProductString(h, unaligned, 60), 1);
            assert_eq!((guarded[0], guarded[61]), (0xac, 0xac));
            assert_eq!(unaligned.add(29).read_unaligned(), 0);

            assert!(crate::lookup("hid.dll", "HidD_GetIndexedString").is_some());
            let mut label = [0xcdu8; 64];
            let indexed = label.as_mut_ptr().add(1).cast::<u16>();
            for index in [0, 1, 2, 3, 256, 298] {
                assert_eq!(HidD_GetIndexedString(h, index, indexed, 62), 0);
            }
            assert_eq!(HidD_GetIndexedString(h, 42, indexed, 6), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(label, [0xcd; 64]);
            assert_eq!(HidD_GetIndexedString(h, 23, indexed, 9), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(label, [0xcd; 64]);
            assert_eq!(HidD_GetIndexedString(h, 23, indexed, 10), 1);
            assert_eq!(crate::strings::read_wide_z(indexed, 5), "音 🎮");
            assert_eq!((label[0], label[11]), (0xcd, 0xcd));
            assert_eq!(HidD_GetIndexedString(h, 42, indexed, 62), 1);
            assert_eq!(crate::strings::read_wide_z(indexed, 31), dev.desc.product.as_deref().unwrap());
            assert_eq!((label[0], label[63]), (0xcd, 0xcd));

            // Overlapped read: pending, then completed by a report from a
            // native thread; the event is set.
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null());
            let mut ov = new_ov(ev);
            let mut buf = [0u8; 64];
            let mut got = 0u32;
            assert_eq!(ReadFile(h, buf.as_mut_ptr().cast(), 64, &mut got, &mut ov), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(ov.internal, STATUS_PENDING);
            let mut n = 0u32;
            assert_eq!(GetOverlappedResultEx(h, &mut ov, &mut n, 0, FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_INCOMPLETE);
            assert_eq!(GetOverlappedResultEx(h, &mut ov, &mut n, 30, FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), WAIT_TIMEOUT);
            let mut rep = [0u8; 64];
            rep[0] = 0x01;
            rep[1] = 0x7e;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                input_report(0xD5_0001, 1, &rep);
            });
            assert_eq!(GetOverlappedResultEx(h, &mut ov, &mut n, 2000, FALSE), TRUE);
            assert_eq!((n, buf[0], buf[1]), (64, 0x01, 0x7e));

            // A queued report completes the next read synchronously.
            input_report(0xD5_0001, 1, &rep[1..10]);
            assert_eq!(ReadFile(h, buf.as_mut_ptr().cast(), 64, &mut got, &mut ov), TRUE);
            assert_eq!((got, ov.internal, ov.internal_high), (64, 0, 64));
            assert_eq!(buf[10..], [0u8; 54], "short reports are zero-padded to InputReportByteLength");

            // The game's timeout path: wait 100 ms, CancelIoEx, then
            // GetOverlappedResult(wait) -> ERROR_OPERATION_ABORTED.
            assert_eq!(ReadFile(h, buf.as_mut_ptr().cast(), 64, &mut got, &mut ov), FALSE);
            assert_eq!(GetOverlappedResultEx(h, &mut ov, &mut n, 20, FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), WAIT_TIMEOUT);
            assert_eq!(CancelIoEx(h, &mut ov), TRUE);
            assert_eq!(GetOverlappedResult(h, &mut ov, &mut n, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), 995);
            assert_eq!(CancelIoEx(h, &mut ov), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_FOUND);

            // Output report: asynchronous completion.
            let mut out = [0u8; 48];
            out[0] = 0x02;
            out[1] = 0xff;
            assert_eq!(WriteFile(h, out.as_ptr().cast(), 48, &mut got, &mut ov), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(GetOverlappedResultEx(h, &mut ov, &mut n, 2000, FALSE), TRUE);
            assert_eq!(n, 48);
            assert_eq!(be.sent.lock().unwrap().last().unwrap(), &(ReportType::Output, out.to_vec()));

            // HidD_GetNumInputBuffers / HidD_SetNumInputBuffers resize the live ring buffer.
            let mut nbufs = 0u32;
            assert_eq!(HidD_GetNumInputBuffers(h, &mut nbufs), 1);
            assert_eq!(nbufs, INPUT_BUFFERS as u32);
            assert_eq!(HidD_SetNumInputBuffers(h, 1), 0); // < 2 invalid
            assert_eq!(HidD_SetNumInputBuffers(h, 513), 0); // > 512 invalid
            for name in ["HidD_GetConfiguration", "HidD_SetConfiguration"] {
                assert!(crate::lookup("hid.dll", name).is_some(), "{name}");
            }
            let mut raw = [0xacu8; 18];
            let config = raw.as_mut_ptr().add(1).cast::<HidConfiguration>();
            assert_eq!(HidD_SetConfiguration(h, config, 16), 0); // Get must precede Set.
            assert_eq!(HidD_GetConfiguration(h, config, 15), 0);
            assert_eq!(raw, [0xac; 18]);
            assert_eq!(HidD_GetConfiguration(h, config, 16), 1);
            let stored = config.read_unaligned();
            assert_eq!(stored.size, DRIVER_CONFIG_SIZE);
            assert_eq!(stored.ring_buffer_size, INPUT_BUFFERS as u32);
            assert_eq!((raw[0], raw[17]), (0xac, 0xac));
            config.write_unaligned(HidConfiguration { cookie: 0, ..stored });
            assert_eq!(HidD_SetConfiguration(h, config, 16), 0);
            config.write_unaligned(HidConfiguration { size: 16, ..stored });
            assert_eq!(HidD_SetConfiguration(h, config, 16), 0);
            config.write_unaligned(HidConfiguration { ring_buffer_size: 513, ..stored });
            assert_eq!(HidD_SetConfiguration(h, config, 16), 0);
            assert_eq!(HidD_GetNumInputBuffers(h, &mut nbufs), 1);
            assert_eq!(nbufs, INPUT_BUFFERS as u32);
            config.write_unaligned(HidConfiguration { ring_buffer_size: 3, ..stored });
            assert_eq!(HidD_SetConfiguration(h, config, 16), 1);
            assert_eq!(HidD_GetNumInputBuffers(h, &mut nbufs), 1);
            assert_eq!(nbufs, 3);
            for seq in 1u8..=5u8 {
                let mut r = [0u8; 64];
                r[0] = 0x01;
                r[1] = seq;
                input_report(0xD5_0001, 1, &r);
            }
            // Ring cap 3 kept only the 3 most recent reports: seq = 3, 4, 5.
            for expected in [3u8, 4, 5] {
                assert_eq!(ReadFile(h, buf.as_mut_ptr().cast(), 64, &mut got, &mut ov), TRUE);
                assert_eq!(buf[1], expected);
            }
            assert_eq!(HidD_SetNumInputBuffers(h, INPUT_BUFFERS as u32), 1);
            assert_eq!(HidD_GetConfiguration(h, config, 16), 1);
            assert_eq!(config.read_unaligned().ring_buffer_size, INPUT_BUFFERS as u32);

            // Removal fails pending reads and later requests.
            assert_eq!(ReadFile(h, buf.as_mut_ptr().cast(), 64, &mut got, &mut ov), FALSE);
            device_removed(0xD5_0001);
            assert_eq!(GetOverlappedResult(h, &mut ov, &mut n, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_DEVICE_NOT_CONNECTED);
            assert_eq!(ReadFile(h, buf.as_mut_ptr().cast(), 64, &mut got, &mut ov), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_DEVICE_NOT_CONNECTED);
            assert_eq!(CloseHandle(h), TRUE);
            assert_eq!(CloseHandle(ev), TRUE);
            let gone = CreateFileW(path.as_ptr(), GENERIC_READ, 3, std::ptr::null_mut(), 3, 0, std::ptr::null_mut());
            assert_eq!(gone, INVALID_HANDLE_VALUE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }

    fn alloc_test_preparsed(desc: &[u8]) -> *mut u8 {
        let caps = Arc::new(parse::parse(desc).unwrap());
        let p = Box::into_raw(Box::new(Preparsed { _magic: *b"HidP KDR", caps })) as *mut u8;
        preparsed().lock().unwrap().insert(p as usize);
        p
    }

    #[test]
    fn button_arrays_keep_zero_based_indices_and_do_not_touch_adjacent_bits() {
        for name in ["HidP_GetButtonArray", "HidP_SetButtonArray"] {
            assert!(crate::lookup("hid.dll", name).is_some());
        }
        let descriptor = [
            0x05, 1, 0x09, 5, 0xa1, 1, // Game Pad
            0x85, 7, 0x05, 9, 0x75, 1, 0x95, 11,
            0x09, 1, 0x09, 2, 0x91, 2, // output: one scalar and ten copies of usage 2
            0x19, 1, 0x29, 2, 0x81, 2, // identical input, declared as a usage range
            0x09, 3, 0xa1, 2, 0x95, 2, 0x09, 4, 0x91, 2, 0xc0, // nested logical collection
            0xc0,
        ];
        let pp = alloc_test_preparsed(&descriptor);
        unsafe {
            let mut report = [7u8, 1, 0xf8];
            // The guest deliberately supplies both the entries and length unaligned.
            let mut entries = [0xcc, 0, 0, 1, 0xdd, 9, 0, 1, 0xee, 0xff];
            let mut len = [0xaau8, 1, 0, 0xbb];
            let count = len.as_mut_ptr().add(1).cast::<u16>();
            let data = entries.as_mut_ptr().add(1);
            let get = |ty, collection, usage, bytes: *const u8, n| {
                HidP_GetButtonArray(ty, 9, collection, usage, data, count, pp, bytes, n)
            };
            let set = |ty, bytes| HidP_SetButtonArray(ty, 9, 0, 2, data, 2, pp, bytes, 3);
            let wrapped = (usize::MAX - 1) as *mut u8;
            assert_eq!(set(1, wrapped), HIDP_STATUS_INVALID_REPORT_LENGTH);
            assert_eq!(
                HidP_SetButtonArray(1, 9, 0, 2, wrapped, 1, pp, report.as_mut_ptr(), 3),
                HIDP_STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(report, [7, 1, 0xf8]);
            assert_eq!(set(0, report.as_mut_ptr()), HIDP_STATUS_INVALID_REPORT_TYPE);
            assert_eq!(set(2, report.as_mut_ptr()), HIDP_STATUS_REPORT_DOES_NOT_EXIST);
            assert_eq!(set(1, report.as_mut_ptr()), HIDP_STATUS_SUCCESS);
            assert_eq!(report, [7, 3, 0xfc]);
            let before = entries;
            assert_eq!(get(1, 0, 2, report.as_ptr(), 3), HIDP_STATUS_BUFFER_TOO_SMALL);
            assert_eq!(len, [0xaa, 2, 0, 0xbb]);
            assert_eq!(entries, before);
            data.cast::<u16>().write_unaligned(1);
            assert_eq!(get(1, u16::MAX, 2, report.as_ptr(), 3), HIDP_STATUS_SUCCESS);
            assert_eq!(entries, before);
            assert_eq!(get(0, 0, 2, report.as_ptr(), 3), HIDP_STATUS_SUCCESS);
            assert_eq!(entries, before);
            assert_eq!(get(1, 0, 1, report.as_ptr(), 3), HIDP_STATUS_NOT_BUTTON_ARRAY);
            assert_eq!(get(1, u16::MAX, 4, report.as_ptr(), 3), HIDP_STATUS_USAGE_NOT_FOUND);
            assert_eq!(get(1, 1, 4, report.as_ptr(), 3), HIDP_STATUS_SUCCESS);
            assert_eq!(get(1, 0, 2, report.as_ptr(), 2), HIDP_STATUS_INVALID_REPORT_LENGTH);
            assert_eq!(get(1, 0, 2, [8, 0, 0].as_ptr(), 3), HIDP_STATUS_INCOMPATIBLE_REPORT_ID);
            data.add(2).write(0);
            data.add(4).write(10);
            assert_eq!(set(1, report.as_mut_ptr()), HIDP_STATUS_DATA_INDEX_OUT_OF_RANGE);
            assert_eq!(report, [7, 3, 0xfc]);
            data.add(4).write(9);
            assert_eq!(set(1, report.as_mut_ptr()), HIDP_STATUS_SUCCESS);
            assert_eq!(report, [7, 1, 0xfc]);
            assert_eq!(get(1, 0, 2, report.as_ptr(), 3), HIDP_STATUS_SUCCESS);
            assert_eq!(len, [0xaa, 1, 0, 0xbb]);
            assert_eq!(&entries[..5], &[0xcc, 9, 0, 1, 0xdd]);
            assert_ne!(HidD_FreePreparsedData(pp), 0);
        }
    }

    #[test]
    fn extended_attributes_preserve_unknown_globals_and_push_pop() {
        assert!(crate::lookup("hid.dll", "HidP_GetExtendedAttributes").is_some());
        let descriptor = [
            0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, // Generic Desktop / Game Pad
            0x75, 8, 0x95, 1, 0x09, 0x30, 0x81, 2, // X, no unknowns
            0xc5, 0x7a, 0xa4, // Global C and PUSH
            0xd6, 0x34, 0x12, 0x09, 0x31, 0x81, 2, // Global D, then Y
            0xb4, 0x09, 0x32, 0x81, 2, // POP, then Z
            0xc7, 1, 2, 3, 4, // replace C with a four-byte value
            0x05, 9, 0x19, 1, 0x29, 2, 0x75, 1, 0x95, 2, 0x81, 2, // button range
            0xc0,
        ];
        assert!(parse::parse(&[0xfe, 4, 1, 0]).is_err());
        assert!(parse::parse(&[0x77, 0xff, 0xff, 0xff, 0xff, 0x95, 1, 0x81, 2]).is_err());
        let pp = alloc_test_preparsed(&descriptor);
        unsafe {
            let mut raw = [0xacu8; 30];
            let mut length_bytes = [0xbdu8; 6];
            let length = length_bytes.as_mut_ptr().add(1).cast::<u32>();
            let out = raw.as_mut_ptr().add(1);
            length.write_unaligned(16);
            assert_eq!(HidP_GetExtendedAttributes(0, 0, pp, out, length), HIDP_STATUS_SUCCESS);
            assert_eq!(length.read_unaligned(), 16);
            assert_eq!(raw[1], 0);
            assert_eq!(raw[17], 0xac);
            raw.fill(0xac);
            assert_eq!(HidP_GetExtendedAttributes(0, 1, pp, out, length), HIDP_STATUS_BUFFER_TOO_SMALL);
            assert_eq!(length.read_unaligned(), 28);
            assert_eq!(raw[1], 2);
            assert_eq!(raw[13], 0xc5);
            assert_eq!(raw[17], 0xac);
            assert_eq!(HidP_GetExtendedAttributes(0, 1, pp, out, length), HIDP_STATUS_SUCCESS);
            assert_eq!(out.add(4).cast::<usize>().read_unaligned(), out.add(12) as usize);
            assert_eq!(&raw[13..21], &[0xc5, 0, 0, 0, 0x7a, 0, 0, 0]);
            assert_eq!(&raw[21..29], &[0xd6, 0, 0, 0, 0x34, 0x12, 0, 0]);
            assert_eq!((raw[0], raw[29]), (0xac, 0xac));
            assert_eq!((length_bytes[0], length_bytes[5]), (0xbd, 0xbd));
            assert_eq!(HidP_GetExtendedAttributes(0, 2, pp, out, length), HIDP_STATUS_SUCCESS);
            assert_eq!(length.read_unaligned(), 20);
            assert_eq!(raw[1], 1);
            assert_eq!(raw[13], 0xc5);
            for index in [3, 4] {
                assert_eq!(HidP_GetExtendedAttributes(0, index, pp, out, length), HIDP_STATUS_SUCCESS);
                assert_eq!(&raw[13..21], &[0xc7, 0, 0, 0, 1, 2, 3, 4]);
            }
            let before = raw;
            assert_eq!(HidP_GetExtendedAttributes(0, 5, pp, out, length), HIDP_STATUS_DATA_INDEX_NOT_FOUND);
            assert_eq!(HidP_GetExtendedAttributes(1, 0, pp, out, length), HIDP_STATUS_DATA_INDEX_NOT_FOUND);
            assert_eq!(HidP_GetExtendedAttributes(3, 0, pp, out, length), HIDP_STATUS_INVALID_REPORT_TYPE);
            assert_eq!(HidP_GetExtendedAttributes(0, 0, std::ptr::null(), out, length), HIDP_STATUS_INVALID_PREPARSED_DATA);
            assert_eq!(raw, before);
            assert_eq!(HidD_FreePreparsedData(pp), 1);
        }
    }

    #[test]
    fn hidp_dualsense_usages_values_arrays_and_data_roundtrip() {
        unsafe {
            let pp = alloc_test_preparsed(&parse::tests::dualsense_usb());
            let mut caps = [0u8; 64];
            assert_eq!(HidP_GetCaps(pp, caps.as_mut_ptr()), HIDP_STATUS_SUCCESS);
            let in_len = u16::from_le_bytes([caps[4], caps[5]]) as u32;
            assert_eq!(in_len, 64);

            // Specific caps filtering + BUFFER_TOO_SMALL reporting required count.
            let mut cnt = 1u16;
            let mut one_vc = [0u8; 72];
            assert_eq!(HidP_GetSpecificValueCaps(0, 1, 0, 0, one_vc.as_mut_ptr(), &mut cnt, pp), HIDP_STATUS_BUFFER_TOO_SMALL);
            assert_eq!(cnt, 7); // X, Y, Z, Rz, Rx, Ry, Hat on Generic Desktop (page 1)
            let mut hat_cnt = 1u16;
            assert_eq!(HidP_GetSpecificValueCaps(0, 1, 0, 0x39, one_vc.as_mut_ptr(), &mut hat_cnt, pp), HIDP_STATUS_SUCCESS);
            assert_eq!(hat_cnt, 1);
            let mut btn_cnt = 4u16;
            let mut btn_buf = [0u8; 72 * 4];
            assert_eq!(HidP_GetSpecificButtonCaps(0, 9, 0, 0, btn_buf.as_mut_ptr(), &mut btn_cnt, pp), HIDP_STATUS_SUCCESS);
            assert_eq!(btn_cnt, 1);

            // Max lengths.
            assert_eq!(HidP_MaxUsageListLength(0, 9, pp), 15);
            assert_eq!(HidP_MaxUsageListLength(0, 0, pp), 15 + 13);
            assert_eq!(HidP_MaxUsageListLength(99, 0, pp), 0);
            assert_eq!(HidP_MaxDataListLength(0, pp), 15 + 13 + 9);

            // InitializeReportForID.
            let mut rep = [0xAAu8; 64];
            assert_eq!(HidP_InitializeReportForID(0, 0x77, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_REPORT_DOES_NOT_EXIST);
            assert_eq!(HidP_InitializeReportForID(0, 0x01, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(rep[0], 0x01);
            assert!(rep[1..].iter().all(|&b| b == 0));

            // Set & get X/Y sticks + 4-bit Hat Switch (byte 8 low nibble) with physical scaling 0..7 -> 0..315 deg.
            assert_eq!(HidP_SetUsageValue(0, 1, 0, 0x30, 0xAB, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(HidP_SetUsageValue(0, 1, 0, 0x31, 0x34, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(HidP_SetScaledUsageValue(0, 1, 0, 0x39, 135, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(rep[1], 0xAB);
            assert_eq!(rep[2], 0x34);
            assert_eq!(rep[8] & 0x0F, 3); // 3 * 45 = 135 deg
            let mut raw = 0u32;
            assert_eq!(HidP_GetUsageValue(0, 1, 0, 0x39, &mut raw, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(raw, 3);
            let mut scaled = -1i32;
            assert_eq!(HidP_GetScaledUsageValue(0, 1, 0, 0x39, &mut scaled, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(scaled, 135);
            // Hat value 8 is outside logical 0..=7 -> HIDP_STATUS_VALUE_OUT_OF_RANGE and *value == 0.
            rep[8] = (rep[8] & 0xF0) | 8;
            scaled = 999;
            assert_eq!(HidP_GetScaledUsageValue(0, 1, 0, 0x39, &mut scaled, pp, rep.as_ptr(), in_len), HIDP_STATUS_VALUE_OUT_OF_RANGE);
            assert_eq!(scaled, 0);
            rep[8] = (rep[8] & 0xF0) | 3;

            // Unaligned 15-bit button range starting at byte 8 bit 4.
            let press = [1u16, 4, 5, 15];
            let mut plen = press.len() as u32;
            assert_eq!(HidP_SetUsages(0, 9, 0, press.as_ptr(), &mut plen, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(rep[8] & 0xF0, 0x90); // buttons 1 (bit 4) and 4 (bit 7)
            assert_eq!(rep[9] & 0x01, 0x01); // button 5 (byte 9 bit 0)
            assert_eq!(rep[10] & 0x04, 0x04); // button 15 (byte 10 bit 2)

            // Buffer too small reports full count; full buffer reads exact buttons.
            let mut uout = [0u16; 8];
            let mut ulen = 2u32;
            assert_eq!(HidP_GetUsages(0, 9, 0, uout.as_mut_ptr(), &mut ulen, pp, rep.as_ptr(), in_len), HIDP_STATUS_BUFFER_TOO_SMALL);
            assert_eq!(ulen, 4);
            assert_eq!(HidP_GetUsages(0, 9, 0, uout.as_mut_ptr(), &mut ulen, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(&uout[..4], &[1, 4, 5, 15]);

            // GetUsagesEx returns USAGE_AND_PAGE pairs.
            let mut ex = [0u8; 32];
            let mut ex_len = 8u32;
            assert_eq!(HidP_GetUsagesEx(0, 0, ex.as_mut_ptr(), &mut ex_len, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(ex_len, 4);
            assert_eq!(u16::from_le_bytes([ex[0], ex[1]]), 1);
            assert_eq!(u16::from_le_bytes([ex[2], ex[3]]), 9);

            // Unset button 4, verify button 4 cleared and unsetting again gives BUTTON_NOT_PRESSED.
            let mut unlen = 1u32;
            assert_eq!(HidP_UnsetUsages(0, 9, 0, &4u16, &mut unlen, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(HidP_UnsetUsages(0, 9, 0, &4u16, &mut unlen, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_BUTTON_NOT_PRESSED);

            // Incompatible report ID detection.
            let mut wrong_rep = rep;
            wrong_rep[0] = 0x02;
            let mut dummy = 8u32;
            assert_eq!(HidP_GetUsages(0, 9, 0, uout.as_mut_ptr(), &mut dummy, pp, wrong_rep.as_ptr(), in_len), HIDP_STATUS_INCOMPATIBLE_REPORT_ID);
            assert_eq!(HidP_GetUsageValue(0, 1, 0, 0x30, &mut raw, pp, wrong_rep.as_ptr(), in_len), HIDP_STATUS_INCOMPATIBLE_REPORT_ID);

            // Value array (vendor 0x22, 52 bytes) vs scalar (NOT_VALUE_ARRAY).
            let mut arr_in = [0u8; 52];
            for (i, b) in arr_in.iter_mut().enumerate() {
                *b = (i as u8).wrapping_mul(3).wrapping_add(1);
            }
            assert_eq!(HidP_SetUsageValueArray(0, 0xff00, 0, 0x22, arr_in.as_ptr(), 52, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            let mut arr_out = [0u8; 52];
            assert_eq!(HidP_GetUsageValueArray(0, 0xff00, 0, 0x22, arr_out.as_mut_ptr(), 52, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(arr_out, arr_in);
            assert_eq!(HidP_GetUsageValueArray(0, 1, 0, 0x30, arr_out.as_mut_ptr(), 52, pp, rep.as_ptr(), in_len), HIDP_STATUS_NOT_VALUE_ARRAY);

            // GetData / SetData roundtrip on DualSense report.
            let mut dlen = 32u32;
            let mut dbuf = [0u8; 8 * 32];
            assert_eq!(HidP_GetData(0, dbuf.as_mut_ptr(), &mut dlen, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            // 8 scalar values (X,Y,Z,Rz,Rx,Ry,vendor 0x20,hat) + 3 active buttons (1,5,15) = 11 items.
            assert_eq!(dlen, 11);
            let mut rep2 = [0u8; 64];
            rep2[0] = 0x01;
            let mut set_len = dlen;
            assert_eq!(HidP_SetData(0, dbuf.as_ptr(), &mut set_len, pp, rep2.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(set_len, dlen);
            assert_eq!(&rep2[..12], &rep[..12]);

            // SetData with 0 length returns REPORT_DOES_NOT_EXIST; value array data index returns IS_VALUE_ARRAY.
            let mut zero = 0u32;
            assert_eq!(HidP_SetData(0, dbuf.as_ptr(), &mut zero, pp, rep2.as_mut_ptr(), in_len), HIDP_STATUS_REPORT_DOES_NOT_EXIST);
            let arr_di = with_preparsed(pp, |c| c.values[0].iter().find(|v| v.usage_min == 0x22).unwrap().data_index_min).unwrap();
            let mut bad_entry = [0u8; 8];
            bad_entry[0..2].copy_from_slice(&arr_di.to_le_bytes());
            let mut one = 1u32;
            assert_eq!(HidP_SetData(0, bad_entry.as_ptr(), &mut one, pp, rep2.as_mut_ptr(), in_len), HIDP_STATUS_IS_VALUE_ARRAY);
            assert_eq!(one, 0);

            assert_eq!(HidD_FreePreparsedData(pp), 1);
        }
    }

    #[test]
    fn hidp_signed_scaling_arrays_and_link_collection_tree() {
        // Synthetic unnumbered descriptor:
        // TLC (App, Generic Desktop / Gamepad)
        //   Child 1 (Physical, Pointer):
        //     X (8-bit signed -128..127, no physical)
        //     Z (30-bit unsigned 0..0x3fffffff, physical -2147483648..2147483647)
        //     Ry (8-bit bad logical min 10 > max 5)
        //   Child 2 (Logical, Usage 0x02):
        //     Keyboard array (UsageMin 0x08..UsageMax 0x0B, 8-bit x 2 slots, Data/Array)
        let desc: Vec<u8> = [
            0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, // TLC Gamepad
            0x09, 0x01, 0xA1, 0x00, // Child 1: Physical Pointer
            0x09, 0x30, 0x15, 0x80, 0x25, 0x7F, 0x35, 0x00, 0x45, 0x00, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02, // X
            0x09, 0x32, 0x15, 0x00, 0x27, 0xFF, 0xFF, 0xFF, 0x3F, 0x37, 0x00, 0x00, 0x00, 0x80, 0x47, 0xFF, 0xFF, 0xFF, 0x7F, 0x75, 0x1E, 0x95, 0x01, 0x81, 0x02, // Z (30-bit)
            0x75, 0x02, 0x95, 0x01, 0x81, 0x01, // 2-bit const pad
            0x09, 0x34, 0x15, 0x0A, 0x25, 0x05, 0x35, 0x00, 0x45, 0x00, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02, // Ry bad log
            0xC0, // End Child 1
            0x09, 0x02, 0xA1, 0x02, // Child 2: Logical
            0x05, 0x07, 0x19, 0x08, 0x29, 0x0B, 0x15, 0x00, 0x25, 0x04, 0x75, 0x08, 0x95, 0x02, 0x81, 0x00, // Array 2x8-bit
            0xC0, // End Child 2
            0xC0, // End TLC
        ]
        .to_vec();

        unsafe {
            let pp = alloc_test_preparsed(&desc);
            // Link collection tree: 3 nodes; root has 2 children (first=2, next_sibling of 2 is 1).
            let mut nlen = 1u32;
            let mut nodes = [0u8; 24 * 3];
            assert_eq!(HidP_GetLinkCollectionNodes(nodes.as_mut_ptr(), &mut nlen, pp), HIDP_STATUS_BUFFER_TOO_SMALL);
            assert_eq!(nlen, 3);
            assert_eq!(HidP_GetLinkCollectionNodes(nodes.as_mut_ptr(), &mut nlen, pp), HIDP_STATUS_SUCCESS);
            // Node 0: NumberOfChildren=2, FirstChild=2.
            assert_eq!(u16::from_le_bytes([nodes[6], nodes[7]]), 2);
            assert_eq!(u16::from_le_bytes([nodes[10], nodes[11]]), 2);
            // Node 2: Parent=0, NextSibling=1, CollectionType=2 (Logical).
            assert_eq!(u16::from_le_bytes([nodes[48 + 4], nodes[48 + 5]]), 0);
            assert_eq!(u16::from_le_bytes([nodes[48 + 8], nodes[48 + 9]]), 1);
            assert_eq!(nodes[48 + 12], 2);

            let mut caps = [0u8; 64];
            assert_eq!(HidP_GetCaps(pp, caps.as_mut_ptr()), HIDP_STATUS_SUCCESS);
            let in_len = u16::from_le_bytes([caps[4], caps[5]]) as u32;
            // 1 (report id 0) + 1 (X) + 4 (Z + 2b pad) + 1 (Ry) + 2 (array) = 9 bytes.
            assert_eq!(in_len, 9);
            let mut rep = [0u8; 9];

            // Signed 8-bit X (-128 -> 0x80 raw, -128 scaled) in link collection 1 only.
            assert_eq!(HidP_SetUsageValue(0, 1, 2, 0x30, 0x80, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_USAGE_NOT_FOUND);
            assert_eq!(HidP_SetUsageValue(0, 1, 1, 0x30, (-128i32) as u32, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            let mut uval = 0u32;
            let mut sval = 0i32;
            assert_eq!(HidP_GetUsageValue(0, 1, 1, 0x30, &mut uval, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(uval, 0x80);
            assert_eq!(HidP_GetScaledUsageValue(0, 1, 1, 0x30, &mut sval, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(sval, -128);

            // Wide 30-bit Z -> full i32 physical range without 32-bit overflow.
            assert_eq!(HidP_SetUsageValue(0, 1, 0, 0x32, 0x3FFF_FFFF, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(HidP_GetScaledUsageValue(0, 1, 0, 0x32, &mut sval, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(sval, i32::MAX);
            assert_eq!(HidP_SetUsageValue(0, 1, 0, 0x32, 0, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(HidP_GetScaledUsageValue(0, 1, 0, 0x32, &mut sval, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!(sval, i32::MIN);

            // Bad logical min > max -> HIDP_STATUS_BAD_LOG_PHY_VALUES.
            assert_eq!(HidP_GetScaledUsageValue(0, 1, 0, 0x34, &mut sval, pp, rep.as_ptr(), in_len), HIDP_STATUS_BAD_LOG_PHY_VALUES);
            assert_eq!(HidP_SetScaledUsageValue(0, 1, 0, 0x34, 0, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_BAD_LOG_PHY_VALUES);

            // Array button selectors (2 slots): setting 3 usages fills 2 slots and returns BUFFER_TOO_SMALL.
            let keys = [0x09u16, 0x0B, 0x0A];
            let mut klen = 3u32;
            assert_eq!(HidP_SetUsages(0, 7, 2, keys.as_ptr(), &mut klen, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_BUFFER_TOO_SMALL);
            assert_eq!(klen, 2);
            assert_eq!(rep[7], 2); // 0x09 is selector 2 (0x08 -> 1, 0x09 -> 2)
            assert_eq!(rep[8], 4); // 0x0B is selector 4
            let mut got = [0u16; 4];
            let mut glen = 4u32;
            assert_eq!(HidP_GetUsages(0, 7, 2, got.as_mut_ptr(), &mut glen, pp, rep.as_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!((glen, got[0], got[1]), (2, 0x09, 0x0B));

            // SetData unsetting first array button shifts remaining slot left cleanly.
            let arr_di_min = with_preparsed(pp, |c| c.buttons[0][0].data_index_min).unwrap();
            let mut unset_entry = [0u8; 8];
            unset_entry[0..2].copy_from_slice(&(arr_di_min + 1).to_le_bytes()); // usage 0x09
            let mut one = 1u32;
            assert_eq!(HidP_SetData(0, unset_entry.as_ptr(), &mut one, pp, rep.as_mut_ptr(), in_len), HIDP_STATUS_SUCCESS);
            assert_eq!((rep[7], rep[8]), (4, 0));

            assert_eq!(HidD_FreePreparsedData(pp), 1);

            // Full 0..=0xFFFF value range must not overflow u16 in parse() or HidP_MaxDataListLength().
            let wide_range_desc: [u8; 25] = [
                0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, // TLC Gamepad
                0x1A, 0x00, 0x00, 0x2A, 0xFF, 0xFF, // UsageMin 0x0000, UsageMax 0xFFFF
                0x15, 0x00, 0x25, 0xFF, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02, // 8-bit value
                0xC0, 0x00, 0x00,
            ];
            let pp_wide = alloc_test_preparsed(&wide_range_desc[..23]);
            assert_eq!(HidP_MaxDataListLength(0, pp_wide), 65_536);
            assert_eq!(HidD_FreePreparsedData(pp_wide), 1);
        }
    }

    #[test]
    fn hidd_hello_copies_bounded_greeting_and_validates_null() {
        unsafe {
            assert_eq!(HidD_Hello(std::ptr::null_mut(), 0), 7);
            assert_eq!(HidD_Hello(std::ptr::null_mut(), 7), 0);

            let mut buf = [0xAAu8; 16];
            assert_eq!(HidD_Hello(buf.as_mut_ptr().add(1), 15), 7);
            assert_eq!(&buf[1..8], b"Hello\n\0");
            assert_eq!(buf[0], 0xAA);
            assert_eq!(buf[8], 0xAA);

            let mut short = [0x55u8; 8];
            assert_eq!(HidD_Hello(short.as_mut_ptr().add(1), 3), 7);
            assert_eq!(&short[1..4], b"Hel");
            assert_eq!(short[4], 0x55);
        }
    }
}
