//! Guest-local COM class, module-architecture, and OLE 1 class-lookup helpers.
//!
//! Verified Win64 signatures and contracts:
//! - `CoGetModuleType(LPCWSTR pwszFile, int *pModuleType) -> HRESULT`
//!   (`mingw-w64 lib32/ole32.def` `CoGetModuleType@8`, `libarm32/combase.def`,
//!   airesoft.co.uk UnDoc'd reference: inspects PE `FileHeader.Machine`,
//!   returns `1` for 32-bit, `2` for 64-bit, `HRESULT_FROM_WIN32(ERROR_BAD_EXE_FORMAT)`
//!   for non-PE files).
//! - `CoGetClassVersion(const uCLSSPEC *pClassSpec, DWORD *pdwVersionMS, DWORD *pdwVersionLS) -> HRESULT`
//!   (`mingw-w64 lib32/ole32.def` `CoGetClassVersion@12`, `libarm32/combase.def`,
//!   `mingw-w64 wtypes.h` `uCLSSPEC` / `TYSPEC_*`: Win64 layout `tyspec: u32 @ 0`,
//!   4-byte pad, tagged union @ 8, total 40 bytes).
//! - `CLSIDFromOle1Class(LPCWSTR lpsz, LPCLSID lpclsid, BOOL fForceAssign) -> HRESULT`
//!   (`mingw-w64 lib32/ole32.def` `CLSIDFromOle1Class@12`, `libarm32/combase.def`,
//!   `ole2com.h` `wCLSIDFromOle1Class(LPCWSTR, LPCLSID, BOOL)`, Microsoft Learn
//!   `CLSIDFromProgID` OLE 1 remarks, LibreOffice `msdffimp.cxx` OLE 1 CLSID table).

use super::REGDB_E_CLASSNOTREG;
use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use crate::com::Guid;
use crate::kernel32::memory::inaccessible;
use crate::kernel32::process::ExpandEnvironmentStringsW;
use crate::misc::{guid_string, ole32, version};
use crate::misc::oleaut32::marshal::check;
use crate::strings::{to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::ffi::c_void;
use std::fs::File;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::ptr::{null, null_mut};

const CO_E_CLASSSTRING: HRESULT = 0x8004_01f3u32 as i32;
const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const KEY_READ: u32 = 0x20019;
const KEY_WRITE: u32 = 0x20006;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

const CO_MODULE_TYPE_32BIT: i32 = 1;
const CO_MODULE_TYPE_64BIT: i32 = 2;

const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;
const IMAGE_FILE_MACHINE_ARMNT: u16 = 0x01c4;
const IMAGE_FILE_MACHINE_IA64: u16 = 0x0200;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;

const UCLSSPEC_SIZE: usize = 40;
const TYSPEC_CLSID: u32 = 0;
const TYSPEC_FILEEXT: u32 = 1;
const TYSPEC_MIMETYPE: u32 = 2;
const TYSPEC_FILENAME: u32 = 3;
const TYSPEC_PROGID: u32 = 4;
const TYSPEC_PACKAGENAME: u32 = 5;
const TYSPEC_OBJECTID: u32 = 6;

const VS_FFI_SIGNATURE: u32 = 0xfeef_04bd;

const BUILTIN_OLE1_CLASSES: &[(&str, u32)] = &[
    ("ExcelWorksheet", 0x0003_0000),
    ("ExcelChart", 0x0003_0001),
    ("ExcelMacrosheet", 0x0003_0002),
    ("WordDocument", 0x0003_0003),
    ("MSGraph", 0x0003_0006),
    ("MSDraw", 0x0003_0007),
    ("PBrush", 0x0003_000a),
    ("Paint.Picture", 0x0003_000a),
    ("Equation", 0x0003_000b),
    ("Package", 0x0003_000c),
    ("SoundRec", 0x0003_000d),
    ("MPlayer", 0x0003_000e),
    ("WordArt", 0x0003_000f),
];

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xffff)) as HRESULT
    }
}

unsafe fn read_guest_wide(ptr: LPCWSTR) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut units = Vec::new();
    for i in 0..=DEFAULT_MAX_STR_LEN {
        let addr = (ptr as usize).checked_add(i * 2).ok_or(E_INVALIDARG)?;
        if inaccessible(addr, 2, false).is_some() {
            return Err(E_INVALIDARG);
        }
        let ch = (addr as *const u16).read_unaligned();
        if ch == 0 {
            return String::from_utf16(&units).map_err(|_| E_INVALIDARG);
        }
        units.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        units.push(ch);
    }
    Err(E_INVALIDARG)
}

