//! Process-local shell window services. Signatures and slot numbers follow
//! Wine 12.0-rc2 dlls/shell32/{shellord,shell32_main}.c and shell32.spec.
//! The registration tables hold weak USER32 identities. HWND values alone
//! are not enough to distinguish a new window after destruction.
use super::hresult_from_win32;
use super::wine_dialog::{self as ui, read_text};
use super::wine_paths::{readable, writable};
use crate::misc::{comctl32_v6, mpr, winspool_drv};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use crate::user32::{class, cursor, misc, window};
use std::collections::BTreeMap;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, Weak};

const LINK: &str = "Link Window";
static LINK_CLASS: Mutex<Option<Weak<class::Class>>> = Mutex::new(None);

fn class_by_name(name: &str) -> Option<Arc<class::Class>> {
    class::find(&class::ClassName::Name(name.into()))
}

// Microsoft Learn, LinkWindow_RegisterClass and LinkWindow_UnregisterClass.
// Initialize the common SysLink class, then register its historic shell name.
// A guest may already own a colliding class. Do not replace it or unregister it.
pub(super) unsafe extern "win64" fn LinkWindow_RegisterClass() -> BOOL {
    let mut owned = LINK_CLASS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(live) = class_by_name(LINK) {
        if owned
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|c| Arc::ptr_eq(&c, &live))
        {
            return TRUE;
        }
        set_last_error(err::ERROR_CLASS_ALREADY_EXISTS);
        return FALSE;
    }
    let sys = to_wide_z("SysLink");
    if class_by_name("SysLink").is_none() && comctl32_v6::RegisterClassNameW(sys.as_ptr()) == FALSE
    {
        return FALSE;
    }
    let mut cls = std::mem::zeroed::<class::WNDCLASSEX>();
    cls.cb_size = std::mem::size_of_val(&cls) as u32;
    if class::GetClassInfoExW(NULL, sys.as_ptr(), &mut cls) == FALSE {
        return FALSE;
    }
    let name = to_wide_z(LINK);
    cls.class_name = name.as_ptr() as usize;
    let atom = class::RegisterClassExW(&cls);
    if atom == 0 {
        return FALSE;
    }
    let Some(live) = class::find(&class::ClassName::Atom(atom)) else {
        return FALSE;
    };
    *owned = Some(Arc::downgrade(&live));
    TRUE
}

pub(super) unsafe extern "win64" fn LinkWindow_UnregisterClass() -> BOOL {
    let mut owned = LINK_CLASS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(class) = owned.as_ref().and_then(Weak::upgrade) else {
        set_last_error(1411); // ERROR_CLASS_DOES_NOT_EXIST
        return FALSE;
    };
    if class::UnregisterClassW(class.atom as LPCWSTR, NULL) == FALSE {
        return FALSE;
    }
    *owned = None;
    TRUE
}

