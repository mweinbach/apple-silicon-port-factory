//! ctl3d32.dll: 3D Control library compatibility layer.
//!
//! Ported from Wine 11.23 dlls/ctl3d32/ (LGPL-2.1-or-later).

use crate::types::*;
use crate::user32::{defproc, LPARAM, LRESULT, WPARAM};
use std::sync::atomic::{AtomicBool, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "Ctl3dGetVer"),
    (2, "Ctl3dSubclassDlg"),
    (3, "Ctl3dSubclassCtl"),
    (4, "Ctl3dCtlColor"),
    (5, "Ctl3dEnabled"),
    (6, "Ctl3dColorChange"),
    (7, "BtnWndProc3d"),
    (8, "EditWndProc3d"),
    (9, "ListWndProc3d"),
    (10, "ComboWndProc3d"),
    (11, "StaticWndProc3d"),
    (12, "Ctl3dRegister"),
    (13, "Ctl3dUnregister"),
    (16, "Ctl3dAutoSubclass"),
    (17, "Ctl3dDlgProc"),
    (18, "Ctl3dCtlColorEx"),
    (19, "Ctl3dSetStyle"),
    (20, "Ctl3dDlgFramePaint"),
    (21, "Ctl3dSubclassDlgEx"),
    (22, "Ctl3dWinIniChange"),
    (23, "Ctl3dIsAutoSubclass"),
    (24, "Ctl3dUnAutoSubclass"),
    (25, "Ctl3dSubclassCtlEx"),
    (26, "Ctl3dUnsubclassCtl"),
    (27, "Ctl3dAutoSubclassEx"),
];

static AUTO_SUBCLASS: AtomicBool = AtomicBool::new(false);

pub unsafe extern "win64" fn Ctl3dGetVer() -> u16 {
    // MAKEWORD(31, 2) -> v2.31
    (2u16 << 8) | 31u16
}

pub unsafe extern "win64" fn Ctl3dRegister(_h_inst: HINSTANCE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn Ctl3dUnregister(_h_inst: HINSTANCE) -> BOOL {
    AUTO_SUBCLASS.store(false, Ordering::Relaxed);
    TRUE
}

pub unsafe extern "win64" fn Ctl3dAutoSubclass(_h_inst: HINSTANCE) -> BOOL {
    AUTO_SUBCLASS.store(true, Ordering::Relaxed);
    TRUE
}

pub unsafe extern "win64" fn Ctl3dAutoSubclassEx(_h_inst: HINSTANCE, _ty: u32) -> BOOL {
    AUTO_SUBCLASS.store(true, Ordering::Relaxed);
    TRUE
}

pub unsafe extern "win64" fn Ctl3dUnAutoSubclass() -> BOOL {
    AUTO_SUBCLASS.store(false, Ordering::Relaxed);
    FALSE
}

pub unsafe extern "win64" fn Ctl3dIsAutoSubclass() -> BOOL {
    if AUTO_SUBCLASS.load(Ordering::Relaxed) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn Ctl3dEnabled() -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn Ctl3dColorChange() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn Ctl3dWinIniChange() {}

pub unsafe extern "win64" fn Ctl3dCtlColor(_hdc: usize, _hwnd: HWND) -> usize {
    0
}

pub unsafe extern "win64" fn Ctl3dCtlColorEx(
    _msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> usize {
    0
}

pub unsafe extern "win64" fn Ctl3dDlgFramePaint(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> i32 {
    defproc::DefWindowProcA(hwnd, msg, wparam, lparam) as i32
}

pub unsafe extern "win64" fn Ctl3dSubclassDlg(_hwnd: HWND, _types: u16) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn Ctl3dSubclassDlgEx(_hwnd: HWND, _types: u32) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn Ctl3dSubclassCtl(_hwnd: HWND) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn Ctl3dSubclassCtlEx(_hwnd: HWND, _ty: i32) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn Ctl3dUnsubclassCtl(_hwnd: HWND) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn Ctl3dSetStyle(_h_inst: HINSTANCE, _name: LPCSTR, _flags: u32) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn BtnWndProc3d(
    _hwnd: HWND,
    _msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    0
}

pub unsafe extern "win64" fn EditWndProc3d(
    _hwnd: HWND,
    _msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    0
}

pub unsafe extern "win64" fn ListWndProc3d(
    _hwnd: HWND,
    _msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    0
}

pub unsafe extern "win64" fn ComboWndProc3d(
    _hwnd: HWND,
    _msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    0
}

pub unsafe extern "win64" fn StaticWndProc3d(
    _hwnd: HWND,
    _msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    0
}

pub unsafe extern "win64" fn Ctl3dDlgProc(
    _hwnd: HWND,
    _msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctl3d32_version_and_auto_subclass_state() {
        unsafe {
            assert_eq!(Ctl3dGetVer(), 0x021F);
            assert_eq!(Ctl3dEnabled(), FALSE);
            assert_eq!(Ctl3dRegister(std::ptr::null_mut()), TRUE);
            assert_eq!(Ctl3dAutoSubclass(std::ptr::null_mut()), TRUE);
            assert_eq!(Ctl3dIsAutoSubclass(), TRUE);
            assert_eq!(Ctl3dUnAutoSubclass(), FALSE);
            assert_eq!(Ctl3dIsAutoSubclass(), FALSE);
            assert_eq!(Ctl3dUnregister(std::ptr::null_mut()), TRUE);
            assert_eq!(Ctl3dColorChange(), TRUE);
        }
    }
}