fn open_guest_regular_file(win_path: &str) -> Result<File, HRESULT> {
    if win_path.is_empty() {
        return Err(E_INVALIDARG);
    }
    let host = crate::path::to_host(win_path)
        .ok_or_else(|| hresult_from_win32(err::ERROR_FILE_NOT_FOUND))?;
    if crate::path::device_name(win_path).is_some()
        || crate::path::is_host_private_keystore_path(&host)
    {
        return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
    }
    let map_io = |e: std::io::Error| {
        hresult_from_win32(errno_to_win32(e.raw_os_error().unwrap_or(libc::EIO)))
    };
    if !host.metadata().map_err(map_io)?.is_file() {
        return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&host)
        .map_err(map_io)?;
    if !file.metadata().map_err(map_io)?.is_file() {
        return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
    }
    Ok(file)
}

fn inspect_pe_module_type(file: &File) -> Result<i32, HRESULT> {
    let bad_exe = || hresult_from_win32(err::ERROR_BAD_EXE_FORMAT);
    let len = file
        .metadata()
        .map_err(|_| hresult_from_win32(err::ERROR_FILE_NOT_FOUND))?
        .len();
    if len < 64 {
        return Err(bad_exe());
    }
    let mut dos = [0u8; 64];
    file.read_exact_at(&mut dos, 0).map_err(|_| bad_exe())?;
    if &dos[0..2] != b"MZ" {
        return Err(bad_exe());
    }
    let pe_off = u64::from(u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]));
    if pe_off < 64 || pe_off.checked_add(24).is_none_or(|end| end > len) {
        return Err(bad_exe());
    }
    let mut coff = [0u8; 24];
    file.read_exact_at(&mut coff, pe_off).map_err(|_| bad_exe())?;
    if &coff[0..4] != b"PE\0\0" {
        return Err(bad_exe());
    }
    let machine = u16::from_le_bytes([coff[4], coff[5]]);
    match machine {
        IMAGE_FILE_MACHINE_I386 | IMAGE_FILE_MACHINE_ARMNT => Ok(CO_MODULE_TYPE_32BIT),
        IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_IA64 | IMAGE_FILE_MACHINE_ARM64 => {
            Ok(CO_MODULE_TYPE_64BIT)
        }
        _ => Err(bad_exe()),
    }
}

