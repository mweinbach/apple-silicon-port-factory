//! Process-local touch and pen frames. The x64 layouts and message
//! contracts follow the Windows SDK winuser.h, Wine 12.0-rc2 include/
//! winuser.h and dlls/user32/input.c (1993 Bob Amstadt, David Metcalfe,
//! 1995 Thomas Sandford, 1996 Albrecht Kleine and Frans van Dorsselaer,
//! 1997 David Faure and Marcus Meissner, 1998 Morten Welinder, Ulrich
//! Weigand and Turchanov Sergey, 2000-2002 Alexandre Julliard, 2001
//! Eric Pouech, 2019 Micah N Gorrell for CodeWeavers).
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! All samples come from this guest process. Nothing opens a native
//! device or synthesizes host events. Each WM_POINTER* carries its own
//! non-coalesced immutable frame into the receiving thread's queue.

use super::pointer::{himetric, next_frame, PointerInfo};
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{e, guest, make_long, message, misc, tick_ms, window, MSG, POINT, RECT};
use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

pub(in crate::user32) mod capture;
mod config;
mod devices;
mod injection;
mod legacy;
pub(crate) use legacy::{inject_gesture_packet, send_gesture, send_touch_frame};
mod proximity;
mod touchpad;

pub use config::RegisterTouchHitTestingWindow;
pub use legacy::GetGestureExtraArgs;
pub use proximity::{EvaluateProximityToRect, PackTouchHitTestingProximityEvaluation};

pub use config::{
    GetGestureConfig, IsTouchWindow, RegisterTouchWindow, SetGestureConfig, UnregisterTouchWindow,
};
pub(super) use devices::is_pointer_source;
pub(crate) fn is_touch_or_pen_source(handle: usize) -> bool {
    injection::source(handle).is_some()
}
pub use devices::{
    GetPointerDeviceProperties, GetPointerDevices, GetRawPointerDeviceData,
    RegisterPointerDeviceNotifications,
};
pub(in crate::user32) use injection::display_changed;
pub use injection::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, InitializeTouchInjection,
    InjectSyntheticPointerInput, InjectTouchInput,
};
pub(in crate::user32) use legacy::{broadcast_touch, def_message, forward_touch, retract_touch};
pub use legacy::{
    CloseGestureInfoHandle, CloseTouchInputHandle, GetGestureInfo, GetTouchInputInfo,
};

pub(in crate::user32) fn forget_thread(tid: u32) {
    capture::forget_thread(tid);
    legacy::forget_thread(tid);
    crate::misc::win32u::container453::on_thread_exit(tid);
    crate::misc::win32u::ptp298::forget_downlevel_thread(tid);
}

const INVALID: u32 = err::ERROR_INVALID_PARAMETER;
const NO_DATA: u32 = 232;
const PT_POINTER: u32 = 1;
const PT_TOUCH: u32 = 2;
const PT_PEN: u32 = 3;
const PT_TOUCHPAD: u32 = 5;
const NEW: u32 = 1;
const IN_RANGE: u32 = 2;
const IN_CONTACT: u32 = 4;
const FIRST_BUTTON: u32 = 0x10;
const PRIMARY: u32 = 0x2000;
const CONFIDENCE: u32 = 0x4000;
const CANCELED: u32 = 0x8000;
const DOWN: u32 = 0x10000;
const UPDATE: u32 = 0x20000;
const UP: u32 = 0x40000;
pub(in crate::user32) const POINTER_FLAG_CAPTURECHANGED: u32 = 0x0020_0000;
const WM_GESTURE: u32 = 0x0119;
pub(in crate::user32) const WM_TOUCH: u32 = 0x0240;
const WM_POINTERUPDATE: u32 = 0x0245;
const WM_POINTERDOWN: u32 = 0x0246;
const WM_POINTERUP: u32 = 0x0247;
const WM_POINTERENTER: u32 = 0x0249;
const WM_POINTERLEAVE: u32 = 0x024a;
pub(in crate::user32) const WM_POINTERCAPTURECHANGED: u32 = 0x024C;

