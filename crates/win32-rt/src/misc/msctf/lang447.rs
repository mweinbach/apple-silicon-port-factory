//! Guest-local `msctf.dll!TF_GetLangIcon`.
//!
//! # Static retail ABI & behavioral evidence
//! Verified read-only against Microsoft Symbol Server Windows Server 2003 SP2
//! x64 `msctf.dll` (MSDL key `45D6CC809f000`, matched PDB
//! `9D1D20A415244E3CB8544D17525F91EA2`):
//!
//! 1. **`TF_GetLangIcon`** (RVA `0x5a1c0`..`0x5a257`):
//!    - Signature: `HICON WINAPI TF_GetLangIcon(LANGID langid, PWSTR psz, UINT cchMax)`.
//!    - When `psz == NULL`, skips assembly lookup completely and jumps directly
//!      to `InatCreateIcon(langid)`.
//!    - When `psz != NULL`, unconditionally writes `*psz = 0` (`0x5a1e6`) even
//!      when `cchMax == 0` or `langid` has no matching assembly, then calls
//!      `EnsureAssemblyList` (`0x14ab0`) and searches `CAssembly` entries
//!      (`+0x04: LANGID`, `+0x06: WCHAR szName[...]`).
//!    - When a matching assembly is found, invokes `StringCchCopyW(psz, cchMax,
//!      szName)` (`0x1b700`), which copies only when `1 <= cchMax <=
//!      STRSAFE_MAX_CCH (0x7FFF_FFFF)` (otherwise leaving the initial NUL).
//!      Assembly display names are resolved via `GetLocaleInfoW(MAKELCID(langid,
//!      SORT_DEFAULT), LOCALE_SLANGUAGE /* 2 */, ...)`, falling back to
//!      `"Unknown Language"`.
//!    - Every path—including unknown or zero `LANGID`—unconditionally tail-calls
//!      `InatCreateIcon(langid)` (`0x61ef0` -> `0x61bb0`) and returns the
//!      caller-owned `HICON`. Invalid/unwritable `psz` spans are safely rejected
//!      via `OutputSpan` without writing.
//!
//! 2. **`InatCreateIcon` / `InatCreateIconBySize`** (RVAs `0x61ef0` -> `0x61bb0`):
//!    - Queries `GetSystemMetrics(SM_CXSMICON / SM_CYSMICON)` and
//!      `SystemParametersInfoA(SPI_GETICONTITLELOGFONT, sizeof(LOGFONTA), &lf, 0)`
//!      (returning `NULL` if SPI fails).
//!    - Measures the icon title font via `GetDC(NULL)` / `CreateFontIndirectA` /
//!      `GetTextMetricsA`; when `cy < tmHeight + tmExternalLeading`, sets
//!      `lfWidth = 0` and `lfHeight = -(cy * 7) / 10`.
//!    - On NT (`g_dwOSInfo & 1`), queries `GetLocaleInfoW(MAKELCID(langid,
//!      SORT_DEFAULT), LOCALE_NOUSEROVERRIDE | LOCALE_SABBREVLANGNAME /* 0x80000003 */)`
//!      and converts via `WideCharToMultiByte(CP_ACP, ...)`, taking the first 2
//!      bytes (falling back to `"??"`).
//!    - Creates the color bitmap (`CreateCompatibleBitmap`) and 1-bpp mask
//!      (`CreateBitmap(cx, cy, 1, 1, NULL)`), fills the background via
//!      `SetBkColor(GetSysColor(COLOR_HIGHLIGHT))`,
//!      `SetTextColor(GetSysColor(COLOR_HIGHLIGHTTEXT))`, and
//!      `ExtTextOutA(..., ETO_OPAQUE, &rc, "", 0, NULL)`, draws the 2-byte badge
//!      with `DrawTextA(..., 2, &rc, 0x25 /* DT_CENTER | DT_VCENTER |
//!      DT_SINGLELINE */)`, selects the mask into the memory DC and paints it
//!      black via `PatBlt(..., BLACKNESS /* 0x42 */)`, and calls
//!      `CreateIconIndirect`.

use super::mlng;
use crate::heap::OutputSpan;
use crate::kernel32::string::{GetLocaleInfoW, WideCharToMultiByte};
use crate::misc::gdi32;
use crate::types::{FALSE, LPWSTR, TRUE};
use crate::user32::{cursor, guest, input, misc as user_misc, window, RECT};
use std::ptr;

const LOCALE_SLANGUAGE: u32 = 0x0000_0002;
const LOCALE_SABBREVLANGNAME: u32 = 0x0000_0003;
const LOCALE_NOUSEROVERRIDE: u32 = 0x8000_0000;
const STRSAFE_MAX_CCH: u32 = 0x7FFF_FFFF;

const SM_CXSMICON: i32 = 49;
const SM_CYSMICON: i32 = 50;

const COLOR_HIGHLIGHT: i32 = 13;
const COLOR_HIGHLIGHTTEXT: i32 = 14;

const SPI_GETICONTITLELOGFONT: u32 = 0x001F;

const ETO_OPAQUE: u32 = 0x0002;
const BLACKNESS: u32 = 0x0000_0042;
const DT_CENTER: u32 = 0x0000_0001;
const DT_VCENTER: u32 = 0x0000_0004;
const DT_SINGLELINE: u32 = 0x0000_0020;
const DT_LANG_ICON: u32 = DT_CENTER | DT_VCENTER | DT_SINGLELINE; // 0x25

const UNKNOWN_LANGUAGE: &str = "Unknown Language";
const FALLBACK_ABBREV: [u8; 3] = *b"??\0";

#[repr(C)]
#[allow(dead_code)]
struct LogFontA {
    lf_height: i32,
    lf_width: i32,
    lf_escapement: i32,
    lf_orientation: i32,
    lf_weight: i32,
    lf_italic: u8,
    lf_underline: u8,
    lf_strike_out: u8,
    lf_char_set: u8,
    lf_out_precision: u8,
    lf_clip_precision: u8,
    lf_quality: u8,
    lf_pitch_and_family: u8,
    lf_face_name: [u8; 32],
}
const _: () = assert!(std::mem::size_of::<LogFontA>() == 60);

