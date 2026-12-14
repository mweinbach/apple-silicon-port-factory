//! Process-local keyboard layout list and per-thread input locale.
//! API contracts: Wine 12.0-rc2 dlls/user32/input.c, dlls/win32u/input.c,
//! include/winuser.h, Microsoft Learn LoadKeyboardLayoutW and
//! ActivateKeyboardLayout. This runtime admits the built-in US translator
//! and registered guest IMEs. It has no host keyboard preference setter.

use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

pub(crate) const DEFAULT: usize = 0x0409_0409;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_BUSY: u32 = 170;
const ERROR_INVALID_KEYBOARD_HANDLE: u32 = 1457;
const KLF_ACTIVATE: u32 = 1;
const KLF_SUBSTITUTE_OK: u32 = 2;
const KLF_REORDER: u32 = 8;
const KLF_NOTELLSHELL: u32 = 0x80;
const KLF_SETFORPROCESS: u32 = 0x100;

struct Layouts {
    order: Vec<usize>,
    active: HashMap<u32, usize>,
    pending: HashMap<u32, (usize, usize)>,
    retiring: HashSet<usize>,
}

impl Default for Layouts {
    fn default() -> Self {
        Self {
            order: vec![DEFAULT],
            active: HashMap::new(),
            pending: HashMap::new(),
            retiring: HashSet::new(),
        }
    }
}

impl Layouts {
    fn in_use(&self, hkl: usize) -> bool {
        hkl == DEFAULT
            || self.active.values().any(|&v| v == hkl)
            || self.pending.values().any(|&(a, b)| a == hkl || b == hkl)
    }
    fn current(&self, tid: u32) -> usize {
        self.active.get(&tid).copied().unwrap_or(DEFAULT)
    }
    fn select(&self, tid: u32, hkl: usize) -> Option<usize> {
        let current = self.current(tid);
        let i = self.order.iter().position(|&v| v == current)?;
        let n = self.order.len();
        let hkl = match hkl {
            0 => self.order[(i + n - 1) % n],
            1 => self.order[(i + 1) % n],
            value if self.order.contains(&value) => value,
            _ => return None,
        };
        (!self.retiring.contains(&hkl)).then_some(hkl)
    }
}

static TABLE: OnceLock<Mutex<Layouts>> = OnceLock::new();

fn table() -> &'static Mutex<Layouts> {
    TABLE.get_or_init(Default::default)
}

struct Owner(u32);

impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(lock) = TABLE.get() {
            let mut layouts = lock.lock().unwrap_or_else(|e| e.into_inner());
            layouts.active.remove(&self.0);
            layouts.pending.remove(&self.0);
        }
    }
}

thread_local! {
    static OWNER:Owner=Owner(crate::teb::thread_id());
    static CURRENT:std::cell::Cell<usize> = const { std::cell::Cell::new(DEFAULT) };
}

pub(crate) fn active(hkl: usize) -> bool {
    TABLE
        .get()
        .is_some_and(|lock| lock.lock().unwrap().in_use(hkl))
}

