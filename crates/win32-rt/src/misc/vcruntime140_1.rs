//! `vcruntime140_1.dll` — MSVC C++ Frame Handler 4 (`__CxxFrameHandler4`).
//!
//! Decodes `FH4::FuncInfo4`, `IPtoStateMap4`, `UWMap4`, `TryBlockMap4`, and
//! `HandlerMap4` tables in-place (matching `vcruntime140_1.dll` `0x180001000..0x180004300`)
//! and drives unwinding and catch-funclet dispatch through `win32_rt::unwind`.
//!
//! Catch registration and cleanup adapted from Wine 12.0-rc2
//! dlls/msvcrt/handler4.c, Copyright 2020 Piotr Caban.
//! SPDX-License-Identifier: LGPL-2.1-or-later

// @exports: __CxxFrameHandler4, __NLG_Dispatch2, __NLG_Return2

use super::vcruntime140::{
    CxxFrameInfo, ResolvedThrow, __CxxRegisterExceptionObject, __CxxUnregisterExceptionObject, exception_args,
};
use crate::Export;
use crate::unwind::{
    CXX_EXCEPTION, Context, DispatcherContext, EXCEPTION_EXIT_UNWIND, EXCEPTION_NONCONTINUABLE,
    EXCEPTION_TARGET_UNWIND, EXCEPTION_UNWINDING, ExceptionRecord, RtlUnwindEx,
    STATUS_UNWIND_CONSOLIDATE,
};
use std::ffi::c_void;
use std::ptr::{addr_of, addr_of_mut};

