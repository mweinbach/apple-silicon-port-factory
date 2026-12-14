//! Verified IMM32 layout/info queries, console activation, `WM_IME_SYSTEM`
//! dispatch, and mapped-file IME menu serialization.
//!
//! ABI and behavioral contracts follow ReactOS `sdk/include/reactos/imm32_undoc.h`,
//! `win32ss/user/imm32/{imm,ime,install,keymsg,ctf,imemenu}.c`, and MinGW-w64
//! `lib32/imm32.def`, paired with our guest-local `win32u` `IMEINFOEX` table,
//! `imm32` input contexts, and `kernel32` named file mappings.
//! LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::*;
use crate::advapi32::RegGetValueW;
use crate::kernel32::file::{MapViewOfFile, OpenFileMappingW, UnmapViewOfFile};
use crate::kernel32::threads::CloseHandle;
use crate::misc::version::{query_ver_node, version_resource};
use crate::strings::{read_wide_z, to_wide_z};
use crate::user32::{guest, message, window};
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};

// Win64 IMEINFOEX layout (ReactOS sdk/include/reactos/imm32_undoc.h,
// shared with crate::misc::win32u::NtUserGetImeInfoEx / NtUserSetImeInfoEx):
//   0x000: HKL hkl (8)
//   0x008: IMEINFO ImeInfo (28)
//   0x024: WCHAR wszUIClass[16] (32)
//   0x044: ULONG fdwInitConvMode (4)
//   0x048: INT fInitOpen (4)
//   0x04C: INT fLoadFlag (4)
//   0x050: DWORD dwProdVersion (4)
//   0x054: DWORD dwImeWinVersion (4)
//   0x058: WCHAR wszImeDescription[50] (100)
//   0x0BC: WCHAR wszImeFile[80] (160)
//   0x15C: struct { INT fSysWow64Only:1; INT fCUASLayer:1; } (4)
const IMEINFOEX_SIZE: usize = 352;
const IMEINFOEX_LOAD_FLAG_OFF: usize = 0x04C;
const IMEINFOEX_PROD_VER_OFF: usize = 0x050;
const IMEINFOEX_WIN_VER_OFF: usize = 0x054;
const IMEINFOEX_DESC_OFF: usize = 0x058;
const IMEINFOEX_DESC_CHARS: usize = 50;
const IMEINFOEX_FILE_OFF: usize = 0x0BC;
const IMEINFOEX_FILE_CHARS: usize = 80;

const IMEVER_0400: u32 = 0x0004_0000;
const IME_MASK: usize = 0xE000_0000;
const IME_MASK_BITS: usize = 0xF000_0000;

const IME_INFO_EX_KEYBOARD_LAYOUT: u32 = 0;
const IME_INFO_EX_KEYBOARD_LAYOUT_TFS: u32 = 1;
const IME_INFO_EX_IME_FILE_NAME: u32 = 3;

const IMS_SENDNOTIFICATION: usize = 0x1F;
const IMS_COMPLETECOMPSTR: usize = 0x20;
const IMS_SETLANGBAND: usize = 0x23;
const IMS_UNSETLANGBAND: usize = 0x24;
const WM_USER_LANGBAND: u32 = 0x0400 + 0x105;

const IMEMENUINFO_MAPPING_NAME: &str = "ImmMenuInfo";
const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
const IMEMENUITEMINFOW_SIZE: usize = 208;
const MAX_MENU_MAPPING_BYTES: usize = 4 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
struct ImeMenuInfo {
    dw_version: u32,
    dw_buffer_size: u32,
    dw_flags: u32,
    dw_type: u32,
    dw_parent_offset: usize,
    dw_items_offset: usize,
    dw_count: u32,
    _pad: u32,
    dw_bitmap_list_offset: usize,
    dw_end_offset: usize,
}

const _: () = {
    assert!(std::mem::size_of::<ImeMenuInfo>() == 56);
    assert!(std::mem::offset_of!(ImeMenuInfo, dw_parent_offset) == 16);
    assert!(std::mem::offset_of!(ImeMenuInfo, dw_items_offset) == 24);
    assert!(std::mem::offset_of!(ImeMenuInfo, dw_count) == 32);
    assert!(std::mem::offset_of!(ImeMenuInfo, dw_bitmap_list_offset) == 40);
    assert!(std::mem::offset_of!(ImeMenuInfo, dw_end_offset) == 48);
};

