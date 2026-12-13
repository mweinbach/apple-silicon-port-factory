//! System-backed presentation time source, IMFClockStateSink and underlying
//! IMFClock. Based on Wine 12.0-rc2 dlls/mfplat/main.c (Copyright 2014 Austin
//! English), dlls/mfplat/tests/mfplat.c (Copyright 2015 Michael Müller) and
//! include/mfidl.idl, LGPL-2.1-or-later.

use super::{MFGetSystemTime, MF_E_INVALIDREQUEST};
use crate::com::{
    com_add_ref, com_release, qi_from_table, qi_helper, register_vtable, ComObj, ComPtr, Guid,
};
use crate::misc::mf::{IID_IMFClock, IID_IMFClockStateSink, IID_IMFPresentationTimeSource};
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::{Mutex, OnceLock};

const INVALID: u32 = 0;
const RUNNING: u32 = 1;
const STOPPED: u32 = 2;
const PAUSED: u32 = 3;
const TEN_MHZ: u32 = 2;
const ALWAYS_RUNNING: u32 = 4;
const IS_SYSTEM_CLOCK: u32 = 8;
const CURRENT_POSITION: i64 = i64::MAX;
const MF_E_UNSUPPORTED_RATE: HRESULT = 0xc00d_36d0u32 as HRESULT;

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

struct Timing {
    state: u32,
    // Both anchors are in 100 ns units. Calculate from the anchor and avoid
    // losing a fractional tick each time a client polls GetCorrelatedTime.
    position: i64,
    system_time: i64,
    rate: f32,
}

impl Timing {
    fn position_at(&self, now: i64) -> i64 {
        let delta = now.wrapping_sub(self.system_time);
        let ticks = if self.rate == self.rate as i32 as f32 {
            delta.wrapping_mul(self.rate as i64)
        } else {
            (delta as f64 * f64::from(self.rate)) as i64
        };
        self.position.wrapping_add(ticks)
    }

    fn current(&self, now: i64) -> i64 {
        match self.state {
            RUNNING => self.position_at(now),
            _ => self.position,
        }
    }

    fn start(&mut self, now: i64, position: i64) -> HRESULT {
        if position != CURRENT_POSITION {
            self.position = position;
            self.system_time = now;
        } else if self.state != RUNNING {
            self.system_time = now;
        }
        self.state = RUNNING;
        S_OK
    }

    fn stop(&mut self) -> HRESULT {
        // Stop on a fresh time source succeeds and leaves its state invalid.
        if self.state != INVALID {
            self.state = STOPPED;
        }
        self.position = 0;
        self.system_time = 0;
        S_OK
    }

    fn pause(&mut self, now: i64) -> HRESULT {
        if !matches!(self.state, INVALID | RUNNING) {
            return MF_E_INVALIDREQUEST;
        }
        self.position = self.position_at(now);
        self.system_time = now;
        self.state = PAUSED;
        S_OK
    }

    fn restart(&mut self, now: i64) -> HRESULT {
        if self.state != PAUSED {
            return MF_E_INVALIDREQUEST;
        }
        self.system_time = now;
        self.state = RUNNING;
        S_OK
    }

    fn set_rate(&mut self, now: i64, rate: f32) -> HRESULT {
        if !rate.is_finite() || rate == 0.0 {
            return MF_E_UNSUPPORTED_RATE;
        }
        // The previous rate applies up to the supplied change timestamp.
        if self.state == RUNNING && self.rate != rate {
            self.position = self.position_at(now);
            self.system_time = now;
        }
        self.rate = rate;
        S_OK
    }
}

#[repr(C)]
struct Source {
    sink: *const usize,
    clock: ComPtr,
    timing: Mutex<Timing>,
}

type SourcePtr = *mut ComObj<Source>;
type Object = *mut c_void;
const SINK_OFFSET: usize = offset_of!(ComObj<Source>, inner.sink);

unsafe fn store<T>(out: *mut T, value: T) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(value);
    S_OK
}

unsafe extern "win64" fn characteristics<const SYSTEM: bool>(
    _this: Object,
    out: *mut u32,
) -> HRESULT {
    store(
        out,
        TEN_MHZ | IS_SYSTEM_CLOCK | if SYSTEM { ALWAYS_RUNNING } else { 0 },
    )
}

unsafe extern "win64" fn continuity(_this: Object, out: *mut u32) -> HRESULT {
    store(out, 0)
}

pub(in crate::misc) unsafe extern "win64" fn properties(_this: Object, out: *mut c_void) -> HRESULT {
    store(
        out.cast(),
        ClockProperties {
            correlation_rate: 0,
            id: Guid::ZERO,
            flags: 0,
            padding: 0,
            frequency: 10_000_000,
            tolerance: 50_000,
            jitter: 1,
        },
    )
}

