//! Guest-local extensions for verified `win32u` input syscalls:
//! - Synthetic input device injection (`NtUserInitializeInputDeviceInjection`,
//!   `NtUserInjectDeviceInput`, cleaned up by `DestroySyntheticPointerDevice` /
//!   `NtUserRemoveInjectionDevice`).
//! - Shell-routed hotkeys (`NtUserShellRegisterHotKey`).
//! - Per-window modern-app keyboard interception
//!   (`NtUserEnableModernAppWindowKeyboardIntercept`).
//!
//! All state stays strictly guest-local and never opens host HID/input
//! services or emits host events.

use super::*;
use crate::user32::{guest, misc, monitor};
use std::collections::{HashMap, HashSet};
use std::mem::{offset_of, size_of};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const MAX_INJECTION_DEVICES: usize = 64;
const MAX_INJECTION_USAGES: usize = 256;
const MAX_INJECTION_VALUES: usize = 256;

const MOD_MASK: u32 = 0x000F; // MOD_ALT | MOD_CONTROL | MOD_SHIFT | MOD_WIN
const MOD_NOREPEAT: u32 = 0x4000;

/// Win32 `USAGE_PROPERTIES` (`winuser.h`, Microsoft Learn, `windows-rs`,
/// MinGW-w64 `winuser.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub(crate) struct UsageProperties {
    pub level: u16,
    pub page: u16,
    pub usage: u16,
    pub logical_minimum: i32,
    pub logical_maximum: i32,
    pub unit: u16,
    pub exponent: u16,
    pub count: u8,
    pub physical_minimum: i32,
    pub physical_maximum: i32,
}

/// Win32 `INPUT_INJECTION_VALUE` (`winuser.h`, Microsoft Learn, `windows-rs`,
/// MinGW-w64 `winuser.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct InputInjectionValue {
    pub page: u16,
    pub usage: u16,
    pub value: i32,
    pub index: u16,
}

const _: () = {
    assert!(size_of::<UsageProperties>() == 32);
    assert!(offset_of!(UsageProperties, level) == 0);
    assert!(offset_of!(UsageProperties, page) == 2);
    assert!(offset_of!(UsageProperties, usage) == 4);
    assert!(offset_of!(UsageProperties, logical_minimum) == 8);
    assert!(offset_of!(UsageProperties, logical_maximum) == 12);
    assert!(offset_of!(UsageProperties, unit) == 16);
    assert!(offset_of!(UsageProperties, exponent) == 18);
    assert!(offset_of!(UsageProperties, count) == 20);
    assert!(offset_of!(UsageProperties, physical_minimum) == 24);
    assert!(offset_of!(UsageProperties, physical_maximum) == 28);

    assert!(size_of::<InputInjectionValue>() == 12);
    assert!(offset_of!(InputInjectionValue, page) == 0);
    assert!(offset_of!(InputInjectionValue, usage) == 2);
    assert!(offset_of!(InputInjectionValue, value) == 4);
    assert!(offset_of!(InputInjectionValue, index) == 8);
};

// ===========================================================================
// Synthetic Input Device Injection
// ===========================================================================

struct SyntheticInputDevice {
    page: u16,
    ca_usage: u16,
    usages: Vec<UsageProperties>,
    live: Arc<()>,
}

// Disjoint from `0x5a00_0000` (synthetic pointer devices) and `0x3000_0000` (HID).
static NEXT_INPUT_DEVICE: AtomicUsize = AtomicUsize::new(0x5b00_0000);
static INPUT_DEVICES: OnceLock<Mutex<HashMap<usize, SyntheticInputDevice>>> = OnceLock::new();

fn input_devices() -> &'static Mutex<HashMap<usize, SyntheticInputDevice>> {
    INPUT_DEVICES.get_or_init(Default::default)
}

