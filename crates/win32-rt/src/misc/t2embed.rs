// Ported from Wine 11.23 dlls/t2embed/ and include/t2embapi.h (LGPL-2.1-or-later)
//
// Embedded OpenType / TrueType font embedding API (`t2embed.dll`): supports
// registry-backed embedding policy queries (`TTIsEmbeddingEnabledForFacename`,
// `TTEnableEmbeddingForFacename`, `TTIsEmbeddingEnabled`), font embedding
// license queries (`TTGetEmbeddingType`), EOT/TTF stream loading and unloading
// (`TTLoadEmbeddedFont`, `TTDeleteEmbeddedFont`, `TTGetNewFontName`,
// `TTGetEmbeddedFontInfo`), and character code conversion (`TTCharToUnicode`).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::advapi32;
use crate::kernel32::string::MultiByteToWideChar;
use crate::misc::gdi32;
use crate::types::{BOOL, FALSE, HANDLE, LPCSTR, LPSTR, LPWSTR, TRUE};
use crate::{strings, Export, Ptr};

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "_TTCharToUnicode@24", ptr: Ptr(TTCharToUnicode as *const ()) },
    Export { name: "_TTDeleteEmbeddedFont@12", ptr: Ptr(TTDeleteEmbeddedFont as *const ()) },
    Export { name: "_TTEmbedFont@44", ptr: Ptr(TTEmbedFont as *const ()) },
    Export { name: "_TTEmbedFontFromFileA@52", ptr: Ptr(TTEmbedFontFromFileA as *const ()) },
    Export {
        name: "_TTEnableEmbeddingForFacename@8",
        ptr: Ptr(TTEnableEmbeddingForFacename as *const ()),
    },
    Export {
        name: "_TTGetEmbeddedFontInfo@28",
        ptr: Ptr(TTGetEmbeddedFontInfo as *const ()),
    },
    Export { name: "_TTGetEmbeddingType@8", ptr: Ptr(TTGetEmbeddingType as *const ()) },
    Export { name: "_TTIsEmbeddingEnabled@8", ptr: Ptr(TTIsEmbeddingEnabled as *const ()) },
    Export {
        name: "_TTIsEmbeddingEnabledForFacename@8",
        ptr: Ptr(TTIsEmbeddingEnabledForFacename as *const ()),
    },
    Export { name: "_TTLoadEmbeddedFont@40", ptr: Ptr(TTLoadEmbeddedFont as *const ()) },
    Export { name: "_TTRunValidationTests@8", ptr: Ptr(TTRunValidationTests as *const ()) },
];

pub static ORDINALS: &[(u16, &str)] = &[];

// Error codes from t2embapi.h
pub const E_NONE: i32 = 0x0000;
pub const E_API_NOTIMPL: i32 = 0x0001;
pub const E_CHARCODECOUNTINVALID: i32 = 0x0002;
pub const E_HDCINVALID: i32 = 0x0006;
pub const E_FONTREFERENCEINVALID: i32 = 0x0008;
pub const E_NOTATRUETYPEFONT: i32 = 0x000a;
pub const E_ERRORACCESSINGFONTDATA: i32 = 0x000c;
pub const E_ERRORACCESSINGFACENAME: i32 = 0x000d;
pub const E_STREAMREADERROR: i32 = 0x0101;
pub const E_FACENAMEINVALID: i32 = 0x0113;
pub const E_PERMISSIONSINVALID: i32 = 0x0117;
pub const E_PBENABLEDINVALID: i32 = 0x0118;

// Embedding privileges
pub const EMBED_PREVIEWPRINT: u32 = 1;
pub const EMBED_EDITABLE: u32 = 2;
pub const EMBED_INSTALLABLE: u32 = 3;
pub const EMBED_NOEMBEDDING: u32 = 4;

// License flags
const LICENSE_NOEMBEDDING: u32 = 0x0002;
const LICENSE_PREVIEWPRINT: u32 = 0x0004;
const LICENSE_EDITABLE: u32 = 0x0008;

