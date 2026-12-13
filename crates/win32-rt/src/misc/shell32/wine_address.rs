//! Network address edit control. The class and its messages follow Wine
//! 12.0-rc2 include/shellapi.h and the Microsoft NetAddr_* contracts.
//! Validation is a local parse through IPHLPAPI and never resolves a name.
use super::hresult_from_win32;
use super::wine_paths::{readable, writable};
use crate::misc::iphlpapi::ParseNetworkString;
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::*;
use crate::user32::{self, class, controls, message, window, LPARAM, WPARAM};
use std::sync::{Arc, Mutex, Weak};

const NAME: &str = "msctls_netaddress";
const GET_ADDRESS: u32 = 0x401;
const SET_ALLOWED: u32 = 0x402;
const GET_ALLOWED: u32 = 0x403;
const DISPLAY_ERROR: u32 = 0x404;
const NET_STRING_MASK: u32 = 0x3ff;
const INFO_SIZE: usize = 528;
const ADDRESS_SIZE: usize = 16;
static NETWORK_CLASS: Mutex<Option<Weak<class::Class>>> = Mutex::new(None);

pub unsafe extern "win64" fn InitNetworkAddressControl() -> BOOL {
    let mut owner = NETWORK_CLASS.lock().unwrap_or_else(|e| e.into_inner());
    let proc_ = user32::register_typed_host_wndproc(network_proc);
    if let Some(found) = class::find(&class::ClassName::Name(NAME.into())) {
        if owner
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|mine| Arc::ptr_eq(&mine, &found))
            && found.wndproc.load(std::sync::atomic::Ordering::Relaxed) == proc_
        {
            return TRUE;
        }
        set_last_error(err::ERROR_CLASS_ALREADY_EXISTS);
        return FALSE;
    }
    let mut cls: class::WNDCLASSEX = std::mem::zeroed();
    cls.cb_size = std::mem::size_of_val(&cls) as u32;
    if class::GetClassInfoExW(NULL, to_wide_z("Edit").as_ptr(), &mut cls) == FALSE {
        return FALSE;
    }
    let name = to_wide_z(NAME);
    cls.class_name = name.as_ptr() as usize;
    cls.wndproc = proc_;
    // Keep the mask in the last DWORD after the inherited Edit slots. The
    // control receives zero-initialized storage private to this window.
    cls.wnd_extra += 4;
    let atom = class::RegisterClassExW(&cls);
    if atom == 0 {
        return FALSE;
    }
    let Some(live) = class::find(&class::ClassName::Atom(atom)) else {
        return FALSE;
    };
    *owner = Some(Arc::downgrade(&live));
    TRUE
}

