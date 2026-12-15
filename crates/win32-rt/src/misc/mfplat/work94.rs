//! Historic Windows 7 SP1 x64 `mfplat.dll` work-queue I/O port, private
//! work-queue configuration, and system underlying clock exports.
//!
//! Verified statically via read-only `llvm-objdump` and exact CodeView RSDS
//! PDB symbol mapping (`OMAP_FROM_SRC`) against Microsoft Windows 7 SP1 x64
//! `mfplat.dll` (`12.0.7601.24499`, `ImageBase 0x7ff385d0000`,
//! `TimeDateStamp 0x5d011578`, `SizeOfImage 0x6d000`, MSDL key
//! `5D0115786d000`, SHA-256
//! `b54f3ceda255c4a8b6850f55d34acb36ff88db4229fa4f323c222c367e54135e`; RSDS
//! `MFPLAT.pdb` `4D4377279C184042B95A7091566E033B2`, SHA-256
//! `bd41f92c2adbc54f7598c88db42e0a9cbaa654198074127e1a817426127a5fea`).
//! All 7 investigated exports were removed in Windows 8/10 `mfplat.dll`
//! (confirmed absent in Win10 RTM `12.0.10240.16384`, MSDL `559F3BB610c000`).
//!
//! Exports implemented here (self-contained without modifying shared modules):
//! - `MFCreateSystemUnderlyingClock` (Win7 ord `#64`, RVA `0x30220..0x302ac`;
//!   `CMFSystemUnderlyingClock` RVAs `0x2fcf4..0x30220`, `0x3090c..0x30952`)
//! - `MFGetPrivateWorkqueues` (Win7 ord `#98`, RVA `0x284e4..0x284fd`;
//!   `CPlatform::Initialize` `RT\AssignQueues` check at RVA `0x29fb5..0x29fdf`)
//! - `MFGetIoPortHandle` (Win7 ord `#3`, RVA `0x28450..0x28463`,
//!   `?MFGetIoPortHandle@@YAPEAXXZ`)
//! - `MFJoinIoPort` (Win7 ord `#120`, RVA `0x28420..0x28448`;
//!   `CCompletionPortNT::JoinHandle` RVA `0x32544..0x325c8`,
//!   `CCompletionPortNT::Get` RVA `0x32634..0x32739`)
//!
//! Worker membership and blocking live in `async_work.rs`:
//! - `MFIsQueueThread` (Win7 ord `#7`, RVA `0x291ec`, `?MFIsQueueThread@@YAHK@Z`)
//! - `MFBlockThread` (Win7 ord `#27`, RVA `0x291c4`, `CPlatform::BlockThread` `0x29110`)
//! - `MFUnblockThread` (Win7 ord `#148`, RVA `0x291d8`, `CPlatform::UnblockThread` `0x29150`)

use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr::{null_mut, write_unaligned};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::com::{
    com_add_ref, com_release, guid, register_vtable, ComObj, Guid, IID_IUnknown,
};
use crate::handles;
use crate::kernel32::file::{
    CreateIoCompletionPort, IoCompletionPort, IocpDequeue, is_io_success_status,
    ntstatus_to_win32_local,
};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::process::GetLastError;
use crate::misc::mf::IID_IMFClock;
use crate::misc::mferror::MF_E_PLATFORM_NOT_INITIALIZED;
use crate::misc::rtworkq::{active_generation, platform_record, started_generation};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HANDLE, HRESULT, S_OK};

use super::async_work::{capture_io_result, dispatch_io_result};
use super::{
    E_UNEXPECTED, MFGetConfigurationDWORD, MFGetSystemTime,
    MFASYNC_CALLBACK_QUEUE_IO,
};

// ============================================================================
// Constants & Checked Guest Memory Helpers
// ============================================================================

/// `IMFClockRateMatch` IID (`828e7c7e-84f2-4b45-8cee-5bb3d827fcf5`), verified
/// at Win7 SP1 x64 `mfplat.dll` RVA `0x48e70` in
/// `CMFSystemUnderlyingClock::QueryInterface` (`0x2ffd64`).
const IID_IMF_CLOCK_RATE_MATCH: Guid = guid("828e7c7e-84f2-4b45-8cee-5bb3d827fcf5");

/// `MF_E_CLOCK_INVALID_CONTINUITY_KEY` (`0xC00D9C40`), returned by
/// `CMFSystemUnderlyingClock::GetCorrelatedTime` (`0x2ffdfd`) and `GetState`
/// (`0x2ffe9c`) whenever `dwReserved != 0`.
const MF_E_CLOCK_INVALID_CONTINUITY_KEY: HRESULT = 0xC00D_9C40u32 as HRESULT;

/// `MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ (0x2)`
/// | `MFCLOCK_CHARACTERISTICS_FLAG_ALWAYS_RUNNING (0x4)`
/// | `MFCLOCK_CHARACTERISTICS_FLAG_IS_SYSTEM_CLOCK (0x8)` = `0x0E`
/// (verified at `0x2ffdcb`).
const SYSTEM_CLOCK_CHARACTERISTICS: u32 = 0x0000_000E;
const MFCLOCK_STATE_RUNNING: u32 = 1;
const CLOCK_FREQUENCY_10MHZ: u64 = 10_000_000;
const CLOCK_TOLERANCE_HNS: u32 = 50_000;
const CLOCK_JITTER_HNS: u32 = 1;
const DEFAULT_MAX_SLEW: f64 = 0.25;
const MAX_SLEW_PERCENT: u32 = 100;