fn is_ime_hkl(hkl: usize) -> bool {
    (hkl & IME_MASK_BITS) == IME_MASK
}

fn write_wide_field(dst: &mut [u8], max_chars: usize, text: &str) {
    dst.fill(0);
    if max_chars == 0 || dst.len() < max_chars * 2 {
        return;
    }
    let mut written = 0usize;
    for unit in text.encode_utf16() {
        if written + 1 >= max_chars {
            break;
        }
        let at = written * 2;
        dst[at..at + 2].copy_from_slice(&unit.to_le_bytes());
        written += 1;
    }
    let nul = written * 2;
    dst[nul..nul + 2].copy_from_slice(&0u16.to_le_bytes());
}

unsafe fn reg_hklm_string(subkey: &str, value_name: &str) -> Option<String> {
    const HKLM: usize = 0x8000_0002;
    const RRF_RT_REG_SZ: u32 = 2;
    let key = to_wide_z(subkey);
    let name = to_wide_z(value_name);
    let mut buf = [0u16; 260];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    let status = RegGetValueW(
        HKLM as HANDLE,
        key.as_ptr(),
        name.as_ptr(),
        RRF_RT_REG_SZ,
        ptr::null_mut(),
        buf.as_mut_ptr().cast(),
        &mut bytes,
    );
    if status != 0 || bytes as usize > std::mem::size_of_val(&buf) || (bytes & 1) != 0 {
        return None;
    }
    Some(read_wide_z(buf.as_ptr(), bytes as usize / 2))
}