pub unsafe extern "win64" fn CoGetModuleType(
    pwsz_file: LPCWSTR,
    p_module_type: *mut i32,
) -> HRESULT {
    if check(p_module_type.cast(), size_of::<i32>(), true).is_err() {
        return E_INVALIDARG;
    }
    p_module_type.write_unaligned(0);
    let win_path = match read_guest_wide(pwsz_file) {
        Ok(path) if !path.is_empty() => path,
        _ => return E_INVALIDARG,
    };
    let file = match open_guest_regular_file(&win_path) {
        Ok(file) => file,
        Err(hr) => return hr,
    };
    match inspect_pe_module_type(&file) {
        Ok(kind) => {
            p_module_type.write_unaligned(kind);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn query_hkcr_string(subkey: &str, value_name: Option<&str>) -> Option<String> {
    let mut key: HANDLE = null_mut();
    let sub_w = to_wide_z(subkey);
    if RegOpenKeyExW(HKCR, sub_w.as_ptr(), 0, KEY_READ, &mut key) != 0 || key.is_null() {
        return None;
    }
    let val_w = value_name.map(to_wide_z);
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());
    let mut ty = 0u32;
    let mut bytes = 0u32;
    let status = RegQueryValueExW(key, val_ptr, null_mut(), &mut ty, null_mut(), &mut bytes);
    if status != 0 || (ty != REG_SZ && ty != REG_EXPAND_SZ) || bytes < 2 || bytes % 2 != 0 {
        RegCloseKey(key);
        return None;
    }
    let count = bytes as usize / 2;
    let mut buf = Vec::<u16>::new();
    if buf.try_reserve_exact(count + 1).is_err() {
        RegCloseKey(key);
        return None;
    }
    buf.resize(count + 1, 0);
    let ok = RegQueryValueExW(
        key,
        val_ptr,
        null_mut(),
        &mut ty,
        buf.as_mut_ptr().cast(),
        &mut bytes,
    ) == 0;
    RegCloseKey(key);
    if !ok || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        return None;
    }
    let actual = (bytes as usize / 2).min(count);
    buf.truncate(actual);
    if let Some(nul) = buf.iter().position(|&c| c == 0) {
        buf.truncate(nul);
    }
    if ty == REG_EXPAND_SZ && !buf.is_empty() {
        buf.push(0);
        let needed = ExpandEnvironmentStringsW(buf.as_ptr(), null_mut(), 0);
        if needed > 1 && (needed as usize) <= DEFAULT_MAX_STR_LEN {
            let mut expanded = vec![0u16; needed as usize];
            let written = ExpandEnvironmentStringsW(buf.as_ptr(), expanded.as_mut_ptr(), needed);
            if written > 0 && (written as usize) <= expanded.len() {
                expanded.truncate(written as usize);
                if let Some(nul) = expanded.iter().position(|&c| c == 0) {
                    expanded.truncate(nul);
                }
                return String::from_utf16(&expanded).ok();
            }
        }
        buf.pop();
    }
    String::from_utf16(&buf).ok()
}

unsafe fn set_hkcr_default_string(subkey: &str, value: &str) -> Result<(), HRESULT> {
    let mut key: HANDLE = null_mut();
    let sub_w = to_wide_z(subkey);
    if RegCreateKeyExW(
        HKCR,
        sub_w.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_WRITE,
        null_mut(),
        &mut key,
        null_mut(),
    ) != 0
        || key.is_null()
    {
        return Err(0x8004_0151u32 as HRESULT); // REGDB_E_WRITEREGDB
    }
    let val_w = to_wide_z(value);
    let bytes = u32::try_from(val_w.len() * 2).map_err(|_| {
        RegCloseKey(key);
        E_OUTOFMEMORY
    })?;
    let status = RegSetValueExW(
        key,
        null(),
        0,
        REG_SZ,
        val_w.as_ptr().cast(),
        bytes,
    );
    RegCloseKey(key);
    if status != 0 {
        return Err(0x8004_0151u32 as HRESULT);
    }
    Ok(())
}

unsafe fn parse_guid_str(text: &str) -> Option<Guid> {
    let wide = to_wide_z(text.trim());
    let mut out = Guid::ZERO;
    if ole32::CLSIDFromString(wide.as_ptr(), &mut out as *mut Guid as *mut u8) == S_OK {
        Some(out)
    } else {
        None
    }
}

fn extract_binary_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let candidate = rest[..end].trim();
        return (!candidate.is_empty()).then(|| candidate.to_string());
    }
    if crate::path::to_host(trimmed).is_some_and(|p| p.is_file()) {
        return Some(trimmed.to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    for ext in [".dll", ".exe", ".ocx"] {
        if let Some(idx) = lower.find(ext) {
            let end = idx + ext.len();
            let next = trimmed.as_bytes().get(end).copied();
            if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                return Some(trimmed[..end].to_string());
            }
        }
    }
    let first = trimmed.split_whitespace().next()?;
    Some(first.to_string())
}

unsafe fn clsid_to_server_path(clsid: &Guid) -> Result<String, HRESULT> {
    let text = guid_string(clsid.to_bytes().as_ptr());
    for server in ["InprocServer32", "LocalServer32", "InprocHandler32"] {
        let key = format!("CLSID\\{text}\\{server}");
        if let Some(raw) = query_hkcr_string(&key, None) {
            if let Some(path) = extract_binary_path(&raw) {
                return Ok(path);
            }
        }
    }
    Err(REGDB_E_CLASSNOTREG)
}

unsafe fn resolve_progid_clsid(progid: &str) -> Result<Guid, HRESULT> {
    if progid.is_empty() {
        return Err(E_INVALIDARG);
    }
    let wide = to_wide_z(progid);
    let mut clsid = Guid::ZERO;
    let hr = ole32::CLSIDFromProgID(wide.as_ptr(), &mut clsid as *mut Guid as *mut u8);
    if hr < 0 {
        return Err(REGDB_E_CLASSNOTREG);
    }
    Ok(clsid)
}