/// UTF-16LE NUL-terminated `"TimeManager\\MaxSystemTimeSlewPercent"` (RVA `0x479f0`).
const CONFIG_MAX_SLEW_PERCENT: &[u16] = &[
    b'T' as u16, b'i' as u16, b'm' as u16, b'e' as u16, b'M' as u16, b'a' as u16, b'n' as u16,
    b'a' as u16, b'g' as u16, b'e' as u16, b'r' as u16, b'\\' as u16, b'M' as u16, b'a' as u16,
    b'x' as u16, b'S' as u16, b'y' as u16, b's' as u16, b't' as u16, b'e' as u16, b'm' as u16,
    b'T' as u16, b'i' as u16, b'm' as u16, b'e' as u16, b'S' as u16, b'l' as u16, b'e' as u16,
    b'w' as u16, b'P' as u16, b'e' as u16, b'r' as u16, b'c' as u16, b'e' as u16, b'n' as u16,
    b't' as u16, 0,
];

/// UTF-16LE NUL-terminated `"RT\\AssignQueues"` (RVA `0x47598`).
const CONFIG_RT_ASSIGN_QUEUES: &[u16] = &[
    b'R' as u16, b'T' as u16, b'\\' as u16, b'A' as u16, b's' as u16, b's' as u16, b'i' as u16,
    b'g' as u16, b'n' as u16, b'Q' as u16, b'u' as u16, b'e' as u16, b'u' as u16, b'e' as u16,
    b's' as u16, 0,
];

#[inline]
fn readable_bytes(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, std::mem::size_of::<T>(), true).is_none()
}