impl LogFontA {
    const fn zeroed() -> Self {
        Self {
            lf_height: 0,
            lf_width: 0,
            lf_escapement: 0,
            lf_orientation: 0,
            lf_weight: 0,
            lf_italic: 0,
            lf_underline: 0,
            lf_strike_out: 0,
            lf_char_set: 0,
            lf_out_precision: 0,
            lf_clip_precision: 0,
            lf_quality: 0,
            lf_pitch_and_family: 0,
            lf_face_name: [0u8; 32],
        }
    }
}

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(crate::teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        crate::teb::set_last_error(self.0);
    }
}

fn writable_guest_span(addr: usize, len: usize) -> bool {
    unsafe { guest::valid(addr, len, true) }
}

unsafe fn resolve_assembly_name(langid: u16) -> Vec<u16> {
    let lcid = u32::from(langid);
    let needed = GetLocaleInfoW(lcid, LOCALE_SLANGUAGE, ptr::null_mut(), 0);
    if needed > 1 {
        let mut buf = vec![0u16; needed as usize];
        let got = GetLocaleInfoW(lcid, LOCALE_SLANGUAGE, buf.as_mut_ptr(), needed);
        if got > 1 {
            let len = (got as usize).min(buf.len());
            let end = buf[..len].iter().position(|&ch| ch == 0).unwrap_or(len);
            if end > 0 {
                buf.truncate(end);
                return buf;
            }
        }
    }
    UNKNOWN_LANGUAGE.encode_utf16().collect()
}

/// WS03 `EnsureAssemblyList` (RVA `0x14ab0`) membership check for the requested
/// `LANGID`: ensures the `mlng.rs` layout snapshot is initialized, then checks
/// `mlng.rs`, live keyboard layouts, and `super::profiles::has_language`.
unsafe fn has_assembly_lang(langid: u16) -> bool {
    if mlng::TF_MlngInfoCount() <= 0 {
        let _ = mlng::TF_InitMlngInfo();
    }
    if langid == 0 {
        return false;
    }

    let mlng_count = mlng::TF_MlngInfoCount();
    for i in 0..mlng_count {
        let mut hkl: usize = 0;
        if mlng::TF_GetMlngHKL(i, &mut hkl, ptr::null_mut(), 0) != FALSE
            && (hkl & 0xFFFF) as u16 == langid
        {
            return true;
        }
    }

    let live_count = input::GetKeyboardLayoutList(0, ptr::null_mut());
    if live_count > 0 {
        let mut hkls = vec![0usize; live_count as usize];
        let got = input::GetKeyboardLayoutList(live_count, hkls.as_mut_ptr());
        if got > 0 {
            for &hkl in hkls.iter().take((got as usize).min(hkls.len())) {
                if (hkl & 0xFFFF) as u16 == langid {
                    return true;
                }
            }
        }
    }

    super::profiles::has_language(langid)
}

/// Resolves the 2-byte ANSI locale abbreviation via WS03 NT's
/// `GetLocaleInfoW(langid, LOCALE_NOUSEROVERRIDE | 3, ...)` +
/// `WideCharToMultiByte(CP_ACP, ...)`, falling back to `"??"`.
unsafe fn resolve_lang_abbrev(langid: u16) -> ([u8; 3], i32) {
    let mut wbuf = [0u16; 64];
    let wgot = GetLocaleInfoW(
        u32::from(langid),
        LOCALE_NOUSEROVERRIDE | LOCALE_SABBREVLANGNAME,
        wbuf.as_mut_ptr(),
        wbuf.len() as i32,
    );
    if wgot > 0 {
        let mut abuf = [0u8; 20];
        let agot = WideCharToMultiByte(
            0,
            0,
            wbuf.as_ptr(),
            -1,
            abuf.as_mut_ptr(),
            abuf.len() as i32,
            ptr::null(),
            ptr::null_mut(),
        );
        if agot > 1 {
            let len = (agot as usize).min(abuf.len());
            let text_len = abuf[..len].iter().position(|&b| b == 0).unwrap_or(len);
            if text_len > 0 {
                let take = text_len.min(2);
                let mut out = [0u8; 3];
                for i in 0..take {
                    out[i] = abuf[i];
                }
                return (out, take as i32);
            }
        }
    }
    (FALLBACK_ABBREV, 2)
}