// No timing parameter is specified in the Wine ABI. Support a zero reserved
// argument, leaving the normal WM_SETCURSOR machinery to restore the cursor.
pub(super) unsafe extern "win64" fn SetAppStartingCursor(hwnd: HWND, reserved: DWORD) -> HRESULT {
    if !ui::valid_owner(hwnd) {
        return hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let cursor = cursor::LoadCursorW(NULL, 32650usize as LPCWSTR); // IDC_APPSTARTING
    if cursor == 0 {
        return E_FAIL;
    }
    cursor::SetCursor(cursor);
    if cursor::GetCursor() == cursor {
        S_OK
    } else {
        E_FAIL
    }
}

pub(super) unsafe extern "win64" fn SHOutOfMemoryMessageBox(
    owner: HWND,
    caption: LPCSTR,
    kind: UINT,
) -> i32 {
    if !ui::valid_owner(owner) {
        return 0;
    }
    let caption = if caption.is_null() {
        "Windows".into()
    } else {
        match read_text(caption, false, 32768) {
            Ok(s) => s,
            Err(e) => {
                set_last_error(e);
                return 0;
            }
        }
    };
    if kind & 15 > 6 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !ui::interactive() {
        set_last_error(ui::ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return 0;
    }
    misc::MessageBoxW(
        owner,
        to_wide_z("Not enough memory to complete this operation.").as_ptr(),
        to_wide_z(&caption).as_ptr(),
        kind,
    )
}

pub unsafe extern "win64" fn ShellHookProc(code: u32, wp: u32, lp: u32) -> isize {
    // The virtual shell hook manager already delivers shell notifications.
    // Continue the active chain without redispatching a duplicate notification.
    misc::CallNextHookEx(0, code as i32, wp as usize, lp as isize)
}

// A registration identifies a print UI window for a printer and view type.
// The token is opaque and only meaningful to Printers_UnregisterWindow.
struct PrinterWindow {
    token: usize,
    window: Weak<window::Window>,
}
static PRINTER_WINDOWS: Mutex<BTreeMap<(String, u32), PrinterWindow>> = Mutex::new(BTreeMap::new());

fn live(entry: &PrinterWindow) -> Option<Arc<window::Window>> {
    let owner = entry.window.upgrade()?;
    window::get(owner.hwnd).filter(|w| Arc::ptr_eq(w, &owner))
}

pub unsafe extern "win64" fn Printers_RegisterWindowW(
    printer: LPCWSTR,
    view: u32,
    token: *mut HANDLE,
    hwnd: *mut HWND,
) -> BOOL {
    if !writable(token, 1)
        || !readable(hwnd, 1)
        || !writable(hwnd, 1)
        || (token as usize).abs_diff(hwnd as usize) < 8
    {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let name = match read_text(printer.cast(), true, 1024) {
        Ok(s) if !s.trim().is_empty() && !s.contains(',') && !s.contains('\\') => s,
        _ => {
            set_last_error(1801); // ERROR_INVALID_PRINTER_NAME
            return FALSE;
        }
    };
    let mut probe = NULL;
    if winspool_drv::OpenPrinterW(to_wide_z(&name).as_mut_ptr(), &mut probe, null_mut()) == FALSE {
        return FALSE;
    }
    winspool_drv::ClosePrinter(probe);
    let mut entries = PRINTER_WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
    entries.retain(|_, e| live(e).is_some());
    let key = (name.to_lowercase(), view);
    if let Some((existing, window)) = entries.get(&key).and_then(|e| live(e).map(|w| (e, w))) {
        token.write_unaligned(existing.token as HANDLE);
        hwnd.write_unaligned(window.hwnd as HWND);
        return TRUE;
    }
    let Some(window) = window::get(hwnd.read_unaligned() as usize) else {
        // There is no printui process to create a missing guest window.
        set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if entries.len() >= 4096 {
        set_last_error(err::ERROR_NOT_ENOUGH_QUOTA);
        return FALSE;
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    entries.insert(
        key,
        PrinterWindow {
            token: id,
            window: Arc::downgrade(&window),
        },
    );
    token.write_unaligned(id as HANDLE);
    TRUE
}

pub unsafe extern "win64" fn Printers_UnregisterWindow(token: HANDLE, hwnd: HWND) {
    let mut entries = PRINTER_WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
    let mut removed = false;
    entries.retain(|_, e| {
        let Some(window) = live(e) else { return false };
        if e.token == token as usize && window.hwnd == hwnd as usize {
            removed = true;
            return false;
        }
        true
    });
    if !removed {
        set_last_error(err::ERROR_INVALID_HANDLE);
    }
}

/// Shell32 #160 (Win10 x64 RVA 0x24ec30; Win11 forwards to Windows.Storage
/// #504 at 0x596a10). Unlike ordinal 215, returns the provider's DWORD.
pub unsafe extern "win64" fn SHNetConnectionDialog(
    owner: HWND,
    remote: LPCWSTR,
    kind: DWORD,
) -> DWORD {
    let mut resource = mpr::NetResourceW {
        dw_scope: 0,
        dw_type: kind,
        dw_display_type: 0,
        dw_usage: 0,
        lp_local_name: null_mut(),
        lp_remote_name: remote.cast_mut(),
        lp_comment: null_mut(),
        lp_provider: null_mut(),
    };
    let mut info = [0u8; 32];
    info[..4].copy_from_slice(&32u32.to_le_bytes());
    info[8..16].copy_from_slice(&(owner as usize).to_le_bytes());
    info[16..24].copy_from_slice(&(&raw mut resource as usize).to_le_bytes());
    // CONNDLG_USE_MRU without a path, CONNDLG_RO_PATH otherwise.
    info[24..28].copy_from_slice(&if remote.is_null() { 4u32 } else { 1u32 }.to_le_bytes());
    mpr::WNetConnectionDialog1W(info.as_mut_ptr().cast())
}

pub(super) unsafe extern "win64" fn SHStartNetConnectionDialog(
    owner: HWND,
    remote: LPCSTR,
    kind: u32,
) -> HRESULT {
    if !ui::valid_owner(owner) {
        return hresult_from_win32(last_error());
    }
    // NETRESOURCEA and CONNECTDLGSTRUCTA have 8-byte pointer alignment on Win64.
    if kind != 1 && kind != 2 {
        return E_INVALIDARG;
    }
    let status = if remote.is_null() {
        mpr::WNetConnectionDialog(owner, kind)
    } else {
        let mut name = match read_text(remote, false, 32768) {
            Ok(s) if !s.is_empty() => s.into_bytes(),
            _ => return E_INVALIDARG,
        };
        name.push(0);
        let mut resource = [0u8; 48];
        resource[4..8].copy_from_slice(&kind.to_le_bytes());
        resource[24..32].copy_from_slice(&(name.as_mut_ptr() as usize).to_le_bytes());
        let mut info = [0u8; 32];
        info[..4].copy_from_slice(&32u32.to_le_bytes());
        info[8..16].copy_from_slice(&(owner as usize).to_le_bytes());
        info[16..24].copy_from_slice(&(resource.as_mut_ptr() as usize).to_le_bytes());
        mpr::WNetConnectionDialog1A(info.as_mut_ptr().cast())
    };
    // The provider may decline in a session with no network UI. Never
    // report that a connection has been made on this synchronous fallback.
    hresult_from_win32(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    unsafe fn hidden(name: &str) -> HWND {
        window::CreateWindowExW(
            0,
            to_wide_z(name).as_ptr(),
            null(),
            0,
            0,
            0,
            10,
            10,
            (-3isize) as HWND,
            0,
            NULL,
            NULL,
        )
    }

    #[test]
    fn link_registration_does_not_take_other_classes_or_live_windows() {
        let _lock = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(LinkWindow_RegisterClass(), TRUE);
            let class = class_by_name(LINK).unwrap();
            assert_eq!(LinkWindow_RegisterClass(), TRUE);
            assert_eq!(class.atom, class_by_name(LINK).unwrap().atom);
            let hwnd = hidden(LINK);
            assert!(!hwnd.is_null());
            assert_eq!(LinkWindow_UnregisterClass(), FALSE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(LinkWindow_UnregisterClass(), TRUE);
            assert_eq!(LinkWindow_UnregisterClass(), FALSE);
            assert!(class_by_name(LINK).is_none());
            assert!(class_by_name("SysLink").is_some());
        }
    }

    #[test]
    fn printer_registry_reuses_only_matching_windows_and_tokens() {
        let _lock = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let printer = to_wide_z("Microsoft Print to PDF");
        let missing = to_wide_z("shell_test_no_such_printer");
        unsafe {
            let owner = hidden("Static");
            let mut handle = owner;
            let mut slot = [0xabu8; 10];
            let token = slot.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_ne!(owner, NULL);
            assert_eq!(
                Printers_RegisterWindowW(missing.as_ptr(), 3, token, &mut handle),
                FALSE
            );
            assert_eq!(slot, [0xabu8; 10]);
            assert_eq!(
                Printers_RegisterWindowW(printer.as_ptr(), 3, token, &mut handle),
                TRUE
            );
            let key = token.read_unaligned();
            assert_ne!(key, NULL);
            assert_eq!((slot[0], slot[9]), (0xab, 0xab));
            let mut again = NULL;
            handle = NULL;
            Printers_UnregisterWindow(key, NULL);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                Printers_RegisterWindowW(printer.as_ptr(), 3, &mut again, &mut handle),
                TRUE
            );
            assert_eq!((again, handle), (key, owner));
            Printers_UnregisterWindow(key, owner);
            handle = NULL;
            assert_eq!(
                Printers_RegisterWindowW(printer.as_ptr(), 3, &mut again, &mut handle),
                FALSE
            );
            assert_eq!(window::DestroyWindow(owner), TRUE);
        }
    }

    #[test]
    fn app_starting_cursor_and_no_ui_fallbacks() {
        let _lock = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let prior = cursor::GetCursor();
            assert_eq!(SetAppStartingCursor(NULL, 1), E_INVALIDARG);
            assert_eq!(cursor::GetCursor(), prior);
            assert_eq!(SetAppStartingCursor(NULL, 0), S_OK);
            assert_eq!(
                cursor::GetCursor(),
                cursor::LoadCursorW(NULL, 32650usize as LPCWSTR)
            );
            cursor::SetCursor(prior);
            assert_eq!(SHOutOfMemoryMessageBox(NULL, null(), 15), 0);
            assert_eq!(SHStartNetConnectionDialog(NULL, null(), 42), E_INVALIDARG);
            assert_eq!(
                SHStartNetConnectionDialog(NULL, null(), 1),
                hresult_from_win32(1459)
            );
        }
    }
}
