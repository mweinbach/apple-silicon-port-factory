//! Win32 touch registration and gesture masks are per-HWND. The
//! GCF_INCLUDE_ANCESTORS query resolves each bit starting at the child.

use super::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const ALL: u32 = 1;
const GID_PAN: u32 = 4;
const CONFIG_SIZE: usize = 12;
const MAX_CONFIGS: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GestureConfig {
    id: u32,
    want: u32,
    block: u32,
}
const _: () = assert!(size_of::<GestureConfig>() == CONFIG_SIZE);

#[derive(Clone, Default)]
struct Choices {
    flags: Option<u32>,
    hit_testing: u32,
    gestures: [GestureConfig; 8],
}

static WINDOWS: OnceLock<Mutex<HashMap<usize, Choices>>> = OnceLock::new();

fn choices() -> &'static Mutex<HashMap<usize, Choices>> {
    WINDOWS.get_or_init(Default::default)
}

pub(super) fn forget(hwnd: usize) {
    if let Some(windows) = WINDOWS.get() {
        windows.lock().unwrap().remove(&hwnd);
    }
}

fn validate(hwnd: HWND, owner: bool) -> Result<usize, u32> {
    let id = hwnd as usize;
    let w = window::get(id).ok_or(e::INVALID_WINDOW_HANDLE)?;
    let tid = crate::teb::thread_id();
    if tid != w.tid && (owner || !misc::same_desktop(tid, w.tid)) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(id)
}

pub(super) fn flags(hwnd: usize) -> Option<u32> {
    WINDOWS.get()?.lock().unwrap().get(&hwnd)?.flags
}

pub unsafe extern "win64" fn RegisterTouchHitTestingWindow(hwnd: HWND, mode: u32) -> BOOL {
    let id = match validate(hwnd, true) {
        Ok(id) => id,
        Err(code) => return fail(code),
    };
    if mode > 2 {
        return fail(INVALID);
    }
    choices().lock().unwrap().entry(id).or_default().hit_testing = mode;
    TRUE
}

pub(super) fn hit_receiver(hwnd: usize) -> Option<usize> {
    let values = WINDOWS.get()?;
    let ancestors = chain(hwnd, true);
    let map = values.lock().unwrap();
    let mut receiver = None;
    for handle in ancestors {
        match map.get(&handle).map(|v| v.hit_testing) {
            // TOUCH_HIT_TESTING_NONE also excludes descendants.
            Some(2) => return None,
            Some(1) if receiver.is_none() => receiver = Some(handle),
            _ => (),
        }
    }
    receiver
}

pub unsafe extern "win64" fn RegisterTouchWindow(hwnd: HWND, flags: u32) -> BOOL {
    let id = match validate(hwnd, true) {
        Ok(id) => id,
        Err(code) => return fail(code),
    };
    // TWF_FINETOUCH disables coalescing. The virtual injection path
    // already preserves every frame and has no palm-classified samples.
    if flags & !3 != 0 {
        return fail(INVALID);
    }
    choices().lock().unwrap().entry(id).or_default().flags = Some(flags);
    TRUE
}

pub unsafe extern "win64" fn UnregisterTouchWindow(hwnd: HWND) -> BOOL {
    let id = match validate(hwnd, true) {
        Ok(id) => id,
        Err(code) => return fail(code),
    };
    if let Some(window) = choices().lock().unwrap().get_mut(&id) {
        window.flags = None;
    }
    TRUE
}

pub unsafe extern "win64" fn IsTouchWindow(hwnd: HWND, result: *mut u32) -> BOOL {
    let id = match validate(hwnd, false) {
        Ok(id) => id,
        Err(code) => return fail(code),
    };
    let registered = flags(id);
    if !result.is_null() {
        if !guest::valid(result as usize, 4, true) {
            return fail(err::ERROR_NOACCESS);
        }
        result.write_unaligned(registered.unwrap_or(0));
    }
    registered.is_some() as BOOL
}

fn mask(id: u32) -> Option<u32> {
    match id {
        GID_PAN => Some(0x1f),
        0 | 3 | 5..=7 => Some(ALL),
        _ => None,
    }
}