/// WS03 `InatCreateIconBySize` (RVA `0x61bb0`): renders the small language
/// indicator badge using `ExtTextOutA(ETO_OPAQUE)`, `DrawTextA(0x25)`, a
/// 1-bpp mask painted black via `PatBlt(BLACKNESS)`, and `CreateIconIndirect`.
unsafe fn inat_create_icon_by_size(langid: u16, cx: i32, cy: i32, lf: &LogFontA) -> usize {
    let (abbrev, abbrev_len) = resolve_lang_abbrev(langid);

    let hfont = gdi32::CreateFontIndirectA((lf as *const LogFontA).cast::<u8>());
    if hfont == 0 {
        return 0;
    }

    let hdc_screen = window::GetDC(ptr::null_mut());
    if hdc_screen == 0 {
        let _ = gdi32::DeleteObject(hfont);
        return 0;
    }

    let hdc_mem = gdi32::CreateCompatibleDC(hdc_screen);
    let hbm_color = gdi32::CreateCompatibleBitmap(hdc_screen, cx, cy);
    let _ = window::ReleaseDC(ptr::null_mut(), hdc_screen);

    let mut hicon = 0usize;
    if hbm_color != 0 && hdc_mem != 0 {
        let hbm_mask = gdi32::CreateBitmap(cx, cy, 1, 1, ptr::null());
        if hbm_mask != 0 {
            let old_bm = gdi32::SelectObject(hdc_mem, hbm_color);
            if old_bm != 0 {
                let gdi_rc = gdi32::GdiRect {
                    left: 0,
                    top: 0,
                    right: cx,
                    bottom: cy,
                };
                let _ = gdi32::SetBkColor(hdc_mem, user_misc::GetSysColor(COLOR_HIGHLIGHT));
                let _ = gdi32::SetTextColor(hdc_mem, user_misc::GetSysColor(COLOR_HIGHLIGHTTEXT));
                let _ = gdi32::ExtTextOutA(
                    hdc_mem,
                    0,
                    0,
                    ETO_OPAQUE,
                    &gdi_rc,
                    b"\0".as_ptr(),
                    0,
                    ptr::null(),
                );

                let old_font = gdi32::SelectObject(hdc_mem, hfont);
                let mut rc = RECT::new(0, 0, cx, cy);
                let _ = user_misc::DrawTextA(
                    hdc_mem,
                    abbrev.as_ptr(),
                    abbrev_len,
                    &mut rc,
                    DT_LANG_ICON,
                );

                if gdi32::SelectObject(hdc_mem, hbm_mask) != 0 {
                    let _ = gdi32::PatBlt(hdc_mem, 0, 0, cx, cy, BLACKNESS);
                    let _ = gdi32::SelectObject(hdc_mem, old_bm);
                    if old_font != 0 {
                        let _ = gdi32::SelectObject(hdc_mem, old_font);
                    }
                    let ii = cursor::ICONINFO {
                        f_icon: TRUE,
                        x_hotspot: 0,
                        y_hotspot: 0,
                        hbm_mask,
                        hbm_color,
                    };
                    hicon = cursor::CreateIconIndirect(&ii);
                } else {
                    let _ = gdi32::SelectObject(hdc_mem, old_bm);
                    if old_font != 0 {
                        let _ = gdi32::SelectObject(hdc_mem, old_font);
                    }
                }
            }
            let _ = gdi32::DeleteObject(hbm_mask);
        }
    }

    if hbm_color != 0 {
        let _ = gdi32::DeleteObject(hbm_color);
    }
    if hdc_mem != 0 {
        let _ = gdi32::DeleteDC(hdc_mem);
    }
    let _ = gdi32::DeleteObject(hfont);

    hicon
}

/// WS03 `InatCreateIcon` (RVA `0x61ef0` -> `0x61bb0`).
unsafe fn inat_create_icon(langid: u16) -> usize {
    let cx = user_misc::GetSystemMetrics(SM_CXSMICON).max(1);
    let cy = user_misc::GetSystemMetrics(SM_CYSMICON).max(1);
    let mut lf = LogFontA::zeroed();
    if user_misc::SystemParametersInfoA(
        SPI_GETICONTITLELOGFONT,
        std::mem::size_of::<LogFontA>() as u32,
        (&mut lf as *mut LogFontA).cast::<u8>(),
        0,
    ) == FALSE
    {
        return 0;
    }

    let mut tm_total = 0i32;
    let hdc = window::GetDC(ptr::null_mut());
    if hdc != 0 {
        let hfont = gdi32::CreateFontIndirectA((&lf as *const LogFontA).cast::<u8>());
        if hfont != 0 {
            let old = gdi32::SelectObject(hdc, hfont);
            let mut tm = gdi32::TEXTMETRICA::default();
            if gdi32::GetTextMetricsA(hdc, &mut tm) != FALSE {
                tm_total = tm.tmHeight.wrapping_add(tm.tmExternalLeading);
            }
            if old != 0 {
                let _ = gdi32::SelectObject(hdc, old);
            }
            let _ = gdi32::DeleteObject(hfont);
        }
        let _ = window::ReleaseDC(ptr::null_mut(), hdc);
    }
    if (cy as u32) < (tm_total as u32) {
        lf.lf_width = 0;
        lf.lf_height = cy.wrapping_mul(-7) / 10;
    }

    inat_create_icon_by_size(langid, cx, cy, &lf)
}

fn prepare_name_units(name: &[u16], cch_max: u32) -> Vec<u16> {
    let max_chars = (cch_max as usize).saturating_sub(1);
    let mut copy_len = name.len().min(max_chars);
    if copy_len != 0
        && copy_len < name.len()
        && (0xD800..=0xDBFF).contains(&name[copy_len - 1])
    {
        copy_len -= 1;
    }
    let mut out = Vec::with_capacity(copy_len + 1);
    out.extend_from_slice(&name[..copy_len]);
    out.push(0);
    out
}

unsafe fn tf_get_lang_icon_inner(
    langid: u16,
    psz: LPWSTR,
    cch_max: u32,
    before_publish: impl FnOnce(),
) -> usize {
    let _err_guard = LastErrorGuard::save();

    let output = if !psz.is_null() {
        let units = if has_assembly_lang(langid) && cch_max > 0 && cch_max <= STRSAFE_MAX_CCH {
            let name = resolve_assembly_name(langid);
            prepare_name_units(&name, cch_max)
        } else {
            // WS03 0x5a1e6 always writes `*psz = 0` for any non-NULL `psz`,
            // even when `cch_max == 0`, `cch_max > STRSAFE_MAX_CCH`, or no
            // assembly matches `langid`.
            vec![0u16]
        };
        let Some(byte_len) = units.len().checked_mul(std::mem::size_of::<u16>()) else {
            return 0;
        };
        let Some(span) = OutputSpan::capture(psz as usize, byte_len, writable_guest_span) else {
            return 0;
        };
        Some((span, units))
    } else {
        None
    };

    let hicon = inat_create_icon(langid);
    if hicon == 0 {
        return 0;
    }

    before_publish();

    if let Some((span, units)) = output {
        let published = span.publish(None, || {
            for (i, &ch) in units.iter().enumerate() {
                psz.add(i).write_unaligned(ch);
            }
        });
        if !published {
            let _ = cursor::DestroyIcon(hicon);
            return 0;
        }
    }

    hicon
}

