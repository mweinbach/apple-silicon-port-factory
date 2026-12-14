//! Preferences and shutdown reasons for the emulated desktop. USER32
//! signatures follow Wine 12.0-rc2 dlls/user32/user32.spec and the
//! Win32 SDK's winuser.h. No host power or orientation policy changes.

use crate::types::{err, BOOL, FALSE, HWND, LPCWSTR, LPWSTR, TRUE};
use crate::user32::{e, guest, set_error, window};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

const AR_DISABLED: u32 = 0x01;
const AR_MULTIMON: u32 = 0x08;
const AR_NOT_SUPPORTED: u32 = 0x20;
const ORIENTATIONS: u32 = 0x0f;
static PREFERENCE: AtomicU32 = AtomicU32::new(0);
static AUTO_ROTATION_DISABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static REASONS: OnceLock<Mutex<HashMap<usize, Vec<u16>>>> = OnceLock::new();

pub(crate) fn set_auto_rotation(enable: bool) -> BOOL {
    AUTO_ROTATION_DISABLED.store(!enable, Ordering::Release);
    TRUE
}

fn failed(error: u32) -> BOOL {
    set_error(error);
    FALSE
}

unsafe fn write(out: *mut u32, value: u32) -> BOOL {
    if out.is_null() {
        return failed(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(out as usize, 4, true) {
        return failed(err::ERROR_NOACCESS);
    }
    out.write_unaligned(value);
    TRUE
}

pub unsafe extern "win64" fn GetAutoRotationState(state: *mut u32) -> BOOL {
    // The guest display backend exposes no automatic rotation sensor.
    // The per-process preference is independently queryable on a fixed
    // display, and attaching a second monitor has its own flag.
    let multi = if super::GetSystemMetrics(80) > 1 {
        AR_MULTIMON
    } else {
        0
    };
    let disabled = if AUTO_ROTATION_DISABLED.load(Ordering::Acquire) {
        AR_DISABLED
    } else {
        0
    };
    write(state, AR_NOT_SUPPORTED | multi | disabled)
}

pub unsafe extern "win64" fn GetDisplayAutoRotationPreferences(orientation: *mut u32) -> BOOL {
    write(orientation, PREFERENCE.load(Ordering::Acquire))
}

pub unsafe extern "win64" fn SetDisplayAutoRotationPreferences(orientation: u32) -> BOOL {
    if orientation & !ORIENTATIONS != 0 {
        return failed(err::ERROR_INVALID_PARAMETER);
    }
    PREFERENCE.store(orientation, Ordering::Release);
    TRUE
}

// Microsoft Learn winuser.h GetDisplayAutoRotationPreferencesByProcessId
// (user32.spec #2512 -noname). Supports the current guest process; cross-process
// lookups return ERROR_ACCESS_DENIED and fRotateScreen is FALSE because no
// auto-rotation sensor rotates the emulated display.
pub(crate) unsafe extern "win64" fn get_display_auto_rotation_preferences_by_process_id(
    pid: u32,
    orientation: *mut u32,
    rotate_screen: *mut BOOL,
) -> BOOL {
    if orientation.is_null() || rotate_screen.is_null() || pid == 0 {
        return failed(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(orientation as usize, 4, true)
        || !guest::valid(rotate_screen as usize, 4, true)
    {
        return failed(err::ERROR_NOACCESS);
    }
    if pid != crate::kernel32::process::GetCurrentProcessId() {
        return failed(err::ERROR_ACCESS_DENIED);
    }
    orientation.write_unaligned(PREFERENCE.load(Ordering::Acquire));
    rotate_screen.write_unaligned(FALSE);
    TRUE
}

fn owner(hwnd: HWND) -> Result<usize, u32> {
    let id = hwnd as usize;
    let w = window::get(id).ok_or(e::INVALID_WINDOW_HANDLE)?;
    if w.tid != crate::teb::thread_id() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(id)
}

pub(super) fn forget(hwnd: usize) {
    if let Some(reasons) = REASONS.get() {
        reasons.lock().unwrap().remove(&hwnd);
    }
}

/// Only the process-local desktop sees the blocked operation. The host
/// shutdown path is outside this runtime. The SDK's MAX_STR_BLOCKREASON
/// limits display length, not the original string returned by Query.
pub unsafe extern "win64" fn ShutdownBlockReasonCreate(hwnd: HWND, reason: LPCWSTR) -> BOOL {
    let id = match owner(hwnd) {
        Ok(id) => id,
        Err(code) => return failed(code),
    };
    let Some(text) = guest::wide_units(reason, 32768) else {
        return failed(err::ERROR_INVALID_PARAMETER);
    };
    REASONS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(id, text);
    TRUE
}

pub unsafe extern "win64" fn ShutdownBlockReasonDestroy(hwnd: HWND) -> BOOL {
    match owner(hwnd) {
        Ok(id) => {
            forget(id);
            TRUE
        }
        Err(code) => failed(code),
    }
}

pub unsafe extern "win64" fn ShutdownBlockReasonQuery(
    hwnd: HWND,
    text: LPWSTR,
    size: *mut u32,
) -> BOOL {
    let id = match owner(hwnd) {
        Ok(id) => id,
        Err(code) => return failed(code),
    };
    if size.is_null() {
        return failed(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(size as usize, 4, true) || !guest::valid(size as usize, 4, false) {
        return failed(err::ERROR_NOACCESS);
    }
    let Some(reason) = REASONS
        .get()
        .and_then(|s| s.lock().unwrap().get(&id).cloned())
    else {
        return failed(1168); // ERROR_NOT_FOUND
    };
    let n = reason.len();
    if !text.is_null() {
        if (size.read_unaligned() as usize) <= n {
            // A short buffer reports the number of characters *excluding*
            // the terminator. A successful size probe includes it.
            size.write_unaligned(n as u32);
            return failed(err::ERROR_INSUFFICIENT_BUFFER);
        }
        if !guest::valid(text as usize, (n + 1) * 2, true) {
            return failed(err::ERROR_NOACCESS);
        }
        std::ptr::copy_nonoverlapping(reason.as_ptr().cast::<u8>(), text.cast(), n * 2);
        text.add(n).write_unaligned(0);
    }
    size.write_unaligned(n as u32 + 1);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W;
    use std::ptr::null_mut;

    #[test]
    fn disabled_beep_and_inactive_backend_do_not_enqueue_host_alerts() {
        use super::super::{spi_state, MessageBeep};
        let old = spi_state().lock().unwrap().beep;
        spi_state().lock().unwrap().beep = 0;
        let disabled = unsafe { MessageBeep(0x30) };
        spi_state().lock().unwrap().beep = old;
        assert_eq!(disabled, TRUE);
        assert_eq!(
            crate::lookup("user32.dll", "MessageBeep"),
            Some(MessageBeep as *const ())
        );
        if !crate::macos::active() && old != 0 {
            assert_eq!(unsafe { MessageBeep(0) }, FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }

    #[test]
    fn display_preferences_and_reason_ownership() {
        unsafe {
            let _: unsafe extern "win64" fn(HWND, LPWSTR, *mut u32) -> BOOL =
                ShutdownBlockReasonQuery;
            for (name, address) in [
                ("GetAutoRotationState", GetAutoRotationState as *const ()),
                (
                    "GetDisplayAutoRotationPreferences",
                    GetDisplayAutoRotationPreferences as *const (),
                ),
                (
                    "SetDisplayAutoRotationPreferences",
                    SetDisplayAutoRotationPreferences as *const (),
                ),
                (
                    "ShutdownBlockReasonCreate",
                    ShutdownBlockReasonCreate as *const (),
                ),
                (
                    "ShutdownBlockReasonDestroy",
                    ShutdownBlockReasonDestroy as *const (),
                ),
                (
                    "ShutdownBlockReasonQuery",
                    ShutdownBlockReasonQuery as *const (),
                ),
                (
                    "UserRealizePalette",
                    super::super::UserRealizePalette as *const (),
                ),
            ] {
                assert_eq!(crate::lookup("user32.dll", name), Some(address));
            }

            let mut buf = [0xa5u8; 20];
            let value = buf.as_mut_ptr().add(1).cast::<u32>();
            let old = PREFERENCE.load(Ordering::Acquire);
            assert_eq!(GetAutoRotationState(value), TRUE);
            assert_ne!(value.read_unaligned() & AR_NOT_SUPPORTED, 0);
            assert_eq!(SetDisplayAutoRotationPreferences(1 | 4), TRUE);
            assert_eq!(SetDisplayAutoRotationPreferences(16), FALSE);
            assert_eq!(GetDisplayAutoRotationPreferences(value), TRUE);
            assert_eq!(value.read_unaligned(), 5);
            let rot = buf.as_mut_ptr().add(5).cast::<BOOL>();
            rot.write_unaligned(TRUE);
            let self_pid = crate::kernel32::process::GetCurrentProcessId();
            assert_eq!(
                get_display_auto_rotation_preferences_by_process_id(self_pid, value, rot),
                TRUE
            );
            assert_eq!((value.read_unaligned(), rot.read_unaligned()), (5, FALSE));
            assert_eq!(
                get_display_auto_rotation_preferences_by_process_id(0, value, rot),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                get_display_auto_rotation_preferences_by_process_id(self_pid.wrapping_add(1), value, rot),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                get_display_auto_rotation_preferences_by_process_id(self_pid, null_mut(), rot),
                FALSE
            );
            assert_eq!(SetDisplayAutoRotationPreferences(old), TRUE);
            assert_eq!(GetDisplayAutoRotationPreferences(null_mut()), FALSE);

            let id = window::create_virtual_dialog_hwnd(
                "OwnerReason",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let h = id as HWND;
            let text = [0x03b1u16, 0x03b2, 0xd800, 0];
            assert_eq!(ShutdownBlockReasonCreate(h, text.as_ptr()), TRUE);
            let wrong = std::thread::spawn(move || {
                let r = ShutdownBlockReasonDestroy(id as HWND);
                (r, crate::teb::last_error())
            });
            assert_eq!(wrong.join().unwrap(), (FALSE, err::ERROR_ACCESS_DENIED));
            assert_eq!(ShutdownBlockReasonQuery(h, null_mut(), value), TRUE);
            assert_eq!(value.read_unaligned(), 4);
            let mut output = [0xa5u8; 10];
            let dst = output.as_mut_ptr().add(1).cast::<u16>();
            value.write_unaligned(3);
            assert_eq!(ShutdownBlockReasonQuery(h, dst, value), FALSE);
            assert_eq!(value.read_unaligned(), 3);
            assert_eq!(dst.read_unaligned(), 0xa5a5);
            value.write_unaligned(4);
            assert_eq!(ShutdownBlockReasonQuery(h, dst, value), TRUE);
            assert_eq!(dst.cast::<[u16; 4]>().read_unaligned(), text);
            assert_eq!(ShutdownBlockReasonDestroy(h), TRUE);
            assert_eq!(ShutdownBlockReasonDestroy(h), TRUE);
            assert_eq!(ShutdownBlockReasonQuery(h, null_mut(), value), FALSE);
            assert_eq!(ShutdownBlockReasonCreate(h, text.as_ptr()), TRUE);
            assert_eq!(window::DestroyWindow(h), TRUE);
            assert!(!REASONS.get().unwrap().lock().unwrap().contains_key(&id));
            assert_eq!(ShutdownBlockReasonQuery(h, null_mut(), value), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        }
    }
}