#[inline]
fn writable_bytes(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, true).is_none()
}

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    let signed = code as i32;
    if signed <= 0 {
        signed
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

// ============================================================================
// CMFSystemUnderlyingClock & MFCreateSystemUnderlyingClock
// ============================================================================

#[repr(C)]
struct ClockProperties {
    correlation_rate: u64,
    id: Guid,
    flags: u32,
    padding: u32,
    frequency: u64,
    tolerance: u32,
    jitter: u32,
}

const _: () = assert!(std::mem::size_of::<ClockProperties>() == 48);
const _: () = assert!(offset_of!(ClockProperties, frequency) == 32);
const _: () = assert!(offset_of!(ClockProperties, tolerance) == 40);
const _: () = assert!(offset_of!(ClockProperties, jitter) == 44);

struct ClockTiming {
    anchor_clock_time: i64,
    anchor_sys_time: i64,
    effective_rate: f64,
    last_clock_time: i64,
    rate_dirty: bool,
    pending_speed: f64,
    max_slew: f64,
}

impl ClockTiming {
    fn new(now: i64, max_slew: f64) -> Self {
        Self {
            anchor_clock_time: now,
            anchor_sys_time: now,
            effective_rate: 1.0,
            last_clock_time: now,
            rate_dirty: false,
            pending_speed: 1.0,
            max_slew,
        }
    }

    /// Sample monotonic correlated time at `now` using the current rate.
    /// Mirrors `CMFSystemUnderlyingClock::GetCorrelatedTime` (`0x2ffe24..0x2ffe58`).
    fn sample_at(&mut self, now: i64) -> (i64, i64) {
        let delta = now.wrapping_sub(self.anchor_sys_time);
        let scaled = ((delta as f64) * self.effective_rate) as i64;
        let mut clock_time = self.anchor_clock_time.wrapping_add(scaled);
        if clock_time < self.last_clock_time {
            clock_time = self.last_clock_time;
        }
        self.last_clock_time = clock_time;
        (clock_time, now)
    }

    /// Apply any pending rate adjustment before sampling. Mirrors
    /// `CMFSystemUnderlyingClock::InternalAdjustRate` (`0x2ff7c..0x2ffbd`):
    /// if `pending_speed > 0.0`, re-anchor at the current correlated time and
    /// update `effective_rate = 1.0 / pending_speed`.
    fn correlated_time(&mut self, now: i64) -> (i64, i64) {
        if self.rate_dirty {
            self.rate_dirty = false;
            if self.pending_speed > 0.0 {
                let (cur_clock, cur_sys) = self.sample_at(now);
                self.anchor_clock_time = cur_clock;
                self.anchor_sys_time = cur_sys;
                self.effective_rate = 1.0 / self.pending_speed;
            }
        }
        self.sample_at(now)
    }

    /// Mirrors `CMFSystemUnderlyingClock::AdjustSpeed` (`0x2ff18..0x2ff53`):
    /// clamps `speed` to `[1.0 - max_slew, 1.0 + max_slew]` (matching x86
    /// `comisd`/`jbe` semantics so NaN is not turned into a finite rate) and
    /// marks the rate dirty for the next `GetCorrelatedTime`.
    fn adjust_speed(&mut self, speed: f64) {
        self.rate_dirty = true;
        let mut clamped = speed;
        let upper = 1.0 + self.max_slew;
        if clamped > upper {
            clamped = upper;
        }
        let lower = 1.0 - self.max_slew;
        if lower > clamped {
            clamped = lower;
        }
        self.pending_speed = clamped;
    }

    /// Mirrors `CMFSystemUnderlyingClock::Reset` (`0x2ff5c..0x2ff73`).
    fn reset(&mut self) {
        self.rate_dirty = true;
        self.pending_speed = 1.0;
    }
}

#[repr(C)]
struct UnderlyingClock {
    rate_match_vtbl: *const usize,
    timing: Mutex<ClockTiming>,
}

type ClockPtr = *mut ComObj<UnderlyingClock>;
type Object = *mut c_void;

const RATE_MATCH_OFFSET: usize = offset_of!(ComObj<UnderlyingClock>, inner.rate_match_vtbl);

unsafe fn parent_from_rate_match(iface: Object) -> ClockPtr {
    if iface.is_null() {
        null_mut()
    } else {
        iface.byte_sub(RATE_MATCH_OFFSET).cast()
    }
}

unsafe extern "win64" fn clock_qi(this: ClockPtr, riid: *const Guid, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if !writable(out) {
        return E_POINTER;
    }
    write_unaligned(out, null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !readable_bytes(riid.cast::<u8>(), std::mem::size_of::<Guid>()) {
        return E_POINTER;
    }
    let iid = riid.read_unaligned();
    if iid == IID_IMFClock || iid == IID_IUnknown {
        ComObj::add_ref(this);
        write_unaligned(out, this.cast());
        return S_OK;
    }
    if iid == IID_IMF_CLOCK_RATE_MATCH {
        ComObj::add_ref(this);
        write_unaligned(out, this.byte_add(RATE_MATCH_OFFSET).cast());
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn clock_characteristics(_this: ClockPtr, out: *mut u32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    write_unaligned(out, SYSTEM_CLOCK_CHARACTERISTICS);
    S_OK
}

unsafe extern "win64" fn clock_correlated_time(
    this: ClockPtr,
    reserved: u32,
    clock_time: *mut i64,
    system_time: *mut i64,
) -> HRESULT {
    if reserved != 0 {
        return MF_E_CLOCK_INVALID_CONTINUITY_KEY;
    }
    if !writable(clock_time) || !writable(system_time)
        || (clock_time as usize).abs_diff(system_time as usize) < 8 {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let now = MFGetSystemTime();
    let (clk, sys) = {
        let mut timing = ComObj::inner(this)
            .timing
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        timing.correlated_time(now)
    };
    write_unaligned(clock_time, clk);
    write_unaligned(system_time, sys);
    S_OK
}

unsafe extern "win64" fn clock_continuity_key(_this: ClockPtr, out: *mut u32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn clock_state(_this: ClockPtr, reserved: u32, out: *mut u32) -> HRESULT {
    if reserved != 0 {
        return MF_E_CLOCK_INVALID_CONTINUITY_KEY;
    }
    if !writable(out) {
        return E_POINTER;
    }
    write_unaligned(out, MFCLOCK_STATE_RUNNING);
    S_OK
}

unsafe extern "win64" fn clock_properties(_this: ClockPtr, out: *mut c_void) -> HRESULT {
    if !writable_bytes(out.cast::<u8>(), std::mem::size_of::<ClockProperties>()) {
        return E_POINTER;
    }
    write_unaligned(
        out.cast::<ClockProperties>(),
        ClockProperties {
            correlation_rate: 0,
            id: Guid::ZERO,
            flags: 0,
            padding: 0,
            frequency: CLOCK_FREQUENCY_10MHZ,
            tolerance: CLOCK_TOLERANCE_HNS,
            jitter: CLOCK_JITTER_HNS,
        },
    );
    S_OK
}

unsafe extern "win64" fn rate_match_qi(
    iface: Object,
    riid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    clock_qi(parent_from_rate_match(iface), riid, out)
}

unsafe extern "win64" fn rate_match_add_ref(iface: Object) -> u32 {
    ComObj::add_ref(parent_from_rate_match(iface))
}

unsafe extern "win64" fn rate_match_release(iface: Object) -> u32 {
    ComObj::release(parent_from_rate_match(iface))
}

unsafe extern "win64" fn rate_match_adjust_speed(
    iface: Object,
    speed: f64,
    _duration: i64,
) -> HRESULT {
    let this = parent_from_rate_match(iface);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut timing = ComObj::inner(this)
        .timing
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    timing.adjust_speed(speed);
    S_OK
}
crate::win64_bridge!(fn rate_match_adjust_speed(*mut c_void, f64, i64) -> HRESULT);

unsafe extern "win64" fn rate_match_reset(iface: Object) -> HRESULT {
    let this = parent_from_rate_match(iface);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut timing = ComObj::inner(this)
        .timing
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    timing.reset();
    S_OK
}

fn clock_vtable() -> &'static [usize; 8] {
    static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
    VTABLE.get_or_init(|| {
        register_vtable([
            clock_qi as *const () as usize,
            com_add_ref::<UnderlyingClock> as *const () as usize,
            com_release::<UnderlyingClock> as *const () as usize,
            clock_characteristics as *const () as usize,
            clock_correlated_time as *const () as usize,
            clock_continuity_key as *const () as usize,
            clock_state as *const () as usize,
            clock_properties as *const () as usize,
        ])
    })
}

fn rate_match_vtable() -> &'static [usize; 5] {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    VTABLE.get_or_init(|| {
        register_vtable([
            rate_match_qi as *const () as usize,
            rate_match_add_ref as *const () as usize,
            rate_match_release as *const () as usize,
            crate::bridge_entry!(rate_match_adjust_speed) as usize,
            rate_match_reset as *const () as usize,
        ])
    })
}

/// Retail Win7 SP1 x64 `mfplat.dll` RVA `0x30220..0x302ac`:
/// `HRESULT WINAPI MFCreateSystemUnderlyingClock(IMFClock **ppClock)`.
///
/// Creates a system-time `IMFClock` (also exposing `IMFClockRateMatch` via
/// `QueryInterface`). Returns `E_INVALIDARG` on NULL `ppClock`, zeroes
/// `*ppClock` before allocation, and honors the optional
/// `TimeManager\MaxSystemTimeSlewPercent` DWORD configuration value (`0..=100`,
/// default `25`).
pub unsafe extern "win64" fn MFCreateSystemUnderlyingClock(pp_clock: *mut Object) -> HRESULT {
    if pp_clock.is_null() {
        return E_INVALIDARG;
    }
    if !writable(pp_clock) {
        return E_POINTER;
    }
    write_unaligned(pp_clock, null_mut());

    let mut max_slew = DEFAULT_MAX_SLEW;
    let mut cfg_pct = 0u32;
    if MFGetConfigurationDWORD(0, CONFIG_MAX_SLEW_PERCENT.as_ptr(), &mut cfg_pct) >= 0
        && cfg_pct <= MAX_SLEW_PERCENT
    {
        max_slew = f64::from(cfg_pct) / 100.0;
    }

    let now = MFGetSystemTime();
    let clock = ComObj::new(
        clock_vtable().as_ptr(),
        UnderlyingClock {
            rate_match_vtbl: rate_match_vtable().as_ptr(),
            timing: Mutex::new(ClockTiming::new(now, max_slew)),
        },
    );
    write_unaligned(pp_clock, clock.cast());
    S_OK
}

// ============================================================================
// MFGetPrivateWorkqueues
// ============================================================================

/// Retail Win7 SP1 x64 `mfplat.dll` RVA `0x284e4..0x284fd` +
/// `CPlatform::Initialize` RVA `0x29fb5..0x29fdf`:
/// `HRESULT WINAPI MFGetPrivateWorkqueues(DWORD *pdwPrivateWorkqueues)`.
///
/// Returns `E_INVALIDARG` on NULL pointer. Otherwise writes `1` when the
/// platform is initialized and `HKLM\SOFTWARE\Microsoft\Windows Media
/// Foundation\RT\AssignQueues` is configured to a non-zero DWORD, or `0`
/// otherwise, and returns `S_OK`.
pub unsafe extern "win64" fn MFGetPrivateWorkqueues(pdw_private_workqueues: *mut u32) -> HRESULT {
    if pdw_private_workqueues.is_null() {
        return E_INVALIDARG;
    }
    if !writable(pdw_private_workqueues) {
        return E_POINTER;
    }
    write_unaligned(pdw_private_workqueues, u32::from(crate::misc::rtworkq::private_workqueues()));
    S_OK
}

pub(in crate::misc) unsafe fn read_queue_assignment() -> bool {
    let mut value = 0;
    MFGetConfigurationDWORD(0, CONFIG_RT_ASSIGN_QUEUES.as_ptr(), &mut value) >= 0 && value != 0
}

// ============================================================================
// MFGetIoPortHandle & MFJoinIoPort
// ============================================================================

struct ActiveIoPort {
    generation: u64,
    handle: usize,
    port: Arc<IoCompletionPort>,
    retired: Arc<AtomicBool>,
    projected: bool,
}

impl Drop for ActiveIoPort {
    fn drop(&mut self) {
        self.retired.store(true, Ordering::Release);
        self.port.wake_dispatcher(self.generation);
        handles::close_owned(self.handle as HANDLE, self.port.as_ref());
    }
}

static IO_PORT: Mutex<Option<ActiveIoPort>> = Mutex::new(None);

// Called outside the platform lock, since port creation checks the current
// generation under IO_PORT. A concurrent restart may already own a new port.
pub(in crate::misc) unsafe fn retire_io_port(generation: u64) {
    let mut guard = IO_PORT.lock().unwrap_or_else(|e| e.into_inner());
    drop(guard.take_if(|p| p.generation == generation));
}

fn io_port_worker(port: Arc<IoCompletionPort>, generation: u64, retired: Arc<AtomicBool>) -> u32 {
    // A duplicate may consume the wake, so also bound the wait. A guest
    // completion key is never an instruction to retire the worker.
    let timeout = Some(Duration::from_millis(50));
    while !retired.load(Ordering::Acquire) {
        let IocpDequeue::Packets(packets) = port.dequeue_up_to_duration(1, timeout, false) else {
            continue;
        };
        if retired.load(Ordering::Acquire) || started_generation() != Some(generation) {
            break;
        }
        let Some(pkt) = packets.first() else { continue };
        // Mirror Win7 CCompletionPortNT::Get (RVA 0x32686..0x3270b):
        // - key == 0: dispatch completed MFASYNCRESULT (OVERLAPPED at +0x08)
        //   with dwBytesTransferred and hrStatusResult on the IO work queue.
        // A guest can post arbitrary packets. There is no internal producer
        // transferring a cancellation reference on key 1, so never release
        // someone else's reference based solely on that key.
        if pkt.key == 0 && pkt.overlapped != 0 {
            let hr = if is_io_success_status(pkt.internal_status) {
                S_OK
            } else {
                let err = ntstatus_to_win32_local(pkt.internal_status);
                if err == 0 {
                    E_FAIL
                } else {
                    hresult_from_win32(err)
                }
            };
            if let Some(result) = capture_io_result(pkt.overlapped, hr, pkt.bytes as u32) {
                let _ = dispatch_io_result(
                    MFASYNC_CALLBACK_QUEUE_IO,
                    generation,
                    result,
                    Box::new(|| {}),
                );
            }
        }
    }

    port.remove_dispatcher_wake(generation);
    0
}

fn with_io_port<T>(generation: u64, query: impl FnOnce(&mut ActiveIoPort) -> T) -> Option<T> {
    let mut guard = IO_PORT.lock().unwrap_or_else(|e| e.into_inner());
    if started_generation() != Some(generation) {
        return None;
    }
    if guard.as_ref().is_none_or(|p| p.generation != generation) {
        let port = Arc::new(IoCompletionPort::named(None));
        let retired = Arc::new(AtomicBool::new(false));
        let active = ActiveIoPort {
            generation,
            handle: handles::insert(port.clone()) as usize,
            port: port.clone(),
            retired: retired.clone(),
            projected: false,
        };
        crate::thread::spawn(
            Box::new(move || io_port_worker(port, generation, retired)),
            256 * 1024,
            false,
            false,
        ).ok()?;
        *guard = Some(active);
    }
    let active = guard.as_mut()?;
    // Preserve existing file associations even if the caller closed the
    // borrowed handle. Replace only the handle, never the port or worker.
    let replaced = handles::get_as::<IoCompletionPort>(active.handle as HANDLE)
        .is_none_or(|port| !Arc::ptr_eq(&port, &active.port));
    if replaced {
        active.handle = handles::insert(active.port.clone()) as usize;
        if active.projected {
            active.projected = platform_record(generation, active.handle) != 0;
        }
    }
    (started_generation() == Some(generation)).then(|| query(active))
}

fn ensure_io_port(generation: u64) -> Option<HANDLE> {
    with_io_port(generation, |p| p.handle as HANDLE)
}

/// Win7 MFGetPlatform, RVA d1ec. Only the data fields used by the socket
/// helpers and IOCP accessor are exposed, not callable C++ work queues.
pub unsafe extern "win64" fn MFGetPlatform() -> *const c_void {
    let Some(generation) = started_generation() else { return std::ptr::null() };
    with_io_port(generation, |active| {
        let addr = platform_record(generation, active.handle);
        active.projected = addr != 0;
        addr as *const c_void
    }).unwrap_or(std::ptr::null())
}

/// Retail Win7 SP1 x64 `mfplat.dll` RVA `0x28450..0x28463`
/// (`?MFGetIoPortHandle@@YAPEAXXZ`):
/// `HANDLE WINAPI MFGetIoPortHandle(void)`.
///
/// Returns the Media Foundation platform's I/O completion port handle while
/// the platform is active, or `NULL` when `MFStartup` has not been called.
pub unsafe extern "win64" fn MFGetIoPortHandle() -> HANDLE {
    let Some(generation) = active_generation() else {
        return null_mut();
    };
    ensure_io_port(generation).unwrap_or(null_mut())
}

/// Retail Win7 SP1 x64 `mfplat.dll` RVA `0x28420..0x28448` +
/// `CCompletionPortNT::JoinHandle` RVA `0x32544..0x325c8`:
/// `HRESULT WINAPI MFJoinIoPort(HANDLE hFile)`.
///
/// Returns `MF_E_PLATFORM_NOT_INITIALIZED` (`0xC00D36B0`) when the platform is
/// not initialized. Otherwise associates `hFile` with the platform's I/O
/// completion port using completion key `0`, translating any Win32 failure
/// via `HRESULT_FROM_WIN32(GetLastError())`.
pub unsafe extern "win64" fn MFJoinIoPort(h_file: HANDLE) -> HRESULT {
    let Some(generation) = active_generation() else {
        return MF_E_PLATFORM_NOT_INITIALIZED;
    };
    let Some(port) = ensure_io_port(generation) else {
        return E_UNEXPECTED;
    };
    let joined = CreateIoCompletionPort(h_file, port, 0, 0);
    if joined.is_null() {
        let err = GetLastError();
        return if err == 0 {
            E_FAIL
        } else {
            hresult_from_win32(err)
        };
    }
    S_OK
}

// ============================================================================
// Native Unit Tests (kept strictly at the bottom for win32-rt/build.rs)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    };
    use crate::com::{com_call_qi, com_call_release, com_call_slot, ComPtr};
    use crate::kernel32::file::{ConnectNamedPipe, CreateFileW, CreateNamedPipeW, ReadFile, WriteFile};
    use crate::kernel32::file::{PostQueuedCompletionStatus, INVALID_HANDLE_VALUE, OVERLAPPED};
    use crate::kernel32::threads::CloseHandle;
    use crate::kernel32::threads::{CreateEventW, SetEvent, WaitForSingleObject};
    use crate::types::{BOOL, FALSE, TRUE};
    use std::ptr::addr_of_mut;
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

    use super::super::{
        startup_ref_count, IID_IMFAsyncCallback, MFCreateAsyncResult, MFShutdown, MFStartup, MFSTARTUP_FULL,
        MF_VERSION,
    };

    const HKEY_LOCAL_MACHINE: HANDLE = 0xFFFF_FFFF_8000_0002usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x0002_001F;
    const REG_DWORD: u32 = 4;
    const PIPE_ACCESS_DUPLEX_OVERLAPPED: u32 = 0x4000_0003;
    const GENERIC_READ_WRITE: u32 = 0xC000_0000;
    const OPEN_EXISTING: u32 = 3;
    const WAIT_OBJECT_0: u32 = 0;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn call_adjust_speed(rm: Object, speed: f64, duration: i64) -> HRESULT {
        let slot = rm
            .cast::<*const usize>()
            .read_unaligned()
            .add(3)
            .read_unaligned();
        #[cfg(target_arch = "aarch64")]
        {
            // Poison integer arg slot 1 so only XMM1 carries `speed`.
            crate::call_guest8_xmm(
                slot,
                rm as u64,
                u64::MAX,
                duration as u64,
                0,
                0,
                0,
                0,
                0,
                [0, speed.to_bits() as u128, 0, 0],
            )
            .0 as HRESULT
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let call: unsafe extern "win64" fn(Object, f64, i64) -> HRESULT =
                std::mem::transmute(slot);
            call(rm, speed, duration)
        }
    }

    #[test]
    fn clock_timing_slew_clamp_and_monotonicity() {
        let mut t = ClockTiming::new(1_000_000, 0.25);
        assert_eq!(t.correlated_time(1_000_100), (1_000_100, 1_000_100));

        // Speed 2.0 clamps to 1.25 -> effective_rate = 1 / 1.25 = 0.8.
        t.adjust_speed(2.0);
        assert_eq!(t.correlated_time(1_000_200), (1_000_200, 1_000_200));
        assert_eq!(t.correlated_time(1_001_200), (1_001_000, 1_001_200));

        // Speed 0.1 clamps to 0.75 -> effective_rate = 1 / 0.75.
        t.adjust_speed(0.1);
        assert_eq!(t.correlated_time(1_001_200), (1_001_000, 1_001_200));
        let (clk, sys) = t.correlated_time(1_001_500);
        assert_eq!(sys, 1_001_500);
        assert_eq!(clk, 1_001_400);

        // NaN does not poison effective_rate or monotonicity.
        t.adjust_speed(f64::NAN);
        let (clk2, _) = t.correlated_time(1_001_500);
        assert!(clk2 >= clk);

        // Backward system time never moves clock_time backwards.
        let (clk3, _) = t.correlated_time(1_000_000);
        assert_eq!(clk3, clk2);

        // Reset restores rate 1.0 on the next GetCorrelatedTime.
        t.reset();
        let (anchor, _) = t.correlated_time(1_002_000);
        let (after, _) = t.correlated_time(1_002_500);
        assert_eq!(after - anchor, 500);
    }

    #[test]
    fn underlying_clock_com_and_rate_match_roundtrip() {
        unsafe {
            assert_eq!(MFCreateSystemUnderlyingClock(null_mut()), E_INVALIDARG);

            let mut storage = [0xAAu8; 10];
            let unaligned_out = storage.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(MFCreateSystemUnderlyingClock(unaligned_out), S_OK);
            assert_eq!((storage[0], storage[9]), (0xAA, 0xAA));
            let clock = ComPtr::from_raw(unaligned_out.read_unaligned()).unwrap();

            // QI validation: NULL ppv -> E_INVALIDARG, unknown -> E_NOINTERFACE.
            let mut unk: Object = null_mut();
            assert_eq!(com_call_slot(clock.as_ptr(), 0, &IID_IUnknown as *const Guid as u64, 0, 0), E_INVALIDARG);
            let bogus = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(com_call_qi(clock.as_ptr(), &bogus, &mut unk), E_NOINTERFACE);
            assert!(unk.is_null());

            // QI IMFClockRateMatch returns distinct secondary pointer, and QI back
            // to IUnknown returns the primary IMFClock identity.
            let rm = clock.query_interface(&IID_IMF_CLOCK_RATE_MATCH).unwrap();
            assert_ne!(rm.as_ptr(), clock.as_ptr());
            assert_eq!(
                rm.query_interface(&IID_IUnknown).unwrap().as_ptr(),
                clock.as_ptr()
            );

            // IMFClock methods + error paths.
            let mut chars = 0u32;
            assert_eq!(com_call_slot(clock.as_ptr(), 3, 0, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(clock.as_ptr(), 3, addr_of_mut!(chars) as u64, 0, 0), S_OK);
            assert_eq!(chars, SYSTEM_CLOCK_CHARACTERISTICS);

            let mut cont = 99u32;
            assert_eq!(com_call_slot(clock.as_ptr(), 5, 0, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(clock.as_ptr(), 5, addr_of_mut!(cont) as u64, 0, 0), S_OK);
            assert_eq!(cont, 0);

            let mut state = 0u32;
            assert_eq!(
                com_call_slot(clock.as_ptr(), 6, 1, addr_of_mut!(state) as u64, 0),
                MF_E_CLOCK_INVALID_CONTINUITY_KEY
            );
            assert_eq!(com_call_slot(clock.as_ptr(), 6, 0, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(clock.as_ptr(), 6, 0, addr_of_mut!(state) as u64, 0), S_OK);
            assert_eq!(state, MFCLOCK_STATE_RUNNING);

            // GetProperties with unaligned 48-byte buffer.
            assert_eq!(com_call_slot(clock.as_ptr(), 7, 0, 0, 0), E_POINTER);
            let mut prop_buf = [0xCCu8; 50];
            assert_eq!(
                com_call_slot(clock.as_ptr(), 7, prop_buf.as_mut_ptr().add(1) as u64, 0, 0),
                S_OK
            );
            assert_eq!((prop_buf[0], prop_buf[49]), (0xCC, 0xCC));
            let props = prop_buf
                .as_ptr()
                .add(1)
                .cast::<ClockProperties>()
                .read_unaligned();
            assert_eq!(props.correlation_rate, 0);
            assert_eq!(props.id, Guid::ZERO);
            assert_eq!(props.flags, 0);
            assert_eq!(props.frequency, CLOCK_FREQUENCY_10MHZ);
            assert_eq!(props.tolerance, CLOCK_TOLERANCE_HNS);
            assert_eq!(props.jitter, CLOCK_JITTER_HNS);

            // GetCorrelatedTime + IMFClockRateMatch::AdjustSpeed / Reset.
            let mut t1 = 0i64;
            let mut s1 = 0i64;
            assert_eq!(
                com_call_slot(clock.as_ptr(), 4, 1, addr_of_mut!(t1) as u64, addr_of_mut!(s1) as u64),
                MF_E_CLOCK_INVALID_CONTINUITY_KEY
            );
            assert_eq!(com_call_slot(clock.as_ptr(), 4, 0, 0, addr_of_mut!(s1) as u64), E_POINTER);
            assert_eq!(
                com_call_slot(clock.as_ptr(), 4, 0, addr_of_mut!(t1) as u64, addr_of_mut!(s1) as u64),
                S_OK
            );

            assert_eq!(call_adjust_speed(rm.as_ptr(), 1.20, 0), S_OK);
            let mut t2 = 0i64;
            let mut s2 = 0i64;
            assert_eq!(
                com_call_slot(clock.as_ptr(), 4, 0, addr_of_mut!(t2) as u64, addr_of_mut!(s2) as u64),
                S_OK
            );
            assert!(t2 >= t1 && s2 >= s1);
            assert_eq!(com_call_slot(rm.as_ptr(), 4, 0, 0, 0), S_OK); // Reset
            let mut t3 = 0i64;
            let mut s3 = 0i64;
            assert_eq!(
                com_call_slot(clock.as_ptr(), 4, 0, addr_of_mut!(t3) as u64, addr_of_mut!(s3) as u64),
                S_OK
            );
            assert!(t3 >= t2 && s3 >= s2);
        }
    }

    #[test]
    fn private_workqueues_reflects_startup_and_rt_assign_queues() {
        unsafe {
            assert_eq!(MFGetPrivateWorkqueues(null_mut()), E_INVALIDARG);

            let mut out_bytes = [0x5Au8; 6];
            let out_ptr = out_bytes.as_mut_ptr().add(1).cast::<u32>();

            // When platform is shut down, returns S_OK with 0.
            let was_active = startup_ref_count();
            if was_active == 0 {
                assert_eq!(MFGetPrivateWorkqueues(out_ptr), S_OK);
                assert_eq!(out_ptr.read_unaligned(), 0);
                assert_eq!((out_bytes[0], out_bytes[5]), (0x5A, 0x5A));
            }

            // Configure HKLM\SOFTWARE\Microsoft\Windows Media Foundation\RT\AssignQueues = 1.
            let key_path = wide_z("SOFTWARE\\Microsoft\\Windows Media Foundation\\RT");
            let val_name = wide_z("AssignQueues");
            let mut hkey: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    key_path.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hkey,
                    &mut disp,
                ),
                0
            );
            let one = 1u32;
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_DWORD,
                    (&one as *const u32).cast::<u8>(),
                    4,
                ),
                0
            );
            let _ = RegCloseKey(hkey);

            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);
            assert_eq!(MFGetPrivateWorkqueues(out_ptr), S_OK);
            assert_eq!(out_ptr.read_unaligned(), 1);

            // Nested startups must retain the first startup's assignment.
            let mut hdel: HANDLE = null_mut();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                key_path.as_ptr(),
                0,
                KEY_ALL_ACCESS,
                &mut hdel,
            ) == 0
            {
                let _ = RegDeleteValueW(hdel, val_name.as_ptr());
                let _ = RegCloseKey(hdel);
            }

            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);
            assert_eq!(MFGetPrivateWorkqueues(out_ptr), S_OK);
            assert_eq!(out_ptr.read_unaligned(), 1);
            assert_eq!(MFShutdown(), S_OK);
            assert_eq!(MFShutdown(), S_OK);
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);
            assert_eq!(MFGetPrivateWorkqueues(out_ptr), S_OK);
            assert_eq!(out_ptr.read_unaligned(), 0);
            assert_eq!(MFShutdown(), S_OK);
        }
    }

    struct TestCallbackState {
        done_event: usize,
        invoked: AtomicU32,
        bytes: AtomicU32,
        status: AtomicI32,
    }

    unsafe extern "win64" fn test_cb_qi(
        this: *mut ComObj<Arc<TestCallbackState>>,
        iid: *const Guid,
        out: *mut Object,
    ) -> HRESULT {
        crate::com::qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
    }

    unsafe extern "win64" fn test_cb_params(
        _this: *mut ComObj<Arc<TestCallbackState>>,
        flags: *mut u32,
        queue: *mut u32,
    ) -> HRESULT {
        if !flags.is_null() {
            write_unaligned(flags, 0);
        }
        if !queue.is_null() {
            write_unaligned(queue, MFASYNC_CALLBACK_QUEUE_IO);
        }
        S_OK
    }

    unsafe extern "win64" fn test_cb_invoke(
        this: *mut ComObj<Arc<TestCallbackState>>,
        result: Object,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        let status = com_call_slot(result, 4, 0, 0, 0);
        let bytes = result.cast::<u8>().add(0x34).cast::<u32>().read_unaligned();
        st.status.store(status, Ordering::Release);
        st.bytes.store(bytes, Ordering::Release);
        st.invoked.fetch_add(1, Ordering::AcqRel);
        let _ = SetEvent(st.done_event as HANDLE);
        S_OK
    }

    fn make_test_callback(done_event: HANDLE) -> (ComPtr, Arc<TestCallbackState>) {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = VTBL.get_or_init(|| {
            register_vtable([
                test_cb_qi as *const () as usize,
                com_add_ref::<Arc<TestCallbackState>> as *const () as usize,
                com_release::<Arc<TestCallbackState>> as *const () as usize,
                test_cb_params as *const () as usize,
                test_cb_invoke as *const () as usize,
            ])
        });
        let st = Arc::new(TestCallbackState {
            done_event: done_event as usize,
            invoked: AtomicU32::new(0),
            bytes: AtomicU32::new(0),
            status: AtomicI32::new(E_FAIL),
        });
        let obj = ComObj::new(vtbl.as_ptr(), Arc::clone(&st));
        (unsafe { ComPtr::from_raw(obj.cast()).unwrap() }, st)
    }

    #[test]
    fn io_port_handle_and_join_deliver_overlapped_async_results() {
        unsafe {
            // Uninitialized platform behavior.
            if startup_ref_count() == 0 {
                assert!(MFGetIoPortHandle().is_null());
                assert_eq!(MFJoinIoPort(null_mut()), MF_E_PLATFORM_NOT_INITIALIZED);
            }

            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);

            // Handle is non-null and stable within the active generation.
            let port1 = MFGetIoPortHandle();
            assert!(!port1.is_null());
            assert_eq!(MFGetIoPortHandle(), port1);

            // Invalid handle errors propagate via HRESULT_FROM_WIN32.
            assert_eq!(MFJoinIoPort(null_mut()), 0x8007_0006u32 as HRESULT);
            assert_eq!(MFJoinIoPort(INVALID_HANDLE_VALUE), E_INVALIDARG);

            // 1. Direct PostQueuedCompletionStatus onto MFGetIoPortHandle()
            // dispatches an MFASYNCRESULT callback with transferred byte count.
            let ev1 = CreateEventW(null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev1.is_null());
            let (cb1, st1) = make_test_callback(ev1);
            let mut ar1: Object = null_mut();
            assert_eq!(
                MFCreateAsyncResult(null_mut(), cb1.as_ptr(), null_mut(), &mut ar1),
                S_OK
            );
            let ov1 = ar1.cast::<u8>().add(8).cast::<OVERLAPPED>();
            assert_eq!(PostQueuedCompletionStatus(port1, 37, 0, ov1), TRUE);
            assert_eq!(WaitForSingleObject(ev1, 3000), WAIT_OBJECT_0);
            assert_eq!(st1.invoked.load(Ordering::Acquire), 1);
            assert_eq!(st1.bytes.load(Ordering::Acquire), 37);
            assert_eq!(st1.status.load(Ordering::Acquire), S_OK);
            com_call_release(ar1);
            let _ = CloseHandle(ev1);

            // 2. Real overlapped named pipe joined via MFJoinIoPort completes
            // async ReadFile through the platform IOCP and invokes callback.
            let pname = wide_z(&format!("\\\\.\\pipe\\mf_work94_unit_{}", std::process::id()));
            let srv = CreateNamedPipeW(
                pname.as_ptr(),
                PIPE_ACCESS_DUPLEX_OVERLAPPED,
                0,
                1,
                4096,
                4096,
                1000,
                null_mut(),
            );
            assert_ne!(srv, INVALID_HANDLE_VALUE);

            let cev = CreateEventW(null_mut(), TRUE, FALSE, std::ptr::null());
            let mut cov: OVERLAPPED = std::mem::zeroed();
            cov.h_event = cev;
            let _: BOOL = ConnectNamedPipe(srv, &mut cov);
            let cli = CreateFileW(
                pname.as_ptr(),
                GENERIC_READ_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(cli, INVALID_HANDLE_VALUE);
            assert_eq!(WaitForSingleObject(cev, 2000), WAIT_OBJECT_0);
            let _ = CloseHandle(cev);

            assert_eq!(MFJoinIoPort(srv), S_OK);
            // Duplicate association on the same handle fails (ERROR_INVALID_PARAMETER).
            assert_eq!(MFJoinIoPort(srv), E_INVALIDARG);

            // A borrowed handle can be closed by a caller. Recreate its
            // name in the table without orphaning the already joined pipe.
            let platform = MFGetPlatform().cast::<usize>();
            assert!(!platform.is_null());
            let queue = platform.read_unaligned() as *const u8;
            let completion = queue.add(0x78).cast::<usize>().read_unaligned() as *const u8;
            let borrowed = completion.add(0x80).cast::<HANDLE>();
            assert_eq!(borrowed.read_unaligned(), port1);
            let original = handles::get_as::<IoCompletionPort>(port1).unwrap();
            assert_eq!(CloseHandle(port1), TRUE);
            let port2 = MFGetIoPortHandle();
            assert_ne!(port2, port1);
            assert!(Arc::ptr_eq(&original, &handles::get_as::<IoCompletionPort>(port2).unwrap()));
            assert_eq!(borrowed.read_unaligned(), port2);
            assert_eq!(MFGetPlatform().cast::<usize>(), platform);
            let duplicate = handles::duplicate(port2).unwrap();
            let protected = handles::HANDLE_FLAG_PROTECT_FROM_CLOSE;
            assert!(handles::set_flags(port2, protected, protected));
            assert!(!handles::close(port2));
            let unrelated = IoCompletionPort::named(None);
            assert!(!handles::close_owned(port2, &unrelated));

            let ev2 = CreateEventW(null_mut(), TRUE, FALSE, std::ptr::null());
            let (cb2, st2) = make_test_callback(ev2);
            let mut ar2: Object = null_mut();
            assert_eq!(
                MFCreateAsyncResult(null_mut(), cb2.as_ptr(), null_mut(), &mut ar2),
                S_OK
            );
            let ov2 = ar2.cast::<u8>().add(8).cast::<OVERLAPPED>();
            let mut rbuf = [0u8; 16];
            let _ = ReadFile(srv, rbuf.as_mut_ptr().cast(), 16, null_mut(), ov2);
            let mut written = 0u32;
            assert_eq!(
                WriteFile(cli, b"mfio94".as_ptr().cast(), 6, &mut written, null_mut()),
                TRUE
            );
            assert_eq!(written, 6);
            assert_eq!(WaitForSingleObject(ev2, 3000), WAIT_OBJECT_0);
            assert_eq!(st2.invoked.load(Ordering::Acquire), 1);
            assert_eq!(st2.bytes.load(Ordering::Acquire), 6);
            assert_eq!(st2.status.load(Ordering::Acquire), S_OK);
            assert_eq!(&rbuf[..6], b"mfio94");

            com_call_release(ar2);
            let _ = CloseHandle(ev2);
            let _ = CloseHandle(cli);
            let _ = CloseHandle(srv);

            assert_eq!(MFShutdown(), S_OK);
            assert!(handles::get(port2).is_none());
            assert!(handles::close(duplicate));
        }
    }
}
