//! IME entry table and TSF bridge. ABI and message flow from Wine 12
//! dlls/imm32/imm.c and include/ntuser.h. Copyright 1998 Patrik Stridvall,
//! 2002, 2003, 2007 CodeWeavers and Aric Stewart, 2022 Jacek Caban and
//! 2023 Rémi Bernon for CodeWeavers. LGPL-2.1-or-later.

use super::*;
use crate::misc::msctf;
use crate::user32::{defproc, input, misc as user};
use std::sync::atomic::AtomicBool;

thread_local! {
    static TOP_LEVEL_CREATED: Cell<bool> = const { Cell::new(false) };
    static LEGACY_DISABLED: Cell<bool> = const { Cell::new(false) };
    static TEXT_SERVICE_DISABLED: Cell<bool> = const { Cell::new(false) };
}
static ALL_TEXT_SERVICES_DISABLED: AtomicBool = AtomicBool::new(false);
static IME_WINDOWS: Mutex<Vec<(u32, usize)>> = Mutex::new(Vec::new());

pub(super) fn top_level_created() {
    TOP_LEVEL_CREATED.set(true);
}

pub(super) fn legacy_disabled() -> bool {
    LEGACY_DISABLED.get()
}

// Only the built-in Unicode fallback can be used without loading a
// legacy guest .ime module. Keep the IMC usable for programmatic input.
pub unsafe extern "win64" fn ImmDisableLegacyIME() -> BOOL {
    if LEGACY_DISABLED.get() {
        return TRUE;
    }
    if TOP_LEVEL_CREATED.get() {
        return FALSE;
    }
    if input::GetKeyboardLayout(0) != 0x0409_0409
        && input::ActivateKeyboardLayout(0x0409_0409, 0) == 0
    {
        return FALSE;
    }
    LEGACY_DISABLED.set(true);
    TRUE
}

pub unsafe extern "win64" fn ImmDisableTextFrameService(tid: u32) -> BOOL {
    match tid {
        u32::MAX => ALL_TEXT_SERVICES_DISABLED.store(true, Ordering::Release),
        0 => TEXT_SERVICE_DISABLED.set(true),
        id if id == crate::teb::thread_id() => TEXT_SERVICE_DISABLED.set(true),
        _ => return FALSE,
    }
    TRUE
}

pub unsafe extern "win64" fn CtfImmIsTextFrameServiceDisabled() -> BOOL {
    (TEXT_SERVICE_DISABLED.get() || ALL_TEXT_SERVICES_DISABLED.load(Ordering::Acquire)) as BOOL
}

pub unsafe extern "win64" fn CtfImmIsCiceroEnabled() -> BOOL {
    (CtfImmIsTextFrameServiceDisabled() == FALSE
        && crate::lookup("msctf.dll", "TF_CreateThreadMgr").is_some()) as BOOL
}

pub unsafe extern "win64" fn CtfImmIsCiceroStartedInThread() -> BOOL {
    (CtfImmIsCiceroEnabled() != FALSE && ctf::cicero_started_in_thread()) as BOOL
}

pub unsafe extern "win64" fn CtfImmHideToolbarWnd() -> u32 {
    msctf::hide_language_bar()
}

// Wine 12 imm32.spec declares a single DWORD parameter and imm.c
// returns zero. Use the saved show flags from CtfImmHideToolbarWnd.
pub unsafe extern "win64" fn CtfImmRestoreToolbarWnd(flags: u32) -> u32 {
    if flags & !0xf != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    msctf::restore_language_bar(flags);
    0
}

pub unsafe extern "win64" fn GetKeyboardLayoutCP(lang: u16) -> u32 {
    if lang == 0 {
        return 0;
    }
    let mut codepage = 0u32;
    let count = crate::kernel32::string::GetLocaleInfoW(
        lang as u32,
        0x2000_1004,
        (&mut codepage as *mut u32).cast(),
        2,
    );
    if count == 2 {
        codepage
    } else {
        0
    }
}

