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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

mod config;
mod devices;
mod injection;
mod legacy;
pub(crate) use legacy::inject_gesture_packet;
mod proximity;

pub use config::RegisterTouchHitTestingWindow;
pub use legacy::GetGestureExtraArgs;
pub use proximity::{EvaluateProximityToRect, PackTouchHitTestingProximityEvaluation};

pub use config::{
    GetGestureConfig, IsTouchWindow, RegisterTouchWindow, SetGestureConfig, UnregisterTouchWindow,
};
pub(super) use devices::is_pointer_source;
pub use devices::{
    GetPointerDeviceProperties, GetPointerDevices, GetRawPointerDeviceData,
    RegisterPointerDeviceNotifications,
};
pub(in crate::user32) use injection::display_changed;
pub use injection::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, InitializeTouchInjection,
    InjectSyntheticPointerInput, InjectTouchInput,
};
pub(in crate::user32) use legacy::{broadcast_touch, def_message, forget_thread, forward_touch, retract_touch};
pub use legacy::{
    CloseGestureInfoHandle, CloseTouchInputHandle, GetGestureInfo, GetTouchInputInfo,
};

const INVALID: u32 = err::ERROR_INVALID_PARAMETER;
const NO_DATA: u32 = 232;
const PT_POINTER: u32 = 1;
const PT_TOUCH: u32 = 2;
const PT_PEN: u32 = 3;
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
const WM_GESTURE: u32 = 0x0119;
pub(in crate::user32) const WM_TOUCH: u32 = 0x0240;
const WM_POINTERUPDATE: u32 = 0x0245;
const WM_POINTERDOWN: u32 = 0x0246;
const WM_POINTERUP: u32 = 0x0247;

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

    unsafe fn write(&self, kind: u32, out: *mut u8) {
        match (self, kind) {
            (Self::Touch(v), PT_TOUCH) => out.cast::<Touch>().write_unaligned(*v),
            (Self::Pen(v), PT_PEN) => out.cast::<Pen>().write_unaligned(*v),
            _ => out.cast::<PointerInfo>().write_unaligned(*self.pointer()),
        }
    }
}

pub(super) fn qpc_now() -> u64 {
    let mut qpc = 0i64;
    unsafe {
        crate::kernel32::time::QueryPerformanceCounter(&mut qpc);
    }
    qpc.max(0) as u64
}

pub(in crate::user32) struct Frame {
    target: usize,
    contacts: Vec<Contact>,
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
        input_processor_start_qpc: u64,
    ) -> Self {
        Self {
            target,
            contacts,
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
        // IMDT_TOUCH / IMDT_PEN and IMO_INJECTED.
        [
            if self.contacts[0].pointer().kind == PT_PEN {
                8
            } else {
                4
            },
            2,
        ]
    }

    fn find(&self, id: u32) -> Option<&Contact> {
        self.contacts
            .iter()
            .find(|sample| sample.pointer().id == id)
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

fn current(id: u32) -> Result<Arc<Frame>, u32> {
    let frame = CURRENT
        .with(|current| current.borrow().clone())
        .ok_or(INVALID)?;
    if frame.find(id).is_none() {
        return Err(INVALID);
    }
    let w = window::get(frame.target).ok_or(NO_DATA)?;
    if w.tid != crate::teb::thread_id() {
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
    let contact = frame.find(id).ok_or(INVALID)?;
    let p = contact.pointer();
    Ok((frame.target, p.source, p.kind, p.flags, p.pixel))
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
    out.write_unaligned(frame.contacts[0].pointer().kind);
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
        PT_TOUCH => size_of::<Touch>(),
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
    let selected = frame.find(id).ok_or(INVALID)?;
    if kind != PT_POINTER && selected.pointer().kind != kind {
        return Err(NO_DATA);
    }
    // Wine's NtUserGetPointerInfoList passes the same address for the
    // two counts on a single-contact query. Return the requested sample
    // even when it is not the first pointer in this window's frame.
    let single = entries.is_some() && entries == pointers;
    let contacts = if pointers.is_some() && !single {
        frame.contacts.as_slice()
    } else {
        std::slice::from_ref(selected)
    };
    let count = columns.min(contacts.len());
    if rows != 0 && count != 0 {
        if !guest::valid(out as usize, count * stride, true) {
            return Err(err::ERROR_NOACCESS);
        }
        if count == 1 {
            selected.write(kind, out);
        } else {
            for (i, sample) in contacts[..count].iter().enumerate() {
                sample.write(kind, out.add(i * stride));
            }
        }
    }
    if let Some(p) = entries {
        p.write_unaligned(1);
    }
    if let Some(p) = pointers {
        p.write_unaligned(contacts.len() as u32);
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