const TMPF_TRUETYPE: u8 = 0x04;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const REG_DWORD: u32 = 4;
const ERROR_SUCCESS: u32 = 0;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const LF_FACESIZE: usize = 32;
const MAX_FONT_STREAM_BYTES: usize = 16 * 1024 * 1024;
const EOT_MAGIC: u16 = 0x504C;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TTLOADINFO {
    pub us_struct_size: u16,
    pub us_ref_str_size: u16,
    pub pus_ref_str: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TTEMBEDINFO {
    pub us_struct_size: u16,
    pub us_root_str_size: u16,
    pub pus_root_str: *mut u16,
}

struct EmbeddedFont {
    gdi_handle: usize,
    win_family_name: String,
    mac_family_name: String,
    _bytes: Vec<u8>,
}

static NEXT_FONT_REF: AtomicUsize = AtomicUsize::new(0x7200_0001);
static EMBEDDED_FONTS: OnceLock<Mutex<HashMap<usize, EmbeddedFont>>> = OnceLock::new();

fn embedded_fonts() -> &'static Mutex<HashMap<usize, EmbeddedFont>> {
    EMBEDDED_FONTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn priv_status_from_fs_type(fs_type: u32) -> u32 {
    let masked = fs_type & 0x0f;
    if masked == 0 {
        EMBED_INSTALLABLE
    } else if (masked & LICENSE_EDITABLE) != 0 {
        EMBED_EDITABLE
    } else if (masked & LICENSE_PREVIEWPRINT) != 0 {
        EMBED_PREVIEWPRINT
    } else if (masked & LICENSE_NOEMBEDDING) != 0 {
        EMBED_NOEMBEDDING
    } else {
        EMBED_INSTALLABLE
    }
}

/// Read an EOT or raw TTF stream via the guest `READEMBEDPROC(lpvReadStream, buf, cb)`.
/// Per MSDN, `READEMBEDPROC` returns the number of bytes actually read (`0` on EOF).
unsafe fn read_embedded_stream(
    read_fn: usize,
    read_ctx: *mut c_void,
) -> Result<Vec<u8>, i32> {
    if read_fn == 0 {
        return Err(E_STREAMREADERROR);
    }
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    while data.len() < MAX_FONT_STREAM_BYTES {
        let remain = (MAX_FONT_STREAM_BYTES - data.len()).min(chunk.len());
        let got = crate::call_guest8(
            read_fn,
            read_ctx as u64,
            chunk.as_mut_ptr() as u64,
            remain as u64,
            0,
            0,
            0,
            0,
            0,
        ) as u32 as usize;
        if got == 0 {
            break;
        }
        let n = got.min(remain);
        data.extend_from_slice(&chunk[..n]);
        if n < remain {
            break;
        }
    }
    if data.is_empty() {
        return Err(E_ERRORACCESSINGFONTDATA);
    }
    Ok(data)
}

/// Parse an EOT wrapper if present, returning `(ttf_slice, fs_type)`.
fn parse_eot_or_ttf(data: &[u8]) -> (&[u8], u32) {
    if data.len() >= 82 {
        let magic = u16::from_le_bytes([data[34], data[35]]);
        if magic == EOT_MAGIC {
            let font_data_size =
                u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
            // EMBEDDEDFONT (EOT 1 and 2) places the 16-bit fsType
            // immediately after Weight and before the magic number.
            let fs_type = u16::from_le_bytes([data[32], data[33]]) as u32;
            if font_data_size > 0 && font_data_size <= data.len() {
                let start = data.len() - font_data_size;
                return (&data[start..], fs_type);
            }
            return (data, fs_type);
        }
    }
    (data, 0)
}

pub unsafe extern "win64" fn TTLoadEmbeddedFont(
    ph_font_reference: *mut HANDLE,
    _ul_flags: u32,
    pul_priv_status: *mut u32,
    _ul_privs: u32,
    pul_status: *mut u32,
    lpfn_read_from_stream: *const c_void,
    lpv_read_stream: *mut c_void,
    sz_win_family_name: LPWSTR,
    sz_mac_family_name: LPSTR,
    _p_tt_load_info: *const TTLOADINFO,
) -> i32 {
    if ph_font_reference.is_null() {
        return E_FONTREFERENCEINVALID;
    }
    std::ptr::write_unaligned(ph_font_reference, std::ptr::null_mut());
    if lpfn_read_from_stream.is_null() {
        return E_STREAMREADERROR;
    }
    let raw = match read_embedded_stream(lpfn_read_from_stream as usize, lpv_read_stream) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let (ttf_slice, fs_type) = parse_eot_or_ttf(&raw);
    let priv_status = priv_status_from_fs_type(fs_type);
    if !pul_priv_status.is_null() {
        std::ptr::write_unaligned(pul_priv_status, priv_status);
    }
    if !pul_status.is_null() {
        std::ptr::write_unaligned(pul_status, 0);
    }
    let mut num_fonts: u32 = 0;
    let gdi_handle = gdi32::AddFontMemResourceEx(
        ttf_slice.as_ptr(),
        ttf_slice.len().min(u32::MAX as usize) as u32,
        std::ptr::null(),
        &mut num_fonts,
    );
    if gdi_handle == 0 {
        return E_ERRORACCESSINGFONTDATA;
    }

    let win_name = strings::from_wide_opt(sz_win_family_name)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "EmbeddedFont".to_string());
    let mac_name = strings::from_ansi_opt(sz_mac_family_name as LPCSTR)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| win_name.clone());

    let handle_val = NEXT_FONT_REF.fetch_add(1, Ordering::Relaxed);
    embedded_fonts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            handle_val,
            EmbeddedFont {
                gdi_handle,
                win_family_name: win_name,
                mac_family_name: mac_name,
                _bytes: raw,
            },
        );
    std::ptr::write_unaligned(ph_font_reference, handle_val as HANDLE);
    E_NONE
}