/// WS03 SP2 x64 `msctf.dll` (RVA `0x5a1c0`):
/// `HICON WINAPI TF_GetLangIcon(LANGID langid, PWSTR psz, UINT cchMax)`.
pub unsafe extern "win64" fn TF_GetLangIcon(langid: u16, psz: LPWSTR, cch_max: u32) -> usize {
    tf_get_lang_icon_inner(langid, psz, cch_max, || {})
}

#[cfg(test)]
mod tests {
    use super::super::profiles::ITfInputProcessorProfilesVtbl;
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use crate::misc::msctf::abi::guid_as_ptr;
    use crate::types::S_OK;
    use std::ffi::c_void;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;
    const DIB_RGB_COLORS: u32 = 0;
    const DI_NORMAL: u32 = 0x0003;

    unsafe fn read_wide_z_unaligned(ptr: *const u16, max_units: usize) -> String {
        let mut units = Vec::new();
        for i in 0..max_units {
            let ch = ptr.add(i).read_unaligned();
            if ch == 0 {
                break;
            }
            units.push(ch);
        }
        String::from_utf16_lossy(&units)
    }

    unsafe fn read_icon_pixels_and_mask(hicon: usize) -> (i32, i32, Vec<u8>, Vec<u8>) {
        let mut ii = cursor::ICONINFO {
            f_icon: FALSE,
            x_hotspot: 0,
            y_hotspot: 0,
            hbm_mask: 0,
            hbm_color: 0,
        };
        assert_eq!(cursor::GetIconInfo(hicon, &mut ii), TRUE);
        assert_eq!(ii.f_icon, TRUE);
        assert_ne!(ii.hbm_mask, 0);
        assert_ne!(ii.hbm_color, 0);

        let mut bm_color = [0u8; 32];
        assert_eq!(gdi32::GetObjectW(ii.hbm_color, 32, bm_color.as_mut_ptr()), 32);
        let cw = i32::from_le_bytes(bm_color[4..8].try_into().unwrap());
        let ch = i32::from_le_bytes(bm_color[8..12].try_into().unwrap());
        let cbpp = u16::from_le_bytes(bm_color[18..20].try_into().unwrap());
        assert_eq!(cw, user_misc::GetSystemMetrics(SM_CXSMICON));
        assert_eq!(ch, user_misc::GetSystemMetrics(SM_CYSMICON));
        assert_eq!(cbpp, 32);

        let mut bm_mask = [0u8; 32];
        assert_eq!(gdi32::GetObjectW(ii.hbm_mask, 32, bm_mask.as_mut_ptr()), 32);
        let mw = i32::from_le_bytes(bm_mask[4..8].try_into().unwrap());
        let mh = i32::from_le_bytes(bm_mask[8..12].try_into().unwrap());
        let mbpp = u16::from_le_bytes(bm_mask[18..20].try_into().unwrap());
        assert_eq!((mw, mh, mbpp), (cw, ch, 1));

        let mask_stride = (mw as usize).div_ceil(16) * 2;
        let mut mask_bits = vec![0xFFu8; mask_stride * mh as usize];
        assert_eq!(
            gdi32::GetBitmapBits(ii.hbm_mask, mask_bits.len() as i32, mask_bits.as_mut_ptr()),
            mask_bits.len() as i32
        );

        let dc = gdi32::CreateCompatibleDC(0);
        assert_ne!(dc, 0);
        let mut bmi = [0u8; 40];
        bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
        bmi[4..8].copy_from_slice(&cw.to_le_bytes());
        bmi[8..12].copy_from_slice(&(-ch).to_le_bytes());
        bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
        bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
        let mut color_bgra = vec![0u8; (cw * ch * 4) as usize];
        assert_eq!(
            gdi32::GetDIBits(
                dc,
                ii.hbm_color,
                0,
                ch as u32,
                color_bgra.as_mut_ptr(),
                bmi.as_mut_ptr(),
                DIB_RGB_COLORS,
            ),
            ch
        );
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
        assert_eq!(gdi32::DeleteObject(ii.hbm_mask), TRUE);
        assert_eq!(gdi32::DeleteObject(ii.hbm_color), TRUE);

        (cw, ch, color_bgra, mask_bits)
    }

    fn colorref_matches_bgra(colorref: u32, px: &[u8]) -> bool {
        let r = (colorref & 0xFF) as u8;
        let g = ((colorref >> 8) & 0xFF) as u8;
        let b = ((colorref >> 16) & 0xFF) as u8;
        px[0] == b && px[1] == g && px[2] == r
    }

    unsafe fn add_profile(langid: u16, clsid_str: &str, prof_str: &str, desc: &str) {
        let mut ipp: *mut c_void = ptr::null_mut();
        assert_eq!(super::super::TF_CreateInputProcessorProfiles(&mut ipp), S_OK);
        let vt = &*(*(ipp as *const *const ITfInputProcessorProfilesVtbl));
        let clsid = crate::com::guid(clsid_str);
        let gp = crate::com::guid(prof_str);
        let desc_w: Vec<u16> = desc.encode_utf16().collect();
        assert_eq!(
            (vt.add_language_profile)(
                ipp,
                guid_as_ptr(&clsid),
                langid,
                guid_as_ptr(&gp),
                desc_w.as_ptr(),
                desc_w.len() as u32,
                ptr::null(),
                0,
                0,
            ),
            S_OK
        );
        let _ = (vt.release)(ipp);
    }

    unsafe fn remove_profile(langid: u16, clsid_str: &str, prof_str: &str) {
        let mut ipp: *mut c_void = ptr::null_mut();
        assert_eq!(super::super::TF_CreateInputProcessorProfiles(&mut ipp), S_OK);
        let vt = &*(*(ipp as *const *const ITfInputProcessorProfilesVtbl));
        let clsid = crate::com::guid(clsid_str);
        let gp = crate::com::guid(prof_str);
        assert_eq!(
            (vt.remove_language_profile)(ipp, guid_as_ptr(&clsid), langid, guid_as_ptr(&gp)),
            S_OK
        );
        let _ = (vt.release)(ipp);
    }