fn fail_bool(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

/// Initializes a guest-local synthetic HID input injection device
/// (`NtUserInitializeInputDeviceInjection`).
pub(crate) unsafe fn initialize_input_device_injection(
    page: u16,
    ca_usage: u16,
    usages: *const UsageProperties,
    c_usages: u32,
    hmonitor: HANDLE,
    visual_mode: u32,
    out_device: *mut HANDLE,
) -> BOOL {
    if page == 0
        || ca_usage == 0
        || !(1..=MAX_INJECTION_USAGES as u32).contains(&c_usages)
        || usages.is_null()
        || out_device.is_null()
        || !(1..=3).contains(&visual_mode)
    {
        return fail_bool(e::INVALID_PARAMETER);
    }
    if visual_mode == 2 {
        return fail_bool(e::NOT_SUPPORTED);
    }
    let usages_bytes = (c_usages as usize).saturating_mul(size_of::<UsageProperties>());
    if !guest::valid(usages as usize, usages_bytes, false)
        || !guest::valid(out_device as usize, size_of::<HANDLE>(), true)
    {
        return fail_bool(e::NOACCESS);
    }
    if !hmonitor.is_null() && monitor::dpi_for_monitor(hmonitor as usize).is_none() {
        return fail_bool(e::INVALID_MONITOR_HANDLE);
    }
    if !misc::station::on_interactive_station() {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }

    let mut parsed = Vec::with_capacity(c_usages as usize);
    for i in 0..c_usages as usize {
        let u = usages.add(i).read_unaligned();
        if u.page == 0
            || u.usage == 0
            || u.logical_minimum > u.logical_maximum
            || u.physical_minimum > u.physical_maximum
        {
            return fail_bool(e::INVALID_PARAMETER);
        }
        parsed.push(u);
    }

    let mut table = input_devices().lock().unwrap_or_else(|p| p.into_inner());
    if table.len() >= MAX_INJECTION_DEVICES {
        return fail_bool(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let id = loop {
        let cand = NEXT_INPUT_DEVICE.fetch_add(4, Ordering::Relaxed);
        if cand != 0 && !table.contains_key(&cand) {
            break cand;
        }
    };
    let live = Arc::new(());
    let weak_live = Arc::downgrade(&live);
    crate::misc::win32u::dial319::on_input_device_added(
        id, page, ca_usage, &parsed, weak_live.clone(),
    );
    crate::misc::win32u::ptp298::on_input_device_added(
        id,
        page,
        ca_usage,
        &parsed,
        weak_live,
    );
    table.insert(
        id,
        SyntheticInputDevice {
            page,
            ca_usage,
            usages: parsed,
            live,
        },
    );
    drop(table);

    if !crate::kernel32::memory::guest_io_accessible(out_device as usize, size_of::<HANDLE>(), true)
        || crate::kernel32::memory::write_guest_io_bytes(
            out_device.cast::<u8>(),
            &(id as u64).to_le_bytes(),
        ).is_err()
    {
        let _ = remove_input_device(id);
        return fail_bool(e::NOACCESS);
    }
    TRUE
}

/// Injects validated `INPUT_INJECTION_VALUE` packets into a live guest-local
/// synthetic input device (`NtUserInjectDeviceInput`), delivering a `RIM_TYPEHID`
/// `WM_INPUT` record to any matching `RegisterRawInputDevices` target.
pub(crate) unsafe fn inject_device_input(
    device: HANDLE,
    values: *const InputInjectionValue,
    count: u32,
) -> BOOL {
    if groups::injection_blocked() || !misc::station::on_interactive_station() {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    let id = device as usize;
    if id == 0 {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }
    if !(1..=MAX_INJECTION_VALUES as u32).contains(&count) || values.is_null() {
        return fail_bool(e::INVALID_PARAMETER);
    }
    let bytes = (count as usize).saturating_mul(size_of::<InputInjectionValue>());
    if !guest::valid(values as usize, bytes, false) {
        return fail_bool(e::NOACCESS);
    }

    let (page, ca_usage, usages, live_token) = {
        let table = input_devices().lock().unwrap_or_else(|p| p.into_inner());
        let Some(dev) = table.get(&id) else {
            return fail_bool(err::ERROR_INVALID_HANDLE);
        };
        (
            dev.page,
            dev.ca_usage,
            dev.usages.clone(),
            Arc::downgrade(&dev.live),
        )
    };

    let mut payload = Vec::with_capacity(bytes);
    let mut parsed_values = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let v = values.add(i).read_unaligned();
        let matched = usages.iter().find(|u| u.page == v.page && u.usage == v.usage);
        let Some(prop) = matched else {
            return fail_bool(e::INVALID_PARAMETER);
        };
        if v.value < prop.logical_minimum || v.value > prop.logical_maximum {
            return fail_bool(e::INVALID_PARAMETER);
        }
        parsed_values.push(v);
        payload.extend_from_slice(&v.page.to_le_bytes());
        payload.extend_from_slice(&v.usage.to_le_bytes());
        payload.extend_from_slice(&v.value.to_le_bytes());
        payload.extend_from_slice(&v.index.to_le_bytes());
        payload.extend_from_slice(&0u16.to_le_bytes());
    }

    if live_token.upgrade().is_none() {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }

    crate::misc::win32u::dial319::on_input_device_report(
        id, &live_token, page, ca_usage, &parsed_values,
    );
    if crate::misc::win32u::ptp298::on_input_device_report(
        id,
        &live_token,
        page,
        ca_usage,
        &parsed_values,
    ) && live_token.upgrade().is_some()
    {
        super::deliver_synthetic_hid_raw(id, page, ca_usage, &payload);
    }
    TRUE
}

/// Removes a synthetic input device handle created by
/// `initialize_input_device_injection`. Called by `DestroySyntheticPointerDevice`
/// / `NtUserRemoveInjectionDevice`.
pub(crate) fn remove_input_device(device: usize) -> bool {
    if super::generic309::remove_input_device(device) {
        return true;
    }
    if device == 0 {
        return false;
    }
    let Some(lock) = INPUT_DEVICES.get() else {
        return false;
    };
    let mut table = lock.lock().unwrap_or_else(|p| p.into_inner());
    let Some(removed) = table.remove(&device) else {
        return false;
    };
    drop(removed);
    crate::misc::win32u::dial319::on_input_device_removed(device);
    crate::misc::win32u::ptp298::on_input_device_removed(device);
    true
}

// ===========================================================================
// Shell-Routed Hotkeys (NtUserShellRegisterHotKey)
// ===========================================================================

#[derive(Clone, Copy)]
struct ShellHotKeyEntry {
    owner_hwnd: usize,
    owner_tid: u32,
    target_hwnd: usize,
    id: i32,
    mods: u32,
    norepeat: bool,
    vk: u32,
}

static SHELL_HOTKEYS: Mutex<Vec<ShellHotKeyEntry>> = Mutex::new(Vec::new());

fn prune_dead_shell_hotkeys(list: &mut Vec<ShellHotKeyEntry>) {
    list.retain(|entry| {
        if entry.owner_hwnd != 0 && !window::exists(entry.owner_hwnd) {
            return false;
        }
        if !window::exists(entry.target_hwnd) {
            return false;
        }
        if let Some(t) = crate::thread::find_by_tid(entry.owner_tid) {
            if t.exit_code().is_some() {
                return false;
            }
        }
        true
    });
}

/// Returns `true` if a live shell-routed hotkey matches `(mods, vk)`.
pub(crate) fn has_matching_shell_hotkey(mods: u32, vk: u32) -> bool {
    let norm = mods & MOD_MASK;
    let mut list = SHELL_HOTKEYS.lock().unwrap_or_else(|p| p.into_inner());
    prune_dead_shell_hotkeys(&mut list);
    list.iter().any(|e| e.mods == norm && e.vk == vk)
}

/// Dispatches a matching shell-routed hotkey by posting `WM_HOTKEY` directly
/// to its configured `target_hwnd`. Returns `true` if consumed.
pub(crate) fn try_dispatch_shell_hotkey(mods: u32, vk: u32, is_repeat: bool) -> bool {
    let norm = mods & MOD_MASK;
    let matched = {
        let mut list = SHELL_HOTKEYS.lock().unwrap_or_else(|p| p.into_inner());
        prune_dead_shell_hotkeys(&mut list);
        list.iter().find(|e| e.mods == norm && e.vk == vk).copied()
    };
    let Some(entry) = matched else {
        return false;
    };
    if is_repeat && entry.norepeat {
        return true;
    }
    let lparam = ((entry.mods & 0xFFFF) | ((entry.vk & 0xFFFF) << 16)) as u32 as isize;
    message::post_message(entry.target_hwnd, wm::HOTKEY, entry.id as usize, lparam);
    true
}

/// Registers a shell hotkey with optional alternate recipient window
/// (`NtUserShellRegisterHotKey`).
pub(crate) unsafe fn shell_register_hotkey(
    hwnd: HWND,
    id: i32,
    modifiers: i32,
    vk: u32,
    target_hwnd: HWND,
) -> BOOL {
    let mods = modifiers as u32;
    if vk == 0 || (mods & !(MOD_MASK | MOD_NOREPEAT)) != 0 {
        return fail_bool(e::INVALID_PARAMETER);
    }
    let h = hwnd as usize;
    let target = target_hwnd as usize;
    let tid = crate::teb::thread_id();

    if h != 0 {
        if h == window::DESKTOP_HWND {
            return fail_bool(e::INVALID_WINDOW_HANDLE);
        }
        match window::get(h) {
            Some(w) if !w.data().destroying && w.tid == tid => {}
            Some(w) if !w.data().destroying => return fail_bool(e::WINDOW_OF_OTHER_THREAD),
            _ => return fail_bool(e::INVALID_WINDOW_HANDLE),
        }
    }
    if target != 0 {
        if target == window::DESKTOP_HWND {
            return fail_bool(e::INVALID_WINDOW_HANDLE);
        }
        match window::get(target) {
            Some(w) if !w.data().destroying => {}
            _ => return fail_bool(e::INVALID_WINDOW_HANDLE),
        }
    }

    let norm = mods & MOD_MASK;
    let norepeat = (mods & MOD_NOREPEAT) != 0;

    // When no distinct alternate target window is requested, delegate directly
    // to USER32 RegisterHotKey after checking shell-table collisions so
    // UnregisterHotKey and standard collision semantics stay unified.
    if target == 0 || target == h {
        if has_matching_shell_hotkey(norm, vk) {
            return fail_bool(e::HOTKEY_ALREADY_REGISTERED);
        }
        return misc::RegisterHotKey(hwnd, id, mods, vk);
    }

    // Distinct target window: reject collisions with standard USER32 hotkeys
    // and existing shell-routed hotkeys.
    if misc::has_matching_hotkey(norm, vk) {
        return fail_bool(e::HOTKEY_ALREADY_REGISTERED);
    }
    let mut list = SHELL_HOTKEYS.lock().unwrap_or_else(|p| p.into_inner());
    prune_dead_shell_hotkeys(&mut list);
    if list.iter().any(|e| {
        e.mods == norm
            && e.vk == vk
            && !(e.owner_hwnd == h && e.owner_tid == tid && e.id == id && e.target_hwnd == target)
    }) {
        return fail_bool(e::HOTKEY_ALREADY_REGISTERED);
    }
    if let Some(existing) = list.iter_mut().find(|e| {
        e.owner_hwnd == h
            && e.owner_tid == tid
            && e.id == id
            && e.target_hwnd == target
            && e.mods == norm
            && e.vk == vk
    }) {
        existing.norepeat = norepeat;
    } else {
        list.push(ShellHotKeyEntry {
            owner_hwnd: h,
            owner_tid: tid,
            target_hwnd: target,
            id,
            mods: norm,
            norepeat,
            vk,
        });
    }
    TRUE
}

// ===========================================================================
// Modern-App Window Keyboard Intercept
// ===========================================================================

static KEYBOARD_INTERCEPT_WINDOWS: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

fn keyboard_intercepts() -> &'static Mutex<HashSet<usize>> {
    KEYBOARD_INTERCEPT_WINDOWS.get_or_init(Default::default)
}

/// Enables or disables per-window keyboard interception
/// (`NtUserEnableModernAppWindowKeyboardIntercept`). When enabled on the
/// focused/active window, incoming keydowns bypass hotkey interception and
/// flow directly to that window.
pub(crate) unsafe fn enable_modern_app_keyboard_intercept(hwnd: HWND, enable: BOOL) -> BOOL {
    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let tid = crate::teb::thread_id();
    match window::get(h) {
        Some(w) if !w.data().destroying && w.tid == tid => {}
        Some(w) if !w.data().destroying => return fail_bool(err::ERROR_ACCESS_DENIED),
        _ => return fail_bool(e::INVALID_WINDOW_HANDLE),
    }

    let mut set = keyboard_intercepts().lock().unwrap_or_else(|p| p.into_inner());
    set.retain(|&existing| window::exists(existing));
    if enable != FALSE {
        set.insert(h);
    } else {
        set.remove(&h);
    }
    TRUE
}

/// Returns `true` when `hwnd` is a live window opted into modern-app keyboard
/// interception.
pub(crate) fn keyboard_intercept_active(hwnd: usize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let Some(lock) = KEYBOARD_INTERCEPT_WINDOWS.get() else {
        return false;
    };
    let set = lock.lock().unwrap_or_else(|p| p.into_inner());
    set.contains(&hwnd) && window::exists(hwnd)
}