pub unsafe extern "win64" fn TTDeleteEmbeddedFont(
    h_font_reference: HANDLE,
    _ul_flags: u32,
    pul_status: *mut u32,
) -> i32 {
    if !pul_status.is_null() {
        std::ptr::write_unaligned(pul_status, 0);
    }
    if h_font_reference.is_null() {
        return E_FONTREFERENCEINVALID;
    }
    let removed = embedded_fonts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(h_font_reference as usize));
    let Some(entry) = removed else {
        return E_FONTREFERENCEINVALID;
    };
    let _ = gdi32::RemoveFontMemResourceEx(entry.gdi_handle);
    E_NONE
}

pub unsafe extern "win64" fn TTGetNewFontName(
    ph_font_reference: *const HANDLE,
    sz_win_family_name: LPWSTR,
    cch_max_win_name: i32,
    sz_mac_family_name: LPSTR,
    cch_max_mac_name: i32,
) -> i32 {
    if ph_font_reference.is_null() {
        return E_FONTREFERENCEINVALID;
    }
    let handle_val = std::ptr::read_unaligned(ph_font_reference) as usize;
    let names = {
        let map = embedded_fonts().lock().unwrap_or_else(|e| e.into_inner());
        map.get(&handle_val)
            .map(|e| (e.win_family_name.clone(), e.mac_family_name.clone()))
    };
    let Some((win_name, mac_name)) = names else {
        return E_FONTREFERENCEINVALID;
    };
    if !sz_win_family_name.is_null() && cch_max_win_name > 0 {
        let cap = cch_max_win_name as usize;
        let wide: Vec<u16> = win_name.encode_utf16().take(cap - 1).collect();
        for (i, &u) in wide.iter().enumerate() {
            std::ptr::write_unaligned(sz_win_family_name.add(i), u);
        }
        std::ptr::write_unaligned(sz_win_family_name.add(wide.len()), 0);
    }
    if !sz_mac_family_name.is_null() && cch_max_mac_name > 0 {
        let cap = cch_max_mac_name as usize;
        let bytes = mac_name.as_bytes();
        let n = bytes.len().min(cap - 1);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), sz_mac_family_name, n);
        std::ptr::write_unaligned(sz_mac_family_name.add(n), 0);
    }
    E_NONE
}