unsafe extern "win64" fn clock_qi(
    this: *mut ComObj<()>,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFClock])
}

unsafe extern "win64" fn clock_state(_this: Object, _reserved: u32, out: *mut u32) -> HRESULT {
    store(out, RUNNING)
}

unsafe extern "win64" fn clock_time(
    _this: Object,
    _reserved: u32,
    time: *mut i64,
    system: *mut i64,
) -> HRESULT {
    if time.is_null() || system.is_null() {
        return E_POINTER;
    }
    let now = MFGetSystemTime();
    time.write_unaligned(now);
    system.write_unaligned(now);
    S_OK
}

fn physical_clock() -> ComPtr {
    static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
    let vtbl = VTABLE.get_or_init(|| {
        register_vtable([
            clock_qi as *const () as usize,
            com_add_ref::<()> as *const () as usize,
            com_release::<()> as *const () as usize,
            characteristics::<true> as *const () as usize,
            clock_time as *const () as usize,
            continuity as *const () as usize,
            clock_state as *const () as usize,
            properties as *const () as usize,
        ])
    });
    let clock = ComObj::new(vtbl.as_ptr(), ());
    // ComObj::new publishes exactly one owned reference.
    unsafe { ComPtr::from_raw(clock.cast()).unwrap() }
}

unsafe extern "win64" fn source_qi(this: SourcePtr, iid: *const Guid, out: *mut Object) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    qi_from_table(
        this,
        iid,
        out,
        &[
            (IID_IMFPresentationTimeSource, this.cast()),
            (IID_IMFClockStateSink, this.byte_add(SINK_OFFSET).cast()),
        ],
    )
}

unsafe extern "win64" fn source_state(this: SourcePtr, _reserved: u32, out: *mut u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let state = ComObj::inner(this)
        .timing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .state;
    store(out, state)
}

unsafe extern "win64" fn source_time(
    this: SourcePtr,
    _reserved: u32,
    time: *mut i64,
    system: *mut i64,
) -> HRESULT {
    if time.is_null() || system.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let timing = ComObj::inner(this)
        .timing
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = MFGetSystemTime();
    let current = timing.current(now);
    drop(timing);
    time.write_unaligned(current);
    system.write_unaligned(now);
    S_OK
}

unsafe extern "win64" fn underlying(this: SourcePtr, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(ComObj::inner(this).clock.clone().into_raw());
    S_OK
}

unsafe fn parent(sink: Object) -> SourcePtr {
    if sink.is_null() {
        std::ptr::null_mut()
    } else {
        sink.byte_sub(SINK_OFFSET).cast()
    }
}

unsafe extern "win64" fn sink_qi(sink: Object, iid: *const Guid, out: *mut Object) -> HRESULT {
    source_qi(parent(sink), iid, out)
}

unsafe extern "win64" fn sink_add_ref(sink: Object) -> u32 {
    ComObj::add_ref(parent(sink))
}

unsafe extern "win64" fn sink_release(sink: Object) -> u32 {
    ComObj::release(parent(sink))
}

unsafe fn change(sink: Object, operation: impl FnOnce(&mut Timing) -> HRESULT) -> HRESULT {
    let source = parent(sink);
    if source.is_null() {
        return E_INVALIDARG;
    }
    let mut timing = ComObj::inner(source)
        .timing
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    operation(&mut timing)
}

unsafe extern "win64" fn start(sink: Object, now: i64, position: i64) -> HRESULT {
    change(sink, |s| s.start(now, position))
}

unsafe extern "win64" fn stop(sink: Object, _now: i64) -> HRESULT {
    change(sink, Timing::stop)
}

unsafe extern "win64" fn pause(sink: Object, now: i64) -> HRESULT {
    change(sink, |s| s.pause(now))
}

unsafe extern "win64" fn restart(sink: Object, now: i64) -> HRESULT {
    change(sink, |s| s.restart(now))
}

unsafe extern "win64" fn set_rate(sink: Object, now: i64, rate: f32) -> HRESULT {
    change(sink, |s| s.set_rate(now, rate))
}
crate::win64_bridge!(fn set_rate(*mut c_void, i64, f32) -> HRESULT);

fn sink_vtable() -> &'static [usize; 8] {
    static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
    VTABLE.get_or_init(|| {
        register_vtable([
            sink_qi as *const () as usize,
            sink_add_ref as *const () as usize,
            sink_release as *const () as usize,
            start as *const () as usize,
            stop as *const () as usize,
            pause as *const () as usize,
            restart as *const () as usize,
            crate::bridge_entry!(set_rate) as usize,
        ])
    })
}

