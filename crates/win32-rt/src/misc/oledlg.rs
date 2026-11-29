//! oledlg.dll: OLE 2.0 User Interface Dialogs (`OleUI*`).
//!
//! Ported from Wine 11.23 dlls/oledlg/ (LGPL-2.1-or-later).

use crate::com::Guid;
use crate::types::*;
use crate::user32::misc as u32_misc;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "OleUIAddVerbMenuA"),
    (2, "OleUICanConvertOrActivateAs"),
    (3, "OleUIInsertObjectA"),
    (4, "OleUIPasteSpecialA"),
    (5, "OleUIEditLinksA"),
    (6, "OleUIChangeIconA"),
    (7, "OleUIConvertA"),
    (8, "OleUIBusyA"),
    (9, "OleUIUpdateLinksA"),
    (10, "OleUIPromptUserA"),
    (11, "OleUIObjectPropertiesA"),
    (12, "OleUIChangeSourceA"),
    (13, "OleUIPromptUserW"),
    (14, "OleUIAddVerbMenuW"),
    (15, "OleUIBusyW"),
    (16, "OleUIChangeIconW"),
    (17, "OleUIChangeSourceW"),
    (18, "OleUIConvertW"),
    (19, "OleUIEditLinksW"),
    (20, "OleUIInsertObjectW"),
    (21, "OleUIObjectPropertiesW"),
    (22, "OleUIPasteSpecialW"),
    (23, "OleUIUpdateLinksW"),
];

const OLEUI_FALSE: u32 = 0;
const OLEUI_CANCEL: u32 = 2;
const OLEUI_ERR_STRUCTURENULL: u32 = 101;
const OLEUI_ERR_CBSTRUCTINCORRECT: u32 = 103;

const MF_BYPOSITION: u32 = 0x0400;
const MF_GRAYED: u32 = 0x0001;
const MF_STRING: u32 = 0x0000;

unsafe fn validate_oleui_dialog(p: *const u8, min_cb: u32) -> Result<(), u32> {
    if p.is_null() {
        return Err(OLEUI_ERR_STRUCTURENULL);
    }
    let cb = std::ptr::read_unaligned(p as *const u32);
    if cb < min_cb {
        return Err(OLEUI_ERR_CBSTRUCTINCORRECT);
    }
    Ok(())
}

pub unsafe extern "win64" fn OleUIAddVerbMenuW(
    object: *mut c_void,
    short_type: LPCWSTR,
    h_menu: usize,
    u_pos: u32,
    u_id_verb_min: u32,
    _u_id_verb_max: u32,
    _add_convert: BOOL,
    _id_convert: u32,
    lph_menu: *mut usize,
) -> BOOL {
    if !lph_menu.is_null() {
        std::ptr::write_unaligned(lph_menu, 0);
    }
    if h_menu == 0 {
        return FALSE;
    }
    if object.is_null() {
        let label = if !short_type.is_null() {
            let s = crate::strings::from_wide(short_type);
            format!("{s} Object")
        } else {
            "Object".to_string()
        };
        let w = crate::strings::to_wide_z(&label);
        let _ = u32_misc::InsertMenuW(
            h_menu,
            u_pos,
            MF_BYPOSITION | MF_STRING | MF_GRAYED,
            u_id_verb_min as usize,
            w.as_ptr(),
        );
        return FALSE;
    }
    let sub = u32_misc::CreatePopupMenu();
    let label = if !short_type.is_null() {
        let s = crate::strings::from_wide(short_type);
        format!("{s} Object")
    } else {
        "Object".to_string()
    };
    let w = crate::strings::to_wide_z(&label);
    let _ = u32_misc::InsertMenuW(
        h_menu,
        u_pos,
        MF_BYPOSITION | MF_STRING,
        u_id_verb_min as usize,
        w.as_ptr(),
    );
    if !lph_menu.is_null() {
        std::ptr::write_unaligned(lph_menu, sub);
    }
    TRUE
}

