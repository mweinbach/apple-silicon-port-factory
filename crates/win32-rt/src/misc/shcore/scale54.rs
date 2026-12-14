//! SHCore scaling notification, design-mode scale, current-window tracker, and
//! window-monitor listener ordinals (#228, #240, #245-#246, #249-#255).
//!
//! Contracts verified against x64 SHCore 10.0.26100 (ordinal-only `-noname`
//! exports in Wine `shcore.spec`).

use crate::com::{com_call_add_ref, com_call_release, com_call_slot, register_static_vtable_once};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, HWND, S_OK};
use crate::user32::{guest, input, message, misc, monitor, window, LPARAM, LRESULT, WPARAM};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, Once, OnceLock};

const TYPE_E_ELEMENTNOTFOUND: HRESULT = 0x8002_802Bu32 as HRESULT;

const SCF_SCALE: usize = 1;
const SCF_PHYSICAL: usize = 2;

const GWL_STYLE: i32 = -16;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const GW_OWNER: u32 = 4;
const GA_PARENT: u32 = 1;

const SWP_SHOWWINDOW: u32 = 0x0040;
const SWP_HIDEWINDOW: u32 = 0x0080;

const WM_MOVE: u32 = 0x0003;
const WM_ACTIVATE: u32 = 0x0006;
const WM_WINDOWPOSCHANGED: u32 = 0x0047;
const WM_NCDESTROY: u32 = 0x0082;
const WM_CLOAKED_CHANGE: u32 = 0x0270;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_DPICHANGED_AFTERPARENT: u32 = 0x02E2;

const HOOK_CURRENT_WINDOW: u8 = 1;
const HOOK_MONITOR_TRACKER: u8 = 2;
const HOOK_SCALING_INFO: u8 = 4;

/// Held COM reference released only after locks are dropped and all in-flight
/// notification snapshots complete.
struct ComRef(usize);