pub unsafe extern "win64" fn TTGetEmbeddedFontInfo(
    _ul_flags: u32,
    pul_priv_status: *mut u32,
    _ul_privs: u32,
    pul_status: *mut u32,
    lpfn_read_from_stream: *const c_void,
    lpv_read_stream: *mut c_void,
    _p_tt_load_info: *const TTLOADINFO,
) -> i32 {
    if lpfn_read_from_stream.is_null() {
        return E_STREAMREADERROR;
    }
    let raw = match read_embedded_stream(lpfn_read_from_stream as usize, lpv_read_stream) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let (_, fs_type) = parse_eot_or_ttf(&raw);
    if !pul_priv_status.is_null() {
        std::ptr::write_unaligned(pul_priv_status, priv_status_from_fs_type(fs_type));
    }
    if !pul_status.is_null() {
        std::ptr::write_unaligned(pul_status, 0);
    }
    E_NONE
}

pub unsafe extern "win64" fn TTGetEmbeddingType(hdc: usize, status: *mut u32) -> i32 {
    if hdc == 0 {
        return E_HDCINVALID;
    }
    let mut tm: gdi32::TEXTMETRICW = std::mem::zeroed();
    if gdi32::GetTextMetricsW(hdc, &mut tm) == FALSE
        || (tm.tmPitchAndFamily & TMPF_TRUETYPE) == 0
    {
        return E_NOTATRUETYPEFONT;
    }
    if status.is_null() {
        return E_PERMISSIONSINVALID;
    }
    std::ptr::write_unaligned(status, EMBED_INSTALLABLE);
    E_NONE
}

pub unsafe extern "win64" fn TTIsEmbeddingEnabledForFacename(
    facename: LPCSTR,
    enabled: *mut BOOL,
) -> i32 {
    if facename.is_null() {
        return E_FACENAMEINVALID;
    }
    if enabled.is_null() {
        return E_PBENABLEDINVALID;
    }
    let Some(face_str) = strings::from_ansi_opt(facename) else {
        return E_FACENAMEINVALID;
    };
    std::ptr::write_unaligned(enabled, TRUE);

    let subkey = strings::to_wide_z("Software\\Microsoft\\Shared Tools\\t2embed");
    let mut hkey: HANDLE = std::ptr::null_mut();
    if advapi32::RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
        != ERROR_SUCCESS
    {
        return E_NONE;
    }

    let mut index: u32 = 0;
    loop {
        let mut name_buf = [0u8; LF_FACESIZE];
        let mut name_len = name_buf.len() as u32;
        let mut val_type: u32 = 0;
        let mut val_data: u32 = 0;
        let mut val_len = std::mem::size_of::<u32>() as u32;
        let rc = advapi32::RegEnumValueA(
            hkey,
            index,
            name_buf.as_mut_ptr(),
            &mut name_len,
            std::ptr::null_mut(),
            &mut val_type,
            &mut val_data as *mut u32 as *mut u8,
            &mut val_len,
        );
        index += 1;
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != ERROR_SUCCESS || val_type != REG_DWORD {
            continue;
        }
        let end = name_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(name_len as usize)
            .min(name_buf.len());
        let reg_name = String::from_utf8_lossy(&name_buf[..end]);
        if reg_name.eq_ignore_ascii_case(&face_str) {
            std::ptr::write_unaligned(enabled, if val_data != 0 { TRUE } else { FALSE });
            break;
        }
    }

    let _ = advapi32::RegCloseKey(hkey);
    E_NONE
}

pub unsafe extern "win64" fn TTEnableEmbeddingForFacename(
    facename: LPCSTR,
    b_enable: BOOL,
) -> i32 {
    if facename.is_null() {
        return E_FACENAMEINVALID;
    }
    let Some(face_str) = strings::from_ansi_opt(facename) else {
        return E_FACENAMEINVALID;
    };
    let subkey = strings::to_wide_z("Software\\Microsoft\\Shared Tools\\t2embed");
    let mut hkey: HANDLE = std::ptr::null_mut();
    let mut disp: u32 = 0;
    if advapi32::RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        KEY_WRITE,
        std::ptr::null_mut(),
        &mut hkey,
        &mut disp,
    ) != ERROR_SUCCESS
    {
        return E_ERRORACCESSINGFACENAME;
    }
    let val_name = strings::to_wide_z(&face_str);
    let dword_val: u32 = if b_enable != FALSE { 1 } else { 0 };
    let rc = advapi32::RegSetValueExW(
        hkey,
        val_name.as_ptr(),
        0,
        REG_DWORD,
        &dword_val as *const u32 as *const u8,
        std::mem::size_of::<u32>() as u32,
    );
    let _ = advapi32::RegCloseKey(hkey);
    if rc == ERROR_SUCCESS {
        E_NONE
    } else {
        E_ERRORACCESSINGFACENAME
    }
}