pub unsafe extern "win64" fn MFCreateSystemTimeSource(out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
    let vtbl = VTABLE.get_or_init(|| {
        register_vtable([
            source_qi as *const () as usize,
            com_add_ref::<Source> as *const () as usize,
            com_release::<Source> as *const () as usize,
            characteristics::<false> as *const () as usize,
            source_time as *const () as usize,
            continuity as *const () as usize,
            source_state as *const () as usize,
            properties as *const () as usize,
            underlying as *const () as usize,
        ])
    });
    let source = Source {
        sink: sink_vtable().as_ptr(),
        clock: physical_clock(),
        timing: Mutex::new(Timing {
            state: INVALID,
            position: 0,
            system_time: 0,
            rate: 1.0,
        }),
    };
    out.write_unaligned(ComObj::new(vtbl.as_ptr(), source).cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot, IID_IUnknown};
    use crate::misc::mf::MFCreatePresentationClock;
    use std::ptr::{addr_of_mut, null_mut};

    unsafe fn create() -> ComPtr {
        let make: unsafe extern "win64" fn(*mut Object) -> HRESULT =
            std::mem::transmute(crate::lookup("mfplat.dll", "MFCreateSystemTimeSource").unwrap());
        assert_eq!(make(null_mut()), E_POINTER);
        let mut storage = [0xcdu8; 10];
        let out = storage.as_mut_ptr().add(1).cast();
        assert_eq!(make(out), S_OK);
        assert_eq!((storage[0], storage[9]), (0xcd, 0xcd));
        ComPtr::from_raw(out.read_unaligned()).unwrap()
    }

    unsafe fn pair(clock: Object) -> (i64, i64) {
        let mut values = [0x6au8; 18];
        let pos = values.as_mut_ptr().add(1).cast::<i64>();
        let time = values.as_mut_ptr().add(9).cast::<i64>();
        assert_eq!(com_call_slot(clock, 4, 0, pos as u64, time as u64), S_OK);
        assert_eq!((values[0], values[17]), (0x6a, 0x6a));
        (pos.read_unaligned(), time.read_unaligned())
    }

    unsafe fn rate(sink: Object, at: i64, value: f32) -> HRESULT {
        let slot = sink
            .cast::<*const usize>()
            .read_unaligned()
            .add(7)
            .read_unaligned();
        #[cfg(target_arch = "aarch64")]
        {
            // Deliberately poison the integer slot, and put the rate only in XMM2.
            crate::call_guest8_xmm(
                slot,
                sink as u64,
                at as u64,
                u64::MAX,
                0,
                0,
                0,
                0,
                0,
                [0, 0, value.to_bits() as u128, 0],
            )
            .0 as HRESULT
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let call: unsafe extern "win64" fn(Object, i64, f32) -> HRESULT =
                std::mem::transmute(slot);
            call(sink, at, value)
        }
    }

    #[test]
    fn physical_clock_owns_its_lifetime_and_reports_hns_properties() {
        unsafe {
            let source = create();
            let sink = source.query_interface(&IID_IMFClockStateSink).unwrap();
            assert_ne!(source.as_ptr(), sink.as_ptr());
            assert_eq!(
                sink.query_interface(&IID_IUnknown).unwrap().as_ptr(),
                source.as_ptr()
            );
            let mut clock: Object = null_mut();
            assert_eq!(
                com_call_slot(source.as_ptr(), 8, addr_of_mut!(clock) as u64, 0, 0),
                S_OK
            );
            assert_ne!(clock, source.as_ptr());
            for (p, expected) in [(source.as_ptr(), 10), (clock, 14)] {
                let mut mask = 0u32;
                assert_eq!(com_call_slot(p, 3, addr_of_mut!(mask) as u64, 0, 0), S_OK);
                assert_eq!(mask, expected);
                assert_eq!(com_call_slot(p, 5, addr_of_mut!(mask) as u64, 0, 0), S_OK);
                assert_eq!(mask, 0);
                assert_eq!(com_call_slot(p, 7, 0, 0, 0), E_POINTER);
                let mut bytes = [0xedu8; 50];
                let ptr = bytes.as_mut_ptr().add(1);
                assert_eq!(com_call_slot(p, 7, ptr as u64, 0, 0), S_OK);
                assert_eq!((bytes[0], bytes[49]), (0xed, 0xed));
                assert_eq!(&bytes[1..33], &[0; 32]);
                assert_eq!(ptr.add(32).cast::<u64>().read_unaligned(), 10_000_000);
                assert_eq!(ptr.add(40).cast::<u32>().read_unaligned(), 50_000);
                assert_eq!(ptr.add(44).cast::<u32>().read_unaligned(), 1);
            }
            drop(source);
            assert_eq!(com_call_release(sink.into_raw()), 0);
            let (time, system) = pair(clock);
            assert_eq!(time, system);
            assert_eq!(com_call_release(clock), 0);
        }
    }

    #[test]
    fn repeated_and_invalid_clock_transitions_preserve_state() {
        unsafe {
            let source = create();
            let sink = source.query_interface(&IID_IMFClockStateSink).unwrap();
            for (slot, result, expected) in [
                (4, S_OK, INVALID),
                (6, MF_E_INVALIDREQUEST, INVALID),
                (5, S_OK, PAUSED),
                (5, MF_E_INVALIDREQUEST, PAUSED),
                (4, S_OK, STOPPED),
                (4, S_OK, STOPPED),
                (6, MF_E_INVALIDREQUEST, STOPPED),
                (3, S_OK, RUNNING),
                (3, S_OK, RUNNING),
                (6, MF_E_INVALIDREQUEST, RUNNING),
                (5, S_OK, PAUSED),
                (6, S_OK, RUNNING),
                (4, S_OK, STOPPED),
                (5, MF_E_INVALIDREQUEST, STOPPED),
            ] {
                assert_eq!(com_call_slot(sink.as_ptr(), slot, 0, 0, 0), result);
                let mut state = u32::MAX;
                assert_eq!(
                    com_call_slot(source.as_ptr(), 6, 0, addr_of_mut!(state) as u64, 0),
                    S_OK
                );
                assert_eq!(state, expected);
            }
            assert_eq!(pair(source.as_ptr()).0, 0);
        }
    }

    #[test]
    fn rate_changes_pause_resume_and_reposition_have_distinct_anchors() {
        unsafe {
            let source = create();
            let sink = source.query_interface(&IID_IMFClockStateSink).unwrap();
            let s = sink.as_ptr();
            let p = source.as_ptr();
            assert_eq!(com_call_slot(s, 3, 10, CURRENT_POSITION as u64, 0), S_OK);
            assert_eq!(com_call_slot(s, 3, 20, CURRENT_POSITION as u64, 0), S_OK);
            let (time, system) = pair(p);
            assert_eq!(time, system - 10);
            assert_eq!(com_call_slot(s, 5, 8, 0, 0), S_OK);
            assert_eq!(pair(p).0, -2);
            assert_eq!(com_call_slot(s, 3, 40, CURRENT_POSITION as u64, 0), S_OK);
            assert_eq!(com_call_slot(s, 5, 7, 0, 0), S_OK);
            assert_eq!(pair(p).0, -35);
            assert_eq!(rate(s, 0, 2.0), S_OK);
            assert_eq!(rate(s, 0, 0.0), MF_E_UNSUPPORTED_RATE);
            assert_eq!(rate(s, 0, f32::NAN), MF_E_UNSUPPORTED_RATE);
            assert_eq!(com_call_slot(s, 3, 10, 20, 0), S_OK);
            let (time, system) = pair(p);
            assert_eq!(time, 2 * system);
            assert_eq!(com_call_slot(s, 5, 2, 0, 0), S_OK);
            assert_eq!(pair(p).0, 4);
            assert_eq!(com_call_slot(s, 6, 5, 0, 0), S_OK);
            assert_eq!(rate(s, 7, 0.5), S_OK);
            assert_eq!(com_call_slot(s, 5, 13, 0, 0), S_OK);
            assert_eq!(pair(p).0, 11);
            assert_eq!(rate(s, 13, -1.5), S_OK);
            assert_eq!(com_call_slot(s, 6, 15, 0, 0), S_OK);
            assert_eq!(com_call_slot(s, 5, 21, 0, 0), S_OK);
            assert_eq!(pair(p).0, 2);
        }
    }

    #[test]
    fn presentation_clock_consumes_the_system_source_and_shares_its_timebase() {
        unsafe {
            let source = create();
            let mut clock = null_mut();
            assert_eq!(MFCreatePresentationClock(&mut clock), S_OK);
            assert_eq!(
                com_call_slot(clock, 8, source.as_usize() as u64, 0, 0),
                S_OK
            );
            let before = MFGetSystemTime();
            assert_eq!(com_call_slot(clock, 13, 82, 0, 0), S_OK);
            let (time, sys) = pair(clock);
            let origin = sys - time + 82;
            assert!(
                (before..=sys).contains(&origin),
                "start {origin}, expected {before} to {sys}"
            );
            assert_eq!(com_call_slot(clock, 15, 0, 0, 0), S_OK);
            assert_eq!(pair(clock).0, pair(source.as_ptr()).0);
            assert_eq!(com_call_slot(clock, 14, 0, 0, 0), S_OK);
            assert_eq!(pair(source.as_ptr()).0, 0);
            assert_eq!(com_call_release(clock), 0);
            assert_eq!(com_call_release(source.into_raw()), 0);
        }
    }
}