unsafe fn capture(count: usize, raw: *const u8, writing: bool) -> Result<Vec<GestureConfig>, u32> {
    if !(1..=MAX_CONFIGS).contains(&count) || raw.is_null() {
        return Err(INVALID);
    }
    if !guest::valid(raw as usize, count * CONFIG_SIZE, false)
        || (writing && !guest::valid(raw as usize, count * CONFIG_SIZE, true))
    {
        return Err(err::ERROR_NOACCESS);
    }
    let mut seen = 0u32;
    let mut all = Vec::with_capacity(count);
    for i in 0..count {
        let entry = raw
            .add(i * CONFIG_SIZE)
            .cast::<GestureConfig>()
            .read_unaligned();
        let allowed = mask(entry.id).ok_or(INVALID)?;
        if (entry.id == 0 && count != 1) || seen & (1 << entry.id) != 0 {
            return Err(INVALID);
        }
        if !writing && ((entry.want | entry.block) & !allowed != 0 || entry.want & entry.block != 0)
        {
            return Err(INVALID);
        }
        seen |= 1 << entry.id;
        all.push(entry);
    }
    Ok(all)
}

pub unsafe extern "win64" fn SetGestureConfig(
    hwnd: HWND,
    reserved: u32,
    count: u32,
    input: *const u8,
    size: u32,
) -> BOOL {
    if reserved != 0 || size as usize != CONFIG_SIZE {
        return fail(INVALID);
    }
    let id = match validate(hwnd, true) {
        Ok(id) => id,
        Err(code) => return fail(code),
    };
    let entries = match capture(count as usize, input, false) {
        Ok(items) => items,
        Err(code) => return fail(code),
    };
    let mut windows = choices().lock().unwrap();
    let state = windows.entry(id).or_default();
    // A global setting resets previous individual overrides. Specific
    // settings in a later call may then change just the requested IDs.
    if entries[0].id == 0 {
        state.gestures = Default::default();
    }
    for item in entries {
        state.gestures[item.id as usize] = item;
    }
    TRUE
}

fn chain(mut hwnd: usize, parents: bool) -> Vec<usize> {
    let mut ids = vec![hwnd];
    while parents && ids.len() < 64 {
        let Some(w) = window::get(hwnd) else { break };
        let d = w.data();
        if d.style & crate::user32::ws::CHILD == 0 || d.parent == 0 || ids.contains(&d.parent) {
            break;
        }
        hwnd = d.parent;
        ids.push(hwnd);
    }
    ids
}

fn resolve(ids: &[usize], id: u32) -> GestureConfig {
    let mut result = GestureConfig {
        id,
        ..Default::default()
    };
    let Some(windows) = WINDOWS.get() else {
        return result;
    };
    let windows = windows.lock().unwrap();
    for window in ids.iter().filter_map(|h| windows.get(h)) {
        let current = window.gestures[id as usize];
        let global = window.gestures[0];
        let undecided = !(result.want | result.block);
        result.want |= current.want & undecided;
        result.block |= current.block & undecided;
        if id != 0 && (result.want | result.block) & ALL == 0 {
            result.want |= global.want;
            result.block |= global.block;
        }
    }
    result
}

pub(super) fn pan(hwnd: usize) -> u32 {
    let flags = resolve(&chain(hwnd, true), GID_PAN);
    if flags.block & ALL != 0 {
        0
    } else {
        flags.want
    }
}

pub unsafe extern "win64" fn GetGestureConfig(
    hwnd: HWND,
    reserved: u32,
    flags: u32,
    count: *mut u32,
    output: *mut u8,
    size: u32,
) -> BOOL {
    if reserved != 0 || flags & !1 != 0 || size as usize != CONFIG_SIZE {
        return fail(INVALID);
    }
    let id = match validate(hwnd, false) {
        Ok(id) => id,
        Err(code) => return fail(code),
    };
    let n = match capacity(count) {
        Ok(n) => n,
        Err(code) => return fail(code),
    };
    let requests = match capture(n, output, true) {
        Ok(items) => items,
        Err(code) => return fail(code),
    };
    let chain = chain(id, flags == 1);
    for (i, request) in requests.iter().enumerate() {
        let result = resolve(&chain, request.id);
        output
            .add(i * CONFIG_SIZE)
            .cast::<GestureConfig>()
            .write_unaligned(result);
    }
    count.write_unaligned(n as u32);
    TRUE
}