pub unsafe extern "win64" fn TTIsEmbeddingEnabled(hdc: usize, enabled: *mut BOOL) -> i32 {
    if hdc == 0 {
        return E_HDCINVALID;
    }
    let mut tm: gdi32::TEXTMETRICW = std::mem::zeroed();
    if gdi32::GetTextMetricsW(hdc, &mut tm) == FALSE {
        return E_ERRORACCESSINGFACENAME;
    }
    if enabled.is_null() {
        return E_PBENABLEDINVALID;
    }
    // Check default facename policy in registry.
    let face = b"Arial\0";
    TTIsEmbeddingEnabledForFacename(face.as_ptr(), enabled)
}

pub unsafe extern "win64" fn TTCharToUnicode(
    hdc: usize,
    puc_char_codes: *const u8,
    ul_char_code_size: u32,
    pus_short_codes: *mut u16,
    ul_short_code_size: u32,
    _ul_flags: u32,
) -> i32 {
    if hdc == 0 {
        return E_HDCINVALID;
    }
    if puc_char_codes.is_null() || pus_short_codes.is_null() || ul_char_code_size == 0 {
        return E_CHARCODECOUNTINVALID;
    }
    let mut tm: gdi32::TEXTMETRICW = std::mem::zeroed();
    if gdi32::GetTextMetricsW(hdc, &mut tm) == FALSE {
        return E_HDCINVALID;
    }
    let written = MultiByteToWideChar(
        0, // CP_ACP
        0,
        puc_char_codes,
        ul_char_code_size as i32,
        pus_short_codes,
        ul_short_code_size as i32,
    );
    if written <= 0 {
        return E_CHARCODECOUNTINVALID;
    }
    E_NONE
}

// Stack integer args from arg 9 onward are widened to 8-byte `usize` so Apple
// Darwin AAPCS64 stack argument layout matches Win64 8-byte qword slots.
pub unsafe extern "win64" fn TTEmbedFont(
    hdc: usize,
    _ul_flags: u32,
    _ul_char_set: u32,
    _pul_priv_status: *mut u32,
    _pul_status: *mut u32,
    _lpfn_write_to_stream: *const c_void,
    _lpv_write_stream: *mut c_void,
    _pus_char_code_set: *const u16,
    _us_char_code_count: usize,
    _us_language: usize,
    _p_tt_embed_info: *const TTEMBEDINFO,
) -> i32 {
    if hdc == 0 {
        return E_HDCINVALID;
    }
    E_API_NOTIMPL
}

pub unsafe extern "win64" fn TTEmbedFontEx(
    hdc: usize,
    _ul_flags: u32,
    _ul_char_set: u32,
    _pul_priv_status: *mut u32,
    _pul_status: *mut u32,
    _lpfn_write_to_stream: *const c_void,
    _lpv_write_stream: *mut c_void,
    _pul_char_code_set: *const u32,
    _us_char_code_count: usize,
    _us_language: usize,
    _p_tt_embed_info: *const TTEMBEDINFO,
) -> i32 {
    if hdc == 0 {
        return E_HDCINVALID;
    }
    E_API_NOTIMPL
}

pub unsafe extern "win64" fn TTEmbedFontFromFileA(
    hdc: usize,
    sz_font_file_name: LPCSTR,
    _us_ttc_index: u16,
    _ul_flags: u32,
    _ul_char_set: u32,
    _pul_priv_status: *mut u32,
    _pul_status: *mut u32,
    _lpfn_write_to_stream: *const c_void,
    _lpv_write_stream: *mut c_void,
    _pus_char_code_set: *const u16,
    _us_char_code_count: usize,
    _us_language: usize,
    _p_tt_embed_info: *const TTEMBEDINFO,
) -> i32 {
    if hdc == 0 {
        return E_HDCINVALID;
    }
    if sz_font_file_name.is_null() {
        return E_FACENAMEINVALID;
    }
    E_API_NOTIMPL
}