pub(super) unsafe fn default_window(hwnd: HWND) -> HWND {
    let tid = if hwnd.is_null() {
        crate::teb::thread_id()
    } else if let Some(w) = window::get(hwnd as usize) {
        w.tid
    } else {
        return ptr::null_mut();
    };
    let mut windows = crate::thread::defer_lock(&IME_WINDOWS);
    windows.retain(|&(_, h)| window::exists(h));
    windows
        .iter()
        .find(|(owner, _)| *owner == tid)
        .map_or(ptr::null_mut(), |(_, h)| *h as HWND)
}

unsafe fn msime_messages() -> &'static [u32; 7] {
    static IDS: OnceLock<[u32; 7]> = OnceLock::new();
    IDS.get_or_init(|| {
        [
            "MSIMEService",
            "MSIMEReconvertOptions",
            "MSIMEMouseOperation",
            "MSIMEReconvertRequest",
            "MSIMEReconvert",
            "MSIMEQueryPosition",
            "MSIMEDocumentFeed",
        ]
        .map(|name| user::RegisterWindowMessageW(crate::strings::to_wide_z(name).as_ptr()))
    })
}

pub unsafe extern "win64" fn __wine_ime_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    ansi: BOOL,
) -> isize {
    match msg {
        1 => {
            msime_messages();
            if let Some(w) = window::get(hwnd as usize) {
                if w.class.name.eq_ignore_ascii_case("IME") && w.tid == crate::teb::thread_id() {
                    let mut windows = crate::thread::defer_lock(&IME_WINDOWS);
                    if !windows.contains(&(w.tid, w.hwnd)) {
                        windows.push((w.tid, w.hwnd));
                    }
                }
            }
            1
        }
        2 => {
            crate::thread::defer_lock(&IME_WINDOWS).retain(|&(_, h)| h != hwnd as usize);
            1
        }
        0x287 => {
            match wp {
                0x17 | 0x18 => {
                    let target = lp as HWND;
                    let himc = window_input_context(target);
                    if himc != 0 {
                        ImmSetActiveContext(target, himc, (wp == 0x17) as BOOL);
                    }
                }
                0x19 | 0x20 => {
                    for himc in context_handles(crate::teb::thread_id()) {
                        if wp == 0x19 {
                            driver::ensure(himc);
                        } else {
                            driver::unselect(himc);
                        }
                    }
                }
                _ => (),
            }
            0
        }
        // No separate IME UI endpoint exists for the Unicode fallback.
        0x10d..=0x10f | 0x281..=0x286 | 0x288 | 0x290 | 0x291 => 0,
        _ if msg >= 0xc000 && msime_messages().contains(&msg) => 0,
        _ if ansi != FALSE => defproc::DefWindowProcA(hwnd, msg, wp, lp),
        _ => defproc::DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_service_is_thread_local_and_imm_entry_is_bound_to_ime_class() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let disabled = unsafe { CtfImmIsTextFrameServiceDisabled() };
        std::thread::spawn(|| unsafe {
            assert_eq!(user::User32InitializeImmEntryTable(0), FALSE);
            assert_eq!(user::User32InitializeImmEntryTable(0x1965_0412), TRUE);
            assert_eq!(ImmDisableLegacyIME(), TRUE);
            assert_eq!(ImmDisableTextFrameService(0), TRUE);
            assert_eq!(CtfImmIsCiceroEnabled(), FALSE);
            assert_eq!(CtfImmIsTextFrameServiceDisabled(), TRUE);
            assert_eq!(CtfImmIsCiceroStartedInThread(), FALSE);
            let name = crate::strings::to_wide_z("IME");
            let hwnd = window::CreateWindowExW(
                0,
                name.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                window::HWND_MESSAGE as HWND,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            assert_eq!(ImmGetDefaultIMEWnd(ptr::null_mut()), hwnd);
            assert_eq!(ImmGetDefaultIMEWnd(hwnd), hwnd);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert!(ImmGetDefaultIMEWnd(ptr::null_mut()).is_null());
            assert_eq!(GetKeyboardLayoutCP(0x409), 1252);
        })
        .join()
        .unwrap();
        assert_eq!(unsafe { CtfImmIsTextFrameServiceDisabled() }, disabled);
    }

    #[test]
    fn legacy_restriction_requires_early_call() {
        std::thread::spawn(|| unsafe {
            initialize_window_context();
            assert_eq!(ImmDisableLegacyIME(), FALSE);
        })
        .join()
        .unwrap();
    }
}
