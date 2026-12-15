//! Win11 AMD64 `26100` `win32u!NtUserDownlevelTouchpad` (`win32kbase.sys`
//! `0xe5580` -> `0xe56d8`, `0xe57a0`; `user32.dll` private `-noname` ordinal
//! `#2651`) and real guest HID `PT_TOUCHPAD` (`5`) contact routing for windows
//! registered via `NtUserRegisterPrecisionTouchpadWindow` (`win32kfull.sys`
//! `0x2a3da0` -> `0x21f154`).
//!
//! # Lock ordering & reentrancy
//! `PTP_STATE` remains strictly leaf-level: window/queue/cursor resolution,
//! `PointerFrame` lookups/publication, and `input::inject::{touchpad_wheel,
//! keyboard}` (which may synchronously invoke `WH_MOUSE_LL` / `WH_KEYBOARD_LL`)
//! all execute strictly outside `PTP_STATE`. Device teardown revokes both
//! current-frame and cached downlevel authority immediately via `Weak<()>`
//! identity checks and explicit cache removal.

use super::{
    fail, rd_u32_le, read_guest_exact, ContactPoint, PtpState, HID_PAGE_BUTTON,
    HID_PAGE_DIGITIZER, HID_PAGE_GENERIC_DESKTOP, HID_USAGE_BUTTON_1, HID_USAGE_CONFIDENCE,
    HID_USAGE_CONTACT_ID, HID_USAGE_TIP_PRESSURE, HID_USAGE_TIP_SWITCH, HID_USAGE_X, HID_USAGE_Y,
    KEYEVENTF_KEYUP, MAX_FRAME_VALUES, MAX_PTP_CONTACTS, PTP_STATE,
};
use crate::misc::win32u::interactive;
use crate::teb;
use crate::types::{err, BOOL, FALSE, TRUE};
use crate::user32::input::ext::InputInjectionValue;
use crate::user32::input::PointerFrame;
use crate::user32::{cursor, input, message, misc, set_error, window, POINT};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

const VK_SHIFT: i32 = 0x10;
const VK_CONTROL_I32: i32 = 0x11;
const VK_LCONTROL: u16 = 0xA2;
const MK_SHIFT: u32 = 0x0004;
const MK_CONTROL: u32 = 0x0008;

const POINTER_FLAG_NEW: u32 = 0x0000_0001;
const POINTER_FLAG_INRANGE: u32 = 0x0000_0002;
const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
const POINTER_FLAG_FIRSTBUTTON: u32 = 0x0000_0010;
const POINTER_FLAG_PRIMARY: u32 = 0x0000_2000;
const POINTER_FLAG_CONFIDENCE: u32 = 0x0000_4000;
const POINTER_FLAG_CANCELED: u32 = 0x0000_8000;
const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
const POINTER_FLAG_UPDATE: u32 = 0x0002_0000;
const POINTER_FLAG_UP: u32 = 0x0004_0000;

const POINTER_CHANGE_NONE: u32 = 0;
const POINTER_CHANGE_FIRSTBUTTON_DOWN: u32 = 1;
const POINTER_CHANGE_FIRSTBUTTON_UP: u32 = 2;

const MAX_DOWNLEVEL_CACHE_THREADS: usize = 512;
const MAX_DOWNLEVEL_DEPTH: u32 = 8;

thread_local! {
    static DOWNLEVEL_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// One real HID Precision Touchpad contact sample ready for `PT_TOUCHPAD` (`5`)
/// `WM_POINTER*` frame publication in `user32::input::touch`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TouchpadContactSample {
    pub pointer_id: u32,
    pub down_frame_id: u32,
    pub flags: u32,
    pub change: u32,
    pub pixel: POINT,
    pub raw_pixel: POINT,
    pub metric: POINT,
    pub raw_metric: POINT,
    pub pressure: Option<u32>,
}