pub unsafe extern "win64" fn TTRunValidationTests(hdc: usize, _p_test_param: *const c_void) -> i32 {
    if hdc == 0 {
        return E_HDCINVALID;
    }
    E_API_NOTIMPL
}

pub unsafe extern "win64" fn TTRunValidationTestsEx(
    hdc: usize,
    _p_test_param: *const c_void,
) -> i32 {
    if hdc == 0 {
        return E_HDCINVALID;
    }
    E_API_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemStream {
        bytes: Vec<u8>,
        pos: usize,
    }

    unsafe extern "win64" fn test_read_stream(
        ctx: *mut c_void,
        buf: *mut u8,
        cb: u32,
    ) -> u32 {
        let s = &mut *(ctx as *mut MemStream);
        let avail = s.bytes.len().saturating_sub(s.pos);
        let n = avail.min(cb as usize);
        if n > 0 {
            std::ptr::copy_nonoverlapping(s.bytes.as_ptr().add(s.pos), buf, n);
            s.pos += n;
        }
        n as u32
    }

    #[test]
    fn embedding_policy_type_and_char_conversion() {
        unsafe {
            // Invalid args
            let mut enabled: BOOL = FALSE;
            assert_eq!(
                TTIsEmbeddingEnabledForFacename(std::ptr::null(), &mut enabled),
                E_FACENAMEINVALID
            );
            assert_eq!(
                TTIsEmbeddingEnabledForFacename(b"TestFace\0".as_ptr(), std::ptr::null_mut()),
                E_PBENABLEDINVALID
            );

            // Default enabled, then toggle off and back on via registry
            let face = b"T2EmbedUnitTestFace\0";
            assert_eq!(TTIsEmbeddingEnabledForFacename(face.as_ptr(), &mut enabled), E_NONE);
            assert_eq!(enabled, TRUE);
            assert_eq!(TTEnableEmbeddingForFacename(face.as_ptr(), FALSE), E_NONE);
            assert_eq!(TTIsEmbeddingEnabledForFacename(face.as_ptr(), &mut enabled), E_NONE);
            assert_eq!(enabled, FALSE);
            assert_eq!(TTEnableEmbeddingForFacename(face.as_ptr(), TRUE), E_NONE);
            assert_eq!(TTIsEmbeddingEnabledForFacename(face.as_ptr(), &mut enabled), E_NONE);
            assert_eq!(enabled, TRUE);

            // DC validation
            let mut status: u32 = 0;
            assert_eq!(TTGetEmbeddingType(0, &mut status), E_HDCINVALID);
            assert_eq!(TTGetEmbeddingType(0xDEAD_BEEF, &mut status), E_NOTATRUETYPEFONT);
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            assert_eq!(TTGetEmbeddingType(dc, std::ptr::null_mut()), E_PERMISSIONSINVALID);
            assert_eq!(TTGetEmbeddingType(dc, &mut status), E_NONE);
            assert_eq!(status, EMBED_INSTALLABLE);
            assert_eq!(TTIsEmbeddingEnabled(dc, &mut enabled), E_NONE);

            // TTCharToUnicode
            let src = b"Hi";
            let mut dst = [0u16; 8];
            assert_eq!(
                TTCharToUnicode(dc, src.as_ptr(), src.len() as u32, dst.as_mut_ptr(), 8, 0),
                E_NONE
            );
            assert_eq!(dst[0], b'H' as u16);
            assert_eq!(dst[1], b'i' as u16);

            gdi32::DeleteObject(dc);
        }
    }

    #[test]
    fn load_get_name_and_delete_embedded_font() {
        unsafe {
            // A scaler tag without a table directory is not a usable
            // font. Real GDI registration must reject this short stream.
            let mut eot = vec![0u8; 82 + 16];
            let total = eot.len() as u32;
            eot[0..4].copy_from_slice(&total.to_le_bytes());
            eot[4..8].copy_from_slice(&16u32.to_le_bytes());
            // fsType = LICENSE_EDITABLE (0x08)
            eot[32..34].copy_from_slice(&(LICENSE_EDITABLE as u16).to_le_bytes());
            // Magic 0x504C at offset 34
            eot[34..36].copy_from_slice(&EOT_MAGIC.to_le_bytes());
            eot[82..86].copy_from_slice(&[0x00, 0x01, 0x00, 0x00]); // TTF sfnt tag

            let mut stream = MemStream { bytes: eot, pos: 0 };
            let read_va = test_read_stream as *const () as usize;
            crate::register_native_va(read_va as u64, read_va);

            let mut font_ref: HANDLE = std::ptr::null_mut();
            let mut priv_status: u32 = 0;
            let mut load_status: u32 = 0;
            let mut win_face = strings::to_wide_z("MyEmbeddedFace");
            let mut mac_face = b"MyEmbeddedFace\0".to_vec();

            assert_eq!(
                TTLoadEmbeddedFont(
                    &mut font_ref,
                    1,
                    &mut priv_status,
                    0,
                    &mut load_status,
                    read_va as *const c_void,
                    &mut stream as *mut MemStream as *mut c_void,
                    win_face.as_mut_ptr(),
                    mac_face.as_mut_ptr(),
                    std::ptr::null(),
                ),
                E_ERRORACCESSINGFONTDATA
            );
            assert!(font_ref.is_null());

            // Exercise the same EOT path with actual font data, including
            // the collection header when the selected face belongs to a
            // TTC. No font asset is shipped with or written by this test.
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let mut tag = u32::from_le_bytes(*b"ttcf");
            let mut length = gdi32::GetFontData(dc, tag, 0, std::ptr::null_mut(), 0);
            if length == u32::MAX {
                tag = 0;
                length = gdi32::GetFontData(dc, tag, 0, std::ptr::null_mut(), 0);
            }
            // Version 1 with four empty name fields and no compression.
            const HEADER: usize = 96;
            assert!(length > 16 && length as usize <= MAX_FONT_STREAM_BYTES - HEADER);
            let mut eot = vec![0u8; HEADER + length as usize];
            let total = eot.len() as u32;
            eot[0..4].copy_from_slice(&total.to_le_bytes());
            eot[4..8].copy_from_slice(&length.to_le_bytes());
            eot[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
            eot[32..34].copy_from_slice(&(LICENSE_EDITABLE as u16).to_le_bytes());
            eot[34..36].copy_from_slice(&EOT_MAGIC.to_le_bytes());
            assert_eq!(gdi32::GetFontData(dc, tag, 0, eot[HEADER..].as_mut_ptr(), length), length);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            stream = MemStream { bytes: eot, pos: 0 };
            priv_status = 0;
            assert_eq!(
                TTLoadEmbeddedFont(
                    &mut font_ref,
                    1,
                    &mut priv_status,
                    0,
                    &mut load_status,
                    read_va as *const c_void,
                    &mut stream as *mut MemStream as *mut c_void,
                    win_face.as_mut_ptr(),
                    mac_face.as_mut_ptr(),
                    std::ptr::null(),
                ),
                E_NONE
            );
            assert!(!font_ref.is_null());
            assert_eq!(priv_status, EMBED_EDITABLE);

            let mut out_w = [0u16; 32];
            let mut out_a = [0u8; 32];
            assert_eq!(
                TTGetNewFontName(&font_ref, out_w.as_mut_ptr(), 32, out_a.as_mut_ptr(), 32),
                E_NONE
            );
            assert_eq!(strings::from_wide_opt(out_w.as_ptr()).as_deref(), Some("MyEmbeddedFace"));

            let mut del_status: u32 = 99;
            assert_eq!(TTDeleteEmbeddedFont(font_ref, 0, &mut del_status), E_NONE);
            assert_eq!(del_status, 0);
            // Deleting a second time fails cleanly
            assert_eq!(
                TTDeleteEmbeddedFont(font_ref, 0, &mut del_status),
                E_FONTREFERENCEINVALID
            );
        }
    }
}