unsafe fn get_address(hwnd: HWND, mask: u32, output: *mut u8) -> HRESULT {
    if !readable(output, ADDRESS_SIZE) || !writable(output, ADDRESS_SIZE) {
        return E_INVALIDARG;
    }
    // One extra unit prevents an overlong address from validating as a
    // truncated one. Read the edit before dereferencing the output again,
    // since a subclass can handle WM_GETTEXT and reenter this routine.
    let mut text = [0u16; 264];
    let length = window::GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
    if length == 0 {
        return S_FALSE;
    }
    if !(1..263).contains(&length)
        || text[length as usize] != 0
        || text[..length as usize].contains(&0)
        || !readable(output, ADDRESS_SIZE)
        || !writable(output, ADDRESS_SIZE)
    {
        return E_INVALIDARG;
    }
    let info = output.cast::<*mut u8>().read_unaligned();
    if !writable(info, INFO_SIZE) {
        return hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if (info as usize) < (output as usize).saturating_add(ADDRESS_SIZE)
        && (output as usize) < (info as usize).saturating_add(INFO_SIZE)
    {
        return E_INVALIDARG;
    }
    let mut parsed = [0u8; INFO_SIZE];
    let (mut port, mut prefix) = (0u16, 0u8);
    let result = ParseNetworkString(
        text.as_ptr(),
        mask,
        parsed.as_mut_ptr(),
        &mut port,
        &mut prefix,
    );
    if result != 0 {
        return hresult_from_win32(result);
    }
    if parsed[0] == 1 {
        // NET_ADDRESS_DNS_NAME
        prefix = 0;
    }
    std::ptr::copy_nonoverlapping(parsed.as_ptr(), info, INFO_SIZE);
    output.add(8).cast::<u16>().write_unaligned(port);
    output.add(10).write(prefix);
    S_OK
}

#[repr(C)]
struct Balloon {
    size: UINT,
    title: LPCWSTR,
    text: LPCWSTR,
    icon: i32,
}

unsafe fn show_error(hwnd: HWND) -> HRESULT {
    const EM_SHOWBALLOONTIP: u32 = 0x1503;
    let title = to_wide_z("Invalid network address");
    let text = to_wide_z("Enter a network address of an allowed type.");
    let balloon = Balloon {
        size: std::mem::size_of::<Balloon>() as u32,
        title: title.as_ptr(),
        text: text.as_ptr(),
        icon: 3, // TTI_ERROR
    };
    if message::SendMessageW(
        hwnd,
        EM_SHOWBALLOONTIP,
        0,
        std::ptr::addr_of!(balloon) as LPARAM,
    ) != 0
    {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn network_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if !(GET_ADDRESS..=DISPLAY_ERROR).contains(&msg) {
        return controls::edit_wndproc(hwnd, msg, wp, lp);
    }
    let Some(wnd) = window::get(hwnd as usize) else {
        return E_INVALIDARG as isize;
    };
    if wnd.tid != crate::teb::thread_id()
        || !wnd.class.name.eq_ignore_ascii_case(NAME)
        || wnd.class.wnd_extra < 4
    {
        return E_INVALIDARG as isize;
    }
    let index = wnd.class.wnd_extra - 4;
    match msg {
        SET_ALLOWED => {
            let mask = wp as u32;
            if mask == 0 || mask & !NET_STRING_MASK != 0 {
                return E_INVALIDARG as isize;
            }
            window::SetWindowLongW(hwnd, index, mask as i32);
            if window::GetWindowLongW(hwnd, index) as u32 == mask {
                S_OK as isize
            } else {
                E_FAIL as isize
            }
        }
        GET_ALLOWED => window::GetWindowLongW(hwnd, index) as isize,
        GET_ADDRESS => get_address(
            hwnd,
            window::GetWindowLongW(hwnd, index) as u32,
            lp as *mut u8,
        ) as isize,
        _ => show_error(hwnd) as isize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_edit_validates_named_numeric_and_prefix_data_before_publication() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(InitNetworkAddressControl(), TRUE);
            assert_eq!(InitNetworkAddressControl(), TRUE);
            let hwnd = window::CreateWindowExW(
                0,
                to_wide_z(NAME).as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                200,
                30,
                (-3isize) as HWND,
                0,
                NULL,
                NULL,
            );
            assert!(!hwnd.is_null());
            let mut raw = [0xd5u8; 18];
            let mut out = [0xabu8; INFO_SIZE + 2];
            let addr = raw.as_mut_ptr().add(1);
            let info = out.as_mut_ptr().add(1);
            addr.cast::<*mut u8>().write_unaligned(info);
            let send = |msg, wp, lp| message::SendMessageW(hwnd, msg, wp, lp);
            assert_eq!(send(GET_ADDRESS, 0, 0) as i32, E_INVALIDARG);
            assert_eq!(send(GET_ADDRESS, 0, addr as LPARAM) as i32, S_FALSE);
            assert_eq!(send(SET_ALLOWED, 2, 0), 0);
            assert_eq!(send(SET_ALLOWED, 0x400, 0) as i32, E_INVALIDARG);
            assert_eq!(send(GET_ALLOWED, 0, 0), 2);
            assert_eq!(
                window::SetWindowTextW(hwnd, to_wide_z("10.1.2.3/16").as_ptr()),
                TRUE
            );
            assert_eq!(send(GET_ADDRESS, 0, addr as LPARAM) as i32, E_INVALIDARG);
            assert!(out.iter().all(|b| *b == 0xab));
            assert_eq!(send(SET_ALLOWED, 4, 0), 0);
            assert_eq!(send(GET_ADDRESS, 0, addr as LPARAM), 0);
            assert_eq!(&out[9..13], &[10, 1, 2, 3]);
            assert_eq!(raw[11], 16);
            assert_eq!(
                window::SetWindowTextW(hwnd, to_wide_z("example.test:443").as_ptr()),
                TRUE
            );
            assert_eq!(send(SET_ALLOWED, 0x200, 0), 0);
            assert_eq!(send(GET_ADDRESS, 0, addr as LPARAM), 0);
            assert_eq!(info.cast::<u32>().read_unaligned(), 1);
            assert_eq!(addr.add(8).cast::<u16>().read_unaligned(), 443);
            assert_eq!(raw[11], 0);
            assert_eq!([out[0], out[INFO_SIZE + 1]], [0xab; 2]);
            assert!(raw[12..].iter().all(|b| *b == 0xd5));
            addr.cast::<*mut u8>().write_unaligned(std::ptr::null_mut());
            assert_eq!(
                send(GET_ADDRESS, 0, addr as LPARAM) as i32,
                hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER)
            );
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(
                class::UnregisterClassW(to_wide_z(NAME).as_ptr(), NULL),
                TRUE
            );
        }
    }
}