pub static EXTRA_EXPORTS: &[Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const STATUS_LONGJUMP: u32 = 0x8000_0026;
const UNWIND_MASK: u32 = EXCEPTION_UNWINDING
    | EXCEPTION_EXIT_UNWIND
    | EXCEPTION_TARGET_UNWIND
    | crate::unwind::EXCEPTION_COLLIDED_UNWIND;

/// Decode an FH4 variable-length unsigned integer (`0x180003a41`).
#[inline]
pub unsafe fn read_unsigned(p: &mut *const u8) -> u32 {
    // Do not load bytes preceding the field. The table can begin at
    // the first readable byte of a dynamically registered mapping.
    let cursor = *p;
    let first = cursor.read();
    if first & 1 == 0 {
        *p = cursor.add(1);
        return (first >> 1) as u32;
    }
    let (length, value) = match first & 15 {
        1 | 5 | 9 | 13 => (2, (cursor.cast::<u16>().read_unaligned() >> 2) as u32),
        3 | 11 => {
            let rest = cursor.add(1).cast::<u16>().read_unaligned() as u32;
            (3, (first >> 3) as u32 | rest << 5)
        }
        7 => (4, cursor.cast::<u32>().read_unaligned() >> 4),
        _ => (5, cursor.add(1).cast::<u32>().read_unaligned()),
    };
    *p = cursor.add(length);
    value
}

#[inline]
unsafe fn read_i32(p: &mut *const u8) -> i32 {
    let v = std::ptr::read_unaligned(*p as *const i32);
    *p = (*p).add(4);
    v
}

#[derive(Clone, Copy, Default)]
pub struct FuncInfo4 {
    pub header: u8,
    pub bbt_flags: u32,
    pub disp_unwind_map: i32,
    pub disp_try_block_map: i32,
    pub disp_ip_to_state_map: i32,
    pub disp_frame: u32,
}

impl FuncInfo4 {
    #[inline]
    pub fn is_catch(&self) -> bool {
        (self.header & 0x01) != 0
    }
    #[inline]
    pub fn is_separated(&self) -> bool {
        (self.header & 0x02) != 0
    }
    #[inline]
    pub fn is_ehs(&self) -> bool {
        (self.header & 0x20) != 0
    }
    #[inline]
    pub fn is_noexcept(&self) -> bool {
        (self.header & 0x40) != 0
    }
}

/// `FH4::DecompFuncInfo` (`0x180003a0c`).
pub unsafe fn decomp_func_info(
    pb: *const u8,
    image_base: u64,
    function_begin_rva: u32,
) -> FuncInfo4 {
    let mut fi = FuncInfo4::default();
    if pb.is_null() {
        return fi;
    }
    let header = *pb;
    fi.header = header;
    let mut p = pb.add(1);
    if (header & 0x04) != 0 {
        fi.bbt_flags = read_unsigned(&mut p);
    }
    if (header & 0x08) != 0 {
        fi.disp_unwind_map = read_i32(&mut p);
    }
    if (header & 0x10) != 0 {
        fi.disp_try_block_map = read_i32(&mut p);
    }
    let ip_map_rva = read_i32(&mut p);
    if (header & 0x02) != 0 {
        if ip_map_rva != 0 {
            let mut seg_p = (image_base as isize + ip_map_rva as isize) as *const u8;
            let num_segs = read_unsigned(&mut seg_p);
            for _ in 0..num_segs {
                let seg_begin = std::ptr::read_unaligned(seg_p as *const u32);
                let seg_map = std::ptr::read_unaligned(seg_p.add(4) as *const i32);
                seg_p = seg_p.add(8);
                if seg_begin == function_begin_rva {
                    fi.disp_ip_to_state_map = seg_map;
                    break;
                }
            }
        }
    } else {
        fi.disp_ip_to_state_map = ip_map_rva;
    }
    if (header & 0x01) != 0 {
        fi.disp_frame = read_unsigned(&mut p);
    }
    fi
}

/// `FH4::StateFromIp` (`0x1800038c8`).
pub unsafe fn state_from_ip(fi: &FuncInfo4, dc: &DispatcherContext, ip: u64) -> i32 {
    if fi.disp_ip_to_state_map == 0 || dc.function_entry.is_null() {
        return -1;
    }
    let mut p = (dc.image_base as isize + fi.disp_ip_to_state_map as isize) as *const u8;
    let count = read_unsigned(&mut p);
    if count == 0 {
        return -1;
    }
    let begin_rva = addr_of!((*dc.function_entry).begin_rva).read_unaligned();
    let fn_begin = dc.image_base.wrapping_add(begin_rva as u64);
    let mut cur_off = 0u32;
    let mut prev_state = -1i32;
    for i in 0..count {
        let delta = read_unsigned(&mut p);
        cur_off = cur_off.wrapping_add(delta);
        if ip < fn_begin.wrapping_add(cur_off as u64) {
            return if i == 0 { -1 } else { prev_state };
        }
        let encoded_state = read_unsigned(&mut p);
        prev_state = encoded_state.wrapping_sub(1) as i32;
    }
    prev_state
}

#[derive(Clone, Copy, Default)]
pub struct UnwindEntry4 {
    pub next_offset: u32,
    pub kind: u32,
    pub action: i32,
    pub object: u32,
}

unsafe fn read_unwind_map(
    fi: &FuncInfo4,
    image_base: u64,
    state: i32,
) -> Vec<(usize, UnwindEntry4)> {
    if fi.disp_unwind_map == 0 || state < 0 {
        return Vec::new();
    }
    let mut p = image_base.wrapping_add_signed(fi.disp_unwind_map.into()) as *const u8;
    let count = read_unsigned(&mut p) as usize;
    // The links go backwards. Only decode the prefix through this state,
    // never allocate from the total count supplied by the guest.
    let needed = state as usize + 1;
    if needed > count || crate::kernel32::memory::inaccessible(p as usize, needed, false).is_some() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for _ in 0..needed {
        let start = p as usize;
        let v = read_unsigned(&mut p);
        let next_offset = v >> 2;
        let kind = v & 3;
        let action = if kind != 0 { read_i32(&mut p) } else { 0 };
        let object = if kind == 1 || kind == 2 { read_unsigned(&mut p) } else { 0 };
        out.push((start, UnwindEntry4 {
            next_offset,
            kind,
            action,
            object,
        }));
    }
    out
}

// Wine handler4.c read_unwind_info: the encoded distance is measured in
// bytes from the current entry. A destructor record can span several bytes.
fn previous_state(entries: &[(usize, UnwindEntry4)], state: usize) -> Option<i32> {
    let (start, entry) = *entries.get(state)?;
    let target = start.checked_sub(entry.next_offset as usize)?;
    if target < entries[0].0 {
        return Some(-1);
    }
    if state > 0 && entries[state - 1].0 == target {
        return Some((state - 1) as i32);
    }
    let idx = entries[..state].binary_search_by_key(&target, |item| item.0).ok()?;
    i32::try_from(idx).ok()
}

#[inline]
unsafe fn primary_frame(establisher_frame: u64, fi: &FuncInfo4) -> u64 {
    if fi.is_catch() {
        std::ptr::read_unaligned((establisher_frame + fi.disp_frame as u64) as *const u64)
    } else {
        establisher_frame
    }
}

/// `FrameHandler4::FrameUnwindToState` (`0x180002a94`).
unsafe fn frame_unwind_to_state(
    establisher_frame: u64,
    dc: *mut DispatcherContext,
    fi: &FuncInfo4,
    mut cur_state: i32,
    target_state: i32,
) {
    let image_base = addr_of!((*dc).image_base).read_unaligned();
    let entries = read_unwind_map(fi, image_base, cur_state);
    if entries.is_empty() {
        return;
    }
    let est = primary_frame(establisher_frame, fi);
    super::vcruntime140::inc_uncaught_exceptions();
    while cur_state > target_state && (cur_state as usize) < entries.len() {
        let entry = entries[cur_state as usize].1;
        let Some(prev) = previous_state(&entries, cur_state as usize) else {
            log::warn!("invalid FH4 unwind link at state {cur_state}");
            break;
        };
        cur_state = prev;
        addr_of_mut!((*dc).scope_index).write_unaligned((cur_state + 2) as u32);
        if entry.kind != 0 && entry.action != 0 {
            let fn_va = (image_base as isize + entry.action as isize) as usize;
            match entry.kind {
                1 => {
                    // DtorWithObj: rcx = est + object, rdx = est
                    let obj = est.wrapping_add(entry.object as u64);
                    let _ = crate::call_guest8(fn_va, obj, est, 0, 0, 0, 0, 0, 0);
                }
                2 => {
                    // DtorWithPtrToObj: rcx = *(est + object), rdx = est
                    let obj_ptr = est.wrapping_add(entry.object as u64) as *const u64;
                    let obj = std::ptr::read_unaligned(obj_ptr);
                    let _ = crate::call_guest8(fn_va, obj, est, 0, 0, 0, 0, 0, 0);
                }
                3 => {
                    // RVA funclet: rcx = fn_va, rdx = est
                    let _ = crate::call_guest8(fn_va, fn_va as u64, est, 0, 0, 0, 0, 0, 0);
                }
                _ => {}
            }
        }
    }
    super::vcruntime140::dec_uncaught_exceptions();
}

#[derive(Clone, Copy, Default)]
struct TryBlockMapEntry4 {
    try_low: i32,
    try_high: i32,
    catch_high: i32,
    disp_handler_array: i32,
}

// A successful search transfers control via RtlUnwindEx, without dropping
// Rust locals. Decode the two search tables lazily without owning a buffer.
unsafe fn read_try_blocks(
    fi: &FuncInfo4,
    image_base: u64,
) -> impl Iterator<Item = TryBlockMapEntry4> {
    let mut p = image_base.wrapping_add_signed(fi.disp_try_block_map.into()) as *const u8;
    let count = if fi.disp_try_block_map == 0 { 0 } else { read_unsigned(&mut p) };
    (0..count).map(move |_| {
        let try_low = read_unsigned(&mut p) as i32;
        let try_high = read_unsigned(&mut p) as i32;
        let catch_high = read_unsigned(&mut p) as i32;
        let disp_handler_array = read_i32(&mut p);
        TryBlockMapEntry4 {
            try_low,
            try_high,
            catch_high,
            disp_handler_array,
        }
    })
}

#[derive(Clone, Copy, Default)]
struct HandlerEntry4 {
    adjectives: u32,
    disp_type: i32,
    disp_catch_obj: u32,
    disp_of_handler: i32,
    cont_addr: [u64; 2],
}

unsafe fn read_handlers(
    disp_handler_array: i32,
    image_base: u64,
    fn_begin_rva: u32,
) -> impl Iterator<Item = Option<HandlerEntry4>> {
    let mut p = image_base.wrapping_add_signed(disp_handler_array.into()) as *const u8;
    let count = if disp_handler_array == 0 { 0 } else { read_unsigned(&mut p) };
    (0..count).map(move |_| {
        let header = *p;
        // handler4.c read_catchblock_info rejects reserved bits and the
        // unsupported three-continuation tag. The next record's position
        // is unknowable in either case, so the search must stop here.
        if header & 0xc0 != 0 || header & 0x30 == 0x30 {
            return None;
        }
        p = p.add(1);
        let adjectives = if (header & 0x01) != 0 {
            read_unsigned(&mut p)
        } else {
            0
        };
        let disp_type = if (header & 0x02) != 0 {
            read_i32(&mut p)
        } else {
            0
        };
        let disp_catch_obj = if (header & 0x04) != 0 {
            read_unsigned(&mut p)
        } else {
            0
        };
        let disp_of_handler = read_i32(&mut p);
        let mut cont_addr = [0u64; 2];
        let cont_type = (header & 0x30) >> 4;
        let is_rva = (header & 0x08) != 0;
        if is_rva {
            if cont_type == 1 {
                cont_addr[0] = read_i32(&mut p) as i64 as u64;
            } else if cont_type == 2 {
                cont_addr[0] = read_i32(&mut p) as i64 as u64;
                cont_addr[1] = read_i32(&mut p) as i64 as u64;
            }
        } else if cont_type == 1 {
            cont_addr[0] = (fn_begin_rva.wrapping_add(read_unsigned(&mut p))) as u64;
        } else if cont_type == 2 {
            cont_addr[0] = (fn_begin_rva.wrapping_add(read_unsigned(&mut p))) as u64;
            cont_addr[1] = (fn_begin_rva.wrapping_add(read_unsigned(&mut p))) as u64;
        }
        Some(HandlerEntry4 {
            adjectives,
            disp_type,
            disp_catch_obj,
            disp_of_handler,
            cont_addr,
        })
    })
}

std::thread_local! {
    /// FH4's per-thread state override (`0x180003448`; -2 = none). The catch-block frame sets
    /// it for the next FH4 frame, the catch's parent, whose ControlPc is still the in-try call
    /// site: catchHigh while a throw from the catch block is dispatched (the same try must
    /// not catch it), tryLow while one unwinds (the try's objects are already destroyed).
    /// Consumed by the next FH4 frame; reset after every `__CxxFrameHandler4` call.
    static STATE_OVERRIDE: std::cell::Cell<i32> = const { std::cell::Cell::new(-2) };
}

pub(super) fn take_catch_state() -> Option<i32> {
    match STATE_OVERRIDE.with(|s| s.replace(-2)) {
        -2 => None,
        s => Some(s),
    }
}

/// The frame's current state (`FrameUnwindToState` / `FindHandler` prologue):
/// `DispatcherContext::ScopeIndex` (collided unwind), else the override, else ControlPc.
unsafe fn current_state(fi: &FuncInfo4, dc: &DispatcherContext) -> i32 {
    if dc.scope_index != 0 {
        return dc.scope_index.wrapping_sub(2) as i32;
    }
    take_catch_state().unwrap_or_else(|| state_from_ip(fi, dc, dc.control_pc))
}

/// `__CxxCallCatchBlock`'s own frame around the catch funclet (its `__try` / `__except
/// (ExFilterRethrow)` / `__finally`, scope table of `0x180002600`), as an
/// [`crate::unwind::EhHostFrame`].
#[repr(C)]
struct CatchFrame {
    /// The caught exception.
    this_exc: *mut ExceptionRecord,
    try_low: i32,
    catch_high: i32,
    /// The catch block rethrew the caught exception (its object stays alive).
    rethrow: bool,
    registration: *mut c_void,
}

unsafe extern "win64" fn catch_frame_handler(
    rec: *mut ExceptionRecord,
    _frame: u64,
    _ctx: *mut Context,
    dc: *mut DispatcherContext,
) -> u32 {
    // The handler data is our native CatchFrame, while the record can have
    // originated from an unaligned guest registration.
    let f = &mut *addr_of!((*dc).handler_data).read_unaligned().cast::<CatchFrame>();
    if (addr_of!((*rec).flags).read_unaligned() & UNWIND_MASK) != 0 {
        // `__finally` (`0x1800048f7`): an exception leaves the catch block.
        __CxxUnregisterExceptionObject(f.registration, i32::from(f.rethrow));
        STATE_OVERRIDE.with(|s| s.set(f.try_low));
        return 1;
    }
    // `__except (ExFilterRethrow)` (`0x1800048c8` -> `0x1800029e0`).
    if let Some([_, object, info, _]) = exception_args(rec).filter(|_| !f.this_exc.is_null()) {
        let original = f.this_exc;
        let count = addr_of!((*original).number_parameters).read_unaligned().min(15);
        let args = addr_of!((*original).information).cast::<u64>();
        if count >= 2 && object == args.add(1).read_unaligned() {
            f.rethrow = true;
        }
        if info == 0 {
            // `throw;`: the filter executes the handler, which re-raises the caught
            // exception (`RaiseException(code, flags, n, params)` of it) from this frame.
            // Same effect here: the dispatch continues past this frame with that record.
            f.rethrow = true;
            addr_of_mut!((*rec).code).write_unaligned(addr_of!((*original).code).read_unaligned());
            let flags = addr_of!((*original).flags).read_unaligned() & EXCEPTION_NONCONTINUABLE;
            addr_of_mut!((*rec).flags).write_unaligned(flags);
            addr_of_mut!((*rec).number_parameters).write_unaligned(count);
            std::ptr::copy(
                args.cast::<u8>(),
                addr_of_mut!((*rec).information).cast::<u8>(),
                count as usize * size_of::<u64>(),
            );
        }
    }
    STATE_OVERRIDE.with(|s| s.set(f.catch_high));
    1
}

/// Consolidate callback (`__CxxCallCatchBlock`, `0x180002600`) invoked by `RtlUnwindEx`
/// for `STATUS_UNWIND_CONSOLIDATE`.
unsafe extern "win64" fn call_catch_block4(rec: *mut ExceptionRecord) -> u64 {
    let r = rec.read_unaligned();
    let est_ptr = r.information[1] as *const u64;
    let est = if est_ptr.is_null() { 0 } else { std::ptr::read_unaligned(est_ptr) };
    let handler_va = r.information[2] as usize;
    let cont_addr0 = r.information[5];
    let orig_rec = r.information[6] as *mut ExceptionRecord;
    let cont_addr1 = r.information[9];

    // Our consolidate record carries the original CONTEXT in slot four.
    let ret = invoke_catch(
        orig_rec,
        r.information[4] as *mut Context,
        handler_va,
        est,
        r.information[3] as i32,
        r.information[11] as i32,
    );
    match ret {
        0 => cont_addr0,
        1 => cont_addr1,
        other => other,
    }
}

/// FH3 and FH4 use the same x64 catch funclet call and registration
/// lifetime. Their metadata and continuation address encodings differ.
pub(super) unsafe fn invoke_catch(
    orig_rec: *mut ExceptionRecord,
    context: *mut Context,
    handler_va: usize,
    est: u64,
    try_low: i32,
    catch_high: i32,
) -> u64 {
    // A nested catch can retain the same object, so both exit paths must
    // unlink before deciding whether its destructor should run.
    let mut pointers = [orig_rec.cast(), context.cast::<c_void>()];
    let mut storage = std::mem::MaybeUninit::<CxxFrameInfo>::uninit();
    let registration = storage.as_mut_ptr().cast();
    if __CxxRegisterExceptionObject(pointers.as_mut_ptr().cast(), registration) == 0 {
        log::error!("cannot register C++ catch frame");
        super::vcruntime140::__std_terminate();
    }

    let mut cf = CatchFrame {
        this_exc: orig_rec,
        try_low,
        catch_high,
        rethrow: false,
        registration,
    };
    let mut hf = crate::unwind::EhHostFrame::new(catch_frame_handler, &mut cf as *mut CatchFrame as *mut c_void);
    let ret = {
        let _frame = hf.push();
        crate::call_guest8_seh(handler_va, handler_va as u64, est, 0x100, 0, 0, 0, 0, 0)
    };

    __CxxUnregisterExceptionObject(registration, 0);
    STATE_OVERRIDE.with(|s| s.set(-2));
    ret
}

// Preserve the return register across both debugger notification labels.
// @exports __NLG_Dispatch2 __NLG_Return2
pub use super::vcruntime140::{__NLG_Dispatch2, __NLG_Return2};

/// Both x64 frame handlers transfer control through a consolidate record.
/// Use the same context-capturing ABI shim as RtlUnwindEx.
pub(super) unsafe fn unwind_to_catch(
    frame: u64,
    pc: u64,
    record: *mut ExceptionRecord,
    context: *mut Context,
    history: *mut c_void,
) -> ! {
    #[cfg(target_arch = "x86_64")]
    {
        type RtlUnwindExFn = unsafe extern "win64" fn(
            u64, u64, *mut ExceptionRecord, u64, *mut Context, *mut c_void,
        );
        let unwind: RtlUnwindExFn = std::mem::transmute(RtlUnwindEx as *const ());
        unwind(frame, pc, record, 0, context, history);
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = RtlUnwindEx(frame, pc, record as u64, 0, context as u64, history as u64);
    }
    unreachable!("RtlUnwindEx returned");
}

pub unsafe extern "win64" fn __CxxFrameHandler4(
    exc_record: *mut ExceptionRecord,
    establisher_frame: u64,
    context_record: *mut Context,
    dispatcher_context: *mut DispatcherContext,
) -> u32 {
    // `0x180002354`: the state override never outlives one frame handler call.
    let r = frame_handler4(exc_record, establisher_frame, context_record, dispatcher_context);
    STATE_OVERRIDE.with(|s| s.set(-2));
    r
}

/// `__InternalCxxFrameHandler` (`0x1800020c8`).
unsafe fn frame_handler4(
    exc_record: *mut ExceptionRecord,
    establisher_frame: u64,
    context_record: *mut Context,
    dispatcher_context: *mut DispatcherContext,
) -> u32 {
    if exc_record.is_null() || dispatcher_context.is_null() {
        return 1;
    }
    let dc = &dispatcher_context.read_unaligned();
    super::vcruntime140::set_handler_bases(dc.image_base, exc_record);
    let code = addr_of!((*exc_record).code).read_unaligned();
    let flags = addr_of!((*exc_record).flags).read_unaligned();
    let handler_data = dc.handler_data as *const i32;
    if handler_data.is_null() {
        return 1;
    }
    let fi_rva = std::ptr::read_unaligned(handler_data);
    let fi_ptr = (dc.image_base as isize + fi_rva as isize) as *const u8;
    let fn_begin_rva = if dc.function_entry.is_null() {
        0
    } else {
        addr_of!((*dc.function_entry).begin_rva).read_unaligned()
    };
    let fi = decomp_func_info(fi_ptr, dc.image_base, fn_begin_rva);
    // /EHs protects against C++ exceptions only. Skip an ordinary SEH
    // unwind as well as its search. Consolidation and longjmp still have
    // to reach the compiler's cleanup records (Wine handler4.c).
    if fi.is_ehs() && !matches!(code, CXX_EXCEPTION | STATUS_UNWIND_CONSOLIDATE | STATUS_LONGJUMP) {
        return 1;
    }

    // Unwind pass (`(rec.flags & 0x66) != 0`).
    if (flags & UNWIND_MASK) != 0 {
        if fi.disp_unwind_map == 0 {
            return 1;
        }
        let cur_state = current_state(&fi, dc);
        let target_state = if (flags & EXCEPTION_TARGET_UNWIND) != 0 {
            if code == STATUS_UNWIND_CONSOLIDATE {
                addr_of!((*exc_record).information[3]).read_unaligned() as i32
            } else if code == STATUS_LONGJUMP {
                state_from_ip(&fi, dc, dc.target_ip)
            } else {
                return 1;
            }
        } else {
            -1
        };
        if cur_state >= 0 && cur_state > target_state {
            frame_unwind_to_state(
                establisher_frame, dispatcher_context, &fi, cur_state, target_state,
            );
        }
        return 1;
    }

    // Exception search pass.
    let cur_state = current_state(&fi, dc);
    let try_blocks = read_try_blocks(&fi, dc.image_base);
    let est = primary_frame(establisher_frame, &fi);

    let active = ResolvedThrow::resolve(exc_record);
    for tb in try_blocks {
        if cur_state < tb.try_low || cur_state > tb.try_high {
            continue;
        }
        let handlers = read_handlers(tb.disp_handler_array, dc.image_base, fn_begin_rva);
        for h in handlers {
            let Some(h) = h else {
                log::warn!("unsupported FH4 catch header");
                return 1;
            };
            let matched = if let Some(thrown) = active {
                let Ok(offset) = i32::try_from(h.disp_catch_obj) else { continue };
                let handler = crate::ucrt::cxx::HandlerType {
                    flags: h.adjectives,
                    descriptor: h.disp_type,
                    offset,
                    handler: h.disp_of_handler,
                    frame: 0,
                };
                match thrown.prepare_catch(handler, dc.image_base as usize, est as usize) {
                    Ok(true) => Some(thrown.record),
                    Ok(false) => None,
                    Err(_) => {
                        log::warn!("invalid C++ catch metadata in FH4 handler");
                        return 1;
                    }
                }
            } else if code != CXX_EXCEPTION && !fi.is_ehs() && h.disp_type == 0 {
                Some(exc_record.cast_const())
            } else {
                None
            };

            if let Some(active_rec) = matched {
                let handler_va = (dc.image_base as isize + h.disp_of_handler as isize) as u64;
                let cont0 = if h.cont_addr[0] != 0 {
                    dc.image_base.wrapping_add(h.cont_addr[0])
                } else {
                    0
                };
                let cont1 = if h.cont_addr[1] != 0 {
                    dc.image_base.wrapping_add(h.cont_addr[1])
                } else {
                    0
                };
                let mut est_cell = est;
                let mut cons = ExceptionRecord {
                    code: STATUS_UNWIND_CONSOLIDATE,
                    flags: EXCEPTION_NONCONTINUABLE,
                    record: std::ptr::null_mut(),
                    address: std::ptr::null_mut(),
                    number_parameters: 15,
                    _pad: 0,
                    information: [
                        call_catch_block4 as *const () as usize as u64,
                        &mut est_cell as *mut u64 as u64,
                        handler_va,
                        tb.try_low as u64,
                        context_record as u64,
                        cont0,
                        active_rec as u64,
                        0,
                        0x1993_0520,
                        cont1,
                        dispatcher_context as u64,
                        tb.catch_high as u64,
                        0,
                        0,
                        0,
                    ],
                };
                unwind_to_catch(
                    establisher_frame, dc.control_pc, &mut cons, dc.context_record, dc.history_table,
                );
            }
        }
    }

    if fi.is_noexcept() && !fi.is_catch() && code == CXX_EXCEPTION {
        super::vcruntime140::__std_terminate();
    }

    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::vcruntime140::{
        __current_exception, __current_exception_context, _IsExceptionObjectToBeDestroyed,
    };
    use std::ptr;

    thread_local! {
        static SEEN: std::cell::Cell<[u64; 3]> = const { std::cell::Cell::new([0; 3]) };
    }

    #[test]
    fn fh4_integer_widths_preserve_the_first_and_last_values_and_cursor() {
        let cases: &[(&[u8], u32)] = &[
            (&[0], 0),
            (&[0xfe], 127),
            (&[1, 2], 128),
            (&[0xfd, 0xff], 16_383),
            (&[3, 0, 2], 16_384),
            (&[0xfb, 0xff, 0xff], 2_097_151),
            (&[7, 0, 0, 2], 2_097_152),
            (&[0xf7, 0xff, 0xff, 0xff], 268_435_455),
            (&[0x0f, 0, 0, 0, 0x10], 268_435_456),
            (&[0xff; 5], u32::MAX),
        ];
        for &(bytes, expected) in cases {
            let mut cursor = bytes.as_ptr();
            assert_eq!(unsafe { read_unsigned(&mut cursor) }, expected);
            assert_eq!(cursor, bytes.as_ptr_range().end);
        }
    }

    #[test]
    fn fh4_reads_odd_dispatch_and_pdata_and_writes_back_the_unwind_state() {
        use super::super::vcruntime140::{
            _GetImageBase, _GetThrowImageBase, _SetImageBase, _SetThrowImageBase,
        };
        #[repr(align(16))]
        struct Slot<const N: usize>([u8; N]);
        unsafe {
            let mut rec_bytes = Slot([0; size_of::<ExceptionRecord>() + 1]);
            let mut dc_bytes = Slot([0; size_of::<DispatcherContext>() + 1]);
            let mut image = Slot([0; 64]);
            let rec = rec_bytes.0.as_mut_ptr().add(1).cast::<ExceptionRecord>();
            let dc = dc_bytes.0.as_mut_ptr().add(1).cast::<DispatcherContext>();
            let base = image.0.as_mut_ptr().add(1);
            // Handler RVA, FuncInfo with an unwind map, one state-zero marker,
            // one IP range starting at offset 0, and an odd RUNTIME_FUNCTION.
            base.cast::<i32>().write_unaligned(8);
            base.add(8).write(8);
            base.add(9).cast::<[i32; 2]>().write_unaligned([20, 32]);
            base.add(20).cast::<[u8; 2]>().write([2, 8]);
            base.add(32).cast::<[u8; 3]>().write([2, 0, 2]);
            base.add(40).cast::<[u32; 3]>().write_unaligned([56, 60, 0]);
            addr_of_mut!((*dc).image_base).write_unaligned(base as u64);
            addr_of_mut!((*dc).control_pc).write_unaligned(base.add(57) as u64);
            addr_of_mut!((*dc).handler_data).write_unaligned(base.cast());
            addr_of_mut!((*dc).function_entry).write_unaligned(base.add(40).cast());
            addr_of_mut!((*rec).flags).write_unaligned(EXCEPTION_UNWINDING);
            let saved = (_GetImageBase(), _GetThrowImageBase());
            let result = __CxxFrameHandler4(rec, 0, ptr::null_mut(), dc);
            let asynchronous = addr_of!((*dc).scope_index).read_unaligned();
            base.add(8).write(0x28); // same one-marker unwind, now /EHs
            addr_of_mut!((*dc).scope_index).write_unaligned(0);
            __CxxFrameHandler4(rec, 0, ptr::null_mut(), dc);
            let synchronous = addr_of!((*dc).scope_index).read_unaligned();
            addr_of_mut!((*rec).code).write_unaligned(CXX_EXCEPTION);
            __CxxFrameHandler4(rec, 0, ptr::null_mut(), dc);
            _SetImageBase(saved.0);
            _SetThrowImageBase(saved.1);
            assert_eq!(result, 1);
            assert_eq!((asynchronous, synchronous), (1, 0));
            assert_eq!(addr_of!((*dc).scope_index).read_unaligned(), 1);
        }
    }

    #[test]
    fn unwind_links_count_encoded_bytes_and_may_skip_entries() {
        unsafe {
            // State zero is a one-byte marker. States one and two have
            // five-byte cleanup entries, and state three links back to one.
            let mut map = [
                0u8, 0, 0, 0, 8, 8, 14, 24, 0, 0, 0, 46, 32, 0, 0, 0, 86, 40, 0, 0, 0,
            ];
            let fi = FuncInfo4 { disp_unwind_map: 4, ..Default::default() };
            let mut dc: DispatcherContext = std::mem::zeroed();
            dc.image_base = map.as_ptr() as u64;
            let _guard = crate::tests::install_test_guest_dispatcher(Some(
                |target, code, frame, _, _, _, _, _, _| {
                    assert_eq!(target, code);
                    assert!(super::super::vcruntime140::__uncaught_exceptions() > 0);
                    let [count, _, last] = SEEN.get();
                    SEEN.set([count + 1, last, target - frame]);
                    0
                },
            ));
            let old = super::super::vcruntime140::__uncaught_exceptions();
            for (state, first) in [(2, 32), (3, 40)] {
                SEEN.set([0; 3]);
                frame_unwind_to_state(dc.image_base, &mut dc, &fi, state, 0);
                assert_eq!(SEEN.get(), [2, first, 24]);
                assert_eq!(dc.scope_index, 2);
                assert_eq!(super::super::vcruntime140::__uncaught_exceptions(), old);
            }
            map[11] = 38; // A four-byte link lands inside the prior handler RVA.
            let entries = read_unwind_map(&fi, map.as_ptr() as u64, 2);
            assert_eq!(entries.len(), 3);
            assert_eq!(previous_state(&entries, 0), Some(-1));
            assert_eq!(previous_state(&entries, 2), None);
            assert!(read_unwind_map(&fi, map.as_ptr() as u64, 4).is_empty());
        }
    }

    #[test]
    fn fh4_rejects_unknown_catch_encodings_and_only_reads_the_active_unwind_prefix() {
        unsafe {
            for header in [0x30, 0x38, 0x40, 0x80, 0xff] {
                let map = [0u8, 2, header];
                assert!(matches!(read_handlers(1, map.as_ptr() as u64, 0).next(), Some(None)));
            }
            let fi = FuncInfo4 { disp_unwind_map: 1, ..Default::default() };
            let map = [0u8, 0xff, 0xff, 0xff, 0xff, 0xff, 8];
            let prefix = read_unwind_map(&fi, map.as_ptr() as u64, 0);
            assert_eq!(prefix.len(), 1);
            assert_eq!(previous_state(&prefix, 0), Some(-1));
        }
    }

    unsafe extern "win64" fn catch_funclet(
        _: u64, object: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
    ) -> u64 {
        SEEN.set([
            __current_exception().read_unaligned() as u64,
            __current_exception_context().read_unaligned() as u64,
            _IsExceptionObjectToBeDestroyed(object as *const c_void) as u64,
        ]);
        1 // second continuation address
    }

    #[test]
    fn catch_funclet_sees_registered_record_context_and_object_lifetime() {
        unsafe {
            let _guard = crate::tests::install_test_guest_dispatcher(None);
            let callback = catch_funclet as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let previous = __current_exception().read_unaligned();
            let previous_context = __current_exception_context().read_unaligned();
            let mut object = 12u64;
            let object_addr = addr_of_mut!(object) as u64;
            let mut original: ExceptionRecord = std::mem::zeroed();
            original.code = CXX_EXCEPTION;
            original.number_parameters = 4;
            original.information[0] = 0x1993_0520;
            original.information[1] = object_addr;
            let mut context = Context::zeroed();
            let mut consolidate: ExceptionRecord = std::mem::zeroed();
            consolidate.code = STATUS_UNWIND_CONSOLIDATE;
            consolidate.number_parameters = 15;
            consolidate.information[1] = addr_of!(object_addr) as u64;
            consolidate.information[2] = callback as u64;
            consolidate.information[4] = addr_of_mut!(context) as u64;
            consolidate.information[5] = 0x11;
            consolidate.information[6] = addr_of_mut!(original) as u64;
            consolidate.information[9] = 0x22;
            assert_eq!(call_catch_block4(&mut consolidate), 0x22);
            assert_eq!(SEEN.get(), [addr_of!(original) as u64, addr_of!(context) as u64, 0]);
            assert_eq!(__current_exception().read_unaligned(), previous);
            assert_eq!(__current_exception_context().read_unaligned(), previous_context);
            assert_eq!(_IsExceptionObjectToBeDestroyed(object_addr as *const c_void), 1);
        }
    }

    #[test]
    fn catch_rethrow_restores_the_active_record_then_unlinks_on_unwind() {
        unsafe {
            let previous = __current_exception().read_unaligned();
            let previous_context = __current_exception_context().read_unaligned();
            let mut original: ExceptionRecord = std::mem::zeroed();
            original.code = CXX_EXCEPTION;
            original.flags = EXCEPTION_NONCONTINUABLE;
            original.number_parameters = 4;
            original.information[..4].copy_from_slice(&[0x1993_0520, 0x12, 0x34, 0x56]);
            let mut storage = std::mem::MaybeUninit::<CxxFrameInfo>::uninit();
            let registration = storage.as_mut_ptr().cast();
            let mut pointers = [addr_of_mut!(original).cast::<c_void>(), ptr::null_mut()];
            assert_eq!(__CxxRegisterExceptionObject(pointers.as_mut_ptr().cast(), registration), 1);
            let mut cf = CatchFrame {
                this_exc: &mut original,
                try_low: 1,
                catch_high: 4,
                rethrow: false,
                registration,
            };
            let mut dc: DispatcherContext = std::mem::zeroed();
            dc.handler_data = addr_of_mut!(cf).cast();
            let mut incoming: ExceptionRecord = std::mem::zeroed();
            incoming.code = CXX_EXCEPTION;
            incoming.number_parameters = 4;
            incoming.information[0] = 0x1993_0520;
            assert_eq!(catch_frame_handler(&mut incoming, 0, ptr::null_mut(), &mut dc), 1);
            assert!(cf.rethrow);
            assert_eq!(incoming.information[..4], original.information[..4]);
            assert_eq!(incoming.flags, EXCEPTION_NONCONTINUABLE);
            assert_eq!(STATE_OVERRIDE.get(), 4);
            incoming.flags = EXCEPTION_UNWINDING;
            assert_eq!(catch_frame_handler(&mut incoming, 0, ptr::null_mut(), &mut dc), 1);
            assert_eq!(STATE_OVERRIDE.replace(-2), 1);
            assert_eq!(__current_exception().read_unaligned(), previous);
            assert_eq!(__current_exception_context().read_unaligned(), previous_context);
            assert_eq!(_IsExceptionObjectToBeDestroyed(0x12 as *const c_void), 1);
        }
    }
}