unsafe fn resolve_class_spec_path(spec: *const u8) -> Result<String, HRESULT> {
    let tyspec = spec.cast::<u32>().read_unaligned();
    let union_ptr = spec.add(8);
    match tyspec {
        TYSPEC_CLSID => {
            let clsid = union_ptr.cast::<Guid>().read_unaligned();
            clsid_to_server_path(&clsid)
        }
        TYSPEC_FILENAME => {
            let ptr = union_ptr.cast::<LPCWSTR>().read_unaligned();
            let path = read_guest_wide(ptr)?;
            if path.is_empty() {
                return Err(E_INVALIDARG);
            }
            Ok(path)
        }
        TYSPEC_PROGID => {
            let ptr = union_ptr.cast::<LPCWSTR>().read_unaligned();
            let progid = read_guest_wide(ptr)?;
            let clsid = resolve_progid_clsid(&progid)?;
            clsid_to_server_path(&clsid)
        }
        TYSPEC_FILEEXT => {
            let ptr = union_ptr.cast::<LPCWSTR>().read_unaligned();
            let ext = read_guest_wide(ptr)?;
            if ext.is_empty() {
                return Err(E_INVALIDARG);
            }
            if let Some(direct) = query_hkcr_string(&format!("{ext}\\CLSID"), None) {
                if let Some(clsid) = parse_guid_str(&direct) {
                    return clsid_to_server_path(&clsid);
                }
            }
            let progid = query_hkcr_string(&ext, None).ok_or(REGDB_E_CLASSNOTREG)?;
            let clsid = resolve_progid_clsid(&progid)?;
            clsid_to_server_path(&clsid)
        }
        TYSPEC_MIMETYPE => {
            let ptr = union_ptr.cast::<LPCWSTR>().read_unaligned();
            let mime = read_guest_wide(ptr)?;
            if mime.is_empty() {
                return Err(E_INVALIDARG);
            }
            let key = format!("MIME\\Database\\Content Type\\{mime}");
            let clsid_text = query_hkcr_string(&key, Some("CLSID")).ok_or(REGDB_E_CLASSNOTREG)?;
            let clsid = parse_guid_str(&clsid_text).ok_or(REGDB_E_CLASSNOTREG)?;
            clsid_to_server_path(&clsid)
        }
        TYSPEC_PACKAGENAME | TYSPEC_OBJECTID => Err(REGDB_E_CLASSNOTREG),
        _ => Err(E_INVALIDARG),
    }
}

pub unsafe extern "win64" fn CoGetClassVersion(
    p_class_spec: *const c_void,
    pdw_version_ms: *mut u32,
    pdw_version_ls: *mut u32,
) -> HRESULT {
    if check(pdw_version_ms.cast(), size_of::<u32>(), true).is_err()
        || check(pdw_version_ls.cast(), size_of::<u32>(), true).is_err()
    {
        return E_INVALIDARG;
    }
    pdw_version_ms.write_unaligned(0);
    pdw_version_ls.write_unaligned(0);
    if check(p_class_spec.cast(), UCLSSPEC_SIZE, false).is_err() {
        return E_INVALIDARG;
    }
    let win_path = match resolve_class_spec_path(p_class_spec.cast()) {
        Ok(path) => path,
        Err(hr) => return hr,
    };
    let file = match open_guest_regular_file(&win_path) {
        Ok(file) => file,
        Err(hr) => return hr,
    };
    if let Err(hr) = inspect_pe_module_type(&file) {
        return hr;
    }
    if let Some(blob) = version::load_version_blob(&win_path) {
        if let Some((off, len, false)) = version::query_ver_node(&blob, "\\") {
            if len >= 52 && off.checked_add(52).is_some_and(|end| end <= blob.len()) {
                let sig = u32::from_le_bytes([
                    blob[off],
                    blob[off + 1],
                    blob[off + 2],
                    blob[off + 3],
                ]);
                if sig == VS_FFI_SIGNATURE {
                    let ms = u32::from_le_bytes([
                        blob[off + 8],
                        blob[off + 9],
                        blob[off + 10],
                        blob[off + 11],
                    ]);
                    let ls = u32::from_le_bytes([
                        blob[off + 12],
                        blob[off + 13],
                        blob[off + 14],
                        blob[off + 15],
                    ]);
                    pdw_version_ms.write_unaligned(ms);
                    pdw_version_ls.write_unaligned(ls);
                }
            }
        }
    }
    S_OK
}

fn builtin_ole1_clsid(name: &str) -> Option<Guid> {
    BUILTIN_OLE1_CLASSES.iter().find_map(|&(key, d1)| {
        key.eq_ignore_ascii_case(name).then_some(Guid {
            d1,
            d2: 0,
            d3: 0,
            d4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46],
        })
    })
}