impl ComRef {
    unsafe fn acquire(obj: *mut c_void, min_slots: usize) -> Result<Arc<Self>, HRESULT> {
        if !valid_com_vtable(obj, min_slots) {
            return Err(E_POINTER);
        }
        com_call_add_ref(obj);
        Ok(Arc::new(Self(obj as usize)))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for ComRef {
    fn drop(&mut self) {
        unsafe {
            let obj = self.0 as *mut c_void;
            if valid_com_vtable(obj, 3) {
                com_call_release(obj);
            }
        }
    }
}

unsafe fn valid_com_vtable(obj: *mut c_void, min_slots: usize) -> bool {
    let ptr = obj as usize;
    if !guest::valid(ptr, size_of::<usize>(), false) {
        return false;
    }
    let vtbl = (ptr as *const usize).read_unaligned();
    let Some(bytes) = min_slots.checked_mul(size_of::<usize>()) else {
        return false;
    };
    if !guest::valid(vtbl, bytes, false) {
        return false;
    }
    for slot in 0..min_slots {
        let method = (vtbl + slot * size_of::<usize>()) as *const usize;
        if method.read_unaligned() == 0 {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Per-thread WH_CALLWNDPROC window tracker hook (CThreadHook / CWindowHook)
// ---------------------------------------------------------------------------

struct WindowHookEntry {
    tid: u32,
    visible: bool,
    cloaked: bool,
    flags: u8,
}

#[derive(Default)]
struct HookState {
    thread_hooks: HashMap<u32, usize>,
    windows: HashMap<usize, WindowHookEntry>,
}

static HOOK_STATE: OnceLock<Mutex<HookState>> = OnceLock::new();
static WM_POS_CHANGED: OnceLock<u32> = OnceLock::new();

fn hook_state() -> &'static Mutex<HookState> {
    HOOK_STATE.get_or_init(|| Mutex::new(HookState::default()))
}

unsafe fn window_pos_changed_msg() -> u32 {
    *WM_POS_CHANGED.get_or_init(|| {
        let name = crate::strings::to_wide_z("{24CF051B-7E9E-4730-9B52-78E64066EE6A}");
        misc::RegisterWindowMessageW(name.as_ptr())
    })
}

unsafe fn ensure_window_hook(hwnd: HWND, flag: u8) -> Result<(), HRESULT> {
    let key = hwnd as usize;
    let tid = crate::teb::thread_id();
    let Some(win) = window::get(key) else {
        return Err(E_INVALIDARG);
    };
    if win.tid != tid {
        return Err(E_INVALIDARG);
    }
    let visible = (window::GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE) != 0;

    let need_hook = {
        let mut state = hook_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.windows.get_mut(&key) {
            entry.flags |= flag;
            return Ok(());
        }
        !state.thread_hooks.contains_key(&tid)
    };

    let installed_hhk = if need_hook {
        static REGISTER: Once = Once::new();
        let proc_addr = call_wnd_proc as *const () as usize;
        register_static_vtable_once(&REGISTER, &[proc_addr]);
        let hhk = misc::SetWindowsHookExW(misc::WH_CALLWNDPROC, proc_addr, null_mut(), tid);
        if hhk == 0 {
            return Err(E_OUTOFMEMORY);
        }
        Some(hhk)
    } else {
        None
    };

    let mut extra_hhk = None;
    let res = {
        let mut state = hook_state().lock().unwrap_or_else(|e| e.into_inner());
        let mut inserted_tid = false;
        let mut hook_ok = true;
        if let Some(hhk) = installed_hhk {
            if state.thread_hooks.contains_key(&tid) {
                extra_hhk = Some(hhk);
            } else if state.thread_hooks.try_reserve(1).is_ok() {
                state.thread_hooks.insert(tid, hhk);
                inserted_tid = true;
            } else {
                extra_hhk = Some(hhk);
                hook_ok = false;
            }
        }
        if !hook_ok {
            Err(E_OUTOFMEMORY)
        } else if let Some(entry) = state.windows.get_mut(&key) {
            entry.flags |= flag;
            Ok(())
        } else if state.windows.try_reserve(1).is_ok() {
            state.windows.insert(
                key,
                WindowHookEntry {
                    tid,
                    visible,
                    cloaked: false,
                    flags: flag,
                },
            );
            Ok(())
        } else {
            if inserted_tid {
                extra_hhk = state.thread_hooks.remove(&tid);
            }
            Err(E_OUTOFMEMORY)
        }
    };

    if let Some(hhk) = extra_hhk {
        misc::UnhookWindowsHookEx(hhk);
    }
    res
}

unsafe extern "win64" fn call_wnd_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let mut hhk_to_unhook = None;

    if code >= 0 && guest::valid(lparam as usize, size_of::<misc::CWPSTRUCT>(), false) {
        let cwp = (lparam as *const misc::CWPSTRUCT).read_unaligned();
        let pos_msg = window_pos_changed_msg();
        let mut wp_flags = None;
        if cwp.message == WM_WINDOWPOSCHANGED
            && guest::valid(cwp.lparam as usize, size_of::<window::WINDOWPOS>(), false)
        {
            let wp = (cwp.lparam as *const window::WINDOWPOS).read_unaligned();
            wp_flags = Some(wp.flags);
        }

        let dispatch = {
            let mut state = hook_state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = state.windows.get_mut(&cwp.hwnd) {
                let was_shown = entry.visible && !entry.cloaked;
                let mut moved = false;
                let mut activated = false;
                let mut destroyed = false;
                let mut dpi_changed = false;

                match cwp.message {
                    WM_MOVE => moved = true,
                    WM_ACTIVATE => activated = true,
                    WM_WINDOWPOSCHANGED => {
                        if let Some(f) = wp_flags {
                            if f & SWP_SHOWWINDOW != 0 {
                                entry.visible = true;
                            } else if f & SWP_HIDEWINDOW != 0 {
                                entry.visible = false;
                            }
                        }
                        moved = true;
                    }
                    WM_NCDESTROY => destroyed = true,
                    WM_CLOAKED_CHANGE => entry.cloaked = cwp.lparam == 0,
                    WM_DPICHANGED | WM_DPICHANGED_AFTERPARENT => dpi_changed = true,
                    m if pos_msg != 0 && m == pos_msg => moved = true,
                    _ => {}
                }

                let now_shown = entry.visible && !entry.cloaked;
                let vis_changed = if now_shown != was_shown {
                    Some(now_shown)
                } else {
                    None
                };
                let flags = entry.flags;
                let tid = entry.tid;

                if destroyed {
                    state.windows.remove(&cwp.hwnd);
                    if !state.windows.values().any(|w| w.tid == tid) {
                        hhk_to_unhook = state.thread_hooks.remove(&tid);
                    }
                }

                Some((flags, moved, activated, destroyed, dpi_changed, vis_changed))
            } else {
                None
            }
        };

        if let Some((flags, moved, activated, destroyed, dpi_changed, vis_changed)) = dispatch {
            if moved {
                if flags & HOOK_MONITOR_TRACKER != 0 {
                    monitor_tracker_notify(cwp.hwnd, 3, false);
                }
                if flags & HOOK_SCALING_INFO != 0 {
                    refresh_scaling_entry(cwp.hwnd, None);
                }
                if flags & HOOK_CURRENT_WINDOW != 0 {
                    current_window_moved(cwp.hwnd);
                }
            }
            if dpi_changed {
                if flags & HOOK_MONITOR_TRACKER != 0 {
                    monitor_tracker_notify(cwp.hwnd, 5, false);
                }
                if flags & HOOK_SCALING_INFO != 0 {
                    refresh_scaling_entry(cwp.hwnd, None);
                }
            }
            if activated && flags & HOOK_CURRENT_WINDOW != 0 {
                current_window_activation_changed();
            }
            if destroyed {
                if flags & HOOK_MONITOR_TRACKER != 0 {
                    monitor_tracker_notify(cwp.hwnd, 4, true);
                }
                if flags & HOOK_SCALING_INFO != 0 {
                    scaling_window_destroyed(cwp.hwnd);
                }
                if flags & HOOK_CURRENT_WINDOW != 0 {
                    current_window_destroyed(cwp.hwnd);
                }
            }
            if let Some(vis) = vis_changed {
                if flags & HOOK_CURRENT_WINDOW != 0 {
                    current_window_visibility_changed(cwp.hwnd, vis);
                }
            }
        }
    }

    let result = misc::CallNextHookEx(0, code, wparam, lparam);
    if let Some(hhk) = hhk_to_unhook {
        misc::UnhookWindowsHookEx(hhk);
    }
    result
}

// ---------------------------------------------------------------------------
// Scaling cache, design mode, window sinks & notifications (#228,#240,#245,#246,#249)
// ---------------------------------------------------------------------------

struct WindowNotification {
    hwnd: usize,
    msg: u32,
    cookie: u32,
}

struct SinkRegistration {
    sink: Arc<ComRef>,
    cookie: u32,
}

struct ScalingEntry {
    scale: u32,
    dpi: u32,
    design_scale: Option<u32>,
    next_cookie: u32,
    windows: Vec<WindowNotification>,
    sinks: Vec<SinkRegistration>,
}

impl ScalingEntry {
    fn next_token(&mut self) -> u32 {
        loop {
            self.next_cookie = self.next_cookie.wrapping_add(1).max(1);
            let candidate = self.next_cookie;
            if !self.windows.iter().any(|w| w.cookie == candidate)
                && !self.sinks.iter().any(|s| s.cookie == candidate)
            {
                return candidate;
            }
        }
    }
}

#[derive(Default)]
struct ScalingCache {
    design_scale: Option<u32>,
    entries: HashMap<usize, ScalingEntry>,
}

static SCALING_CACHE: OnceLock<Mutex<ScalingCache>> = OnceLock::new();

fn scaling_cache() -> &'static Mutex<ScalingCache> {
    SCALING_CACHE.get_or_init(|| Mutex::new(ScalingCache::default()))
}

unsafe fn prop_u32(hwnd: HWND, name: &str) -> u32 {
    if hwnd.is_null() {
        return 0;
    }
    window::GetPropW(hwnd, crate::strings::to_wide_z(name).as_ptr()) as u32
}

unsafe fn compute_window_scale_and_dpi(hwnd: HWND) -> (u32, u32) {
    let dpi = if hwnd.is_null() {
        monitor::primary_dpi()
    } else {
        monitor::dpi_for_window(hwnd as usize)
    };
    let system = super::scale_for_dpi(dpi) as u32;
    if hwnd.is_null() {
        return (system, dpi);
    }
    let mut ancestor = hwnd;
    for _ in 0..256 {
        if ancestor.is_null() {
            break;
        }
        if prop_u32(ancestor, "ViewPresentationModeForScaling") != 0 {
            return (150, dpi);
        }
        ancestor = window::GetAncestor(ancestor, GA_PARENT);
    }
    let base = if prop_u32(hwnd, "WindowLegacyScaleFactor") as u8 != 0 {
        match system {
            0..=128 => 100,
            129..=177 => 140,
            _ => 180,
        }
    } else {
        system
    };
    let override_pct = match prop_u32(hwnd, "WindowOverrideScaleFactor") {
        0 => 100,
        v => v,
    };
    (base.wrapping_mul(override_pct) / 100, dpi)
}

unsafe fn ensure_scaling_entry(hwnd: HWND) -> Result<(), HRESULT> {
    let key = hwnd as usize;
    {
        let cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.entries.contains_key(&key) {
            return Ok(());
        }
    }
    if !hwnd.is_null() {
        ensure_window_hook(hwnd, HOOK_SCALING_INFO)?;
    }
    let (computed_scale, dpi) = compute_window_scale_and_dpi(hwnd);
    let mut cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.entries.contains_key(&key) {
        return Ok(());
    }
    cache.entries.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    let design_scale = cache.design_scale;
    cache.entries.insert(
        key,
        ScalingEntry {
            scale: design_scale.unwrap_or(computed_scale),
            dpi,
            design_scale,
            next_cookie: 0,
            windows: Vec::new(),
            sinks: Vec::new(),
        },
    );
    Ok(())
}

unsafe fn refresh_scaling_entry(hwnd_key: usize, new_design: Option<u32>) {
    if hwnd_key != 0 && !window::exists(hwnd_key) {
        scaling_window_destroyed(hwnd_key);
        return;
    }
    let (computed_scale, new_dpi) = compute_window_scale_and_dpi(hwnd_key as HWND);
    let (flags, target_scale, window_targets, sink_targets) = {
        let mut cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = cache.entries.get_mut(&hwnd_key) else {
            return;
        };
        if let Some(ds) = new_design {
            entry.design_scale = Some(ds);
        }
        let target_scale = entry.design_scale.unwrap_or(computed_scale);
        let mut flags = 0usize;
        if target_scale != entry.scale {
            entry.scale = target_scale;
            flags |= SCF_SCALE;
        }
        if new_dpi != entry.dpi {
            entry.dpi = new_dpi;
            flags |= SCF_PHYSICAL;
        }
        if flags == 0 {
            return;
        }
        let wins: Vec<(usize, u32)> = entry.windows.iter().map(|w| (w.hwnd, w.msg)).collect();
        let sinks: Vec<Arc<ComRef>> = if flags & SCF_SCALE != 0 {
            entry.sinks.iter().map(|s| Arc::clone(&s.sink)).collect()
        } else {
            Vec::new()
        };
        (flags, target_scale, wins, sinks)
    };

    for (notify_hwnd, msg) in window_targets {
        if window::exists(notify_hwnd) {
            message::PostMessageW(notify_hwnd as HWND, msg, flags, 0);
        }
    }
    for sink in sink_targets {
        let obj = sink.as_ptr();
        if valid_com_vtable(obj, 4) {
            com_call_slot(obj, 3, target_scale as u64, 0, 0);
        }
    }
}

unsafe fn scaling_window_destroyed(hwnd_key: usize) {
    let removed = {
        let mut cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.entries.remove(&hwnd_key)
    };
    drop(removed);
}

/// Optional hook for `scales::display_scales_changed` to refresh all cached
/// window scaling registrations when host monitor scaling changes.
pub(super) unsafe fn refresh_all_windows() {
    let keys: Vec<usize> = {
        let cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.entries.keys().copied().collect()
    };
    for key in keys {
        refresh_scaling_entry(key, None);
    }
}

/// `#228` `SetDesignModeScaleFactor(device, scale)`: sets process-wide design-mode
/// scale factor and notifies all cached window/device scale subscribers.
pub(super) unsafe extern "win64" fn SetDesignModeScaleFactor(
    _device: i32,
    scale: u32,
) -> HRESULT {
    let keys: Vec<usize> = {
        let mut cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.design_scale = Some(scale);
        cache.entries.keys().copied().collect()
    };
    super::factory137::notify_device_sinks(scale);
    for key in keys {
        refresh_scaling_entry(key, Some(scale));
    }
    S_OK
}

/// `#240` `RegisterScaleChangeSinkForWindow(hwnd, sink, cookie)`: registers an
/// `IScaleChangeSink` (slot 3: `ScaleChanged(u32)`) on `hwnd` (or default device
/// scaling info when `hwnd` is NULL).
pub(super) unsafe extern "win64" fn RegisterScaleChangeSinkForWindow(
    hwnd: HWND,
    sink: *mut c_void,
    cookie: *mut u32,
) -> HRESULT {
    if !guest::valid(cookie as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    let sink_ref = match ComRef::acquire(sink, 4) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if let Err(hr) = ensure_scaling_entry(hwnd) {
        drop(sink_ref);
        return hr;
    }
    let key = hwnd as usize;
    let res = {
        let mut cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.entries.get_mut(&key) {
            if entry.sinks.try_reserve(1).is_err() {
                Err(E_OUTOFMEMORY)
            } else {
                let token = entry.next_token();
                entry.sinks.push(SinkRegistration {
                    sink: sink_ref,
                    cookie: token,
                });
                Ok(token)
            }
        } else {
            Err(E_INVALIDARG)
        }
    };
    match res {
        Ok(token) => {
            cookie.write_unaligned(token);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `#245` `RegisterScaleChangeNotificationsForWindow(hwnd_target, hwnd_notify, msg, cookie)`.
pub(super) unsafe extern "win64" fn RegisterScaleChangeNotificationsForWindow(
    hwnd_target: HWND,
    hwnd_notify: HWND,
    msg: u32,
    cookie: *mut u32,
) -> HRESULT {
    if !guest::valid(cookie as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    if !window::exists(hwnd_notify as usize) {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_scaling_entry(hwnd_target) {
        return hr;
    }
    let key = hwnd_target as usize;
    let res = {
        let mut cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.entries.get_mut(&key) {
            if entry.windows.try_reserve(1).is_err() {
                Err(E_OUTOFMEMORY)
            } else {
                let token = entry.next_token();
                entry.windows.push(WindowNotification {
                    hwnd: hwnd_notify as usize,
                    msg,
                    cookie: token,
                });
                Ok(token)
            }
        } else {
            Err(E_INVALIDARG)
        }
    };
    match res {
        Ok(token) => {
            cookie.write_unaligned(token);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `#246` `RevokeScaleChangeNotificationsForWindow(hwnd, cookie)`: revokes either
/// a window-message (`#245`) or sink (`#240`) registration for `hwnd`.
///
/// Matches Windows `CScalingInfoCache::GetWindowScalingInfo(..., LookupOnly)`:
/// non-null `hwnd` with no cached scaling info returns `S_OK`; a cached scaling
/// info (or `NULL` default device) without `cookie` returns `E_INVALIDARG`.
pub(super) unsafe extern "win64" fn RevokeScaleChangeNotificationsForWindow(
    hwnd: HWND,
    cookie: u32,
) -> HRESULT {
    let key = hwnd as usize;
    let mut removed_sink: Option<Arc<ComRef>> = None;
    let hr = {
        let mut cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = cache.entries.get_mut(&key) else {
            return if hwnd.is_null() { E_INVALIDARG } else { S_OK };
        };
        if let Some(pos) = entry.windows.iter().position(|w| w.cookie == cookie) {
            entry.windows.remove(pos);
            S_OK
        } else if let Some(pos) = entry.sinks.iter().position(|s| s.cookie == cookie) {
            removed_sink = Some(entry.sinks.remove(pos).sink);
            S_OK
        } else {
            E_INVALIDARG
        }
    };
    drop(removed_sink);
    hr
}

/// `#249` `UpdateScalingInfoCache()`: refreshes cached scaling info for all
/// tracked windows/devices and notifies subscribers whose values changed.
pub(super) unsafe extern "win64" fn UpdateScalingInfoCache() -> HRESULT {
    super::factory137::refresh_device_sinks();
    refresh_all_windows();
    S_OK
}

// ---------------------------------------------------------------------------
// Current window tracker (#250, #252, #254, #255)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CurrentWindowState {
    candidates: HashMap<usize, i32>,
    listeners: HashMap<u64, Arc<ComRef>>,
    current: usize,
    foreground: usize,
}

static CURRENT_WINDOW: OnceLock<Mutex<CurrentWindowState>> = OnceLock::new();

fn current_window_state() -> &'static Mutex<CurrentWindowState> {
    CURRENT_WINDOW.get_or_init(|| Mutex::new(CurrentWindowState::default()))
}

unsafe fn top_level_candidate_owner(candidates: &HashMap<usize, i32>, start: usize) -> usize {
    let mut best = start;
    let mut cur = start;
    for _ in 0..256 {
        if cur == 0 {
            break;
        }
        let is_child = (window::GetWindowLongW(cur as HWND, GWL_STYLE) as u32 & WS_CHILD) != 0;
        cur = if is_child {
            window::GetParent(cur as HWND) as usize
        } else {
            window::GetWindow(cur as HWND, GW_OWNER) as usize
        };
        if cur != 0 && candidates.contains_key(&cur) {
            best = cur;
        }
    }
    best
}

unsafe fn notify_current_window_listeners() {
    let snapshot: Vec<Arc<ComRef>> = {
        let state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.listeners.values().cloned().collect()
    };
    for listener in snapshot {
        let obj = listener.as_ptr();
        if valid_com_vtable(obj, 4) {
            com_call_slot(obj, 3, 0, 0, 0);
        }
    }
}

unsafe fn update_current_window(force_notify: bool) {
    let should_notify = {
        let mut state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.candidates.retain(|&h, _| window::exists(h));
        if state.foreground != 0 && !window::exists(state.foreground) {
            state.foreground = 0;
        }
        if state.current != 0 && !window::exists(state.current) {
            state.current = 0;
        }

        if state.foreground != 0 && state.candidates.contains_key(&state.foreground) {
            let next = top_level_candidate_owner(&state.candidates, state.foreground);
            state.foreground = next;
            let changed = state.current != next;
            state.current = next;
            changed || force_notify
        } else {
            let mut best_score = 0i32;
            let mut best_hwnd = 0usize;
            for (&h, &score) in &state.candidates {
                if score > best_score || (score == best_score && (best_hwnd == 0 || h < best_hwnd)) {
                    best_score = score;
                    best_hwnd = h;
                }
            }
            let cur_score = state.candidates.get(&state.current).copied().unwrap_or(0);
            if cur_score < best_score || (state.current == 0 && best_hwnd != 0) {
                let next = top_level_candidate_owner(&state.candidates, best_hwnd);
                let changed = state.current != next;
                state.current = next;
                changed || force_notify
            } else {
                force_notify
            }
        }
    };
    if should_notify {
        notify_current_window_listeners();
    }
}

unsafe fn current_window_moved(hwnd: usize) {
    let is_current = {
        let state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.current == hwnd
    };
    if is_current {
        notify_current_window_listeners();
    }
}

unsafe fn current_window_destroyed(hwnd: usize) {
    let cleared_current = {
        let mut state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let removed = state.candidates.remove(&hwnd).is_some();
        if state.foreground == hwnd {
            state.foreground = 0;
        }
        if removed && state.current == hwnd {
            state.current = 0;
            true
        } else {
            false
        }
    };
    if cleared_current {
        update_current_window(true);
    }
}

unsafe fn current_window_visibility_changed(hwnd: usize, visible: bool) {
    let need_update = {
        let mut state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(score) = state.candidates.get_mut(&hwnd) {
            *score = if visible { 2 } else { 0 };
            (state.current == hwnd && !visible) || (state.current != hwnd && visible)
        } else {
            false
        }
    };
    if need_update {
        update_current_window(false);
    }
}

unsafe fn current_window_activation_changed() {
    let fg = input::GetForegroundWindow() as usize;
    let fg = if fg != 0 && window::exists(fg) { fg } else { 0 };
    let need_update = {
        let mut state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if fg != state.foreground {
            state.foreground = fg;
            fg != state.current
        } else {
            false
        }
    };
    if need_update {
        update_current_window(false);
    }
}

/// `#250` `RegisterCurrentWindowChangeListener(listener, cookie)`: registers an
/// `ICurrentWindowChangeListener` (slot 3: `CurrentWindowChanged()`).
pub(super) unsafe extern "win64" fn RegisterCurrentWindowChangeListener(
    listener: *mut c_void,
    cookie: *mut u64,
) -> HRESULT {
    if !guest::valid(cookie as usize, size_of::<u64>(), true) {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    let listener_ref = match ComRef::acquire(listener, 4) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let key = listener as usize as u64;
    let res = {
        let mut state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.listeners.contains_key(&key) {
            Err(E_INVALIDARG)
        } else if state.listeners.try_reserve(1).is_err() {
            Err(E_OUTOFMEMORY)
        } else {
            state.listeners.insert(key, listener_ref);
            Ok(())
        }
    };
    match res {
        Ok(()) => {
            cookie.write_unaligned(key);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `#252` `UnregisterCurrentWindowChangeListener(cookie)`.
pub(super) unsafe extern "win64" fn UnregisterCurrentWindowChangeListener(cookie: u64) -> HRESULT {
    let removed = {
        let mut state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.listeners.remove(&cookie)
    };
    if removed.is_some() {
        drop(removed);
        S_OK
    } else {
        TYPE_E_ELEMENTNOTFOUND
    }
}

/// `#254` `AddCurrentWindowCandidate(hwnd)`.
pub(super) unsafe extern "win64" fn AddCurrentWindowCandidate(hwnd: HWND) -> HRESULT {
    let key = hwnd as usize;
    if key == 0 {
        return E_INVALIDARG;
    }
    {
        let state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.candidates.contains_key(&key) {
            return S_OK;
        }
    }
    if let Err(hr) = ensure_window_hook(hwnd, HOOK_CURRENT_WINDOW) {
        return hr;
    }
    let inserted = {
        let mut state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.candidates.contains_key(&key) {
            false
        } else {
            if state.candidates.try_reserve(1).is_err() {
                return E_OUTOFMEMORY;
            }
            state.candidates.insert(key, 1);
            true
        }
    };
    if inserted {
        update_current_window(false);
    }
    S_OK
}

/// `#255` `GetCurrentWindow(out)`.
pub(super) unsafe extern "win64" fn GetCurrentWindow(out: *mut HWND) -> HRESULT {
    if !guest::valid(out as usize, size_of::<HWND>(), true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let current = {
        let state = current_window_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.current != 0 && window::exists(state.current) {
            state.current as HWND
        } else {
            null_mut()
        }
    };
    out.write_unaligned(current);
    S_OK
}

// ---------------------------------------------------------------------------
// Per-window monitor/DPI/lifecycle listener tracker (#251, #253)
// ---------------------------------------------------------------------------

static WINDOW_TRACKERS: OnceLock<Mutex<HashMap<usize, HashMap<u64, Arc<ComRef>>>>> =
    OnceLock::new();

fn window_trackers() -> &'static Mutex<HashMap<usize, HashMap<u64, Arc<ComRef>>>> {
    WINDOW_TRACKERS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn monitor_tracker_notify(hwnd: usize, slot: usize, remove_all: bool) {
    let snapshot: Vec<Arc<ComRef>> = {
        let mut trackers = window_trackers().lock().unwrap_or_else(|e| e.into_inner());
        if remove_all {
            trackers
                .remove(&hwnd)
                .map(|m| m.into_values().collect())
                .unwrap_or_default()
        } else {
            trackers
                .get(&hwnd)
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default()
        }
    };
    for listener in snapshot {
        let obj = listener.as_ptr();
        if valid_com_vtable(obj, slot + 1) {
            com_call_slot(obj, slot, 0, 0, 0);
        }
    }
}

/// `#251` `RegisterWindowMonitorChangeListener(hwnd, listener, cookie)`: registers
/// an `IWindowMonitorChangeListener` (slot 3 `WindowMoved`, slot 4 `WindowDestroyed`,
/// slot 5 `WindowDpiChanged`) and adds `hwnd` as a current-window candidate.
pub(super) unsafe extern "win64" fn RegisterWindowMonitorChangeListener(
    hwnd: HWND,
    listener: *mut c_void,
    cookie: *mut u64,
) -> HRESULT {
    if !guest::valid(cookie as usize, size_of::<u64>(), true) {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    let listener_ref = match ComRef::acquire(listener, 6) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let hwnd_key = hwnd as usize;
    let has_tracker = {
        let trackers = window_trackers().lock().unwrap_or_else(|e| e.into_inner());
        trackers.contains_key(&hwnd_key)
    };
    if !has_tracker {
        if let Err(hr) = ensure_window_hook(hwnd, HOOK_MONITOR_TRACKER) {
            drop(listener_ref);
            return hr;
        }
        let hr = AddCurrentWindowCandidate(hwnd);
        if hr < 0 {
            drop(listener_ref);
            return hr;
        }
    }
    let key = listener as usize as u64;
    let res = {
        let mut trackers = window_trackers().lock().unwrap_or_else(|e| e.into_inner());
        if !trackers.contains_key(&hwnd_key) && trackers.try_reserve(1).is_err() {
            Err(E_OUTOFMEMORY)
        } else {
            let map = trackers.entry(hwnd_key).or_default();
            if map.contains_key(&key) {
                Err(E_INVALIDARG)
            } else if map.try_reserve(1).is_err() {
                Err(E_OUTOFMEMORY)
            } else {
                map.insert(key, listener_ref);
                Ok(())
            }
        }
    };
    match res {
        Ok(()) => {
            cookie.write_unaligned(key);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `#253` `UnregisterWindowMonitorChangeListener(hwnd, cookie)`.
pub(super) unsafe extern "win64" fn UnregisterWindowMonitorChangeListener(
    hwnd: HWND,
    cookie: u64,
) -> HRESULT {
    let hwnd_key = hwnd as usize;
    let mut removed = None;
    let found_tracker = {
        let mut trackers = window_trackers().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = trackers.get_mut(&hwnd_key) {
            removed = map.remove(&cookie);
            true
        } else {
            false
        }
    };
    if removed.is_some() {
        drop(removed);
        return S_OK;
    }
    if found_tracker {
        return TYPE_E_ELEMENTNOTFOUND;
    }
    let tid = crate::teb::thread_id();
    if window::get(hwnd_key).is_some_and(|w| w.tid == tid) {
        TYPE_E_ELEMENTNOTFOUND
    } else {
        E_INVALIDARG
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::register_vtable;
    use crate::types::{E_NOINTERFACE, FALSE, TRUE};
    use crate::user32::{MSG, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

    unsafe fn reset_state() {
        let removed_sinks: Vec<ScalingEntry> = {
            let mut cache = scaling_cache().lock().unwrap_or_else(|e| e.into_inner());
            cache.design_scale = None;
            cache.entries.drain().map(|(_, v)| v).collect()
        };
        drop(removed_sinks);
        let removed_cur: Vec<Arc<ComRef>> = {
            let mut state = current_window_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.candidates.clear();
            state.current = 0;
            state.foreground = 0;
            state.listeners.drain().map(|(_, v)| v).collect()
        };
        drop(removed_cur);
        let removed_mon: Vec<HashMap<u64, Arc<ComRef>>> = {
            let mut trackers = window_trackers().lock().unwrap_or_else(|e| e.into_inner());
            trackers.drain().map(|(_, v)| v).collect()
        };
        drop(removed_mon);
        let hooks: Vec<usize> = {
            let mut state = hook_state().lock().unwrap_or_else(|e| e.into_inner());
            state.windows.clear();
            state.thread_hooks.drain().map(|(_, h)| h).collect()
        };
        for hhk in hooks {
            misc::UnhookWindowsHookEx(hhk);
        }
    }

    #[repr(C)]
    struct MockSink {
        vtbl: *const usize,
        refs: AtomicI32,
        calls: AtomicU32,
        last_scale: AtomicU32,
    }

    unsafe extern "win64" fn sink_qi(
        _this: *mut c_void,
        _iid: *const c_void,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(null_mut());
        }
        E_NOINTERFACE
    }
    unsafe extern "win64" fn sink_add_ref(this: *mut c_void) -> u32 {
        let s = &*(this as *const MockSink);
        (s.refs.fetch_add(1, Ordering::SeqCst) + 1) as u32
    }
    unsafe extern "win64" fn sink_release(this: *mut c_void) -> u32 {
        let s = &*(this as *const MockSink);
        (s.refs.fetch_sub(1, Ordering::SeqCst) - 1) as u32
    }
    unsafe extern "win64" fn sink_changed(this: *mut c_void, scale: u32) -> HRESULT {
        let s = &*(this as *const MockSink);
        s.last_scale.store(scale, Ordering::SeqCst);
        s.calls.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    #[repr(C)]
    struct MockCurListener {
        vtbl: *const usize,
        refs: AtomicI32,
        calls: AtomicU32,
    }

    unsafe extern "win64" fn cur_add_ref(this: *mut c_void) -> u32 {
        let l = &*(this as *const MockCurListener);
        (l.refs.fetch_add(1, Ordering::SeqCst) + 1) as u32
    }
    unsafe extern "win64" fn cur_release(this: *mut c_void) -> u32 {
        let l = &*(this as *const MockCurListener);
        (l.refs.fetch_sub(1, Ordering::SeqCst) - 1) as u32
    }
    unsafe extern "win64" fn cur_changed(this: *mut c_void) -> HRESULT {
        let l = &*(this as *const MockCurListener);
        l.calls.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    #[repr(C)]
    struct MockMonListener {
        vtbl: *const usize,
        refs: AtomicI32,
        moved: AtomicU32,
        destroyed: AtomicU32,
        dpi: AtomicU32,
    }

    unsafe extern "win64" fn mon_add_ref(this: *mut c_void) -> u32 {
        let l = &*(this as *const MockMonListener);
        (l.refs.fetch_add(1, Ordering::SeqCst) + 1) as u32
    }
    unsafe extern "win64" fn mon_release(this: *mut c_void) -> u32 {
        let l = &*(this as *const MockMonListener);
        (l.refs.fetch_sub(1, Ordering::SeqCst) - 1) as u32
    }
    unsafe extern "win64" fn mon_moved(this: *mut c_void) -> HRESULT {
        let l = &*(this as *const MockMonListener);
        l.moved.fetch_add(1, Ordering::SeqCst);
        S_OK
    }
    unsafe extern "win64" fn mon_destroyed(this: *mut c_void) -> HRESULT {
        let l = &*(this as *const MockMonListener);
        l.destroyed.fetch_add(1, Ordering::SeqCst);
        S_OK
    }
    unsafe extern "win64" fn mon_dpi(this: *mut c_void) -> HRESULT {
        let l = &*(this as *const MockMonListener);
        l.dpi.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    #[test]
    fn scale_sinks_notifications_cache_update_and_design_mode() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            reset_state();
            let _queue = message::current_queue();
            let hwnd = window::create_virtual_dialog_hwnd(
                "Scale54Target",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let uncached = window::create_virtual_dialog_hwnd(
                "Scale54Uncached",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            assert!(!hwnd.is_null() && !uncached.is_null());

            let vtbl = register_vtable([
                sink_qi as *const () as usize,
                sink_add_ref as *const () as usize,
                sink_release as *const () as usize,
                sink_changed as *const () as usize,
            ]);
            let mut sink = MockSink {
                vtbl: vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                calls: AtomicU32::new(0),
                last_scale: AtomicU32::new(0),
            };
            let sink_ptr = (&mut sink as *mut MockSink).cast::<c_void>();

            // Invalid pointer / window checks.
            let mut raw = [0xaau8; 6];
            let unaligned = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(RegisterScaleChangeSinkForWindow(hwnd, sink_ptr, null_mut()), E_POINTER);
            assert_eq!(RegisterScaleChangeSinkForWindow(hwnd, null_mut(), unaligned), E_POINTER);
            assert_eq!(unaligned.read_unaligned(), 0);
            assert_eq!(
                RegisterScaleChangeNotificationsForWindow(hwnd, null_mut(), 0x8401, unaligned),
                E_INVALIDARG
            );
            assert_eq!(
                RegisterScaleChangeNotificationsForWindow(hwnd, hwnd, 0x8401, null_mut()),
                E_POINTER
            );

            // Register sink (#240) and message (#245) on hwnd with unaligned cookies.
            assert_eq!(RegisterScaleChangeSinkForWindow(hwnd, sink_ptr, unaligned), S_OK);
            let sink_cookie = unaligned.read_unaligned();
            assert_ne!(sink_cookie, 0);
            assert_eq!((raw[0], raw[5]), (0xaa, 0xaa));
            assert_eq!(sink.refs.load(Ordering::SeqCst), 2);

            const NOTIFY: u32 = 0x8401;
            let mut msg_cookie = 0u32;
            assert_eq!(
                RegisterScaleChangeNotificationsForWindow(hwnd, hwnd, NOTIFY, &mut msg_cookie),
                S_OK
            );
            assert_ne!(msg_cookie, 0);
            assert_ne!(msg_cookie, sink_cookie);

            // #249 UpdateScalingInfoCache observes WindowOverrideScaleFactor change.
            let ovr_name = crate::strings::to_wide_z("WindowOverrideScaleFactor");
            assert_ne!(window::SetPropW(hwnd, ovr_name.as_ptr(), 150), FALSE);
            assert_eq!(UpdateScalingInfoCache(), S_OK);
            assert_eq!(sink.calls.load(Ordering::SeqCst), 1);
            let expected = (super::super::scale_for_dpi(monitor::dpi_for_window(hwnd as usize))
                as u32)
                * 150
                / 100;
            assert_eq!(sink.last_scale.load(Ordering::SeqCst), expected);
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, NOTIFY, NOTIFY, message::PM_REMOVE),
                TRUE
            );
            assert_ne!(msg.wparam & SCF_SCALE, 0);
            assert_eq!(msg.lparam, 0);

            // Repeating #249 with no change does not re-notify.
            assert_eq!(UpdateScalingInfoCache(), S_OK);
            assert_eq!(sink.calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, NOTIFY, NOTIFY, message::PM_REMOVE),
                FALSE
            );
            window::RemovePropW(hwnd, ovr_name.as_ptr());

            // #228 SetDesignModeScaleFactor pushes scale to both sink and message.
            assert_eq!(SetDesignModeScaleFactor(1, 200), S_OK);
            assert_eq!(sink.calls.load(Ordering::SeqCst), 2);
            assert_eq!(sink.last_scale.load(Ordering::SeqCst), 200);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, NOTIFY, NOTIFY, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(SetDesignModeScaleFactor(1, 200), S_OK);
            assert_eq!(sink.calls.load(Ordering::SeqCst), 2);

            // #246 uncached window returns S_OK; cached window with bad cookie returns E_INVALIDARG.
            assert_eq!(RevokeScaleChangeNotificationsForWindow(uncached, 999), S_OK);
            assert_eq!(RevokeScaleChangeNotificationsForWindow(hwnd, 999), E_INVALIDARG);
            assert_eq!(RevokeScaleChangeNotificationsForWindow(hwnd, sink_cookie), S_OK);
            assert_eq!(sink.refs.load(Ordering::SeqCst), 1);
            assert_eq!(RevokeScaleChangeNotificationsForWindow(hwnd, sink_cookie), E_INVALIDARG);

            // After revoking sink, #228 still posts message but no longer calls sink.
            assert_eq!(SetDesignModeScaleFactor(1, 140), S_OK);
            assert_eq!(sink.calls.load(Ordering::SeqCst), 2);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, NOTIFY, NOTIFY, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(RevokeScaleChangeNotificationsForWindow(hwnd, msg_cookie), S_OK);

            assert_ne!(window::DestroyWindow(uncached), FALSE);
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
            reset_state();
        }
    }

    #[test]
    fn current_window_and_monitor_listeners_track_lifecycle_and_validate_callbacks() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            reset_state();
            let _queue = message::current_queue();
            let w1 = window::create_virtual_dialog_hwnd(
                "Cur54One",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let w2 = window::create_virtual_dialog_hwnd(
                "Cur54Two",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            assert!(!w1.is_null() && !w2.is_null());

            let mut hwnd_raw = [0x55u8; 10];
            let unaligned_hwnd = hwnd_raw.as_mut_ptr().add(1).cast::<HWND>();
            assert_eq!(GetCurrentWindow(null_mut()), E_POINTER);
            assert_eq!(GetCurrentWindow(unaligned_hwnd), S_OK);
            assert!(unaligned_hwnd.read_unaligned().is_null());
            assert_eq!((hwnd_raw[0], hwnd_raw[9]), (0x55, 0x55));

            let cur_vtbl = register_vtable([
                sink_qi as *const () as usize,
                cur_add_ref as *const () as usize,
                cur_release as *const () as usize,
                cur_changed as *const () as usize,
            ]);
            let mut cur_listener = MockCurListener {
                vtbl: cur_vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                calls: AtomicU32::new(0),
            };
            let cur_ptr = (&mut cur_listener as *mut MockCurListener).cast::<c_void>();

            let mut cookie_raw = [0x66u8; 10];
            let unaligned_cookie = cookie_raw.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(RegisterCurrentWindowChangeListener(null_mut(), unaligned_cookie), E_POINTER);
            assert_eq!(RegisterCurrentWindowChangeListener(cur_ptr, null_mut()), E_POINTER);
            assert_eq!(RegisterCurrentWindowChangeListener(cur_ptr, unaligned_cookie), S_OK);
            let cur_cookie = unaligned_cookie.read_unaligned();
            assert_ne!(cur_cookie, 0);
            assert_eq!((cookie_raw[0], cookie_raw[9]), (0x66, 0x66));
            assert_eq!(cur_listener.refs.load(Ordering::SeqCst), 2);
            // Duplicate registration rejected with E_INVALIDARG.
            assert_eq!(
                RegisterCurrentWindowChangeListener(cur_ptr, unaligned_cookie),
                E_INVALIDARG
            );
            assert_eq!(cur_listener.refs.load(Ordering::SeqCst), 2);

            // #254 + #255 candidate selection and visibility promotion.
            assert_eq!(AddCurrentWindowCandidate(null_mut()), E_INVALIDARG);
            assert_eq!(AddCurrentWindowCandidate(w1), S_OK);
            assert_eq!(GetCurrentWindow(unaligned_hwnd), S_OK);
            assert_eq!(unaligned_hwnd.read_unaligned(), w1);
            assert_eq!(cur_listener.calls.load(Ordering::SeqCst), 1);

            assert_eq!(AddCurrentWindowCandidate(w2), S_OK);
            assert_eq!(GetCurrentWindow(unaligned_hwnd), S_OK);
            assert_eq!(unaligned_hwnd.read_unaligned(), w1);

            window::ShowWindow(w2, 8); // SW_SHOWNA
            assert_eq!(GetCurrentWindow(unaligned_hwnd), S_OK);
            assert_eq!(unaligned_hwnd.read_unaligned(), w2);
            let after_show = cur_listener.calls.load(Ordering::SeqCst);
            assert!(after_show >= 2);

            window::ShowWindow(w2, 0); // SW_HIDE
            assert_eq!(GetCurrentWindow(unaligned_hwnd), S_OK);
            assert_eq!(unaligned_hwnd.read_unaligned(), w1);

            // #251 / #253 monitor change listener on w2.
            let mon_vtbl = register_vtable([
                sink_qi as *const () as usize,
                mon_add_ref as *const () as usize,
                mon_release as *const () as usize,
                mon_moved as *const () as usize,
                mon_destroyed as *const () as usize,
                mon_dpi as *const () as usize,
            ]);
            let mut mon_listener = MockMonListener {
                vtbl: mon_vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                moved: AtomicU32::new(0),
                destroyed: AtomicU32::new(0),
                dpi: AtomicU32::new(0),
            };
            let mon_ptr = (&mut mon_listener as *mut MockMonListener).cast::<c_void>();
            let mut mon_cookie = 0u64;
            assert_eq!(
                RegisterWindowMonitorChangeListener(null_mut(), mon_ptr, &mut mon_cookie),
                E_INVALIDARG
            );
            assert_eq!(
                RegisterWindowMonitorChangeListener(w2, mon_ptr, &mut mon_cookie),
                S_OK
            );
            assert_ne!(mon_cookie, 0);
            assert_eq!(mon_listener.refs.load(Ordering::SeqCst), 2);
            assert_eq!(
                RegisterWindowMonitorChangeListener(w2, mon_ptr, &mut mon_cookie),
                E_INVALIDARG
            );

            assert_ne!(window::MoveWindow(w2, 30, 40, 120, 90, FALSE), FALSE);
            assert!(mon_listener.moved.load(Ordering::SeqCst) >= 1);
            message::SendMessageW(w2, WM_DPICHANGED, (144 << 16) | 144, 0);
            assert_eq!(mon_listener.dpi.load(Ordering::SeqCst), 1);

            // Destroy w2 delivers WindowDestroyed and releases listener ref.
            assert_ne!(window::DestroyWindow(w2), FALSE);
            assert_eq!(mon_listener.destroyed.load(Ordering::SeqCst), 1);
            assert_eq!(mon_listener.refs.load(Ordering::SeqCst), 1);
            assert_eq!(
                UnregisterWindowMonitorChangeListener(w2, mon_cookie),
                E_INVALIDARG
            );

            // Unregister unknown cookie on valid untracked w1 -> TYPE_E_ELEMENTNOTFOUND.
            assert_eq!(
                UnregisterWindowMonitorChangeListener(w1, 0xdead),
                TYPE_E_ELEMENTNOTFOUND
            );

            // Destroy w1 clears current window to NULL.
            assert_ne!(window::DestroyWindow(w1), FALSE);
            assert_eq!(GetCurrentWindow(unaligned_hwnd), S_OK);
            assert!(unaligned_hwnd.read_unaligned().is_null());

            assert_eq!(UnregisterCurrentWindowChangeListener(cur_cookie), S_OK);
            assert_eq!(cur_listener.refs.load(Ordering::SeqCst), 1);
            assert_eq!(
                UnregisterCurrentWindowChangeListener(cur_cookie),
                TYPE_E_ELEMENTNOTFOUND
            );
            reset_state();
        }
    }
}