fn read_fixed_and_desc(block: &[u8]) -> Option<(u32, Option<String>)> {
    let (off, len, is_str) = query_ver_node(block, "\\")?;
    if is_str || len < 52 {
        return None;
    }
    let fixed = block.get(off..off.checked_add(52)?)?;
    let file_type = u32::from_le_bytes(fixed[36..40].try_into().ok()?);
    let file_subtype = u32::from_le_bytes(fixed[40..44].try_into().ok()?);
    // VFT_DRV (3) / VFT2_DRV_INPUTMETHOD (0x0B)
    if file_type != 3 || file_subtype != 0x0B {
        return None;
    }
    let prod_ver_ms = u32::from_le_bytes(fixed[16..20].try_into().ok()?);
    let mut desc = None;
    if let Some((toff, tlen, tstr)) = query_ver_node(block, r"\VarFileInfo\Translation") {
        if !tstr && tlen >= 4 && tlen % 4 == 0 {
            if let Some(tbytes) = block.get(toff..toff + tlen) {
                let lang = u16::from_le_bytes([tbytes[0], tbytes[1]]);
                let cp = u16::from_le_bytes([tbytes[2], tbytes[3]]);
                for sub in [
                    format!(r"\StringFileInfo\{lang:04X}{cp:04X}\FileDescription"),
                    format!(r"\StringFileInfo\{lang:04X}04B0\FileDescription"),
                    r"\StringFileInfo\040904B0\FileDescription".to_string(),
                ] {
                    if let Some((doff, dlen, dstr)) = query_ver_node(block, &sub) {
                        if dstr && dlen > 0 {
                            let byte_len = dlen.checked_mul(2)?;
                            if let Some(raw) = block.get(doff..doff.checked_add(byte_len)?) {
                                let units: Vec<u16> = raw
                                    .chunks_exact(2)
                                    .map(|p| u16::from_le_bytes([p[0], p[1]]))
                                    .take_while(|&u| u != 0)
                                    .collect();
                                desc = Some(String::from_utf16_lossy(&units));
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    Some((prod_ver_ms, desc))
}

enum StagedProbe {
    Absent,
    Valid { prod_ver_ms: u32, desc: Option<String> },
    Invalid,
}

fn probe_staged_ime(sys_path: &str) -> StagedProbe {
    let Some(host) = driver::install::anchored_path(sys_path) else {
        return StagedProbe::Absent;
    };
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(host)
    {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return StagedProbe::Absent,
        Err(_) => return StagedProbe::Invalid,
    };
    let Ok(meta) = file.metadata() else {
        return StagedProbe::Invalid;
    };
    if !meta.is_file() || meta.nlink() != 1 {
        return StagedProbe::Invalid;
    }
    let mut dos = [0u8; 64];
    if file.read_exact_at(&mut dos, 0).is_err() || !dos.starts_with(b"MZ") {
        return StagedProbe::Invalid;
    }
    let pe = u32::from_le_bytes(dos[60..64].try_into().unwrap());
    let mut coff = [0u8; 26];
    if file.read_exact_at(&mut coff, u64::from(pe)).is_err() {
        return StagedProbe::Invalid;
    }
    if !coff.starts_with(b"PE\0\0\x64\x86")
        || u16::from_le_bytes([coff[22], coff[23]]) & 0x2000 == 0
        || coff[24..26] != [0x0B, 0x02]
    {
        return StagedProbe::Invalid;
    }
    let Ok(block) = version_resource(&file, &[0x0409, 0]) else {
        return StagedProbe::Invalid;
    };
    match read_fixed_and_desc(&block) {
        Some((prod_ver_ms, desc)) => StagedProbe::Valid { prod_ver_ms, desc },
        None => StagedProbe::Invalid,
    }
}

/// Queries extended IME metadata (`IMEINFOEX`, 352 bytes on Win64) from the
/// guest `win32u` IME table by `HKL` or case-insensitive `wszImeFile`.
/// Verified against ReactOS `imm32_undoc.h` + `win32ss/user/imm32/ime.c` and
/// MinGW-w64 `lib32/imm32.def` (`ImmGetImeInfoEx@12`).
pub unsafe extern "win64" fn ImmGetImeInfoEx(
    p_ime_info_ex: *mut u8,
    search_type: u32,
    pv_search_key: *const u8,
) -> BOOL {
    if p_ime_info_ex.is_null()
        || pv_search_key.is_null()
        || !guest::valid(p_ime_info_ex as usize, IMEINFOEX_SIZE, true)
    {
        return FALSE;
    }
    match search_type {
        IME_INFO_EX_KEYBOARD_LAYOUT | IME_INFO_EX_KEYBOARD_LAYOUT_TFS => {
            if !guest::valid(pv_search_key as usize, std::mem::size_of::<usize>(), false) {
                return FALSE;
            }
            let hkl = pv_search_key.cast::<usize>().read_unaligned();
            let tfs_disabled = search_type == IME_INFO_EX_KEYBOARD_LAYOUT_TFS
                && legacy::CtfImmIsTextFrameServiceDisabled() != FALSE;
            if !is_ime_hkl(hkl) && (legacy::CtfImmIsCiceroEnabled() == FALSE || tfs_disabled) {
                return FALSE;
            }
            let mut buf = [0u8; IMEINFOEX_SIZE];
            buf[0..8].copy_from_slice(&hkl.to_le_bytes());
            if crate::misc::win32u::NtUserGetImeInfoEx(
                buf.as_mut_ptr(),
                IME_INFO_EX_KEYBOARD_LAYOUT,
            ) == FALSE
            {
                return FALSE;
            }
            ptr::copy_nonoverlapping(buf.as_ptr(), p_ime_info_ex, IMEINFOEX_SIZE);
            TRUE
        }
        IME_INFO_EX_IME_FILE_NAME => {
            let Some(name) = guest::text(pv_search_key, false, IMEINFOEX_FILE_CHARS) else {
                return FALSE;
            };
            if name.is_empty() {
                return FALSE;
            }
            let mut buf = [0u8; IMEINFOEX_SIZE];
            write_wide_field(
                &mut buf[IMEINFOEX_FILE_OFF..IMEINFOEX_FILE_OFF + IMEINFOEX_FILE_CHARS * 2],
                IMEINFOEX_FILE_CHARS,
                &name,
            );
            if crate::misc::win32u::NtUserGetImeInfoEx(
                buf.as_mut_ptr(),
                IME_INFO_EX_IME_FILE_NAME,
            ) == FALSE
            {
                return FALSE;
            }
            ptr::copy_nonoverlapping(buf.as_ptr(), p_ime_info_ex, IMEINFOEX_SIZE);
            TRUE
        }
        _ => FALSE,
    }
}

/// Populates a caller-supplied Win64 `IMEINFOEX` structure for `hkl` from the
/// guest registry layout entry and (when present on disk) its staged System32
/// IME PE version resource.
/// Verified against ReactOS `imm32_undoc.h` + `win32ss/user/imm32/imm.c` and
/// MinGW-w64 `lib32/imm32.def` (`ImmLoadLayout@8`).
pub unsafe extern "win64" fn ImmLoadLayout(hkl: usize, p_ime_info_ex: *mut u8) -> BOOL {
    if hkl == 0
        || p_ime_info_ex.is_null()
        || !guest::valid(p_ime_info_ex as usize, IMEINFOEX_SIZE, true)
    {
        return FALSE;
    }
    let use_layout_key = is_ime_hkl(hkl) || legacy::CtfImmIsCiceroEnabled() == FALSE;
    let (ime_file, reg_desc) = if use_layout_key {
        let subkey = format!(
            r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts\{:08x}",
            hkl as u32
        );
        let Some(file) = reg_hklm_string(&subkey, "Ime File") else {
            return FALSE;
        };
        let desc = reg_hklm_string(&subkey, "Layout Text");
        (file, desc)
    } else {
        let Some(file) =
            reg_hklm_string(r"Software\Microsoft\Windows NT\CurrentVersion\IMM", "IME File")
        else {
            return FALSE;
        };
        (file, None)
    };
    if ime_file.is_empty() {
        return FALSE;
    }
    let Some(sys_path) = driver::provider_path(&ime_file) else {
        return FALSE;
    };
    let Some((_, file_name)) = sys_path.rsplit_once('\\') else {
        return FALSE;
    };
    let (prod_ver_ms, desc) = match probe_staged_ime(&sys_path) {
        StagedProbe::Valid { prod_ver_ms, desc } => (prod_ver_ms, desc.or(reg_desc)),
        StagedProbe::Absent => (0, reg_desc),
        StagedProbe::Invalid => return FALSE,
    };

    let mut info = [0u8; IMEINFOEX_SIZE];
    info[0..8].copy_from_slice(&hkl.to_le_bytes());
    info[IMEINFOEX_LOAD_FLAG_OFF..IMEINFOEX_LOAD_FLAG_OFF + 4]
        .copy_from_slice(&0i32.to_le_bytes());
    info[IMEINFOEX_PROD_VER_OFF..IMEINFOEX_PROD_VER_OFF + 4]
        .copy_from_slice(&prod_ver_ms.to_le_bytes());
    info[IMEINFOEX_WIN_VER_OFF..IMEINFOEX_WIN_VER_OFF + 4]
        .copy_from_slice(&IMEVER_0400.to_le_bytes());
    if let Some(ref text) = desc {
        write_wide_field(
            &mut info[IMEINFOEX_DESC_OFF..IMEINFOEX_DESC_OFF + IMEINFOEX_DESC_CHARS * 2],
            IMEINFOEX_DESC_CHARS,
            text,
        );
    }
    write_wide_field(
        &mut info[IMEINFOEX_FILE_OFF..IMEINFOEX_FILE_OFF + IMEINFOEX_FILE_CHARS * 2],
        IMEINFOEX_FILE_CHARS,
        file_name,
    );
    ptr::copy_nonoverlapping(info.as_ptr(), p_ime_info_ex, IMEINFOEX_SIZE);
    TRUE
}

/// Activates or deactivates the input context associated with `hwnd` for
/// console IME sessions (`ImmGetContext` + `ImmSetActiveContext`).
/// Verified against ReactOS `imm32_undoc.h` + `win32ss/user/imm32/imm.c` and
/// MinGW-w64 `lib32/imm32.def` (`ImmSetActiveContextConsoleIME@8`).
pub unsafe extern "win64" fn ImmSetActiveContextConsoleIME(hwnd: HWND, f_flag: BOOL) -> BOOL {
    let himc = ImmGetContext(hwnd);
    if himc == 0 {
        return FALSE;
    }
    let ok = ImmSetActiveContext(hwnd, himc, f_flag);
    ImmReleaseContext(hwnd, himc);
    ok
}

/// Handles `WM_IME_SYSTEM` sub-commands (`IMS_SENDNOTIFICATION`,
/// `IMS_COMPLETECOMPSTR`, `IMS_SETLANGBAND`, `IMS_UNSETLANGBAND`).
/// Verified against ReactOS `imm32_undoc.h` + `win32ss/user/imm32/{keymsg,ctf}.c`
/// and MinGW-w64 `lib32/imm32.def` (`ImmSystemHandler@12`).
pub unsafe extern "win64" fn ImmSystemHandler(
    himc: usize,
    wparam: usize,
    lparam: isize,
) -> isize {
    match wparam {
        IMS_SENDNOTIFICATION => {
            let tid = if lparam != 0 {
                u32::MAX
            } else {
                crate::teb::thread_id()
            };
            for h in context_handles(tid) {
                let closed_hwnd = read_input(h, |input| {
                    (input.open == FALSE && input.hwnd != 0).then_some(input.hwnd as HWND)
                })
                .flatten();
                if let Some(hwnd) = closed_hwnd {
                    if window::IsWindow(hwnd) != FALSE {
                        crate::misc::win32u::NtUserNotifyIMEStatus(hwnd, 0);
                    }
                }
            }
            0
        }
        IMS_COMPLETECOMPSTR => {
            if himc != 0 {
                ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_COMPLETE, 0);
            }
            0
        }
        IMS_SETLANGBAND | IMS_UNSETLANGBAND => {
            let hwnd = lparam as HWND;
            if hwnd.is_null() || window::IsWindow(hwnd) == FALSE {
                return 0;
            }
            let enable = (wparam == IMS_SETLANGBAND) as isize;
            message::SendMessageW(hwnd, WM_USER_LANGBAND, 0, enable)
        }
        _ => 0,
    }
}

unsafe fn serialize_ime_menu_into_view(himc: usize, base: *mut u8) -> bool {
    let header_size = std::mem::size_of::<ImeMenuInfo>();
    if !guest::valid(base as usize, header_size, true) {
        return false;
    }
    let mut hdr = base.cast::<ImeMenuInfo>().read_unaligned();
    if hdr.dw_version != 1 {
        return false;
    }
    let buf_size = hdr.dw_buffer_size as usize;
    if buf_size < header_size
        || buf_size > MAX_MENU_MAPPING_BYTES
        || !guest::valid(base as usize, buf_size, true)
    {
        return false;
    }
    let parent_ptr = if hdr.dw_parent_offset != 0 {
        if hdr.dw_parent_offset < header_size
            || hdr
                .dw_parent_offset
                .checked_add(IMEMENUITEMINFOW_SIZE)
                .is_none_or(|end| end > buf_size)
        {
            return false;
        }
        base.add(hdr.dw_parent_offset)
    } else {
        ptr::null_mut()
    };
    if hdr.dw_items_offset != 0
        && (hdr.dw_items_offset < header_size || hdr.dw_items_offset > buf_size)
    {
        return false;
    }
    let mut temp_buf = if hdr.dw_count > 0 {
        if hdr.dw_items_offset == 0 {
            return false;
        }
        let Some(req_bytes) = (hdr.dw_count as usize).checked_mul(IMEMENUITEMINFOW_SIZE) else {
            return false;
        };
        if hdr
            .dw_items_offset
            .checked_add(req_bytes)
            .is_none_or(|end| end > buf_size)
        {
            return false;
        }
        vec![0u8; req_bytes]
    } else {
        Vec::new()
    };
    let (temp_ptr, temp_len) = if temp_buf.is_empty() {
        (ptr::null_mut(), 0u32)
    } else {
        (temp_buf.as_mut_ptr(), temp_buf.len() as u32)
    };
    let count = ImmGetImeMenuItemsW(
        himc,
        hdr.dw_flags,
        hdr.dw_type,
        parent_ptr,
        temp_ptr,
        temp_len,
    );
    hdr.dw_count = count;
    hdr.dw_bitmap_list_offset = 0;
    if count > 0 && !temp_buf.is_empty() {
        let Some(copied_bytes) = (count as usize).checked_mul(IMEMENUITEMINFOW_SIZE) else {
            return false;
        };
        let Some(end_off) = hdr.dw_items_offset.checked_add(copied_bytes) else {
            return false;
        };
        if end_off > buf_size {
            return false;
        }
        ptr::copy_nonoverlapping(temp_buf.as_ptr(), base.add(hdr.dw_items_offset), copied_bytes);
        hdr.dw_end_offset = end_off;
    } else {
        hdr.dw_end_offset = if hdr.dw_items_offset != 0 {
            hdr.dw_items_offset
        } else {
            header_size
        };
    }
    base.cast::<ImeMenuInfo>().write_unaligned(hdr);
    true
}

/// Serializes IME menu items for `himc` into the existing guest-opened named
/// file mapping `L"ImmMenuInfo"` (`IMEMENUINFO` v1).
/// Verified against ReactOS `imm32_undoc.h` + `win32ss/user/imm32/imemenu.c`
/// and MinGW-w64 `lib32/imm32.def` (`ImmPutImeMenuItemsIntoMappedFile@4`).
pub unsafe extern "win64" fn ImmPutImeMenuItemsIntoMappedFile(himc: usize) -> BOOL {
    if himc == 0 || context_owner(himc) != Some(crate::teb::thread_id()) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let name = to_wide_z(IMEMENUINFO_MAPPING_NAME);
    let mapping = OpenFileMappingW(FILE_MAP_ALL_ACCESS, FALSE, name.as_ptr());
    if mapping.is_null() {
        return FALSE;
    }
    let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    if view.is_null() {
        CloseHandle(mapping);
        return FALSE;
    }
    let ok = serialize_ime_menu_into_view(himc, view.cast::<u8>());
    UnmapViewOfFile(view);
    CloseHandle(mapping);
    ok as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};
    use crate::kernel32::file::CreateFileMappingW;

    fn make_ver_node(name: &str, data: &[u8], is_str: bool, children: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 6];
        let val_len = if is_str { data.len() / 2 } else { data.len() };
        out[2..4].copy_from_slice(&(val_len as u16).to_le_bytes());
        out[4..6].copy_from_slice(&(u16::from(is_str)).to_le_bytes());
        out.extend(to_wide_z(name).into_iter().flat_map(u16::to_le_bytes));
        out.resize((out.len() + 3) & !3, 0);
        out.extend_from_slice(data);
        out.resize((out.len() + 3) & !3, 0);
        out.extend_from_slice(children);
        let size = out.len() as u16;
        out[0..2].copy_from_slice(&size.to_le_bytes());
        out
    }

    #[test]
    fn ime_version_parser_checks_driver_subtype_and_extracts_description() {
        let mut fixed = [0u8; 52];
        fixed[0..4].copy_from_slice(&0xFEEF_04BDu32.to_le_bytes());
        fixed[16..20].copy_from_slice(&0x000A_0001u32.to_le_bytes()); // dwProductVersionMS
        fixed[36..40].copy_from_slice(&3u32.to_le_bytes()); // VFT_DRV
        fixed[40..44].copy_from_slice(&0x0Bu32.to_le_bytes()); // VFT2_DRV_INPUTMETHOD

        let desc_bytes: Vec<u8> = to_wide_z("Synth IME Driver")
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        let desc_node = make_ver_node("FileDescription", &desc_bytes, true, &[]);
        let lang_table = make_ver_node("041104B0", &[], false, &desc_node);
        let sfi = make_ver_node("StringFileInfo", &[], false, &lang_table);
        let trans = make_ver_node("Translation", &[0x11, 0x04, 0xB0, 0x04], false, &[]);
        let vfi = make_ver_node("VarFileInfo", &[], false, &trans);
        let mut children = sfi;
        children.extend_from_slice(&vfi);
        let good = make_ver_node("VS_VERSION_INFO", &fixed, false, &children);
        assert_eq!(
            read_fixed_and_desc(&good),
            Some((0x000A_0001, Some("Synth IME Driver".to_string())))
        );

        // Non-IME subtype must be rejected.
        fixed[40..44].copy_from_slice(&1u32.to_le_bytes());
        let bad = make_ver_node("VS_VERSION_INFO", &fixed, false, &children);
        assert_eq!(read_fixed_and_desc(&bad), None);
    }

    #[test]
    fn load_layout_and_get_ime_info_ex_round_trip_unaligned() {
        const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
        const KEY_WRITE: u32 = 0x20006;
        const REG_SZ: u32 = 1;
        let hkl: usize = 0xE0F1_0411;
        let subkey = to_wide_z(r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts\e0f10411");

        unsafe {
            assert_eq!(ImmLoadLayout(0, ptr::null_mut()), FALSE);
            let mut raw = [0xAAu8; IMEINFOEX_SIZE + 4];
            let unaligned = raw.as_mut_ptr().add(1);
            assert_eq!(ImmLoadLayout(hkl, unaligned), FALSE);

            let mut key: HANDLE = ptr::null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKLM,
                    subkey.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_WRITE,
                    ptr::null_mut(),
                    &mut key,
                    &mut disp,
                ),
                0
            );
            let ime_file = to_wide_z("zero_synth.ime");
            let layout_text = to_wide_z("Zero Reader Synth IME");
            assert_eq!(
                RegSetValueExW(
                    key,
                    to_wide_z("Ime File").as_ptr(),
                    0,
                    REG_SZ,
                    ime_file.as_ptr().cast(),
                    (ime_file.len() * 2) as u32,
                ),
                0
            );
            assert_eq!(
                RegSetValueExW(
                    key,
                    to_wide_z("Layout Text").as_ptr(),
                    0,
                    REG_SZ,
                    layout_text.as_ptr().cast(),
                    (layout_text.len() * 2) as u32,
                ),
                0
            );
            RegCloseKey(key);

            assert_eq!(ImmLoadLayout(hkl, unaligned), TRUE);
            assert_eq!(raw[0], 0xAA);
            assert_eq!(raw[1 + IMEINFOEX_SIZE], 0xAA);
            assert_eq!(unaligned.cast::<usize>().read_unaligned(), hkl);
            assert_eq!(
                unaligned.add(IMEINFOEX_WIN_VER_OFF).cast::<u32>().read_unaligned(),
                IMEVER_0400
            );
            assert_eq!(
                read_wide_z(unaligned.add(IMEINFOEX_FILE_OFF).cast(), IMEINFOEX_FILE_CHARS),
                "zero_synth.ime"
            );
            assert_eq!(
                read_wide_z(unaligned.add(IMEINFOEX_DESC_OFF).cast(), IMEINFOEX_DESC_CHARS),
                "Zero Reader Synth IME"
            );

            // Register in win32u table and query back via ImmGetImeInfoEx (by HKL and filename).
            assert_eq!(crate::misc::win32u::NtUserSetImeInfoEx(unaligned), TRUE);
            let mut out_raw = [0x55u8; IMEINFOEX_SIZE + 4];
            let out = out_raw.as_mut_ptr().add(3);
            let mut key_raw = [0u8; 12];
            key_raw[1..9].copy_from_slice(&hkl.to_le_bytes());
            assert_eq!(
                ImmGetImeInfoEx(out, IME_INFO_EX_KEYBOARD_LAYOUT, key_raw.as_ptr().add(1)),
                TRUE
            );
            assert_eq!(out.cast::<usize>().read_unaligned(), hkl);
            assert_eq!(
                read_wide_z(out.add(IMEINFOEX_FILE_OFF).cast(), IMEINFOEX_FILE_CHARS),
                "zero_synth.ime"
            );

            // Query by case-insensitive filename.
            let upper = to_wide_z("ZERO_SYNTH.IME");
            out_raw.fill(0x55);
            assert_eq!(
                ImmGetImeInfoEx(out, IME_INFO_EX_IME_FILE_NAME, upper.as_ptr().cast()),
                TRUE
            );
            assert_eq!(out.cast::<usize>().read_unaligned(), hkl);

            // Negative cases.
            assert_eq!(ImmGetImeInfoEx(ptr::null_mut(), 0, key_raw.as_ptr().add(1)), FALSE);
            assert_eq!(ImmGetImeInfoEx(out, 2, key_raw.as_ptr().add(1)), FALSE);
            assert_eq!(ImmGetImeInfoEx(out, 99, key_raw.as_ptr().add(1)), FALSE);
            let missing_hkl: usize = 0xE0FE_0411;
            assert_eq!(
                ImmGetImeInfoEx(out, IME_INFO_EX_KEYBOARD_LAYOUT, (&missing_hkl as *const usize).cast()),
                FALSE
            );

            let _ = RegDeleteKeyW(HKLM, subkey.as_ptr());
        }
    }

    #[test]
    fn console_activation_system_handler_and_mapped_menu_work() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(ImmSetActiveContextConsoleIME(ptr::null_mut(), TRUE), FALSE);

            let hwnd = window::CreateWindowExW(
                0,
                to_wide_z("Static").as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                16,
                16,
                window::HWND_MESSAGE as HWND,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            assert!(!hwnd.is_null());

            // Console IME activation sets active window & updates INPUTCONTEXT.hWnd.
            assert_eq!(ImmSetActiveContextConsoleIME(hwnd, TRUE), TRUE);
            let himc = ImmGetContext(hwnd);
            assert_ne!(himc, 0);
            assert_eq!(read_input(himc, |i| i.hwnd), Some(hwnd as usize));

            // Set an active composition string, then complete it via ImmSystemHandler(IMS_COMPLETECOMPSTR).
            let comp = to_wide_z("abc");
            assert_eq!(
                ImmSetCompositionStringW(
                    himc,
                    SCS_SETSTR,
                    comp.as_ptr().cast(),
                    6,
                    ptr::null(),
                    0,
                ),
                TRUE
            );
            assert_eq!(ImmGetCompositionStringW(himc, GCS_COMPSTR, ptr::null_mut(), 0), 6);
            assert_eq!(ImmSystemHandler(himc, IMS_COMPLETECOMPSTR, 0), 0);
            assert_eq!(ImmGetCompositionStringW(himc, GCS_COMPSTR, ptr::null_mut(), 0), 0);
            assert_eq!(ImmGetCompositionStringW(himc, GCS_RESULTSTR, ptr::null_mut(), 0), 6);

            // IMS_SENDNOTIFICATION and IMS_SETLANGBAND/IMS_UNSETLANGBAND handle valid & invalid targets.
            assert_eq!(ImmSystemHandler(himc, IMS_SENDNOTIFICATION, 0), 0);
            assert_eq!(ImmSystemHandler(himc, IMS_SETLANGBAND, 0), 0);
            assert_eq!(ImmSystemHandler(himc, IMS_SETLANGBAND, hwnd as isize), 0);
            assert_eq!(ImmSystemHandler(himc, IMS_UNSETLANGBAND, hwnd as isize), 0);

            // Deactivate and test disabled-context rejection.
            assert_eq!(ImmSetActiveContextConsoleIME(hwnd, FALSE), TRUE);
            let prev = ImmAssociateContext(hwnd, 0);
            assert_eq!(prev, himc);
            assert_eq!(ImmSetActiveContextConsoleIME(hwnd, TRUE), FALSE);
            assert_eq!(ImmAssociateContext(hwnd, prev), 0);

            // ImmPutImeMenuItemsIntoMappedFile fails without mapping, succeeds with valid v1 mapping.
            assert_eq!(ImmPutImeMenuItemsIntoMappedFile(0), FALSE);
            assert_eq!(ImmPutImeMenuItemsIntoMappedFile(himc), FALSE);

            let map_name = to_wide_z(IMEMENUINFO_MAPPING_NAME);
            let hmap = CreateFileMappingW(
                (-1isize) as HANDLE,
                ptr::null_mut(),
                0x04, // PAGE_READWRITE
                0,
                0x20000,
                map_name.as_ptr(),
            );
            assert!(!hmap.is_null());
            let view = MapViewOfFile(hmap, FILE_MAP_ALL_ACCESS, 0, 0, 0).cast::<u8>();
            assert!(!view.is_null());

            // Bad version fails.
            let mut hdr = ImeMenuInfo {
                dw_version: 2,
                dw_buffer_size: 0x20000,
                dw_flags: 0,
                dw_type: 1,
                dw_parent_offset: 0,
                dw_items_offset: 64,
                dw_count: 4,
                _pad: 0,
                dw_bitmap_list_offset: 0xDEAD,
                dw_end_offset: 0,
            };
            view.cast::<ImeMenuInfo>().write_unaligned(hdr);
            assert_eq!(ImmPutImeMenuItemsIntoMappedFile(himc), FALSE);

            // Out-of-bounds items offset fails.
            hdr.dw_version = 1;
            hdr.dw_items_offset = 0x30000;
            view.cast::<ImeMenuInfo>().write_unaligned(hdr);
            assert_eq!(ImmPutImeMenuItemsIntoMappedFile(himc), FALSE);

            // Valid header succeeds and updates dwCount, dwBitmapListOffset, dwEndOffset.
            hdr.dw_items_offset = 64;
            view.cast::<ImeMenuInfo>().write_unaligned(hdr);
            assert_eq!(ImmPutImeMenuItemsIntoMappedFile(himc), TRUE);
            let after = view.cast::<ImeMenuInfo>().read_unaligned();
            assert_eq!(after.dw_count, 0);
            assert_eq!(after.dw_bitmap_list_offset, 0);
            assert_eq!(after.dw_end_offset, 64);

            UnmapViewOfFile(view.cast());
            CloseHandle(hmap);
            assert_eq!(ImmReleaseContext(hwnd, himc), TRUE);
            window::DestroyWindow(hwnd);
        }
    }
}
