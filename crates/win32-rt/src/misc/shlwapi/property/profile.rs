//! SHLWAPI #472 (SHCreatePropertyBagOnProfileSection) and UTF-7 INI
//! keys. Adapted from ReactOS dll/win32/shlwapi/propbag.cpp,
//! Copyright 2023 Katayama Hirofumi MZ. LGPL-2.0-or-later.

use super::{units, Variant, VT_BSTR, VT_EMPTY};
use crate::com::{self, guid, ComObj, Guid, IID_IUnknown};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::kernel32::{file, profile, threads};
use crate::misc::oleaut32 as ole;
use crate::misc::shell32::{self, accessible, checked_host, checked_units};
use crate::misc::shlwapi::system::SHGetIniStringW;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::*;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

const IID_BAG: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
const ACCESS_DENIED: HRESULT = 0x8007_0005u32 as i32;
const FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const UTF7: u32 = 65000;

fn suffixed(section: &[u16], suffix: u8) -> Vec<u16> {
    let mut name = section.to_vec();
    name.extend([b'.' as u16, suffix as u16, 0]);
    name
}

unsafe fn decoded(section: &[u16], name: LPCWSTR, path: LPCWSTR) -> Option<Vec<u16>> {
    let wide = suffixed(section, b'W');
    let mut text = vec![0u16; 256];
    let len = loop {
        let len = SHGetIniStringW(
            wide.as_ptr(),
            name,
            text.as_mut_ptr(),
            text.len() as u32,
            path,
        ) as usize;
        if len == 0 {
            return None;
        }
        if len < text.len() - 1 {
            break len;
        }
        if text.len() >= DEFAULT_MAX_STR_LEN {
            return None;
        }
        text.resize(text.len() * 2, 0);
    };
    let bytes = text[..len]
        .iter()
        .map(|&u| u8::try_from(u))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    mb_to_wide(UTF7, 0, &bytes).ok()
}

pub(in crate::misc::shlwapi) unsafe extern "win64" fn SHGetIniStringUTF7W(
    section: LPCWSTR,
    key: LPCWSTR,
    dst: LPWSTR,
    cap: u32,
    path: LPCWSTR,
) -> u32 {
    if cap == 0 || !accessible(dst, 1, true) || units(path).is_err() {
        return 0;
    }
    let Ok(name) = units(key) else { return 0 };
    let part = if section.is_null() {
        Vec::new()
    } else if let Ok(s) = units(section) {
        s
    } else {
        return 0;
    };
    if name.first() != Some(&u16::from(b'@')) {
        return SHGetIniStringW(section, key, dst, cap, path);
    }
    let key = key.add(1);
    if !part.is_empty() {
        if let Some(raw) = decoded(&part, key, path) {
            return super::copy_string(dst, cap.min(i32::MAX as u32) as i32, &raw).unwrap_or(0)
                as u32;
        }
    }
    SHGetIniStringW(section, key, dst, cap, path)
}

pub(in crate::misc::shlwapi) unsafe extern "win64" fn SHSetIniStringUTF7W(
    section: LPCWSTR,
    key: LPCWSTR,
    value: LPCWSTR,
    path: LPCWSTR,
) -> BOOL {
    let (Ok(part), Ok(name), Ok(_)) = (units(section), units(key), units(path)) else {
        return FALSE;
    };
    let raw = if value.is_null() {
        Vec::new()
    } else {
        match checked_units(value, DEFAULT_MAX_STR_LEN) {
            Ok(text) if text.len() < DEFAULT_MAX_STR_LEN => text,
            _ => return FALSE,
        }
    };
    if name.first() != Some(&u16::from(b'@')) {
        return profile::WritePrivateProfileStringW(section, key, value, path);
    }
    let key = key.add(1);
    let extra = if raw.iter().all(|&u| u <= 127) {
        None
    } else {
        let Ok((encoded, _)) = wide_to_mb(UTF7, 0, &raw, None) else {
            return FALSE;
        };
        Some(
            encoded
                .into_iter()
                .map(u16::from)
                .chain([0])
                .collect::<Vec<_>>(),
        )
    };
    if profile::WritePrivateProfileStringW(section, key, value, path) == FALSE {
        return FALSE;
    }
    // A plain ASCII replacement or deletion must also remove any stale
    // companion values. The .W section takes precedence on the next read.
    let a = suffixed(&part, b'A');
    let w = suffixed(&part, b'W');
    let Some(extra) = extra else {
        profile::WritePrivateProfileStringW(a.as_ptr(), key, null(), path);
        profile::WritePrivateProfileStringW(w.as_ptr(), key, null(), path);
        return TRUE;
    };
    let ansi = profile::WritePrivateProfileStringW(a.as_ptr(), key, value, path);
    let wide = profile::WritePrivateProfileStringW(w.as_ptr(), key, extra.as_ptr(), path);
    (ansi != FALSE && wide != FALSE) as BOOL
}