pub unsafe extern "win64" fn CLSIDFromOle1Class(
    lpsz: LPCWSTR,
    lpclsid: *mut Guid,
    f_force_assign: BOOL,
) -> HRESULT {
    if check(lpclsid.cast(), size_of::<Guid>(), true).is_err() {
        return E_INVALIDARG;
    }
    lpclsid.write_unaligned(Guid::ZERO);
    let class_name = match read_guest_wide(lpsz) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    if class_name.is_empty() {
        return CO_E_CLASSSTRING;
    }
    if let Some(clsid_text) = query_hkcr_string(&format!("{class_name}\\CLSID"), None) {
        if let Some(clsid) = parse_guid_str(&clsid_text) {
            lpclsid.write_unaligned(clsid);
            return S_OK;
        }
    }
    if let Some(clsid) = builtin_ole1_clsid(&class_name) {
        lpclsid.write_unaligned(clsid);
        return S_OK;
    }
    if let Some(server) =
        query_hkcr_string(&format!("{class_name}\\protocol\\StdFileEditing\\server"), None)
    {
        if !server.trim().is_empty() {
            if f_force_assign == FALSE {
                return CO_E_CLASSSTRING;
            }
            let mut assigned = Guid::ZERO;
            let hr = ole32::CoCreateGuid(&mut assigned as *mut Guid as *mut u8);
            if hr < 0 {
                return hr;
            }
            let text = guid_string(assigned.to_bytes().as_ptr());
            if let Err(hr) = set_hkcr_default_string(&format!("{class_name}\\CLSID"), &text) {
                return hr;
            }
            let _ = set_hkcr_default_string(&format!("CLSID\\{text}\\Ole1Class"), &class_name);
            lpclsid.write_unaligned(assigned);
            return S_OK;
        }
    }
    CO_E_CLASSSTRING
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::RegDeleteTreeW;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    fn unique_tag(prefix: &str) -> String {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}_{}_{}", std::process::id(), id)
    }

    fn build_minimal_pe(machine: u16, version: Option<(u32, u32)>) -> Vec<u8> {
        let is_64 = matches!(
            machine,
            IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_IA64 | IMAGE_FILE_MACHINE_ARM64
        );
        let opt_size: u16 = if is_64 { 240 } else { 224 };
        let pe_off: usize = 0x80;
        let opt_off = pe_off + 24;
        let sec_off = opt_off + opt_size as usize;
        let rsrc_raw_off: usize = 0x200;
        let rsrc_rva: u32 = 0x1000;

        let mut rsrc = Vec::new();
        if let Some((ms, ls)) = version {
            // VS_VERSION_INFO block containing VS_FIXEDFILEINFO (52 bytes).
            let mut fixed = [0u8; 52];
            fixed[0..4].copy_from_slice(&VS_FFI_SIGNATURE.to_le_bytes());
            fixed[8..12].copy_from_slice(&ms.to_le_bytes());
            fixed[12..16].copy_from_slice(&ls.to_le_bytes());

            let mut ver_blob = Vec::new();
            ver_blob.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
            ver_blob.extend_from_slice(&52u16.to_le_bytes()); // wValueLength
            ver_blob.extend_from_slice(&0u16.to_le_bytes()); // wType = binary
            for ch in "VS_VERSION_INFO\0".encode_utf16() {
                ver_blob.extend_from_slice(&ch.to_le_bytes());
            }
            while ver_blob.len() % 4 != 0 {
                ver_blob.push(0);
            }
            ver_blob.extend_from_slice(&fixed);
            let total_len = ver_blob.len() as u16;
            ver_blob[0..2].copy_from_slice(&total_len.to_le_bytes());

            // 3-level resource directory (type 16 -> id 1 -> lang 0x0409 -> data entry -> blob).
            let dir0_off = 0u32;
            let dir1_off = 24u32;
            let dir2_off = 48u32;
            let data_entry_off = 72u32;
            let blob_off = 88u32;
            rsrc.resize(blob_off as usize, 0);
            let write_dir = |buf: &mut [u8], at: usize, id: u32, target: u32| {
                buf[at + 14..at + 16].copy_from_slice(&1u16.to_le_bytes()); // NumberOfIdEntries
                buf[at + 16..at + 20].copy_from_slice(&id.to_le_bytes());
                buf[at + 20..at + 24].copy_from_slice(&target.to_le_bytes());
            };
            write_dir(&mut rsrc, dir0_off as usize, 16, 0x8000_0000 | dir1_off);
            write_dir(&mut rsrc, dir1_off as usize, 1, 0x8000_0000 | dir2_off);
            write_dir(&mut rsrc, dir2_off as usize, 0x0409, data_entry_off);
            let de = data_entry_off as usize;
            rsrc[de..de + 4].copy_from_slice(&(rsrc_rva + blob_off).to_le_bytes());
            rsrc[de + 4..de + 8].copy_from_slice(&(ver_blob.len() as u32).to_le_bytes());
            rsrc.extend_from_slice(&ver_blob);
        }

        let rsrc_raw_size = if rsrc.is_empty() {
            0x200usize
        } else {
            (rsrc.len() + 0x1ff) & !0x1ff
        };
        let mut pe = vec![0u8; rsrc_raw_off + rsrc_raw_size];
        pe[0..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&(pe_off as u32).to_le_bytes());
        pe[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
        pe[pe_off + 4..pe_off + 6].copy_from_slice(&machine.to_le_bytes());
        pe[pe_off + 6..pe_off + 8].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections
        pe[pe_off + 20..pe_off + 22].copy_from_slice(&opt_size.to_le_bytes());

        let magic: u16 = if is_64 { 0x20b } else { 0x10b };
        pe[opt_off..opt_off + 2].copy_from_slice(&magic.to_le_bytes());
        let dir_off = opt_off + if is_64 { 112 } else { 96 };
        pe[dir_off - 4..dir_off].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
        if !rsrc.is_empty() {
            // DataDirectory[2] = IMAGE_DIRECTORY_ENTRY_RESOURCE
            pe[dir_off + 16..dir_off + 20].copy_from_slice(&rsrc_rva.to_le_bytes());
            pe[dir_off + 20..dir_off + 24].copy_from_slice(&(rsrc.len() as u32).to_le_bytes());
        }

        // Single .rsrc section header (40 bytes)
        pe[sec_off..sec_off + 5].copy_from_slice(b".rsrc");
        pe[sec_off + 8..sec_off + 12].copy_from_slice(&(rsrc_raw_size as u32).to_le_bytes());
        pe[sec_off + 12..sec_off + 16].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[sec_off + 16..sec_off + 20].copy_from_slice(&(rsrc_raw_size as u32).to_le_bytes());
        pe[sec_off + 20..sec_off + 24].copy_from_slice(&(rsrc_raw_off as u32).to_le_bytes());
        if !rsrc.is_empty() {
            pe[rsrc_raw_off..rsrc_raw_off + rsrc.len()].copy_from_slice(&rsrc);
        }
        pe
    }

    fn write_guest_temp(name: &str, bytes: &[u8]) -> (String, std::path::PathBuf) {
        let win = format!("C:\\Windows\\Temp\\{name}");
        let host = crate::path::to_host(&win).expect("guest temp path maps to host");
        if let Some(parent) = host.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let mut f = std::fs::File::create(&host).unwrap();
        f.write_all(bytes).unwrap();
        (win, host)
    }

    #[test]
    fn module_type_distinguishes_32_and_64_bit_pe_and_rejects_bad_inputs() {
        let _mount = crate::path::tests::temp_mount(r"C:\Windows\Temp");
        let tag = unique_tag("modtype");
        let (win32, host32) =
            write_guest_temp(&format!("{tag}_x86.dll"), &build_minimal_pe(IMAGE_FILE_MACHINE_I386, None));
        let (win64, host64) =
            write_guest_temp(&format!("{tag}_x64.dll"), &build_minimal_pe(IMAGE_FILE_MACHINE_AMD64, None));
        let (win_bad, host_bad) = write_guest_temp(&format!("{tag}_bad.bin"), b"not a PE image");
        let (win_unk, host_unk) =
            write_guest_temp(&format!("{tag}_unk.dll"), &build_minimal_pe(0x9999, None));

        unsafe {
            let mut raw = [0x55u8; 6];
            let out = raw.as_mut_ptr().add(1).cast::<i32>();

            assert_eq!(CoGetModuleType(null(), out), E_INVALIDARG);
            assert_eq!(CoGetModuleType(to_wide_z(&win64).as_ptr(), null_mut()), E_INVALIDARG);

            assert_eq!(CoGetModuleType(to_wide_z(&win32).as_ptr(), out), S_OK);
            assert_eq!(out.read_unaligned(), CO_MODULE_TYPE_32BIT);
            assert_eq!((raw[0], raw[5]), (0x55, 0x55));

            assert_eq!(CoGetModuleType(to_wide_z(&win64).as_ptr(), out), S_OK);
            assert_eq!(out.read_unaligned(), CO_MODULE_TYPE_64BIT);

            assert_eq!(
                CoGetModuleType(to_wide_z(&win_bad).as_ptr(), out),
                hresult_from_win32(err::ERROR_BAD_EXE_FORMAT)
            );
            assert_eq!(out.read_unaligned(), 0);

            assert_eq!(
                CoGetModuleType(to_wide_z(&win_unk).as_ptr(), out),
                hresult_from_win32(err::ERROR_BAD_EXE_FORMAT)
            );
            assert_eq!(
                CoGetModuleType(to_wide_z(&format!("C:\\Windows\\Temp\\{tag}_missing.dll")).as_ptr(), out),
                hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
        }

        let _ = std::fs::remove_file(host32);
        let _ = std::fs::remove_file(host64);
        let _ = std::fs::remove_file(host_bad);
        let _ = std::fs::remove_file(host_unk);
    }

    #[test]
    fn class_version_reads_fixed_version_by_filename_clsid_progid_ext_and_mime() {
        let _mount = crate::path::tests::temp_mount(r"C:\Windows\Temp");
        let tag = unique_tag("clsver");
        let ms = (7u32 << 16) | 3;
        let ls = (11u32 << 16) | 42;
        let (win_ver, host_ver) = write_guest_temp(
            &format!("{tag}_ver.dll"),
            &build_minimal_pe(IMAGE_FILE_MACHINE_AMD64, Some((ms, ls))),
        );
        let (win_nover, host_nover) = write_guest_temp(
            &format!("{tag}_nover.dll"),
            &build_minimal_pe(IMAGE_FILE_MACHINE_AMD64, None),
        );

        unsafe {
            let mut clsid = Guid::ZERO;
            assert_eq!(ole32::CoCreateGuid(&mut clsid as *mut Guid as *mut u8), S_OK);
            let clsid_str = guid_string(clsid.to_bytes().as_ptr());
            let progid = format!("PortFactory.{tag}.1");
            let ext = format!(".{tag}");
            let mime = format!("application/x-{tag}");

            assert_eq!(
                set_hkcr_default_string(
                    &format!("CLSID\\{clsid_str}\\InprocServer32"),
                    &format!("\"{win_ver}\" /server"),
                ),
                Ok(())
            );
            assert_eq!(set_hkcr_default_string(&format!("{progid}\\CLSID"), &clsid_str), Ok(()));
            assert_eq!(set_hkcr_default_string(&ext, &progid), Ok(()));
            // Set MIME CLSID value under MIME\Database\Content Type\<mime>
            let mime_key_path = format!("MIME\\Database\\Content Type\\{mime}");
            let mut mime_key: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCR,
                    to_wide_z(&mime_key_path).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut mime_key,
                    null_mut(),
                ),
                0
            );
            let clsid_w = to_wide_z(&clsid_str);
            assert_eq!(
                RegSetValueExW(
                    mime_key,
                    to_wide_z("CLSID").as_ptr(),
                    0,
                    REG_SZ,
                    clsid_w.as_ptr().cast(),
                    (clsid_w.len() * 2) as u32,
                ),
                0
            );
            RegCloseKey(mime_key);

            let mut out_ms_raw = [0x66u8; 6];
            let mut out_ls_raw = [0x77u8; 6];
            let out_ms = out_ms_raw.as_mut_ptr().add(1).cast::<u32>();
            let out_ls = out_ls_raw.as_mut_ptr().add(1).cast::<u32>();

            // Negative checks
            assert_eq!(CoGetClassVersion(null(), out_ms, out_ls), E_INVALIDARG);
            let mut spec_raw = [0u8; UCLSSPEC_SIZE + 2];
            let spec = spec_raw.as_mut_ptr().add(1);
            assert_eq!(CoGetClassVersion(spec.cast(), null_mut(), out_ls), E_INVALIDARG);
            assert_eq!(CoGetClassVersion(spec.cast(), out_ms, null_mut()), E_INVALIDARG);

            // TYSPEC_CLSID (unaligned input + outputs)
            spec.cast::<u32>().write_unaligned(TYSPEC_CLSID);
            spec.add(8).cast::<Guid>().write_unaligned(clsid);
            assert_eq!(CoGetClassVersion(spec.cast(), out_ms, out_ls), S_OK);
            assert_eq!((out_ms.read_unaligned(), out_ls.read_unaligned()), (ms, ls));
            assert_eq!((out_ms_raw[0], out_ms_raw[5], out_ls_raw[0], out_ls_raw[5]), (0x66, 0x66, 0x77, 0x77));

            // TYSPEC_PROGID
            let progid_w = to_wide_z(&progid);
            spec.cast::<u32>().write_unaligned(TYSPEC_PROGID);
            spec.add(8).cast::<LPCWSTR>().write_unaligned(progid_w.as_ptr());
            assert_eq!(CoGetClassVersion(spec.cast(), out_ms, out_ls), S_OK);
            assert_eq!((out_ms.read_unaligned(), out_ls.read_unaligned()), (ms, ls));

            // TYSPEC_FILEEXT
            let ext_w = to_wide_z(&ext);
            spec.cast::<u32>().write_unaligned(TYSPEC_FILEEXT);
            spec.add(8).cast::<LPCWSTR>().write_unaligned(ext_w.as_ptr());
            assert_eq!(CoGetClassVersion(spec.cast(), out_ms, out_ls), S_OK);
            assert_eq!((out_ms.read_unaligned(), out_ls.read_unaligned()), (ms, ls));

            // TYSPEC_MIMETYPE
            let mime_w = to_wide_z(&mime);
            spec.cast::<u32>().write_unaligned(TYSPEC_MIMETYPE);
            spec.add(8).cast::<LPCWSTR>().write_unaligned(mime_w.as_ptr());
            assert_eq!(CoGetClassVersion(spec.cast(), out_ms, out_ls), S_OK);
            assert_eq!((out_ms.read_unaligned(), out_ls.read_unaligned()), (ms, ls));

            // TYSPEC_FILENAME without RT_VERSION -> (0, 0), S_OK
            let nover_w = to_wide_z(&win_nover);
            spec.cast::<u32>().write_unaligned(TYSPEC_FILENAME);
            spec.add(8).cast::<LPCWSTR>().write_unaligned(nover_w.as_ptr());
            assert_eq!(CoGetClassVersion(spec.cast(), out_ms, out_ls), S_OK);
            assert_eq!((out_ms.read_unaligned(), out_ls.read_unaligned()), (0, 0));

            // Unsupported TYSPEC_PACKAGENAME / invalid tyspec
            spec.cast::<u32>().write_unaligned(TYSPEC_PACKAGENAME);
            assert_eq!(CoGetClassVersion(spec.cast(), out_ms, out_ls), REGDB_E_CLASSNOTREG);
            spec.cast::<u32>().write_unaligned(99);
            assert_eq!(CoGetClassVersion(spec.cast(), out_ms, out_ls), E_INVALIDARG);

            RegDeleteTreeW(HKCR, to_wide_z(&format!("CLSID\\{clsid_str}")).as_ptr());
            RegDeleteTreeW(HKCR, to_wide_z(&progid).as_ptr());
            RegDeleteTreeW(HKCR, to_wide_z(&ext).as_ptr());
            RegDeleteTreeW(HKCR, to_wide_z(&mime_key_path).as_ptr());
        }

        let _ = std::fs::remove_file(host_ver);
        let _ = std::fs::remove_file(host_nover);
    }

    #[test]
    fn clsid_from_ole1_class_resolves_builtins_registry_and_force_assign() {
        let tag = unique_tag("ole1");
        let ole1_name = format!("PortFactoryOle1_{tag}");

        unsafe {
            let mut raw = [0x33u8; 18];
            let out = raw.as_mut_ptr().add(1).cast::<Guid>();

            assert_eq!(CLSIDFromOle1Class(null(), out, FALSE), E_INVALIDARG);
            assert_eq!(CLSIDFromOle1Class(to_wide_z("PBrush").as_ptr(), null_mut(), FALSE), E_INVALIDARG);
            assert_eq!(CLSIDFromOle1Class(to_wide_z("").as_ptr(), out, FALSE), CO_E_CLASSSTRING);

            // Built-in OLE 1 class matches CoIsOle1Class
            assert_eq!(CLSIDFromOle1Class(to_wide_z("pbrush").as_ptr(), out, FALSE), S_OK);
            let pbrush = out.read_unaligned();
            assert_eq!(pbrush.d1, 0x0003_000a);
            assert_eq!(super::super::CoIsOle1Class(&pbrush), TRUE);
            assert_eq!((raw[0], raw[17]), (0x33, 0x33));

            assert_eq!(CLSIDFromOle1Class(to_wide_z("WordDocument").as_ptr(), out, FALSE), S_OK);
            assert_eq!(out.read_unaligned().d1, 0x0003_0003);

            // Unknown class fails even with fForceAssign = TRUE
            assert_eq!(CLSIDFromOle1Class(to_wide_z(&ole1_name).as_ptr(), out, TRUE), CO_E_CLASSSTRING);

            // Register OLE 1 server without CLSID subkey
            assert_eq!(
                set_hkcr_default_string(
                    &format!("{ole1_name}\\protocol\\StdFileEditing\\server"),
                    "C:\\Windows\\System32\\mspaint.exe",
                ),
                Ok(())
            );
            assert_eq!(CLSIDFromOle1Class(to_wide_z(&ole1_name).as_ptr(), out, FALSE), CO_E_CLASSSTRING);
            assert_eq!(CLSIDFromOle1Class(to_wide_z(&ole1_name).as_ptr(), out, TRUE), S_OK);
            let assigned = out.read_unaligned();
            assert_ne!(assigned, Guid::ZERO);

            // Subsequent call with fForceAssign = FALSE resolves the persisted CLSID
            assert_eq!(CLSIDFromOle1Class(to_wide_z(&ole1_name).as_ptr(), out, FALSE), S_OK);
            assert_eq!(out.read_unaligned(), assigned);

            let clsid_str = guid_string(assigned.to_bytes().as_ptr());
            RegDeleteTreeW(HKCR, to_wide_z(&ole1_name).as_ptr());
            RegDeleteTreeW(HKCR, to_wide_z(&format!("CLSID\\{clsid_str}")).as_ptr());
        }
    }
}