pub unsafe extern "win64" fn OleUIAddVerbMenuA(
    object: *mut c_void,
    short_type: LPCSTR,
    h_menu: usize,
    u_pos: u32,
    u_id_verb_min: u32,
    u_id_verb_max: u32,
    add_convert: BOOL,
    id_convert: u32,
    lph_menu: *mut usize,
) -> BOOL {
    let w = crate::strings::from_ansi_opt(short_type).map(|s| crate::strings::to_wide_z(&s));
    let ptr = w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    OleUIAddVerbMenuW(
        object,
        ptr,
        h_menu,
        u_pos,
        u_id_verb_min,
        u_id_verb_max,
        add_convert,
        id_convert,
        lph_menu,
    )
}

pub unsafe extern "win64" fn OleUICanConvertOrActivateAs(
    rclsid: *const Guid,
    _is_linked_object: BOOL,
    _w_format: u16,
) -> BOOL {
    let _ = Guid::read(rclsid);
    FALSE
}

pub unsafe extern "win64" fn OleUIInsertObjectA(lp_io: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_io, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIInsertObjectW(lp_io: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_io, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIPasteSpecialA(lp_ps: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_ps, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIPasteSpecialW(lp_ps: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_ps, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIEditLinksA(lp_el: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_el, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIEditLinksW(lp_el: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_el, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIChangeIconA(lp_ci: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_ci, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIChangeIconW(lp_ci: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_ci, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIConvertA(lp_cv: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_cv, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIConvertW(lp_cv: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_cv, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIBusyA(lp_bz: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_bz, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIBusyW(lp_bz: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_bz, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIUpdateLinksA(
    _lp_link_src: *mut c_void,
    _hwnd_parent: HWND,
    _lpsz_title: LPCSTR,
    _c_links: i32,
) -> BOOL {
    crate::teb::set_last_error(err::ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn OleUIUpdateLinksW(
    _lp_link_src: *mut c_void,
    _hwnd_parent: HWND,
    _lpsz_title: LPCWSTR,
    _c_links: i32,
) -> BOOL {
    crate::teb::set_last_error(err::ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn OleUIPromptUserA(_n_template: i32, _hwnd_parent: HWND) -> i32 {
    crate::teb::set_last_error(err::ERROR_CALL_NOT_IMPLEMENTED);
    OLEUI_FALSE as i32
}

pub unsafe extern "win64" fn OleUIPromptUserW(_n_template: i32, _hwnd_parent: HWND) -> i32 {
    crate::teb::set_last_error(err::ERROR_CALL_NOT_IMPLEMENTED);
    OLEUI_FALSE as i32
}

pub unsafe extern "win64" fn OleUIObjectPropertiesA(lp_props: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_props, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIObjectPropertiesW(lp_props: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_props, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIChangeSourceA(lp_cs: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_cs, 16) {
        return e;
    }
    OLEUI_CANCEL
}

pub unsafe extern "win64" fn OleUIChangeSourceW(lp_cs: *mut u8) -> u32 {
    if let Err(e) = validate_oleui_dialog(lp_cs, 16) {
        return e;
    }
    OLEUI_CANCEL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oledlg_validation_and_verb_menu() {
        unsafe {
            assert_eq!(OleUIInsertObjectW(std::ptr::null_mut()), OLEUI_ERR_STRUCTURENULL);
            let mut small = 4u32.to_le_bytes();
            assert_eq!(OleUIInsertObjectW(small.as_mut_ptr()), OLEUI_ERR_CBSTRUCTINCORRECT);
            let mut valid = [0u8; 64];
            valid[0..4].copy_from_slice(&64u32.to_le_bytes());
            assert_eq!(OleUIInsertObjectW(valid.as_mut_ptr()), OLEUI_CANCEL);
            assert_eq!(OleUIPasteSpecialW(valid.as_mut_ptr()), OLEUI_CANCEL);
            assert_eq!(OleUIObjectPropertiesW(valid.as_mut_ptr()), OLEUI_CANCEL);

            let menu = u32_misc::CreateMenu();
            assert_ne!(menu, 0);
            let mut sub: usize = 0;
            let short_w = crate::strings::to_wide_z("Bitmap");
            assert_eq!(
                OleUIAddVerbMenuW(
                    0x1234usize as *mut c_void,
                    short_w.as_ptr(),
                    menu,
                    0,
                    100,
                    200,
                    FALSE,
                    0,
                    &mut sub
                ),
                TRUE
            );
            assert_ne!(sub, 0);
            let _ = u32_misc::DestroyMenu(sub);
            let _ = u32_misc::DestroyMenu(menu);
        }
    }
}