    #[test]
    fn export_binds_and_is_not_wine_stub() {
        let ptr = crate::lookup("msctf.dll", "TF_GetLangIcon").expect("TF_GetLangIcon export");
        assert_eq!(ptr, TF_GetLangIcon as *const ());
        assert!(
            !crate::is_wine_stub(ptr),
            "TF_GetLangIcon must not remain a wine stub"
        );
    }

    #[test]
    fn positive_localized_name_and_gdi_icon_pixel_readback() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            mlng::invalidate_cache();
            assert_eq!(mlng::TF_MlngInfoCount(), 0);

            let saved_err = crate::teb::last_error();
            crate::teb::set_last_error(0x2468);

            // NULL psz skips assembly lookup completely (mlng remains uninitialized)
            // and still tail-calls InatCreateIcon for both known and unknown LANGIDs.
            let h_null_en = TF_GetLangIcon(0x0409, ptr::null_mut(), 0);
            let h_null_zero = TF_GetLangIcon(0x0000, ptr::null_mut(), 64);
            let h_null_unk = TF_GetLangIcon(0xFFFF, ptr::null_mut(), 0);
            assert_ne!(h_null_en, 0);
            assert_ne!(h_null_zero, 0);
            assert_ne!(h_null_unk, 0);
            assert_eq!(mlng::TF_MlngInfoCount(), 0);
            assert_eq!(crate::teb::last_error(), 0x2468);
            let (_, _, px_null_en, mask_null_en) = read_icon_pixels_and_mask(h_null_en);
            let (_, _, px_null_unk, mask_null_unk) = read_icon_pixels_and_mask(h_null_unk);
            assert!(mask_null_en.iter().all(|&b| b == 0));
            assert!(mask_null_unk.iter().all(|&b| b == 0));
            assert_ne!(px_null_en, px_null_unk);
            assert_eq!(cursor::DestroyIcon(h_null_en), TRUE);
            assert_eq!(cursor::DestroyIcon(h_null_zero), TRUE);
            assert_eq!(cursor::DestroyIcon(h_null_unk), TRUE);

            // Non-NULL psz ensures assembly lookup and copies localized name.
            let mut name_buf = [0xBEEFu16; 128];
            let h_en = TF_GetLangIcon(0x0409, name_buf.as_mut_ptr(), name_buf.len() as u32);
            assert_ne!(h_en, 0);
            assert_eq!(crate::teb::last_error(), 0x2468);
            assert!(mlng::TF_MlngInfoCount() > 0);

            let got_en = read_wide_z_unaligned(name_buf.as_ptr(), name_buf.len());
            assert_eq!(got_en, "English (United States)");

            let (cw, ch, px_en, mask_en) = read_icon_pixels_and_mask(h_en);
            assert!(mask_en.iter().all(|&b| b == 0));
            assert_eq!(px_en, px_null_en);

            let bg_ref = user_misc::GetSysColor(COLOR_HIGHLIGHT);
            let fg_ref = user_misc::GetSysColor(COLOR_HIGHLIGHTTEXT);
            assert_ne!(bg_ref, fg_ref);

            // Corner pixel is highlight background; interior contains rendered text pixels.
            assert!(colorref_matches_bgra(bg_ref, &px_en[0..4]));
            let bg_count = px_en
                .chunks_exact(4)
                .filter(|p| colorref_matches_bgra(bg_ref, p))
                .count();
            let fg_count = px_en
                .chunks_exact(4)
                .filter(|p| !colorref_matches_bgra(bg_ref, p))
                .count();
            assert!(bg_count > 0 && fg_count > 0);