struct Ini {
    file: Vec<u16>,
    section: Option<Vec<u16>>,
    mode: u32,
}

impl Ini {
    unsafe fn resolve(&self, property: LPCWSTR) -> Result<(Vec<u16>, Vec<u16>), HRESULT> {
        let raw = units(property)?;
        let (section, name) = match raw.iter().position(|&c| c == b'\\' as u16) {
            Some(i) => (&raw[..i], &raw[i + 1..]),
            None => (self.section.as_deref().ok_or(E_INVALIDARG)?, raw.as_slice()),
        };
        if section.is_empty() || name.is_empty() || section.len() >= 64 || name.len() >= 64 {
            // Never write to a truncated key belonging to another property.
            return Err(E_INVALIDARG);
        }
        let nul = |s: &[u16]| s.iter().copied().chain([0]).collect::<Vec<_>>();
        Ok((nul(section), nul(name)))
    }
}

type Object = *mut ComObj<Ini>;

unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    if !accessible(iid, 1, false) || !accessible(out, 1, true) {
        return E_POINTER;
    }
    com::qi_helper(this, iid, out, &[IID_BAG])
}

unsafe extern "win64" fn read(
    this: Object,
    name: LPCWSTR,
    dst: *mut u8,
    _errors: LPVOID,
) -> HRESULT {
    if !accessible(dst, 24, true) {
        return E_INVALIDARG;
    }
    let vt = dst.cast::<u16>().read_unaligned();
    ole::VariantInit(dst);
    let ini = ComObj::inner(this);
    if ini.mode == 1 {
        return ACCESS_DENIED;
    }
    let (section, key) = match ini.resolve(name) {
        Ok(path) => path,
        Err(hr) => return hr,
    };
    let mut buf = [0u16; 1040];
    let n = SHGetIniStringUTF7W(
        section.as_ptr(),
        key.as_ptr(),
        buf.as_mut_ptr(),
        1040,
        ini.file.as_ptr(),
    );
    if n == 0 {
        return E_FAIL;
    }
    let text = ole::SysAllocStringLen(buf.as_ptr(), n);
    if text.is_null() {
        return E_OUTOFMEMORY;
    }
    let raw = Variant([u64::from(VT_BSTR), text as u64, 0]);
    if matches!(vt, VT_EMPTY | VT_BSTR) {
        raw.into_raw(dst);
        return S_OK;
    }
    let mut result = Variant::default();
    let hr = raw.assign(&mut result, vt);
    if hr >= 0 {
        result.into_raw(dst);
    }
    hr
}

unsafe extern "win64" fn write(this: Object, name: LPCWSTR, src: *const u8) -> HRESULT {
    let ini = ComObj::inner(this);
    if ini.mode == 0 {
        return ACCESS_DENIED;
    }
    if !accessible(src, 24, false) {
        return E_INVALIDARG;
    }
    let (section, key) = match ini.resolve(name) {
        Ok(path) => path,
        Err(hr) => return hr,
    };
    let mut converted = Variant::default();
    let text = match src.cast::<u16>().read_unaligned() {
        VT_EMPTY => null(),
        VT_BSTR => src.add(8).cast::<LPCWSTR>().read_unaligned(),
        _ => {
            let hr = ole::VariantChangeType(converted.0.as_mut_ptr().cast(), src, 0, VT_BSTR);
            if hr < 0 {
                return hr;
            }
            converted.0[1] as LPCWSTR
        }
    };
    if SHSetIniStringUTF7W(section.as_ptr(), key.as_ptr(), text, ini.file.as_ptr()) == FALSE {
        return E_FAIL;
    }
    shell32::SHChangeNotify(0x2000, 5, ini.file.as_ptr().cast(), null()); // SHCNE_UPDATEITEM, SHCNF_PATHW
    S_OK
}