/// Result of checking the calling thread's currently retrieved pointer frame
/// (`user32::input::touch::CURRENT`) for `NtUserDownlevelTouchpad`.
pub(crate) enum DownlevelFrameLookup {
    NoFrame,
    Touchpad {
        source: usize,
        source_live: Weak<()>,
        registration: Weak<()>,
    },
    WrongKind,
    Denied,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PtpActiveContact {
    pub(super) hid_id: u32,
    pub(super) pointer_id: u32,
    pub(super) down_frame_id: u32,
    pub(super) last_x: i32,
    pub(super) last_y: i32,
}

#[derive(Clone, Debug)]
pub(super) struct PtpPointerSession {
    pub(super) target_hwnd: usize,
    pub(super) target_window: Weak<window::Window>,
    pub(super) registration: Weak<()>,
    pub(super) active: Vec<PtpActiveContact>,
    pub(super) primary_hid_id: Option<u32>,
    pub(super) button_down: bool,
}

#[derive(Clone, Debug)]
pub(super) struct DownlevelCacheEntry {
    pub(super) pointer_id: u32,
    pub(super) device_id: usize,
    pub(super) live: Weak<()>,
    pub(super) registration: Weak<()>,
}

#[derive(Default)]
struct RichContactSlot {
    x: Option<i32>,
    y: Option<i32>,
    tip: Option<bool>,
    confidence: Option<bool>,
    contact_id: Option<u32>,
    pressure: Option<i32>,
}

pub(super) struct LiftedSlot {
    pub(super) id: u32,
    pub(super) x: Option<i32>,
    pub(super) y: Option<i32>,
    pub(super) canceled: bool,
}

pub(super) struct ParsedPtpFrame {
    pub(super) contacts: Vec<ContactPoint>,
    pub(super) pressures: Vec<Option<u32>>,
    pub(super) lifted: Vec<LiftedSlot>,
    pub(super) button: Option<bool>,
}

pub(super) fn parse_ptp_frame_rich(
    values: &[InputInjectionValue],
    max_contacts: usize,
) -> ParsedPtpFrame {
    let limit = max_contacts.clamp(1, MAX_PTP_CONTACTS as usize);
    let mut slots: HashMap<u16, RichContactSlot> = HashMap::new();
    let mut button: Option<bool> = None;

    for v in values.iter().take(MAX_FRAME_VALUES) {
        match (v.page, v.usage) {
            (HID_PAGE_BUTTON, HID_USAGE_BUTTON_1) => {
                button = Some(v.value != 0);
            }
            (HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X) => {
                slots.entry(v.index).or_default().x = Some(v.value);
            }
            (HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y) => {
                slots.entry(v.index).or_default().y = Some(v.value);
            }
            (HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH) => {
                slots.entry(v.index).or_default().tip = Some(v.value != 0);
            }
            (HID_PAGE_DIGITIZER, HID_USAGE_CONFIDENCE) => {
                slots.entry(v.index).or_default().confidence = Some(v.value != 0);
            }
            (HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID) => {
                slots.entry(v.index).or_default().contact_id = Some(v.value as u32);
            }
            (HID_PAGE_DIGITIZER, HID_USAGE_TIP_PRESSURE) => {
                slots.entry(v.index).or_default().pressure = Some(v.value);
            }
            _ => {}
        }
    }

    let mut ordered: Vec<(u16, RichContactSlot)> = slots.into_iter().collect();
    ordered.sort_by_key(|(idx, _)| *idx);

    let mut contacts = Vec::with_capacity(limit);
    let mut pressures = Vec::with_capacity(limit);
    let mut lifted = Vec::new();
    for (idx, slot) in ordered {
        let hid_id = slot.contact_id.unwrap_or(idx as u32);
        if slot.tip == Some(false) || slot.confidence == Some(false) {
            lifted.push(LiftedSlot {
                id: hid_id,
                x: slot.x,
                y: slot.y,
                canceled: slot.confidence == Some(false),
            });
            continue;
        }
        if contacts.len() >= limit {
            continue;
        }
        if slot.tip.is_some() || slot.x.is_some() || slot.y.is_some() {
            if contacts.iter().any(|c: &ContactPoint| c.id == hid_id) {
                continue;
            }
            contacts.push(ContactPoint {
                id: hid_id,
                x: slot.x.unwrap_or(0),
                y: slot.y.unwrap_or(0),
            });
            pressures.push(slot.pressure.map(|p| p.max(0) as u32));
        }
    }
    ParsedPtpFrame {
        contacts,
        pressures,
        lifted,
        button,
    }
}

pub(super) unsafe fn current_key_modifiers() -> u32 {
    let mut mods = 0u32;
    if (input::GetAsyncKeyState(VK_SHIFT) as u16 & 0x8000) != 0 {
        mods |= MK_SHIFT;
    }
    if (input::GetAsyncKeyState(VK_CONTROL_I32) as u16 & 0x8000) != 0 {
        mods |= MK_CONTROL;
    }
    mods
}

type Target = (Arc<window::Window>, Arc<message::Queue>, Weak<()>);

fn verify_target_queue(
    w: Arc<window::Window>,
    registration: Weak<()>,
) -> Option<Target> {
    if !misc::same_desktop(teb::thread_id(), w.tid) {
        return None;
    }
    let q = message::queue_of(w.tid).filter(|q| q.has_owner())?;
    Some((w, q, registration))
}

pub(super) fn validate_latched_target(
    hwnd: usize,
    weak: &Weak<window::Window>,
    registration: &Weak<()>,
) -> Option<Target> {
    let expected = weak.upgrade()?;
    let live = window::get(hwnd)?;
    if !Arc::ptr_eq(&live, &expected) || registration.upgrade().is_none() {
        return None;
    }
    {
        let d = live.data();
        if d.destroying || d.message_only {
            return None;
        }
    }
    if !window::effective_child_enabled(live.hwnd) {
        return None;
    }
    verify_target_queue(live, registration.clone())
}

pub(super) unsafe fn resolve_registered_target(count: usize) -> Option<Target> {
    if let Some(shell) = super::super::container453::resolve_shell_ptp_target(count) {
        return Some(shell);
    }
    let registered = |target: Arc<window::Window>| {
        let registration = Arc::downgrade(target.data().touchpad_registration.as_ref()?);
        verify_target_queue(target, registration)
    };
    let captured = input::capture_window();
    if captured != 0 {
        let target = interactive::registered_touchpad_window(captured)?;
        return registered(target);
    }
    let pt = cursor::cursor_pos();
    let under = window::WindowFromPoint(pt) as usize;
    if under != 0 && under != window::DESKTOP_HWND {
        let target = interactive::registered_touchpad_window(under)?;
        return registered(target);
    }
    let focus = input::focus_window();
    if focus != 0 {
        if let Some(target) = interactive::registered_touchpad_window(focus) {
            return registered(target);
        }
    }
    let active = input::active_window();
    if active != 0 {
        if let Some(target) = interactive::registered_touchpad_window(active) {
            return registered(target);
        }
    }
    None
}

fn allocate_ptp_pointer_id(st: &mut PtpState) -> Option<u32> {
    const BASE: u32 = 0x8000;
    const SPAN: u32 = 0x8000;
    for _ in 0..SPAN {
        let cand = st.next_pointer_id;
        st.next_pointer_id = if cand >= u16::MAX as u32 {
            BASE
        } else {
            cand + 1
        };
        let in_use = st.devices.values().any(|d| {
            d.ptp_pointer_session
                .as_ref()
                .is_some_and(|s| s.active.iter().any(|c| c.pointer_id == cand))
        });
        if !in_use {
            return Some(cand);
        }
    }
    None
}

/// Advances the per-device `PT_TOUCHPAD` (`5`) contact state under `PTP_STATE`
/// and produces the complete immutable contact sample list for one HID report.
/// Resets the legacy `GestureTracker` so registered targets never receive
/// duplicate mouse/wheel/tap/zoom translation.
#[allow(clippy::too_many_arguments)]
pub(super) fn step_touchpad_session_locked(
    st: &mut PtpState,
    device_id: usize,
    target: &Arc<window::Window>,
    registration: &Weak<()>,
    contacts: &[ContactPoint],
    pressures: &[Option<u32>],
    lifted: &[LiftedSlot],
    button_opt: Option<bool>,
    cursor_pt: POINT,
    dpi: u32,
) -> (u32, Vec<TouchpadContactSample>) {
    let existing_new_count = st
        .devices
        .get(&device_id)
        .map_or(contacts.len(), |dev| match dev.ptp_pointer_session.as_ref() {
            Some(sess) if sess.registration.ptr_eq(registration) => contacts
                .iter()
                .filter(|c| !sess.active.iter().any(|a| a.hid_id == c.id))
                .count(),
            _ => contacts.len(),
        });
    let mut fresh_ids = Vec::with_capacity(existing_new_count);
    for _ in 0..existing_new_count {
        let Some(pid) = allocate_ptp_pointer_id(st) else {
            break;
        };
        fresh_ids.push(pid);
    }
    let mut fresh_iter = fresh_ids.into_iter();

    let Some(dev) = st.devices.get_mut(&device_id) else {
        return (0, Vec::new());
    };
    dev.tracker.reset();

    let frame_id = PointerFrame::next_frame_id();
    let mut session = match dev.ptp_pointer_session.take() {
        Some(sess) if sess.registration.ptr_eq(registration) => sess,
        _ => PtpPointerSession {
            target_hwnd: target.hwnd,
            target_window: Arc::downgrade(target),
            registration: registration.clone(),
            active: Vec::new(),
            primary_hid_id: None,
            button_down: false,
        },
    };
    if let Some(btn) = button_opt {
        session.button_down = btn;
    }

    let mut samples = Vec::with_capacity(contacts.len() + session.active.len());
    let mut next_active = Vec::with_capacity(contacts.len());

    // 1. Emit UP / CANCELED samples for any previously active contact no longer present.
    for old in &session.active {
        if contacts.iter().any(|c| c.id == old.hid_id) {
            continue;
        }
        let lift_info = lifted.iter().find(|l| l.id == old.hid_id);
        let x = lift_info.and_then(|l| l.x).unwrap_or(old.last_x);
        let y = lift_info.and_then(|l| l.y).unwrap_or(old.last_y);
        let canceled = lift_info.is_some_and(|l| l.canceled);
        let mut flags = POINTER_FLAG_UP
            | if canceled {
                POINTER_FLAG_CANCELED
            } else {
                POINTER_FLAG_CONFIDENCE
            };
        if session.primary_hid_id == Some(old.hid_id) {
            flags |= POINTER_FLAG_PRIMARY;
            session.primary_hid_id = None;
        }
        let metric = POINT {
            x: PointerFrame::himetric(i64::from(x), dpi),
            y: PointerFrame::himetric(i64::from(y), dpi),
        };
        samples.push(TouchpadContactSample {
            pointer_id: old.pointer_id,
            down_frame_id: old.down_frame_id,
            flags,
            change: POINTER_CHANGE_FIRSTBUTTON_UP,
            pixel: cursor_pt,
            raw_pixel: POINT { x, y },
            metric,
            raw_metric: metric,
            pressure: None,
        });
    }

    // 2. Emit UPDATE for continuing contacts and DOWN for newly landed contacts.
    for (idx, c) in contacts.iter().enumerate() {
        let pressure = pressures.get(idx).copied().flatten();
        let metric = POINT {
            x: PointerFrame::himetric(i64::from(c.x), dpi),
            y: PointerFrame::himetric(i64::from(c.y), dpi),
        };
        if let Some(old) = session.active.iter().find(|a| a.hid_id == c.id).copied() {
            let mut flags = POINTER_FLAG_INRANGE
                | POINTER_FLAG_INCONTACT
                | POINTER_FLAG_CONFIDENCE
                | POINTER_FLAG_UPDATE;
            if session.primary_hid_id == Some(c.id) {
                flags |= POINTER_FLAG_PRIMARY;
            }
            if session.button_down {
                flags |= POINTER_FLAG_FIRSTBUTTON;
            }
            samples.push(TouchpadContactSample {
                pointer_id: old.pointer_id,
                down_frame_id: old.down_frame_id,
                flags,
                change: POINTER_CHANGE_NONE,
                pixel: cursor_pt,
                raw_pixel: POINT { x: c.x, y: c.y },
                metric,
                raw_metric: metric,
                pressure,
            });
            next_active.push(PtpActiveContact {
                hid_id: c.id,
                pointer_id: old.pointer_id,
                down_frame_id: old.down_frame_id,
                last_x: c.x,
                last_y: c.y,
            });
        } else {
            let Some(pointer_id) = fresh_iter.next() else {
                continue;
            };
            let is_primary =
                session.primary_hid_id.is_none() && session.active.is_empty() && next_active.is_empty();
            if is_primary {
                session.primary_hid_id = Some(c.id);
            }
            let mut flags = POINTER_FLAG_NEW
                | POINTER_FLAG_INRANGE
                | POINTER_FLAG_INCONTACT
                | POINTER_FLAG_CONFIDENCE
                | POINTER_FLAG_DOWN;
            if is_primary {
                flags |= POINTER_FLAG_PRIMARY;
            }
            if session.button_down {
                flags |= POINTER_FLAG_FIRSTBUTTON;
            }
            samples.push(TouchpadContactSample {
                pointer_id,
                down_frame_id: frame_id,
                flags,
                change: POINTER_CHANGE_FIRSTBUTTON_DOWN,
                pixel: cursor_pt,
                raw_pixel: POINT { x: c.x, y: c.y },
                metric,
                raw_metric: metric,
                pressure,
            });
            next_active.push(PtpActiveContact {
                hid_id: c.id,
                pointer_id,
                down_frame_id: frame_id,
                last_x: c.x,
                last_y: c.y,
            });
        }
    }

    session.active = next_active;
    if !session.active.is_empty() {
        dev.ptp_pointer_session = Some(session);
    }
    (frame_id, samples)
}

/// Drops any per-thread cached downlevel authorization when a thread tears down.
pub(crate) fn forget_downlevel_thread(tid: u32) {
    if tid == 0 {
        return;
    }
    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.downlevel_cache.remove(&tid);
}

/// Drops any latched `PT_TOUCHPAD` contact session bound to a destroyed window.
pub(crate) fn on_window_destroyed(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    for dev in st.devices.values_mut() {
        if dev
            .ptp_pointer_session
            .as_ref()
            .is_some_and(|s| s.target_hwnd == hwnd)
        {
            dev.ptp_pointer_session = None;
        }
    }
}

/// Drops any latched `PT_TOUCHPAD` contact session bound to a window that just
/// opted out of `NtUserRegisterPrecisionTouchpadWindow`.
pub(crate) fn on_window_touchpad_unregistered(hwnd: usize) {
    // A live shell grant on the same window is independent of the regular
    // PrecisionTouchpadWindow flag. Do not reset its active contacts.
    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    for dev in st.devices.values_mut() {
        if dev.ptp_pointer_session.as_ref().is_some_and(|s| {
            s.target_hwnd == hwnd && s.registration.upgrade().is_none()
        }) {
            dev.ptp_pointer_session = None;
        }
    }
}

/// Win11 AMD64 `26100` `win32u!NtUserDownlevelTouchpad` (`win32kbase.sys`
/// `0xe5580` -> `0xe56d8`, `0xe57a0`; `user32.dll` `#2651` `-noname`).
///
/// Synthesizes guest-local downlevel wheel or `VK_LCONTROL` input on behalf of
/// an authorized Precision Touchpad (`PT_TOUCHPAD = 5`) pointer on the calling
/// thread.
///
/// - `pointer_id` must be in `2..=65535` before probing `input` (`ERROR_INVALID_PARAMETER = 87`).
/// - Probes and reads 8 unaligned bytes `{ u32 action, i32 value }` (`ERROR_NOACCESS = 998`).
/// - Actions: `0` = vertical wheel (`value as u16`), `1` = horizontal wheel (`value as u16`),
///   `2` = `VK_LCONTROL` (`value != 0` down, `0` up), others = `ERROR_INVALID_PARAMETER (87)`.
/// - Requires the calling thread's currently retrieved `PT_TOUCHPAD` (`5`) frame
///   (non-touchpad kind -> `ERROR_INVALID_PARAMETER = 87`, missing/unowned -> `ERROR_ACCESS_DENIED = 5`),
///   or, when the calling thread has no current frame, its last successful matching
///   cached `(pointer_id, device)` pair (`ERROR_ACCESS_DENIED = 5`), revoked immediately
///   on device teardown.
pub unsafe extern "win64" fn NtUserDownlevelTouchpad(
    pointer_id: u32,
    input_ptr: *const u8,
) -> BOOL {
    if !(2..=u16::MAX as u32).contains(&pointer_id) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut raw = [0u8; 8];
    if !read_guest_exact(input_ptr, &mut raw) {
        return fail(err::ERROR_NOACCESS);
    }
    let action = rd_u32_le(&raw, 0);
    let value = rd_u32_le(&raw, 4) as i32;
    if action > 2 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !misc::station::on_interactive_station() {
        return fail(err::ERROR_ACCESS_DENIED);
    }

    let depth = DOWNLEVEL_DEPTH.get();
    if depth >= MAX_DOWNLEVEL_DEPTH {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    struct DepthGuard(u32);
    impl Drop for DepthGuard {
        fn drop(&mut self) {
            DOWNLEVEL_DEPTH.set(self.0);
        }
    }
    let _depth_guard = DepthGuard(depth);
    DOWNLEVEL_DEPTH.set(depth + 1);

    let tid = teb::thread_id();
    let (device_id, live_weak, registration) = match PointerFrame::lookup_current_downlevel(pointer_id) {
        DownlevelFrameLookup::WrongKind => return fail(err::ERROR_INVALID_PARAMETER),
        DownlevelFrameLookup::Denied => return fail(err::ERROR_ACCESS_DENIED),
        DownlevelFrameLookup::Touchpad {
            source,
            source_live: expected_live,
            registration,
        } => {
            if source == 0 || expected_live.upgrade().is_none() {
                return fail(err::ERROR_ACCESS_DENIED);
            }
            let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
            st.prune_dead_devices();
            let Some(dev) = st.devices.get(&source) else {
                return fail(err::ERROR_ACCESS_DENIED);
            };
            if !Weak::ptr_eq(&dev.live, &expected_live)
                || dev.live.upgrade().is_none()
                || !super::super::prop315::has_required_ptp_usages(&dev.usages)
            {
                return fail(err::ERROR_ACCESS_DENIED);
            }
            (source, dev.live.clone(), registration)
        }
        DownlevelFrameLookup::NoFrame => {
            let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
            st.prune_dead_devices();
            let Some(entry) = st.downlevel_cache.get(&tid).cloned() else {
                return fail(err::ERROR_ACCESS_DENIED);
            };
            if entry.pointer_id != pointer_id
                || entry.device_id == 0
                || entry.live.upgrade().is_none()
            {
                return fail(err::ERROR_ACCESS_DENIED);
            }
            let live_ok = st.devices.get(&entry.device_id).is_some_and(|dev| {
                Weak::ptr_eq(&dev.live, &entry.live)
                    && dev.live.upgrade().is_some()
                    && super::super::prop315::has_required_ptp_usages(&dev.usages)
            });
            if !live_ok {
                st.downlevel_cache.remove(&tid);
                return fail(err::ERROR_ACCESS_DENIED);
            }
            (entry.device_id, entry.live, entry.registration)
        }
    };

    if registration.upgrade().is_none() {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    // Synthesize downlevel input strictly outside PTP_STATE so LL hooks and
    // reentrant callbacks never deadlock and cannot resurrect a torn-down device.
    let saved_err = teb::last_error();
    let dispatched = match action {
        0 => input::inject::touchpad_wheel(u32::from(value as u16), false),
        1 => input::inject::touchpad_wheel(u32::from(value as u16), true),
        2 => {
            let flags = if value != 0 { 0 } else { KEYEVENTF_KEYUP };
            input::inject::keyboard(VK_LCONTROL, 0, flags, 0, 0)
        }
        _ => unreachable!(),
    };
    if !dispatched {
        if teb::last_error() == saved_err {
            set_error(err::ERROR_ACCESS_DENIED);
        }
        return FALSE;
    }

    {
        let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.prune_dead_devices();
        let still_live = live_weak.upgrade().is_some()
            && st.devices.get(&device_id).is_some_and(|dev| {
                Weak::ptr_eq(&dev.live, &live_weak) && dev.live.upgrade().is_some()
            });
        if still_live && registration.upgrade().is_some()
            && (st.downlevel_cache.contains_key(&tid)
                || st.downlevel_cache.len() < MAX_DOWNLEVEL_CACHE_THREADS)
        {
            st.downlevel_cache.insert(
                tid,
                DownlevelCacheEntry {
                    pointer_id,
                    device_id,
                    live: live_weak,
                    registration,
                },
            );
        }
    }
    teb::set_last_error(saved_err);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::super::{HID_USAGE_CONTACT_COUNT_MAX, HID_USAGE_TOUCH_PAD};
    use super::*;
    use crate::kernel32::memory;
    use crate::misc::win32u::{
        NtUserInitializeInputDeviceInjection, NtUserInjectDeviceInput,
        NtUserRegisterPrecisionTouchpadWindow, NtUserRegisterTouchPadCapable,
        NtUserRemoveInjectionDevice, NtUserSetFeatureReportResponse,
    };
    use crate::strings::to_wide_z;
    use crate::types::{HANDLE, HWND};
    use crate::user32::input::ext::UsageProperties;
    use crate::user32::{
        class, defproc, register_typed_host_wndproc, wm, ws, LPARAM, LRESULT, MSG,
        WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    const WM_POINTERUPDATE: u32 = 0x0245;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERUP: u32 = 0x0247;
    const WM_POINTERENTER: u32 = 0x0249;
    const WM_POINTERLEAVE: u32 = 0x024A;
    const PT_TOUCH: u32 = 2;
    const PT_PEN: u32 = 3;
    const PT_TOUCHPAD: u32 = 5;
    const VK_CONTROL_U32: usize = 0x11;
    const VK_RCONTROL_I32: i32 = 0xA3;
    const PM_REMOVE: u32 = 0x0001;
    const ERROR_NO_DATA: u32 = 232;

    struct ResetGuard;
    impl ResetGuard {
        fn new() -> Self {
            Self::reset();
            Self
        }
        fn reset() {
            let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
            *st = PtpState::new();
            st.registry_loaded = true;
            drop(st);
            let _ = input::inject::keyboard(VK_LCONTROL, 0, KEYEVENTF_KEYUP, 0, 0);
        }
    }
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            Self::reset();
        }
    }

    struct DeviceGuard(HANDLE);
    impl Drop for DeviceGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = NtUserRemoveInjectionDevice(self.0);
                }
            }
        }
    }

    struct PointerDeviceGuard(usize);
    impl Drop for PointerDeviceGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe { input::DestroySyntheticPointerDevice(self.0) };
            }
        }
    }

    struct WindowGuard(HWND, Vec<u16>);
    impl Drop for WindowGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = window::DestroyWindow(self.0);
                let _ = class::UnregisterClassW(self.1.as_ptr(), null_mut());
            }
        }
    }

    struct VmGuard(*mut std::ffi::c_void);
    impl Drop for VmGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = memory::VirtualFree(self.0, 0, 0x8000);
                }
            }
        }
    }

    fn ptp_usages() -> Vec<UsageProperties> {
        vec![
            UsageProperties {
                level: 1,
                page: HID_PAGE_GENERIC_DESKTOP,
                usage: HID_USAGE_X,
                logical_minimum: 0,
                logical_maximum: 1000,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1000,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_GENERIC_DESKTOP,
                usage: HID_USAGE_Y,
                logical_minimum: 0,
                logical_maximum: 1000,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1000,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_DIGITIZER,
                usage: HID_USAGE_TIP_SWITCH,
                logical_minimum: 0,
                logical_maximum: 1,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_DIGITIZER,
                usage: HID_USAGE_CONFIDENCE,
                logical_minimum: 0,
                logical_maximum: 1,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_DIGITIZER,
                usage: HID_USAGE_CONTACT_ID,
                logical_minimum: 0,
                logical_maximum: 5,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 5,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_DIGITIZER,
                usage: HID_USAGE_CONTACT_COUNT_MAX,
                logical_minimum: 1,
                logical_maximum: 5,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 1,
                physical_maximum: 5,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_BUTTON,
                usage: HID_USAGE_BUTTON_1,
                logical_minimum: 0,
                logical_maximum: 1,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1,
            },
        ]
    }

    fn val(page: u16, usage: u16, value: i32, index: u16) -> InputInjectionValue {
        InputInjectionValue {
            page,
            usage,
            value,
            index,
        }
    }

    fn encode_input(action: u32, value: i32) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[0..4].copy_from_slice(&action.to_le_bytes());
        out[4..8].copy_from_slice(&value.to_le_bytes());
        out
    }

    unsafe fn make_window(
        name: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        wndproc: usize,
    ) -> WindowGuard {
        let cls = to_wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            x,
            y,
            w,
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        WindowGuard(hwnd, cls)
    }

    unsafe fn drain(hwnd: HWND) -> Vec<MSG> {
        let mut out = Vec::new();
        let mut msg = std::mem::zeroed::<MSG>();
        while message::PeekMessageW(&mut msg, hwnd, wm::KEYDOWN, WM_POINTERLEAVE, PM_REMOVE) != FALSE {
            assert!(out.len() < 4096);
            out.push(msg);
        }
        out
    }

    unsafe fn create_ptp_device() -> DeviceGuard {
        let props = ptp_usages();
        let mut hdev: HANDLE = null_mut();
        assert_eq!(
            NtUserInitializeInputDeviceInjection(
                HID_PAGE_DIGITIZER,
                HID_USAGE_TOUCH_PAD,
                props.as_ptr().cast(),
                props.len() as u32,
                null_mut(),
                3,
                &mut hdev,
            ),
            TRUE
        );
        assert!(!hdev.is_null());
        DeviceGuard(hdev)
    }

    unsafe fn clear_current_frame(hwnd: HWND) {
        assert_eq!(message::post_message(hwnd as usize, wm::USER, 0, 0), TRUE);
        let mut msg = std::mem::zeroed::<MSG>();
        assert_eq!(
            message::PeekMessageW(&mut msg, hwnd, wm::USER, wm::USER, PM_REMOVE),
            TRUE
        );
    }

    #[test]
    fn real_hid_contacts_route_only_to_registered_target_without_duplicate_translation() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ResetGuard::new();

        unsafe {
            let reg_w = make_window("ptp_dl_reg", 40, 40, 200, 200, WNDPROC_HANDLE_DEF_WINDOW_W);
            let unreg_w =
                make_window("ptp_dl_unreg", 300, 40, 200, 200, WNDPROC_HANDLE_DEF_WINDOW_W);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(reg_w.0, TRUE), TRUE);
            let _ = drain(reg_w.0);
            let _ = drain(unreg_w.0);

            let dev = create_ptp_device();

            let two_down = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 0, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 1),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 1, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 400, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 1),
            ];
            let two_pan = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 0, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 350, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 1),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 1, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 400, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 350, 1),
            ];
            let lift_all = [val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 0, 0)];

            // 1. Cursor over REGISTERED target: receives real PT_TOUCHPAD contacts and
            //    ZERO duplicate legacy wheel / mouse / click messages.
            let _ = cursor::SetCursorPos(120, 120);
            let _ = input::SetFocus(reg_w.0);
            let _ = drain(reg_w.0);
            let _ = drain(unreg_w.0);

            assert_eq!(
                NtUserInjectDeviceInput(dev.0, two_down.as_ptr().cast(), two_down.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(dev.0, two_pan.as_ptr().cast(), two_pan.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(dev.0, lift_all.as_ptr().cast(), lift_all.len() as u32),
                TRUE
            );

            let reg_msgs = drain(reg_w.0);
            let unreg_msgs = drain(unreg_w.0);
            assert!(unreg_msgs.is_empty());

            let down_msgs: Vec<_> = reg_msgs
                .iter()
                .filter(|m| m.message == WM_POINTERDOWN)
                .collect();
            let upd_msgs: Vec<_> = reg_msgs
                .iter()
                .filter(|m| m.message == WM_POINTERUPDATE)
                .collect();
            let up_msgs: Vec<_> = reg_msgs
                .iter()
                .filter(|m| m.message == WM_POINTERUP)
                .collect();
            assert_eq!(down_msgs.len(), 2);
            assert_eq!(upd_msgs.len(), 2);
            assert_eq!(up_msgs.len(), 2);
            assert!(reg_msgs.iter().any(|m| m.message == WM_POINTERENTER));
            assert!(reg_msgs.iter().any(|m| m.message == WM_POINTERLEAVE));
            // Strictly no duplicate legacy translation!
            assert!(!reg_msgs.iter().any(|m| matches!(
                m.message,
                wm::MOUSEWHEEL
                    | wm::MOUSEHWHEEL
                    | wm::MOUSEMOVE
                    | wm::LBUTTONDOWN
                    | wm::RBUTTONDOWN
                    | wm::KEYDOWN
            )));

            // Last retrieved message was WM_POINTERLEAVE for one of the 2 lifted contacts:
            // GetPointerType == PT_TOUCHPAD (5) and GetPointerFrameInfo reports 2 contacts.
            let last_pid = (up_msgs[0].wparam & 0xffff) as u32;
            let mut kind = 0u32;
            assert_eq!(input::GetPointerType(last_pid, &mut kind), TRUE);
            assert_eq!(kind, PT_TOUCHPAD);
            let mut frame_count = 2u32;
            let mut frame_buf = [0u8; 96 * 2];
            assert_eq!(
                input::GetPointerFrameInfo(last_pid, &mut frame_count, frame_buf.as_mut_ptr()),
                TRUE
            );
            assert_eq!(frame_count, 2);
            assert_eq!(
                u32::from_le_bytes(frame_buf[0..4].try_into().unwrap()),
                PT_TOUCHPAD
            );
            assert_eq!(
                usize::from_le_bytes(frame_buf[16..24].try_into().unwrap()),
                dev.0 as usize
            );
            let mut touch_buf = [0u8; 144];
            assert_eq!(
                input::GetPointerTouchInfo(last_pid, touch_buf.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NO_DATA);

            // 2. Cursor over UNREGISTERED target: legacy 2-finger pan wheel works,
            //    and NEITHER window receives WM_POINTER* contacts.
            let _ = cursor::SetCursorPos(360, 120);
            let _ = input::SetFocus(unreg_w.0);
            let _ = drain(reg_w.0);
            let _ = drain(unreg_w.0);

            assert_eq!(
                NtUserInjectDeviceInput(dev.0, two_down.as_ptr().cast(), two_down.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(dev.0, two_pan.as_ptr().cast(), two_pan.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(dev.0, lift_all.as_ptr().cast(), lift_all.len() as u32),
                TRUE
            );

            let reg_msgs2 = drain(reg_w.0);
            let unreg_msgs2 = drain(unreg_w.0);
            assert!(reg_msgs2.is_empty());
            assert!(unreg_msgs2.iter().any(|m| m.message == wm::MOUSEWHEEL));
            assert!(!unreg_msgs2
                .iter()
                .any(|m| matches!(m.message, WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP)));

            // 3. Unregistering reg_w returns it cleanly to legacy translation.
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(reg_w.0, FALSE), TRUE);
            let _ = cursor::SetCursorPos(120, 120);
            let _ = input::SetFocus(reg_w.0);
            let _ = drain(reg_w.0);

            assert_eq!(
                NtUserInjectDeviceInput(dev.0, two_down.as_ptr().cast(), two_down.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(dev.0, two_pan.as_ptr().cast(), two_pan.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(dev.0, lift_all.as_ptr().cast(), lift_all.len() as u32),
                TRUE
            );
            let after_unreg = drain(reg_w.0);
            assert!(after_unreg.iter().any(|m| m.message == wm::MOUSEWHEEL));
            assert!(!after_unreg
                .iter()
                .any(|m| matches!(m.message, WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP)));

            // 4. Feature-report contact clamping (max_contacts = 1) bounds PT_TOUCHPAD contacts.
            let dev_clamped = create_ptp_device();
            let clamp_one = [val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 1, 0)];
            assert_eq!(
                NtUserSetFeatureReportResponse(dev_clamped.0, clamp_one.as_ptr().cast(), 1),
                TRUE
            );
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(reg_w.0, TRUE), TRUE);
            let _ = drain(reg_w.0);
            assert_eq!(
                NtUserInjectDeviceInput(
                    dev_clamped.0,
                    two_down.as_ptr().cast(),
                    two_down.len() as u32
                ),
                TRUE
            );
            let clamped_msgs = drain(reg_w.0);
            assert_eq!(
                clamped_msgs
                    .iter()
                    .filter(|m| m.message == WM_POINTERDOWN)
                    .count(),
                1
            );
            assert_eq!(
                NtUserInjectDeviceInput(
                    dev_clamped.0,
                    lift_all.as_ptr().cast(),
                    lift_all.len() as u32
                ),
                TRUE
            );
            let _ = drain(reg_w.0);
            clear_current_frame(reg_w.0);
        }
    }

    #[test]
    fn downlevel_touchpad_validation_probe_order_actions_and_auth_lifecycle() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ResetGuard::new();

        const PAGE_STRIDE: usize = 0x4000;
        const MEM_RESERVE: u32 = 0x2000;
        const PAGE_READONLY: u32 = 0x02;
        const PAGE_READWRITE: u32 = 0x04;

        unsafe {
            let wnd = make_window("ptp_dl_api", 40, 40, 260, 220, WNDPROC_HANDLE_DEF_WINDOW_W);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(wnd.0, TRUE), TRUE);
            assert_eq!(NtUserRegisterTouchPadCapable(TRUE), TRUE);
            let _ = cursor::SetCursorPos(120, 120);
            let _ = input::SetFocus(wnd.0);
            clear_current_frame(wnd.0);
            let _ = drain(wnd.0);

            // 1. Out-of-range pointer_id (0, 1, 65536, u32::MAX) MUST fail with 87 BEFORE probing input.
            for bad_id in [0u32, 1, 0x1_0000, u32::MAX] {
                assert_eq!(NtUserDownlevelTouchpad(bad_id, null()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // 2. Valid pointer_id (2, 65535) with bad / guard-straddling pointer -> 998.
            for ok_id in [2u32, u16::MAX as u32] {
                assert_eq!(NtUserDownlevelTouchpad(ok_id, null()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
                assert_eq!(
                    NtUserDownlevelTouchpad(ok_id, 0x1000usize as *const u8),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            }

            let base = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | memory::MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let _vm = VmGuard(base);
            let region = base as *mut u8;
            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    memory::PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let straddle = region.add(PAGE_STRIDE - 4);
            straddle.cast::<u32>().write_unaligned(0);
            assert_eq!(NtUserDownlevelTouchpad(2, straddle), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(
                memory::VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE | memory::PAGE_GUARD,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(NtUserDownlevelTouchpad(2, straddle), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // 3. No frame and no cache -> ERROR_ACCESS_DENIED (5); invalid action -> 87.
            let vwheel_pos = encode_input(0, 120);
            assert_eq!(
                NtUserDownlevelTouchpad(u16::MAX as u32, vwheel_pos.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            for bad_action in [3u32, 4, u32::MAX] {
                let bad_in = encode_input(bad_action, 120);
                assert_eq!(NtUserDownlevelTouchpad(2, bad_in.as_ptr()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // 4. Wrong pointer kind (PT_TOUCH and PT_PEN) -> ERROR_INVALID_PARAMETER (87).
            let screen = misc::virtual_screen();
            let rel_x = 120 - screen.left;
            let rel_y = 120 - screen.top;
            let touch_dev = PointerDeviceGuard(input::CreateSyntheticPointerDevice(PT_TOUCH, 1, 3));
            assert_ne!(touch_dev.0, 0);
            let mut touch_pkt = [0u8; 152];
            touch_pkt[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
            touch_pkt[8..12].copy_from_slice(&PT_TOUCH.to_le_bytes());
            touch_pkt[12..16].copy_from_slice(&1u32.to_le_bytes());
            touch_pkt[20..24].copy_from_slice(&(0x0001_0006u32).to_le_bytes()); // DOWN | IN_RANGE | IN_CONTACT
            touch_pkt[40..44].copy_from_slice(&rel_x.to_le_bytes());
            touch_pkt[44..48].copy_from_slice(&rel_y.to_le_bytes());
            assert_eq!(
                input::InjectSyntheticPointerInput(touch_dev.0, touch_pkt.as_ptr(), 1),
                TRUE
            );
            let mut msg = std::mem::zeroed::<MSG>();
            assert_eq!(
                message::PeekMessageW(&mut msg, wnd.0, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let touch_pid = (msg.wparam & 0xffff) as u32;
            assert_eq!(NtUserDownlevelTouchpad(touch_pid, vwheel_pos.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtUserDownlevelTouchpad(touch_pid + 1, vwheel_pos.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            drop(touch_dev);

            let pen_dev = PointerDeviceGuard(input::CreateSyntheticPointerDevice(PT_PEN, 1, 3));
            assert_ne!(pen_dev.0, 0);
            let mut pen_pkt = [0u8; 152];
            pen_pkt[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
            pen_pkt[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
            pen_pkt[12..16].copy_from_slice(&1u32.to_le_bytes());
            pen_pkt[20..24].copy_from_slice(&(0x0001_0006u32).to_le_bytes());
            pen_pkt[40..44].copy_from_slice(&rel_x.to_le_bytes());
            pen_pkt[44..48].copy_from_slice(&rel_y.to_le_bytes());
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev.0, pen_pkt.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, wnd.0, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let pen_pid = (msg.wparam & 0xffff) as u32;
            assert_eq!(NtUserDownlevelTouchpad(pen_pid, vwheel_pos.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            drop(pen_dev);
            let _ = drain(wnd.0);
            clear_current_frame(wnd.0);

            // 5. Real HID PT_TOUCHPAD frame on registered window authorizes all 3 actions
            //    with unaligned + PAGE_READONLY input and LastError preservation.
            let dev1 = create_ptp_device();
            let dev2 = create_ptp_device();
            let f_down = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 0, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 0),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(dev1.0, f_down.as_ptr().cast(), f_down.len() as u32),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, wnd.0, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let ptp_pid = (msg.wparam & 0xffff) as u32;

            // Mismatched ID while PT_TOUCHPAD frame is current -> ERROR_ACCESS_DENIED (5).
            assert_eq!(
                NtUserDownlevelTouchpad(ptp_pid + 1, vwheel_pos.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Invalid action with valid PT_TOUCHPAD frame -> ERROR_INVALID_PARAMETER (87).
            let bad_act = encode_input(99, 0);
            assert_eq!(NtUserDownlevelTouchpad(ptp_pid, bad_act.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Unaligned PAGE_READONLY input: action 0 vertical wheel with upper 16 bits set
            // truncates value as u16 (`0x1234_00F0` -> `+240`).
            let ro_unaligned_src = encode_input(0, 0x1234_00F0u32 as i32);
            std::ptr::copy_nonoverlapping(ro_unaligned_src.as_ptr(), region.add(1), 8);
            assert_eq!(
                memory::VirtualProtect(region.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            teb::set_last_error(0x0e55_0001);
            assert_eq!(NtUserDownlevelTouchpad(ptp_pid, region.add(1)), TRUE);
            assert_eq!(teb::last_error(), 0x0e55_0001);

            let mut wmsg = std::mem::zeroed::<MSG>();
            assert_eq!(
                message::PeekMessageW(
                    &mut wmsg,
                    wnd.0,
                    wm::MOUSEWHEEL,
                    wm::MOUSEWHEEL,
                    PM_REMOVE
                ),
                TRUE
            );
            assert_eq!(((wmsg.wparam >> 16) as u16) as i16, 240);
            let mut src = [0u32; 2];
            assert_eq!(message::GetCurrentInputMessageSource(src.as_mut_ptr()), TRUE);
            assert_eq!(src, [16, 2]); // IMDT_TOUCHPAD, IMO_INJECTED

            // 6. Retrieving WM_MOUSEWHEEL cleared CURRENT to NoFrame, yet the cached
            //    (ptp_pid, dev1) on THIS thread still authorizes follow-up calls!
            let hwheel_neg = encode_input(1, 0xABCD_FF88u32 as i32); // u16 = 0xFF88 = -120i16
            assert_eq!(NtUserDownlevelTouchpad(ptp_pid, hwheel_neg.as_ptr()), TRUE);
            assert_eq!(
                message::PeekMessageW(
                    &mut wmsg,
                    wnd.0,
                    wm::MOUSEHWHEEL,
                    wm::MOUSEHWHEEL,
                    PM_REMOVE
                ),
                TRUE
            );
            assert_eq!(((wmsg.wparam >> 16) as u16) as i16, -120);

            // Foreign thread MUST be denied even while cached on this thread.
            let foreign_res = std::thread::spawn(move || {
                let req = encode_input(0, 120);
                let ok = NtUserDownlevelTouchpad(ptp_pid, req.as_ptr());
                (ok, teb::last_error())
            })
            .join()
            .unwrap();
            assert_eq!(foreign_res, (FALSE, err::ERROR_ACCESS_DENIED));

            // Wrong pointer_id on cached path -> ERROR_ACCESS_DENIED (5).
            assert_eq!(
                NtUserDownlevelTouchpad(ptp_pid + 1, vwheel_pos.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 7. Action 2: LCtrl nonzero down (even when low 16 bits are zero: 0x10000!)
            //    and 0 up; verify VK_LCONTROL vs VK_RCONTROL and MK_CONTROL on wheel.
            let lctrl_down = encode_input(2, 0x0001_0000);
            assert_eq!(NtUserDownlevelTouchpad(ptp_pid, lctrl_down.as_ptr()), TRUE);
            assert_ne!(input::GetAsyncKeyState(VK_LCONTROL as i32) as u16 & 0x8000, 0);
            assert_ne!(input::GetAsyncKeyState(VK_CONTROL_I32) as u16 & 0x8000, 0);
            assert_eq!(input::GetAsyncKeyState(VK_RCONTROL_I32) as u16 & 0x8000, 0);

            let mut kmsg = std::mem::zeroed::<MSG>();
            assert_eq!(
                message::PeekMessageW(&mut kmsg, wnd.0, wm::KEYDOWN, wm::KEYDOWN, PM_REMOVE),
                TRUE
            );
            assert_eq!(kmsg.wparam, VK_CONTROL_U32);
            assert_eq!(((kmsg.lparam as u32) >> 16) & 0xFF, 0x1D); // LCtrl scan code
            assert_eq!((kmsg.lparam as u32) & (1 << 24), 0); // non-extended

            assert_eq!(NtUserDownlevelTouchpad(ptp_pid, vwheel_pos.as_ptr()), TRUE);
            assert_eq!(
                message::PeekMessageW(
                    &mut wmsg,
                    wnd.0,
                    wm::MOUSEWHEEL,
                    wm::MOUSEWHEEL,
                    PM_REMOVE
                ),
                TRUE
            );
            assert_ne!(wmsg.wparam & (MK_CONTROL as usize), 0);

            let lctrl_up = encode_input(2, 0);
            assert_eq!(NtUserDownlevelTouchpad(ptp_pid, lctrl_up.as_ptr()), TRUE);
            assert_eq!(input::GetAsyncKeyState(VK_LCONTROL as i32) as u16 & 0x8000, 0);
            assert_eq!(input::GetAsyncKeyState(VK_CONTROL_I32) as u16 & 0x8000, 0);
            assert_eq!(
                message::PeekMessageW(&mut kmsg, wnd.0, wm::KEYUP, wm::KEYUP, PM_REMOVE),
                TRUE
            );
            assert_eq!(kmsg.wparam, VK_CONTROL_U32);

            // 8. Removing an UNRELATED device (dev2) must NOT revoke dev1's cached auth.
            drop(dev2);
            assert_eq!(NtUserDownlevelTouchpad(ptp_pid, vwheel_pos.as_ptr()), TRUE);
            let _ = drain(wnd.0);
            clear_current_frame(wnd.0);

            // 9. Removing dev1 MUST immediately revoke cached auth -> ERROR_ACCESS_DENIED (5).
            drop(dev1);
            assert_eq!(NtUserDownlevelTouchpad(ptp_pid, vwheel_pos.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 10. Removing a device while its PT_TOUCHPAD frame is STILL CURRENT revokes too.
            let dev3 = create_ptp_device();
            assert_eq!(
                NtUserInjectDeviceInput(dev3.0, f_down.as_ptr().cast(), f_down.len() as u32),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, wnd.0, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let ptp_pid3 = (msg.wparam & 0xffff) as u32;
            drop(dev3);
            assert_eq!(NtUserDownlevelTouchpad(ptp_pid3, vwheel_pos.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // A cached authorization belongs to one registration, even if the
            // same window immediately opts in again with the same live device.
            let dev4 = create_ptp_device();
            assert_eq!(
                NtUserInjectDeviceInput(dev4.0, f_down.as_ptr().cast(), f_down.len() as u32),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, wnd.0, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let pid4 = (msg.wparam & 0xffff) as u32;
            assert_eq!(NtUserDownlevelTouchpad(pid4, vwheel_pos.as_ptr()), TRUE);
            let _ = drain(wnd.0);
            clear_current_frame(wnd.0);
            assert_eq!(NtUserDownlevelTouchpad(pid4, vwheel_pos.as_ptr()), TRUE);
            let _ = drain(wnd.0);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(wnd.0, FALSE), TRUE);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(wnd.0, TRUE), TRUE);
            assert_eq!(NtUserDownlevelTouchpad(pid4, vwheel_pos.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            clear_current_frame(wnd.0);
            assert_eq!(NtUserRegisterTouchPadCapable(FALSE), TRUE);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(wnd.0, FALSE), TRUE);
        }
    }

    #[test]
    fn downlevel_touchpad_reentrant_teardown_inside_ll_hook_does_not_resurrect_cache() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ResetGuard::new();

        static HOOK_DEV: AtomicUsize = AtomicUsize::new(0);
        static HOOK_FIRED: AtomicBool = AtomicBool::new(false);
        static SEEN_WHEEL: Mutex<Vec<i16>> = Mutex::new(Vec::new());

        unsafe extern "win64" fn teardown_mouse_ll_hook(
            code: i32,
            wp: usize,
            lp: LPARAM,
        ) -> LRESULT {
            if code >= 0 && wp == wm::MOUSEWHEEL as usize {
                let h = HOOK_DEV.swap(0, Ordering::AcqRel);
                if h != 0 {
                    HOOK_FIRED.store(true, Ordering::Release);
                    let _ = NtUserRemoveInjectionDevice(h as HANDLE);
                }
            }
            misc::CallNextHookEx(0, code, wp, lp)
        }

        unsafe extern "win64" fn wheel_proc(
            hwnd: HWND,
            msg: u32,
            wp: usize,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == wm::MOUSEWHEEL {
                SEEN_WHEEL
                    .lock()
                    .unwrap()
                    .push(((wp >> 16) as u16) as i16);
                return 0;
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            HOOK_FIRED.store(false, Ordering::Release);
            SEEN_WHEEL.lock().unwrap().clear();

            let proc = register_typed_host_wndproc(wheel_proc);
            let wnd = make_window("ptp_dl_reent", 40, 40, 220, 200, proc);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(wnd.0, TRUE), TRUE);
            let _ = cursor::SetCursorPos(120, 120);
            let _ = input::SetFocus(wnd.0);
            clear_current_frame(wnd.0);
            let _ = drain(wnd.0);

            let p_hook = teardown_mouse_ll_hook as *const () as usize;
            crate::register_native_va(p_hook as u64, p_hook);
            let hhook = misc::SetWindowsHookExW(misc::WH_MOUSE_LL, p_hook, null_mut(), 0);
            assert_ne!(hhook, 0);

            let dev = create_ptp_device();
            let raw_dev = dev.0 as usize;
            let f_down = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 0, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 0),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(dev.0, f_down.as_ptr().cast(), f_down.len() as u32),
                TRUE
            );
            let mut msg = std::mem::zeroed::<MSG>();
            assert_eq!(
                message::PeekMessageW(&mut msg, wnd.0, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let pid = (msg.wparam & 0xffff) as u32;

            // Arm the WH_MOUSE_LL hook to remove `dev` synchronously while
            // NtUserDownlevelTouchpad is dispatching action 0.
            HOOK_DEV.store(raw_dev, Ordering::Release);
            let req = encode_input(0, 120);
            assert_eq!(NtUserDownlevelTouchpad(pid, req.as_ptr()), TRUE);
            assert!(HOOK_FIRED.load(Ordering::Acquire));

            // Clear CURRENT (also pumping the delivered wheel message).
            for m in drain(wnd.0) {
                message::DispatchMessageW(&m);
            }
            assert_eq!(*SEEN_WHEEL.lock().unwrap(), vec![120]);
            clear_current_frame(wnd.0);

            // Because dev was torn down inside the hook, cache MUST NOT have been resurrected.
            assert_eq!(NtUserDownlevelTouchpad(pid, req.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(misc::UnhookWindowsHookEx(hhook), TRUE);
            drop(dev);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(wnd.0, FALSE), TRUE);
        }
    }
}