/// Switches the calling thread's active keyboard layout handle (`NtUserSetThreadLayoutHandles`).
/// Validates `new_hkl` is loaded (or default US `0x0409_0409`) and, when `old_hkl` is non-zero,
/// verifies it matches the thread's current active layout.
pub(crate) fn set_thread_layout_handles(new_hkl: usize, old_hkl: usize) -> BOOL {
    let Some(next) = canonical(new_hkl) else {
        set_error(ERROR_INVALID_KEYBOARD_HANDLE);
        return FALSE;
    };
    let tid = crate::teb::thread_id();
    if OWNER.try_with(|_| ()).is_err() {
        return FALSE;
    }
    let mut state = table().lock().unwrap_or_else(|e| e.into_inner());
    let cur = state.current(tid);
    if old_hkl != 0 {
        let Some(expected) = canonical(old_hkl) else {
            set_error(ERROR_INVALID_KEYBOARD_HANDLE);
            return FALSE;
        };
        if cur != expected {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
    }
    if !state.order.contains(&next) || state.retiring.contains(&next) {
        set_error(ERROR_INVALID_KEYBOARD_HANDLE);
        return FALSE;
    }
    state.active.insert(tid, next);
    drop(state);
    CURRENT.with(|slot| slot.set(next));
    TRUE
}

pub(super) fn current(tid: u32) -> usize {
    // The input backend may request layout information while processing
    // native events. Never adopt the platform main thread to read this TLS.
    if tid == 0 {
        return CURRENT.try_with(std::cell::Cell::get).unwrap_or(DEFAULT);
    }
    TABLE
        .get()
        .map_or(DEFAULT, |lock| lock.lock().unwrap().current(tid))
}

pub(super) unsafe fn list(count: i32, out: *mut usize) -> i32 {
    if count < 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let values = table().lock().unwrap().order.clone();
    if count == 0 || out.is_null() {
        return values.len() as i32;
    }
    let n = values.len().min(count as usize);
    if !crate::user32::guest::valid(out as usize, n * 8, true) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    for (i, value) in values.into_iter().take(n).enumerate() {
        out.add(i).write_unaligned(value);
    }
    n as i32
}

pub(super) unsafe fn name(out: *mut u8, wide: bool) -> BOOL {
    if !crate::user32::guest::valid(out as usize, if wide { 18 } else { 9 }, true) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let value = current(0);
    let klid = if value == DEFAULT { 0x0409 } else { value };
    let text = format!("{klid:08X}");
    if wide {
        crate::strings::write_wide_z(out.cast(), 9, &text);
    } else {
        crate::strings::write_ansi_z(out, 9, &text);
    }
    TRUE
}

fn canonical(value: usize) -> Option<usize> {
    let raw = value as u32;
    (value == raw as usize || value == raw as i32 as usize).then_some(raw as usize)
}

unsafe fn substitution(key: &str) -> Option<String> {
    let subkey = crate::strings::to_wide_z(r"Keyboard Layout\Substitutes");
    let name = crate::strings::to_wide_z(key);
    let mut out = [0u16; 9];
    let mut bytes = 18u32;
    if crate::advapi32::RegGetValueW(
        0x8000_0001usize as HANDLE,
        subkey.as_ptr(),
        name.as_ptr(),
        2,
        std::ptr::null_mut(),
        out.as_mut_ptr().cast(),
        &mut bytes,
    ) != 0
        || bytes != 18
        || out[8] != 0
    {
        return None;
    }
    String::from_utf16(&out[..8]).ok()
}

fn parse_klid(s: &str) -> Option<usize> {
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = usize::from_str_radix(s, 16).ok()?;
    match value {
        0x0409 | DEFAULT => Some(DEFAULT),
        _ if value >> 28 == 0xe && value as u16 != 0 => Some(value),
        _ => None,
    }
}

pub(super) unsafe fn load(name: *const u8, ansi: bool, flags: u32) -> usize {
    load_checked(name, ansi, flags, None)
}

pub(crate) unsafe fn load_checked(
    name: *const u8, ansi: bool, flags: u32, expected: Option<usize>,
) -> usize {
    let Some(mut value) = crate::user32::guest::text(name, ansi, 9) else {
        set_error(e::INVALID_PARAMETER);
        return 0;
    };
    if flags
        & !(KLF_ACTIVATE | KLF_SUBSTITUTE_OK | KLF_REORDER | KLF_NOTELLSHELL | KLF_SETFORPROCESS)
        != 0
    {
        log::warn!("LoadKeyboardLayout: unsupported process-local layout flags {flags:#x}");
        set_error(e::NOT_SUPPORTED);
        return 0;
    }
    if flags & KLF_SUBSTITUTE_OK != 0 {
        value = substitution(&value).unwrap_or(value);
    }
    let Some(hkl) = parse_klid(&value) else {
        log::warn!("LoadKeyboardLayout: no keyboard translation backend for this layout");
        set_error(ERROR_INVALID_KEYBOARD_HANDLE);
        return 0;
    };
    // Check the substituted layout before loading an IME or activating it.
    if expected.is_some_and(|id| id != hkl) {
        set_error(ERROR_INVALID_KEYBOARD_HANDLE);
        return 0;
    }
    if hkl != DEFAULT && crate::misc::imm32::ImmLoadIME(hkl) == FALSE {
        set_error(ERROR_INVALID_KEYBOARD_HANDLE);
        return 0;
    }
    {
        let mut state = table().lock().unwrap();
        if state.retiring.contains(&hkl) {
            set_error(ERROR_BUSY);
            return 0;
        }
        if !state.order.contains(&hkl) {
            state.order.push(hkl);
        }
    }
    if flags & (KLF_ACTIVATE | KLF_REORDER) != 0 && activate(hkl, flags & KLF_REORDER) == 0 {
        return 0;
    }
    hkl
}

pub(super) unsafe fn activate(layout: usize, flags: u32) -> usize {
    // KLF_SETFORPROCESS is unused by Windows 8 and later. The scope
    // of a layout change here is the caller's virtual input thread.
    if flags & !(KLF_REORDER | KLF_SETFORPROCESS) != 0 {
        log::warn!("ActivateKeyboardLayout: unsupported lock-key or layout flags {flags:#x}");
        set_error(e::NOT_SUPPORTED);
        return 0;
    }
    let tid = crate::teb::thread_id();
    if OWNER.try_with(|_| ()).is_err() {
        return 0;
    }
    let (old, next) = {
        let mut state = table().lock().unwrap();
        let Some(next) = canonical(layout).and_then(|h| state.select(tid, h)) else {
            set_error(ERROR_INVALID_KEYBOARD_HANDLE);
            return 0;
        };
        let old = state.current(tid);
        if state.pending.contains_key(&tid) {
            set_error(ERROR_BUSY);
            return 0;
        }
        state.pending.insert(tid, (old, next));
        state.active.insert(tid, next);
        (old, next)
    };
    // Select each input context on its owning thread. The two layout
    // handles stay reserved through reentrant IME callbacks and rollback.
    CURRENT.with(|slot| slot.set(next));
    let ok = old == next || crate::misc::imm32::switch_layout(old, next);
    if !ok {
        CURRENT.with(|slot| slot.set(old));
    }
    {
        let mut state = table().lock().unwrap();
        state.pending.remove(&tid);
        if !ok {
            state.active.insert(tid, old);
            set_error(ERROR_BUSY);
            return 0;
        }
        if let Some(i) = state.order.iter().position(|&key| key == next) {
            if flags & KLF_REORDER != 0 {
                state.order[..=i].rotate_right(1);
            } else {
                state.order.rotate_left(i);
            }
        }
    }
    if old != next {
        // WM_INPUTLANGCHANGE goes to the focus or active window. Avoid
        // sending synchronously to another input thread's focus target.
        let hwnd = [focus_window(), active_window()]
            .into_iter()
            .find(|&h| crate::user32::window::get(h).is_some_and(|w| w.tid == tid));
        if let Some(hwnd) = hwnd {
            crate::user32::message::SendMessageW(hwnd as HWND, 0x0051, 1, next as isize);
        }
    }
    old
}

pub(super) unsafe fn unload(layout: usize) -> BOOL {
    let Some(hkl) = canonical(layout) else {
        set_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    {
        let mut state = table().lock().unwrap();
        if !state.order.contains(&hkl) {
            set_error(ERROR_INVALID_KEYBOARD_HANDLE);
            return FALSE;
        }
        if state.in_use(hkl) || !state.retiring.insert(hkl) {
            set_error(ERROR_BUSY);
            return FALSE;
        }
    }
    let ok = crate::misc::imm32::ImmFreeLayout(hkl);
    let mut state = table().lock().unwrap();
    if ok != FALSE {
        state.order.retain(|&v| v != hkl);
    }
    state.retiring.remove(&hkl);
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_identifiers_have_checked_names_and_preloaded_lifetimes() {
        let _g = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let api: unsafe extern "win64" fn(usize, LPCWSTR, u32) -> usize = LoadKeyboardLayoutEx;
            assert_eq!(
                crate::lookup("user32.dll", "LoadKeyboardLayoutEx"),
                Some(api as *const ())
            );
            let value = crate::strings::to_wide_z("00000409");
            assert_eq!(api(0, value.as_ptr(), 0), 0);
            assert_eq!(api(DEFAULT, value.as_ptr(), KLF_ACTIVATE), DEFAULT);
            assert_eq!(
                LoadKeyboardLayoutA(c"00000409".as_ptr().cast(), KLF_REORDER),
                DEFAULT
            );
            assert_eq!(LoadKeyboardLayoutA(c"bad".as_ptr().cast(), 0), 0);
            assert_eq!(LoadKeyboardLayoutA(c"00000409".as_ptr().cast(), 4), 0);
            assert_eq!(ActivateKeyboardLayout(DEFAULT, 0x10000), 0);
            assert_eq!(ActivateKeyboardLayout(0, 0), DEFAULT);
            assert_eq!(UnloadKeyboardLayout(DEFAULT), FALSE);
            let mut data = [0xadu8; 20];
            let p = data.as_mut_ptr().add(1);
            assert_eq!(GetKeyboardLayoutNameW(p.cast()), TRUE);
            assert_eq!(crate::strings::read_wide_z(p.cast(), 9), "00000409");
            assert_eq!((data[0], data[19]), (0xad, 0xad));
            assert_eq!(GetKeyboardLayoutList(1, p.cast()), 1);
            assert_eq!(p.cast::<usize>().read_unaligned(), DEFAULT);
            assert_eq!(GetKeyboardLayoutList(1, usize::MAX as *mut usize), 0);
        }
    }
}