fn fail(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

pub(in crate::user32) fn forget(hwnd: usize) {
    // Serialize against frame publication first. A pending frame must not
    // publish new WM_TOUCH handles after the legacy packet map is purged.
    injection::forget(hwnd);
    devices::forget(hwnd);
    config::forget(hwnd);
    legacy::forget(hwnd);
    crate::misc::win32u::ptp298::on_window_destroyed(hwnd);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Touch {
    pointer: PointerInfo,
    flags: u32,
    mask: u32,
    area: RECT,
    raw: RECT,
    orientation: u32,
    pressure: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Pen {
    pointer: PointerInfo,
    flags: u32,
    mask: u32,
    pressure: u32,
    rotation: u32,
    x_tilt: i32,
    y_tilt: i32,
}

const _: () = assert!(size_of::<Touch>() == 144 && size_of::<Pen>() == 120);

#[derive(Clone, Copy)]
enum Contact {
    Touch(Touch),
    Pen(Pen),
}

impl Contact {
    fn pointer(&self) -> &PointerInfo {
        match self {
            Self::Touch(v) => &v.pointer,
            Self::Pen(v) => &v.pointer,
        }
    }

    fn pointer_mut(&mut self) -> &mut PointerInfo {
        match self {
            Self::Touch(v) => &mut v.pointer,
            Self::Pen(v) => &mut v.pointer,
        }
    }

    unsafe fn write(&self, kind: u32, extra_flags: u32, out: *mut u8) {
        match (self, kind) {
            (Self::Touch(v), PT_TOUCH | PT_TOUCHPAD) => {
                let mut copy = *v;
                copy.pointer.flags |= extra_flags;
                out.cast::<Touch>().write_unaligned(copy);
            }
            (Self::Pen(v), PT_PEN) => {
                let mut copy = *v;
                copy.pointer.flags |= extra_flags;
                out.cast::<Pen>().write_unaligned(copy);
            }
            _ => {
                let mut copy = *self.pointer();
                copy.flags |= extra_flags;
                out.cast::<PointerInfo>().write_unaligned(copy);
            }
        }
    }
}

pub(crate) fn qpc_now() -> u64 {
    let mut qpc = 0i64;
    unsafe {
        crate::kernel32::time::QueryPerformanceCounter(&mut qpc);
    }
    qpc.max(0) as u64
}

pub(crate) struct Frame {
    target: usize,
    contacts: Vec<Contact>,
    /// Per-contact dynamic `POINTER_FLAGS` ORed into `PointerInfo.flags` on read
    /// (e.g., `POINTER_FLAG_CAPTURECHANGED` without breaking `Arc<Frame>` immutability).
    extra_flags: Vec<AtomicU32>,
    /// Per-contact `POINTER_INFO.frameId` of the contact's `DOWN` frame
    /// (`CPointerCaptureData+0x18`), or `0` for hover-only contacts.
    down_frame_ids: Vec<u32>,
    /// Optional live identity token for synthetic HID sources (e.g. `PT_TOUCHPAD`),
    /// so device teardown revokes frame-backed downlevel authority immediately.
    // A disable/enable cycle must not revive an earlier delivery.
    touchpad_grant: Option<(Weak<()>, Weak<()>)>,
    /// Real QPC timestamp captured when guest touch/pen frame processing begins
    /// (`TELEMETRY_POINTER_FRAME_TIMES.InputProcessorStartQPC`, `+0x18`).
    input_processor_start_qpc: u64,
    /// Real QPC timestamp captured when `WM_POINTER*` messages are generated
    /// and committed (`TELEMETRY_POINTER_FRAME_TIMES.GenerateMessagesQPC`, `+0x30`).
    generate_messages_qpc: AtomicU64,
    /// Real QPC timestamp captured when the owning thread retrieves a message
    /// for this frame (`TELEMETRY_POINTER_FRAME_TIMES.AppInputRetrieveQPC`, `+0x38`).
    app_input_retrieve_qpc: AtomicU64,
}

impl Frame {
    fn new(
        target: usize,
        contacts: Vec<Contact>,
        down_frame_ids: Vec<u32>,
        input_processor_start_qpc: u64,
    ) -> Self {
        Self::new_with_source_live(target, contacts, down_frame_ids, input_processor_start_qpc, None)
    }

    fn new_with_source_live(
        target: usize,
        contacts: Vec<Contact>,
        down_frame_ids: Vec<u32>,
        input_processor_start_qpc: u64,
        touchpad_grant: Option<(Weak<()>, Weak<()>)>,
    ) -> Self {
        debug_assert_eq!(contacts.len(), down_frame_ids.len());
        let extra_flags = (0..contacts.len()).map(|_| AtomicU32::new(0)).collect();
        Self {
            target,
            contacts,
            extra_flags,
            down_frame_ids,
            touchpad_grant,
            input_processor_start_qpc,
            generate_messages_qpc: AtomicU64::new(0),
            app_input_retrieve_qpc: AtomicU64::new(0),
        }
    }

    pub(super) fn note_messages_generated(&self, qpc: u64) {
        self.generate_messages_qpc.store(qpc, Ordering::Release);
    }

    fn note_app_retrieved(&self, qpc: u64) {
        self.app_input_retrieve_qpc.store(qpc, Ordering::Release);
    }

    pub(in crate::user32) fn source(&self) -> [u32; 2] {
        // IMDT_TOUCH (4) / IMDT_PEN (8) / IMDT_TOUCHPAD (16) and IMO_INJECTED (2).
        let device = match self.contacts[0].pointer().kind {
            PT_PEN => 8,
            PT_TOUCHPAD => 16,
            _ => 4,
        };
        [device, 2]
    }

    pub(crate) fn target(&self) -> usize {
        self.target
    }

    pub(crate) fn frame_id(&self, id: u32) -> u32 {
        self.find(id).map_or(0, |c| c.pointer().frame)
    }

    pub(crate) fn down_frame_id(&self, id: u32) -> u32 {
        self.find_index(id)
            .and_then(|idx| self.down_frame_ids.get(idx).copied())
            .unwrap_or(0)
    }

    pub(crate) fn contact_flags(&self, id: u32) -> u32 {
        self.find_index(id).map_or(0, |idx| {
            self.contacts[idx].pointer().flags | self.extra_flags[idx].load(Ordering::Acquire)
        })
    }

    pub(crate) fn set_contact_flag(&self, id: u32, flag: u32) -> bool {
        let Some(idx) = self.find_index(id) else {
            return false;
        };
        self.extra_flags[idx].fetch_or(flag, Ordering::AcqRel);
        true
    }

    fn find_index(&self, id: u32) -> Option<usize> {
        self.contacts
            .iter()
            .position(|sample| sample.pointer().id == id)
    }

    fn find(&self, id: u32) -> Option<&Contact> {
        self.find_index(id).map(|idx| &self.contacts[idx])
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Frame>>> = const { RefCell::new(None) };
}

pub(in crate::user32) fn accept(frame: Option<Arc<Frame>>) {
    if let Some(ref current_frame) = frame {
        current_frame.note_app_retrieved(qpc_now());
    }
    CURRENT.with(|current| *current.borrow_mut() = frame);
}

pub(in crate::user32) fn with_frame<R>(frame: Arc<Frame>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Arc<Frame>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.replace(self.0.take());
        }
    }
    frame.note_app_retrieved(qpc_now());
    let _restore = Restore(CURRENT.replace(Some(frame)));
    f()
}

fn current(id: u32) -> Result<Arc<Frame>, u32> {
    let frame = CURRENT
        .with(|current| current.borrow().clone())
        .ok_or(INVALID)?;
    if frame.find(id).is_none() {
        return Err(INVALID);
    }
    let w = window::get(frame.target).ok_or(NO_DATA)?;
    let tid = crate::teb::thread_id();
    if w.tid != tid && !crate::misc::win32u::delegate316::holds_frame(tid, &w, &frame) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(frame)
}

/// SkipPointerFrameMessages operates on the last retrieved frame, including
/// siblings with different pointer IDs. The caller may still read its history.
pub(crate) fn discard_pointer_frame(id: u32) -> BOOL {
    let frame = match current(id) {
        Ok(frame) => frame,
        Err(code) => return fail(code),
    };
    if frame.contacts.len() > 1 {
        message::current_queue().discard_pointer_frame(&frame);
    }
    TRUE
}

/// Returns `(target_hwnd, source_handle, pointer_kind, pointer_flags, pixel_point)`
/// for an exact 32-bit `pointer_id` in the calling thread's current pointer frame.
pub(crate) fn current_contact_info(id: u32) -> Result<(usize, usize, u32, u32, POINT), u32> {
    let frame = current(id)?;
    let idx = frame.find_index(id).ok_or(INVALID)?;
    let p = frame.contacts[idx].pointer();
    let extra = frame.extra_flags[idx].load(Ordering::Acquire);
    Ok((frame.target, p.source, p.kind, p.flags | extra, p.pixel))
}

/// Returns `(history_count, input_processor_start_qpc, generate_messages_qpc,
/// app_input_retrieve_qpc)` for an exact `pointer_id` in the calling thread's
/// current retrieved pointer frame, verifying live target window ownership.
pub(crate) fn current_pointer_frame_times(id: u32) -> Result<(u32, u64, u64, u64), u32> {
    let frame = current(id)?;
    let contact = frame.find(id).ok_or(INVALID)?;
    let history_count = contact.pointer().history;
    let generate_messages_qpc = frame.generate_messages_qpc.load(Ordering::Acquire);
    let app_input_retrieve_qpc = frame.app_input_retrieve_qpc.load(Ordering::Acquire);
    Ok((
        history_count,
        frame.input_processor_start_qpc,
        generate_messages_qpc,
        app_input_retrieve_qpc,
    ))
}

pub(super) unsafe fn pointer_type(id: u32, out: *mut u32) -> BOOL {
    if out.is_null() {
        return fail(INVALID);
    }
    if !guest::valid(out as usize, 4, true) {
        return fail(err::ERROR_NOACCESS);
    }
    let frame = match current(id) {
        Ok(frame) => frame,
        Err(e) => return fail(e),
    };
    let Some(contact) = frame.find(id) else {
        return fail(INVALID);
    };
    out.write_unaligned(contact.pointer().kind);
    TRUE
}

unsafe fn capacity(pointer: *mut u32) -> Result<usize, u32> {
    if pointer.is_null() {
        return Err(INVALID);
    }
    if !guest::valid(pointer as usize, 4, false) || !guest::valid(pointer as usize, 4, true) {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(pointer.read_unaligned() as usize)
}

/// Each frame contains contacts owned by exactly one target HWND.
/// Non-coalesced frames have one row. The count outputs report actual
/// availability even when a caller supplies fewer columns than requested.
pub(super) unsafe fn info(
    id: u32,
    kind: u32,
    entries: Option<*mut u32>,
    pointers: Option<*mut u32>,
    out: *mut u8,
) -> Result<(), u32> {
    let stride = match kind {
        PT_POINTER => size_of::<PointerInfo>(),
        PT_TOUCH | PT_TOUCHPAD => size_of::<Touch>(),
        PT_PEN => size_of::<Pen>(),
        _ => return Err(INVALID),
    };
    let rows = if let Some(p) = entries {
        capacity(p)?
    } else {
        1
    };
    let columns = if let Some(p) = pointers {
        capacity(p)?
    } else {
        1
    };
    if out.is_null()
        && ((entries.is_some() && rows != 0)
            || (pointers.is_some() && columns != 0)
            || (entries.is_none() && pointers.is_none()))
    {
        return Err(INVALID);
    }
    let frame = current(id)?;
    let selected_idx = frame.find_index(id).ok_or(INVALID)?;
    let selected = &frame.contacts[selected_idx];
    if kind != PT_POINTER && selected.pointer().kind != kind {
        return Err(NO_DATA);
    }
    // Wine's NtUserGetPointerInfoList passes the same address for the
    // two counts on a single-contact query. Return the requested sample
    // even when it is not the first pointer in this window's frame.
    let single = entries.is_some() && entries == pointers;
    let total = if pointers.is_some() && !single {
        frame.contacts.len()
    } else {
        1
    };
    let count = columns.min(total);
    if rows != 0 && count != 0 {
        let Some(bytes) = count.checked_mul(stride) else {
            return Err(INVALID);
        };
        if !guest::valid(out as usize, bytes, true) {
            return Err(err::ERROR_NOACCESS);
        }
        if count == 1 {
            let extra = frame.extra_flags[selected_idx].load(Ordering::Acquire);
            selected.write(kind, extra, out);
        } else {
            for i in 0..count {
                let extra = frame.extra_flags[i].load(Ordering::Acquire);
                frame.contacts[i].write(kind, extra, out.add(i * stride));
            }
        }
    }
    if let Some(p) = entries {
        p.write_unaligned(1);
    }
    if let Some(p) = pointers {
        p.write_unaligned(total as u32);
    }
    Ok(())
}

pub unsafe extern "win64" fn GetPointerTouchInfo(id: u32, out: *mut u8) -> BOOL {
    info(id, PT_TOUCH, None, None, out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerTouchInfoHistory(
    id: u32,
    rows: *mut u32,
    out: *mut u8,
) -> BOOL {
    info(id, PT_TOUCH, Some(rows), None, out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerFrameTouchInfo(id: u32, n: *mut u32, out: *mut u8) -> BOOL {
    info(id, PT_TOUCH, None, Some(n), out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerFrameTouchInfoHistory(
    id: u32,
    rows: *mut u32,
    n: *mut u32,
    out: *mut u8,
) -> BOOL {
    info(id, PT_TOUCH, Some(rows), Some(n), out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerPenInfo(id: u32, out: *mut u8) -> BOOL {
    info(id, PT_PEN, None, None, out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerPenInfoHistory(
    id: u32,
    rows: *mut u32,
    out: *mut u8,
) -> BOOL {
    info(id, PT_PEN, Some(rows), None, out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerFramePenInfo(id: u32, n: *mut u32, out: *mut u8) -> BOOL {
    info(id, PT_PEN, None, Some(n), out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerFramePenInfoHistory(
    id: u32,
    rows: *mut u32,
    n: *mut u32,
    out: *mut u8,
) -> BOOL {
    info(id, PT_PEN, Some(rows), Some(n), out).map_or_else(fail, |_| TRUE)
}

#[cfg(test)]
mod tests;