// Wine 12 spells the private symbol "...ProfileSelection". SHLWAPI #472
// takes the file, optional section and storage mode before REFIID/void**.
pub(in crate::misc::shlwapi) unsafe extern "win64" fn SHCreatePropertyBagOnProfileSection(
    filename: LPCWSTR,
    section: LPCWSTR,
    mode: u32,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    let requested = iid.read_unaligned();
    if requested != IID_BAG && requested != IID_IUnknown {
        return E_NOINTERFACE;
    }
    if mode & 3 == 3 {
        return 0x8003_00ffu32 as HRESULT;
    }
    let section = if section.is_null() {
        None
    } else {
        match units(section) {
            Ok(section) => Some(section),
            Err(hr) => return hr,
        }
    };
    let Ok(mut file) = units(filename) else {
        return E_INVALIDARG;
    };
    let Ok(path) = String::from_utf16(&file) else {
        return E_INVALIDARG;
    };
    let create = mode & 0x1000 != 0;
    let host = match checked_host(&path, create || mode & 3 != 0) {
        Ok(p) => p,
        Err(err) => return (0x8007_0000 | (err & 0xffff)) as HRESULT,
    };
    if host.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return ACCESS_DENIED;
    }
    file.push(0);
    if create {
        // CREATE_NEW does not truncate an existing INI file.
        let handle = file::CreateFileW(file.as_ptr(), 0, 4, null_mut(), 1, 6, null_mut());
        if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
            threads::CloseHandle(handle);
            if path
                .rsplit('\\')
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("desktop.ini"))
            {
                let mut folder = file.clone();
                if shell32::PathRemoveFileSpecW(folder.as_mut_ptr()) != FALSE {
                    crate::misc::shlwapi::PathMakeSystemFolderW(folder.as_ptr());
                }
            }
        }
    }
    if file::GetFileAttributesW(file.as_ptr()) == file::INVALID_FILE_ATTRIBUTES {
        return FILE_NOT_FOUND;
    }

    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let table = com::register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com::com_add_ref::<Ini> as *const () as usize,
            com::com_release::<Ini> as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
        ]
    });
    out.write_unaligned(
        ComObj::new(
            table,
            Ini {
                file,
                section,
                mode: mode & 3,
            },
        )
        .cast(),
    );
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::ComPtr;
    use crate::misc::shlwapi::property::{
        SHPropertyBag_Delete, SHPropertyBag_ReadDWORD, SHPropertyBag_WriteDWORD,
    };
    use crate::strings::{from_wide, to_wide_z};

    #[test]
    fn profile_bag_reopens_and_respects_user_selected_sections_and_modes() {
        struct PrivateFolder(std::path::PathBuf);
        impl Drop for PrivateFolder {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("local.ini"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("port-shlwapi-profile-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let dir = PrivateFolder(dir);
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\IniBag", &dir.0);
        unsafe {
            let path = to_wide_z(r"Q:\IniBag\local.ini");
            let group = to_wide_z("Main");
            let name = to_wide_z("Index");
            let alternate = to_wide_z(r"Other\Index");
            let mut ptr = null_mut();
            let open = |mode, out| {
                SHCreatePropertyBagOnProfileSection(
                    path.as_ptr(),
                    group.as_ptr(),
                    mode,
                    &IID_BAG,
                    out,
                )
            };
            assert_eq!(open(0, &mut ptr), FILE_NOT_FOUND);
            assert!(ptr.is_null());
            assert_eq!(open(0x1002, &mut ptr), S_OK);
            let initial = ComPtr::from_raw(ptr).unwrap();
            assert_eq!(
                SHPropertyBag_WriteDWORD(initial.as_ptr(), name.as_ptr(), 23),
                S_OK
            );
            assert_eq!(
                SHPropertyBag_WriteDWORD(initial.as_ptr(), alternate.as_ptr(), 25),
                S_OK
            );
            drop(initial);
            assert_eq!(open(0, &mut ptr), S_OK);
            let second = ComPtr::from_raw(ptr).unwrap();
            let mut result = 0;
            assert_eq!(
                SHPropertyBag_ReadDWORD(second.as_ptr(), name.as_ptr(), &mut result),
                S_OK
            );
            assert_eq!(result, 23);
            assert_eq!(
                SHPropertyBag_ReadDWORD(second.as_ptr(), alternate.as_ptr(), &mut result),
                S_OK
            );
            assert_eq!(result, 25);
            assert_eq!(
                SHPropertyBag_Delete(second.as_ptr(), name.as_ptr()),
                ACCESS_DENIED
            );

            let flagged = to_wide_z("@Name");
            let key = to_wide_z("Name");
            let extra = to_wide_z("Main.W");
            let mut out = [0u16; 64];
            let store = |s: &str| {
                SHSetIniStringUTF7W(
                    group.as_ptr(),
                    flagged.as_ptr(),
                    to_wide_z(s).as_ptr(),
                    path.as_ptr(),
                )
            };
            let read =
                |out| SHGetIniStringUTF7W(group.as_ptr(), flagged.as_ptr(), out, 64, path.as_ptr());
            let companion =
                |out| SHGetIniStringW(extra.as_ptr(), key.as_ptr(), out, 64, path.as_ptr());
            assert_eq!(store("A+東京"), TRUE);
            assert!(companion(out.as_mut_ptr()) > 0);
            assert!(from_wide(out.as_ptr()).is_ascii());
            assert_eq!(read(out.as_mut_ptr()), 4);
            assert_eq!(from_wide(out.as_ptr()), "A+東京");
            assert_eq!(store("plain+text"), TRUE);
            assert_eq!(companion(out.as_mut_ptr()), 0);
            assert_eq!(read(out.as_mut_ptr()), 10);
            assert_eq!(from_wide(out.as_ptr()), "plain+text");
            assert_eq!(
                SHSetIniStringUTF7W(group.as_ptr(), flagged.as_ptr(), null(), path.as_ptr()),
                TRUE
            );
            assert_eq!(read(out.as_mut_ptr()), 0);
        }
    }
}