            // DrawIconEx onto a magenta scratch DC proves full opaque rendering.
            let screen = window::GetDC(ptr::null_mut());
            let dc = gdi32::CreateCompatibleDC(screen);
            let bmp = gdi32::CreateCompatibleBitmap(screen, cw, ch);
            let old = gdi32::SelectObject(dc, bmp);
            let magenta = 0x00FF_00FFu32;
            let br = gdi32::CreateSolidBrush(magenta);
            let rc = RECT::new(0, 0, cw, ch);
            assert_ne!(user_misc::FillRect(dc, &rc, br), 0);
            assert_eq!(gdi32::DrawIconEx(dc, 0, 0, h_en, cw, ch, 0, 0, DI_NORMAL), TRUE);
            let _ = gdi32::SelectObject(dc, old);
            let mut bmi = [0u8; 40];
            bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
            bmi[4..8].copy_from_slice(&cw.to_le_bytes());
            bmi[8..12].copy_from_slice(&(-ch).to_le_bytes());
            bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
            bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
            let mut drawn = vec![0u8; (cw * ch * 4) as usize];
            assert_eq!(
                gdi32::GetDIBits(dc, bmp, 0, ch as u32, drawn.as_mut_ptr(), bmi.as_mut_ptr(), DIB_RGB_COLORS),
                ch
            );
            assert!(drawn.chunks_exact(4).all(|p| !colorref_matches_bgra(magenta, p)));
            assert!(drawn.chunks_exact(4).any(|p| colorref_matches_bgra(bg_ref, p)));
            assert!(drawn.chunks_exact(4).any(|p| !colorref_matches_bgra(bg_ref, p)));
            assert_eq!(gdi32::DeleteObject(br), TRUE);
            assert_eq!(gdi32::DeleteObject(bmp), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            let _ = window::ReleaseDC(ptr::null_mut(), screen);

            // Unregistered German (0x0407): writes only initial NUL (0x5a1e6) and
            // still returns a rendered "DE" icon.
            let mut probe_buf = [0x5A5Au16; 128];
            let h_de_unreg = TF_GetLangIcon(0x0407, probe_buf.as_mut_ptr(), 128);
            assert_ne!(h_de_unreg, 0);
            assert_eq!(probe_buf[0], 0);
            assert!(probe_buf[1..].iter().all(|&u| u == 0x5A5A));
            let (_, _, px_de_unreg, mask_de_unreg) = read_icon_pixels_and_mask(h_de_unreg);
            assert!(mask_de_unreg.iter().all(|&b| b == 0));
            assert_ne!(px_de_unreg, px_en);
            assert_eq!(cursor::DestroyIcon(h_de_unreg), TRUE);

            // Register German (0x0407) and unknown (0x7FFF) in real guest TSF profiles.
            let clsid_de = "81c3a447-1001-4447-8001-000000000407";
            let prof_de = "81c3a447-2001-4447-8001-000000000407";
            let clsid_unk = "81c3a447-1002-4447-8002-000000007fff";
            let prof_unk = "81c3a447-2002-4447-8002-000000007fff";

            add_profile(0x0407, clsid_de, prof_de, "German Test TIP");
            add_profile(0x7FFF, clsid_unk, prof_unk, "Unknown Lang Test TIP");

            let mut de_buf = [0u16; 128];
            let h_de = TF_GetLangIcon(0x0407, de_buf.as_mut_ptr(), de_buf.len() as u32);
            assert_ne!(h_de, 0);
            let got_de = read_wide_z_unaligned(de_buf.as_ptr(), de_buf.len());
            let mut exp_de = [0u16; 128];
            let exp_len = GetLocaleInfoW(0x0407, LOCALE_SLANGUAGE, exp_de.as_mut_ptr(), 128);
            assert!(exp_len > 1);
            assert_eq!(got_de, read_wide_z_unaligned(exp_de.as_ptr(), exp_de.len()));
            assert_ne!(got_de, got_en);

            let (_, _, px_de, mask_de) = read_icon_pixels_and_mask(h_de);
            assert!(mask_de.iter().all(|&b| b == 0));
            assert_eq!(px_de, px_de_unreg);
            assert_ne!(px_de, px_en);

            let mut unk_buf = [0u16; 128];
            let h_unk = TF_GetLangIcon(0x7FFF, unk_buf.as_mut_ptr(), unk_buf.len() as u32);
            assert_ne!(h_unk, 0);
            assert_eq!(
                read_wide_z_unaligned(unk_buf.as_ptr(), unk_buf.len()),
                "Unknown Language"
            );
            assert_eq!(crate::teb::last_error(), 0x2468);
            let (_, _, px_unk, mask_unk) = read_icon_pixels_and_mask(h_unk);
            assert!(mask_unk.iter().all(|&b| b == 0));
            assert_eq!(px_unk, px_null_unk);
            assert_ne!(px_unk, px_en);
            assert_ne!(px_unk, px_de);

            assert_eq!(cursor::DestroyIcon(h_en), TRUE);
            assert_eq!(cursor::DestroyIcon(h_de), TRUE);
            assert_eq!(cursor::DestroyIcon(h_unk), TRUE);

            // After removal, assembly lookup misses -> writes only NUL, still returns icon.
            remove_profile(0x0407, clsid_de, prof_de);
            remove_profile(0x7FFF, clsid_unk, prof_unk);
            let h_de_after = TF_GetLangIcon(0x0407, de_buf.as_mut_ptr(), 128);
            let h_unk_after = TF_GetLangIcon(0x7FFF, unk_buf.as_mut_ptr(), 128);
            assert_ne!(h_de_after, 0);
            assert_ne!(h_unk_after, 0);
            assert_eq!(de_buf[0], 0);
            assert_eq!(unk_buf[0], 0);
            let (_, _, px_de_after, _) = read_icon_pixels_and_mask(h_de_after);
            let (_, _, px_unk_after, _) = read_icon_pixels_and_mask(h_unk_after);
            assert_eq!(px_de_after, px_de);
            assert_eq!(px_unk_after, px_unk);
            assert_eq!(cursor::DestroyIcon(h_de_after), TRUE);
            assert_eq!(cursor::DestroyIcon(h_unk_after), TRUE);

            crate::teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn fallback_alias_truncation_unaligned_and_guard_page_checks() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let saved_err = crate::teb::last_error();
            crate::teb::set_last_error(0x369C);

            let bg_ref = user_misc::GetSysColor(COLOR_HIGHLIGHT);

            // Unregistered / zero / unknown LANGIDs always tail-call InatCreateIcon,
            // writing only the leading NUL (0x5a1e6) and preserving LastError.
            let mut px_by_lang: Vec<(u16, Vec<u8>)> = Vec::new();
            for lang in [0x0000u16, 0x0400, 0x0800, 0x040C, 0xFFFF] {
                let mut sentinel = [0xA5A5u16; 32];
                let h = TF_GetLangIcon(lang, sentinel.as_mut_ptr(), sentinel.len() as u32);
                assert_ne!(h, 0);
                assert_eq!(sentinel[0], 0);
                assert!(sentinel[1..].iter().all(|&u| u == 0xA5A5));
                assert_eq!(crate::teb::last_error(), 0x369C);
                let (_, _, px, mask) = read_icon_pixels_and_mask(h);
                assert!(mask.iter().all(|&b| b == 0));
                assert!(colorref_matches_bgra(bg_ref, &px[0..4]));
                assert!(px.chunks_exact(4).any(|p| !colorref_matches_bgra(bg_ref, p)));
                assert_eq!(cursor::DestroyIcon(h), TRUE);
                px_by_lang.push((lang, px));
            }
            // French (0x040C -> "FR") and invalid (0xFFFF -> "??") render distinct glyphs
            // from default (0x0000 -> "EN") and from each other.
            assert_ne!(px_by_lang[3].1, px_by_lang[0].1);
            assert_ne!(px_by_lang[4].1, px_by_lang[0].1);
            assert_ne!(px_by_lang[3].1, px_by_lang[4].1);

            // Null psz skips output; non-null psz with cch_max == 0 writes only first WCHAR NUL.
            let h_null0 = TF_GetLangIcon(0x0409, ptr::null_mut(), 0);
            let h_null64 = TF_GetLangIcon(0x0409, ptr::null_mut(), 64);
            let mut zero_cap_buf = [0xA5A5u16; 32];
            let h_zero = TF_GetLangIcon(0x0409, zero_cap_buf.as_mut_ptr(), 0);
            assert_ne!(h_null0, 0);
            assert_ne!(h_null64, 0);
            assert_ne!(h_zero, 0);
            assert_eq!(zero_cap_buf[0], 0);
            assert!(zero_cap_buf[1..].iter().all(|&u| u == 0xA5A5));
            assert_eq!(cursor::DestroyIcon(h_null0), TRUE);
            assert_eq!(cursor::DestroyIcon(h_null64), TRUE);
            assert_eq!(cursor::DestroyIcon(h_zero), TRUE);

            // Handle non-aliasing + duplicate-LANGID profile aliasing.
            let h1 = TF_GetLangIcon(0x0409, ptr::null_mut(), 0);
            let h2 = TF_GetLangIcon(0x0409, ptr::null_mut(), 0);
            assert_ne!(h1, 0);
            assert_ne!(h2, 0);
            assert_ne!(h1, h2);
            let (_, _, px1, _) = read_icon_pixels_and_mask(h1);
            assert_eq!(cursor::DestroyIcon(h1), TRUE);
            let (_, _, px2, _) = read_icon_pixels_and_mask(h2);
            assert_eq!(px1, px2);
            assert_eq!(cursor::DestroyIcon(h2), TRUE);

            let clsid_alias = "81c3a447-3001-4447-8003-000000000409";
            let prof_alias = "81c3a447-4001-4447-8003-000000000409";
            add_profile(0x0409, clsid_alias, prof_alias, "Alias EN-US TIP");
            let mut alias_buf = [0u16; 64];
            let h_alias = TF_GetLangIcon(0x0409, alias_buf.as_mut_ptr(), 64);
            assert_ne!(h_alias, 0);
            assert_eq!(
                read_wide_z_unaligned(alias_buf.as_ptr(), alias_buf.len()),
                "English (United States)"
            );
            assert_eq!(cursor::DestroyIcon(h_alias), TRUE);
            remove_profile(0x0409, clsid_alias, prof_alias);

            // Unregistered LANGID on reused buffer clears first WCHAR NUL and returns icon.
            let h_reuse_fr = TF_GetLangIcon(0x040C, alias_buf.as_mut_ptr(), 64);
            assert_ne!(h_reuse_fr, 0);
            assert_eq!(alias_buf[0], 0);
            assert_eq!(alias_buf[1], b'n' as u16);
            assert_eq!(cursor::DestroyIcon(h_reuse_fr), TRUE);

            // Truncation (0, 1, 2, 8, exact fit 24, STRSAFE_MAX_CCH, u32::MAX > STRSAFE_MAX_CCH)
            // + odd-aligned output with sentinels.
            for (cap, expected) in [
                (0u32, ""),
                (1u32, ""),
                (2u32, "E"),
                (8u32, "English"),
                (24u32, "English (United States)"),
                (STRSAFE_MAX_CCH, "English (United States)"),
                (u32::MAX, ""),
            ] {
                let mut raw = [0xA5u8; 80];
                let unaligned = raw.as_mut_ptr().add(1).cast::<u16>();
                let h = TF_GetLangIcon(0x0409, unaligned, cap);
                assert_ne!(h, 0);
                assert_eq!(read_wide_z_unaligned(unaligned, 39), expected);
                let written_bytes = (expected.encode_utf16().count() + 1) * 2;
                assert_eq!(raw[0], 0xA5);
                assert!(raw[1 + written_bytes..].iter().all(|&b| b == 0xA5));
                assert_eq!(cursor::DestroyIcon(h), TRUE);
            }

            // Surrogate pair boundary is never split during truncation.
            let surrogate_src = [b'A' as u16, 0xD83D, 0xDE00];
            assert_eq!(prepare_name_units(&surrogate_src, 3), vec![b'A' as u16, 0]);
            assert_eq!(
                prepare_name_units(&surrogate_src, 4),
                vec![b'A' as u16, 0xD83D, 0xDE00, 0]
            );

            // Bogus pointers are safely rejected even for cch_max == 0 or unknown LANGID.
            assert_eq!(TF_GetLangIcon(0x0409, 0x1000usize as LPWSTR, 64), 0);
            assert_eq!(TF_GetLangIcon(0x0409, 0x1000usize as LPWSTR, 0), 0);
            assert_eq!(TF_GetLangIcon(0xFFFF, 0x1000usize as LPWSTR, 64), 0);

            let region = VirtualAlloc(
                ptr::null_mut(),
                2 * PAGE_STRIDE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );

            // Exact fit for full name (48 bytes) right before PAGE_NOACCESS succeeds.
            let full_bytes = ("English (United States)".len() + 1) * 2;
            let exact_full = region.add(PAGE_STRIDE - full_bytes).cast::<u16>();
            let h_fit = TF_GetLangIcon(0x0409, exact_full, 128);
            assert_ne!(h_fit, 0);
            assert_eq!(
                read_wide_z_unaligned(exact_full, full_bytes / 2),
                "English (United States)"
            );
            assert_eq!(cursor::DestroyIcon(h_fit), TRUE);

            // Truncated exact fit (10 bytes = 4 chars + NUL) right before guard succeeds.
            let trunc_fit = region.add(PAGE_STRIDE - 10).cast::<u16>();
            let h_tfit = TF_GetLangIcon(0x0409, trunc_fit, 5);
            assert_ne!(h_tfit, 0);
            assert_eq!(read_wide_z_unaligned(trunc_fit, 5), "Engl");
            assert_eq!(cursor::DestroyIcon(h_tfit), TRUE);

            // Exact 2-byte fit for NUL (cch == 0 and unknown LANGID) succeeds; 1-byte straddle fails.
            let nul_fit = region.add(PAGE_STRIDE - 2).cast::<u16>();
            let h_nfit0 = TF_GetLangIcon(0x0409, nul_fit, 0);
            assert_ne!(h_nfit0, 0);
            assert_eq!(nul_fit.read_unaligned(), 0);
            assert_eq!(cursor::DestroyIcon(h_nfit0), TRUE);
            let h_nfit_unk = TF_GetLangIcon(0xFFFF, nul_fit, 64);
            assert_ne!(h_nfit_unk, 0);
            assert_eq!(nul_fit.read_unaligned(), 0);
            assert_eq!(cursor::DestroyIcon(h_nfit_unk), TRUE);

            let straddle_nul = region.add(PAGE_STRIDE - 1);
            straddle_nul.write(0xBB);
            assert_eq!(TF_GetLangIcon(0x0409, straddle_nul.cast::<u16>(), 0), 0);
            assert_eq!(TF_GetLangIcon(0xFFFF, straddle_nul.cast::<u16>(), 64), 0);
            assert_eq!(straddle_nul.read(), 0xBB);

            // Straddling guard page by 1 byte fails cleanly with zero writes.
            let straddle = region.add(PAGE_STRIDE - 9);
            ptr::write_bytes(straddle, 0xCC, 9);
            assert_eq!(TF_GetLangIcon(0x0409, straddle.cast::<u16>(), 5), 0);
            assert_eq!(std::slice::from_raw_parts(straddle, 9), &[0xCCu8; 9]);

            // Straddling guard mid-string (needs 48 bytes, only 10 available) fails cleanly.
            let straddle_full = region.add(PAGE_STRIDE - 10);
            ptr::write_bytes(straddle_full, 0xDD, 10);
            assert_eq!(TF_GetLangIcon(0x0409, straddle_full.cast::<u16>(), 128), 0);
            assert_eq!(std::slice::from_raw_parts(straddle_full, 10), &[0xDDu8; 10]);

            // Read-only page fails cleanly without mutating bytes (including cch == 0 & unknown LANGID).
            ptr::write_bytes(region, 0x77, 64);
            assert_eq!(
                VirtualProtect(region.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(TF_GetLangIcon(0x0409, region.cast::<u16>(), 64), 0);
            assert_eq!(TF_GetLangIcon(0x0409, region.cast::<u16>(), 0), 0);
            assert_eq!(TF_GetLangIcon(0xFFFF, region.cast::<u16>(), 64), 0);
            assert_eq!(std::slice::from_raw_parts(region, 64), &[0x77u8; 64]);
            assert_eq!(VirtualFree(region.cast(), 0, MEM_RELEASE), TRUE);

            // Heap allocation exact fit vs heap overflow.
            let heap = GetProcessHeap();
            assert!(!heap.is_null());
            let hbuf = HeapAlloc(heap, 0, 10) as *mut u8;
            assert!(!hbuf.is_null());
            ptr::write_bytes(hbuf, 0xEE, 10);
            assert_eq!(TF_GetLangIcon(0x0409, hbuf.cast::<u16>(), 64), 0);
            assert_eq!(std::slice::from_raw_parts(hbuf, 10), &[0xEEu8; 10]);
            let h_heap = TF_GetLangIcon(0x0409, hbuf.cast::<u16>(), 5);
            assert_ne!(h_heap, 0);
            assert_eq!(read_wide_z_unaligned(hbuf.cast::<u16>(), 5), "Engl");
            assert_eq!(cursor::DestroyIcon(h_heap), TRUE);
            assert_eq!(HeapFree(heap, 0, hbuf.cast()), TRUE);

            crate::teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn output_watch_catches_heap_aba_and_vm_changes() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. HeapFree + immediate same-size HeapAlloc (ABA) during watched window.
            let heap = GetProcessHeap();
            assert!(!heap.is_null());
            let p1 = HeapAlloc(heap, 0, 64) as *mut u8;
            assert!(!p1.is_null());
            ptr::write_bytes(p1, 0x5A, 64);
            let mut p2: *mut u8 = ptr::null_mut();
            let h_aba = tf_get_lang_icon_inner(0x0409, p1.cast::<u16>(), 32, || {
                assert_eq!(HeapFree(heap, 0, p1.cast()), TRUE);
                p2 = HeapAlloc(heap, 0, 64) as *mut u8;
                assert!(!p2.is_null());
                ptr::write_bytes(p2, 0x3C, 64);
            });
            assert_eq!(h_aba, 0);
            assert_eq!(std::slice::from_raw_parts(p2, 64), &[0x3Cu8; 64]);
            assert_eq!(HeapFree(heap, 0, p2.cast()), TRUE);

            // 2. VirtualProtect(PAGE_READONLY) during watched window.
            let vm_ro = VirtualAlloc(
                ptr::null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!vm_ro.is_null());
            ptr::write_bytes(vm_ro, 0x6B, 64);
            let h_ro = tf_get_lang_icon_inner(0x0409, vm_ro.cast::<u16>(), 32, || {
                let mut old = 0u32;
                assert_eq!(
                    VirtualProtect(vm_ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
                    TRUE
                );
            });
            assert_eq!(h_ro, 0);
            assert_eq!(std::slice::from_raw_parts(vm_ro, 64), &[0x6Bu8; 64]);
            assert_eq!(VirtualFree(vm_ro.cast(), 0, MEM_RELEASE), TRUE);

            // 3. VirtualFree(MEM_RELEASE) during watched window.
            let vm_free = VirtualAlloc(
                ptr::null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!vm_free.is_null());
            let h_free = tf_get_lang_icon_inner(0x0409, vm_free.cast::<u16>(), 32, || {
                assert_eq!(VirtualFree(vm_free.cast(), 0, MEM_RELEASE), TRUE);
            });
            assert_eq!(h_free, 0);
        }
    }
}
