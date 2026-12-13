//! Guest registry support for OID providers. Registry layout and behavior
//! follow Wine 12.0-rc2 dlls/crypt32/{oid,tests/oid}.c, Mike McCormack
//! for CodeWeavers 2002, Juan Lang 2005-2006 and Dmitry Timoshkov 2018.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A registered DLL name is guest metadata. Only already available WinTrust
//! codecs with the appropriate signature can be resolved to a native VA.

use super::super::{decode::CryptOidInfo, headers::read_name, store::write_bytes};
use super::{
    crypt_error, defaults, guest_readable, text_bounded, Key, Provider, DECODE, ENCODE,
    REGISTRATIONS,
};
use crate::{advapi32 as reg, strings::to_wide_z, types::*};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Mutex;

pub(in crate::misc::crypt32) mod sip;

const ROOT: &str = r"Software\Microsoft\Cryptography\OID";
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const INVALID: u32 = 0x8007_0057;
const MAX_DATA: usize = 1 << 20;
const INFO: &str = "CryptDllFindOIDInfo";
static UPDATE: Mutex<()> = Mutex::new(());

fn status(rc: u32) -> Result<(), u32> {
    if rc == 0 {
        Ok(())
    } else {
        Err(rc)
    }
}
fn done(result: Result<(), u32>) -> BOOL {
    result.map_or_else(crypt_error, |()| TRUE)
}

struct Reg(HANDLE);
impl Drop for Reg {
    fn drop(&mut self) {
        unsafe {
            reg::RegCloseKey(self.0);
        }
    }
}

fn component(key: &str) -> bool {
    !key.is_empty() && key.len() <= 255 && key.is_ascii() && !key.contains(['/', '\\', '\0'])
}

fn subkey(encoding: u32, group: &str, key: &str) -> Result<String, u32> {
    if !component(group) || !component(key) {
        return Err(INVALID);
    }
    Ok(format!(
        r"{ROOT}\EncodingType {}\{group}\{key}",
        encoding as u16
    ))
}

unsafe fn string(input: LPCSTR) -> Result<String, u32> {
    let n = text_bounded(input, 256).map_err(|_| INVALID)?.len();
    let raw = std::slice::from_raw_parts(input, n);
    let s = std::str::from_utf8(raw).map_err(|_| INVALID)?;
    if !component(s) {
        return Err(INVALID);
    }
    Ok(s.to_owned())
}

unsafe fn wide(input: LPCWSTR) -> Result<String, u32> {
    let name = read_name(input.cast()).map_err(|_| INVALID)?;
    if name.len() > 32767 {
        return Err(INVALID);
    }
    Ok(name)
}

fn key_name(key: &Key) -> Result<String, u32> {
    match key {
        Key::Number(id) => Ok(format!("#{id}")),
        Key::Text(bytes) => std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| INVALID),
    }
}

unsafe fn request(encoding: u32, name: LPCSTR, oid: LPCSTR) -> Result<String, u32> {
    let group = string(name)?;
    let key = match oid as usize {
        0 => return Err(INVALID),
        n if n <= 65535 => format!("#{n}"),
        _ => string(oid)?,
    };
    // Built-in codec addresses stay fixed, including when a guest writes
    // a conflicting entry through RegSetValueEx.
    if (group.as_bytes().eq_ignore_ascii_case(ENCODE)
        || group.as_bytes().eq_ignore_ascii_case(DECODE))
        && Key::Text(key.as_bytes().to_vec())
            .provider(encoding)
            .is_some()
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    subkey(encoding, &group, &key)
}

fn encoded(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn decode(data: &[u8]) -> Option<String> {
    if data.len() % 2 != 0 || !data.ends_with(&[0, 0]) {
        return None;
    }
    let v: Vec<_> = data[..data.len() - 2]
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    if v.contains(&0) {
        return None;
    }
    String::from_utf16(&v).ok()
}

impl Reg {
    fn open(path: &str, create: bool) -> Result<Self, u32> {
        let mut handle = null_mut();
        let path = to_wide_z(path);
        unsafe {
            status(if create {
                reg::RegCreateKeyExW(
                    HKLM,
                    path.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    3,
                    null_mut(),
                    &mut handle,
                    null_mut(),
                )
            } else {
                reg::RegOpenKeyExW(HKLM, path.as_ptr(), 0, 9, &mut handle)
            })?;
        }
        Ok(Self(handle))
    }
    fn delete(path: &str) -> Result<(), u32> {
        status(unsafe { reg::RegDeleteKeyW(HKLM, to_wide_z(path).as_ptr()) })
    }
    fn write(&self, name: &str, kind: u32, data: &[u8]) -> Result<(), u32> {
        status(unsafe {
            reg::RegSetValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                0,
                kind,
                data.as_ptr(),
                data.len() as u32,
            )
        })
    }
    fn value(&self, field: &str) -> Result<(u32, Vec<u8>), u32> {
        let mut kind = 0;
        let mut size = 0;
        let field = to_wide_z(field);
        unsafe {
            status(reg::RegQueryValueExW(
                self.0,
                field.as_ptr(),
                null_mut(),
                &mut kind,
                null_mut(),
                &mut size,
            ))?;
            if size as usize > MAX_DATA {
                return Err(err::ERROR_INVALID_DATA);
            }
            let mut data = vec![0; size as usize];
            status(reg::RegQueryValueExW(
                self.0,
                field.as_ptr(),
                null_mut(),
                &mut kind,
                data.as_mut_ptr(),
                &mut size,
            ))?;
            data.truncate(size as usize);
            Ok((kind, data))
        }
    }
    fn label(&self, field: &str) -> Option<String> {
        let (kind, data) = self.value(field).ok()?;
        if kind != 1 {
            return None;
        }
        decode(&data)
    }
    fn dword(&self, field: &str) -> Option<u32> {
        let (kind, data) = self.value(field).ok()?;
        if kind != 4 {
            return None;
        }
        Some(u32::from_le_bytes(data.try_into().ok()?))
    }
    fn names(&self, values: bool) -> Result<Vec<String>, u32> {
        let mut result = Vec::new();
        let mut buf = vec![0u16; if values { 16384 } else { 256 }];
        for index in 0..4096 {
            let mut count = buf.len() as u32;
            let rc = unsafe {
                if values {
                    reg::RegEnumValueW(
                        self.0,
                        index,
                        buf.as_mut_ptr(),
                        &mut count,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                } else {
                    reg::RegEnumKeyExW(
                        self.0,
                        index,
                        buf.as_mut_ptr(),
                        &mut count,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                }
            };
            if rc == err::ERROR_NO_MORE_ITEMS {
                return Ok(result);
            }
            status(rc)?;
            result.push(
                String::from_utf16(&buf[..count as usize]).map_err(|_| err::ERROR_INVALID_DATA)?,
            );
        }
        Err(err::ERROR_MORE_DATA)
    }
}

pub unsafe extern "win64" fn CryptRegisterOIDFunction(
    encoding: u32,
    name: LPCSTR,
    oid: LPCSTR,
    dll: LPCWSTR,
    override_name: LPCSTR,
) -> BOOL {
    done((|| {
        let path = request(encoding, name, oid)?;
        // Native XP's null DLL form is a no-op for a valid request.
        if dll.is_null() {
            return Ok(());
        }
        let dll = wide(dll)?;
        if dll.is_empty() {
            return Err(INVALID);
        }
        let symbol = if override_name.is_null() {
            None
        } else {
            Some(string(override_name)?)
        };
        let _guard = UPDATE.lock().unwrap();
        let key = Reg::open(&path, true)?;
        if let Some(s) = symbol {
            key.write("FuncName", 1, &encoded(&s))?;
        }
        key.write("Dll", 1, &encoded(&dll))
    })())
}

pub unsafe extern "win64" fn CryptUnregisterOIDFunction(
    encoding: u32,
    name: LPCSTR,
    oid: LPCSTR,
) -> BOOL {
    let _guard = UPDATE.lock().unwrap();
    done(request(encoding, name, oid).and_then(|path| Reg::delete(&path)))
}

pub unsafe extern "win64" fn CryptSetOIDFunctionValue(
    encoding: u32,
    name: LPCSTR,
    oid: LPCSTR,
    field: LPCWSTR,
    kind: u32,
    data: *const u8,
    len: u32,
) -> BOOL {
    done((|| {
        let path = request(encoding, name, oid).map_err(|e| {
            if e == INVALID {
                err::ERROR_INVALID_PARAMETER
            } else {
                e
            }
        })?;
        let field = wide(field).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
        if len as usize > MAX_DATA
            || !guest_readable(data, len as usize)
            || field.encode_utf16().count() >= 16384
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let data = if len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(data, len as usize)
        };
        let _guard = UPDATE.lock().unwrap();
        let mut handle = null_mut();
        status(reg::RegOpenKeyExW(
            HKLM,
            to_wide_z(&path).as_ptr(),
            0,
            2,
            &mut handle,
        ))?;
        Reg(handle).write(&field, kind, data)
    })())
}

unsafe fn edit_default(
    encoding: u32,
    name: LPCSTR,
    dll: LPCWSTR,
    at: Option<u32>,
) -> Result<(), u32> {
    let name = string(name)?;
    let dll = wide(dll)?;
    if dll.is_empty() {
        return Err(INVALID);
    }
    let _guard = UPDATE.lock().unwrap();
    let path = subkey(encoding, &name, "DEFAULT")?;
    let list = defaults::registered(name.as_bytes(), encoding)?;
    let mut names: Vec<String> = list
        .split(|&u| u == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16)
        .collect::<Result<_, _>>()
        .map_err(|_| err::ERROR_INVALID_DATA)?;
    let pos = names.iter().position(|s| s.eq_ignore_ascii_case(&dll));
    match (at, pos) {
        (Some(_), Some(_)) => return Err(err::ERROR_FILE_EXISTS),
        (None, None) => return Err(err::ERROR_FILE_NOT_FOUND),
        (Some(index), None) => names.insert((index as usize).min(names.len()), dll),
        (None, Some(i)) => {
            names.remove(i);
        }
    }
    let mut data: Vec<u8> = names.iter().flat_map(|s| encoded(s)).collect();
    data.extend([0, 0]);
    if data.len() > MAX_DATA {
        return Err(err::ERROR_MORE_DATA);
    }
    Reg::open(&path, true)?.write("Dll", 7, &data)
}
pub unsafe extern "win64" fn CryptRegisterDefaultOIDFunction(
    encoding: u32,
    name: LPCSTR,
    index: u32,
    dll: LPCWSTR,
) -> BOOL {
    done(edit_default(encoding, name, dll, Some(index)))
}
pub unsafe extern "win64" fn CryptUnregisterDefaultOIDFunction(
    encoding: u32,
    name: LPCSTR,
    dll: LPCWSTR,
) -> BOOL {
    done(edit_default(encoding, name, dll, None))
}

// CRYPT_OID_INFO accepted a 48-byte XP form before the two CNG pointers.
unsafe fn info_request(input: *const c_void) -> Result<(CryptOidInfo, String), u32> {
    if !guest_readable(input.cast::<u32>(), 1) {
        return Err(INVALID);
    }
    let size = input.cast::<u32>().read_unaligned() as usize;
    if !matches!(size, 48 | 64) || !guest_readable(input.cast::<u8>(), size) {
        return Err(INVALID);
    }
    let mut info = std::mem::zeroed::<CryptOidInfo>();
    std::ptr::copy_nonoverlapping(
        input.cast::<u8>(),
        std::ptr::addr_of_mut!(info).cast(),
        size,
    );
    let oid = string(info.psz_oid)?;
    let key = format!("{}!{}", oid, info.dw_group_id);
    Ok((info, subkey(0, INFO, &key)?))
}

pub unsafe extern "win64" fn CryptRegisterOIDInfo(input: *const c_void, flags: u32) -> BOOL {
    done((|| {
        let (info, path) = info_request(input)?;
        if flags & !1 != 0 {
            return Err(INVALID);
        }
        // Group zero has no registry entry, including in the XP layout.
        if info.dw_group_id == 0 {
            return Ok(());
        }
        let mut values = Vec::new();
        if flags != 0 {
            values.push(("Flags", 4, flags.to_le_bytes().to_vec()));
        }
        if info.dw_value != 0 {
            values.push(("Algid", 4, info.dw_value.to_le_bytes().to_vec()));
        }
        for (name, ptr) in [
            ("Name", info.pwsz_name),
            ("CNGAlgid", info.pwsz_cng_algid),
            ("CNGExtraAlgid", info.pwsz_cng_extra_algid),
        ] {
            if !ptr.is_null() {
                values.push((name, 1, encoded(&wide(ptr)?)));
            }
        }
        let n = info.extra_info.cb_data as usize;
        if n > MAX_DATA || !guest_readable(info.extra_info.pb_data, n) {
            return Err(INVALID);
        }
        if n != 0 {
            values.push((
                "ExtraInfo",
                3,
                std::slice::from_raw_parts(info.extra_info.pb_data, n).to_vec(),
            ));
        }
        let _guard = UPDATE.lock().unwrap();
        let key = Reg::open(&path, true)?;
        for (name, kind, data) in values {
            key.write(name, kind, &data)?;
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn CryptUnregisterOIDInfo(input: *const c_void) -> BOOL {
    let _guard = UPDATE.lock().unwrap();
    done(info_request(input).and_then(|(_, path)| Reg::delete(&path)))
}

pub(super) fn provider(group: &[u8], encoding: u32, key: &Key) -> Option<Provider> {
    if let Some(p) = key.provider(encoding) {
        return Some(p);
    }
    if encoding as u16 != 1 || (group != ENCODE && group != DECODE) {
        return None;
    }
    let path = subkey(
        encoding,
        std::str::from_utf8(group).ok()?,
        &key_name(key).ok()?,
    )
    .ok()?;
    let reg = Reg::open(&path, false).ok()?;
    if !reg.label("Dll")?.eq_ignore_ascii_case("wintrust.dll") {
        return None;
    }
    let symbol = reg.label("FuncName")?;
    REGISTRATIONS.iter().find_map(|&(id, _)| {
        let codec = Key::Number(id).provider(encoding)?;
        let wanted = if group == ENCODE {
            codec.encode_name
        } else {
            codec.decode_name
        };
        (symbol == wanted).then_some(codec)
    })
}

pub(super) unsafe fn value(
    encoding: u32,
    group: LPCSTR,
    key: &Key,
    field: LPCWSTR,
    ty: *mut u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    let result = (|| {
        let path = subkey(encoding, &string(group)?, &key_name(key)?)?;
        Reg::open(&path, false)?.value(&wide(field)?)
    })();
    match result {
        Err(e) => crypt_error(e),
        Ok((kind, data)) => {
            if !ty.is_null() {
                ty.write_unaligned(kind);
            }
            write_bytes(&data, output, size)
        }
    }
}

pub(in crate::misc::crypt32) struct Info {
    pub oid: String,
    pub group: u32,
    pub before: bool,
    pub name: String,
    pub algid: u32,
    pub cng: String,
    pub extra_alg: String,
    pub extra: Vec<u8>,
}

// The first lookup snapshots registered records for the lifetime of the
// DLL. Removing registrations cannot invalidate an outstanding OID_INFO.
pub(in crate::misc::crypt32) fn info_snapshot() -> Vec<Info> {
    let _guard = UPDATE.lock().unwrap();
    let path = format!(r"{ROOT}\EncodingType 0\{INFO}");
    let Ok(children) = Reg::open(&path, false).and_then(|reg| reg.names(false)) else {
        return Vec::new();
    };
    let mut budget = 16usize << 20;
    children
        .into_iter()
        .filter_map(|name| {
            let (oid, group) = name.rsplit_once('!')?;
            let group = group.parse().ok()?;
            if group == 0 || !component(oid) {
                return None;
            }
            let reg = Reg::open(&subkey(0, INFO, &name).ok()?, false).ok()?;
            let extra = reg
                .value("ExtraInfo")
                .ok()
                .filter(|(kind, _)| *kind == 3)
                .map(|(_, data)| data)
                .unwrap_or_default();
            let name = reg.label("Name").unwrap_or_default();
            let cng = reg.label("CNGAlgid").unwrap_or_default();
            let extra_alg = reg.label("CNGExtraAlgid").unwrap_or_default();
            budget = budget.checked_sub(extra.len() + name.len() + cng.len() + extra_alg.len())?;
            Some(Info {
                oid: oid.to_owned(),
                group,
                before: reg.dword("Flags").unwrap_or(0) & 1 != 0,
                name,
                algid: reg.dword("Algid").unwrap_or(0),
                cng,
                extra_alg,
                extra,
            })
        })
        .collect()
}

fn children(path: &str) -> Result<Vec<String>, u32> {
    match Reg::open(path, false) {
        Ok(reg) => reg.names(false),
        Err(err::ERROR_FILE_NOT_FOUND) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

pub(super) unsafe fn enumerate(
    encoding: u32,
    name: Option<&[u8]>,
    key: Option<&Key>,
    arg: *mut c_void,
    callback: usize,
) -> Result<BOOL, u32> {
    let filter = key.map(key_name).transpose()?;
    let mut remaining = 16usize << 20;
    for encoding_name in children(ROOT)? {
        let lower = encoding_name.to_ascii_lowercase();
        let Some(enc) = lower
            .strip_prefix("encodingtype ")
            .and_then(|s| s.parse::<u16>().ok())
        else {
            continue;
        };
        if encoding != u32::MAX && encoding as u16 != enc {
            continue;
        }
        let root = format!(r"{ROOT}\{encoding_name}");
        for group in children(&root)? {
            if !component(&group) || name.is_some_and(|n| !group.as_bytes().eq_ignore_ascii_case(n))
            {
                continue;
            }
            for oid in children(&format!(r"{root}\{group}"))? {
                if !component(&oid)
                    || filter
                        .as_ref()
                        .is_some_and(|f| !oid.eq_ignore_ascii_case(f))
                {
                    continue;
                }
                let reg = Reg::open(&subkey(enc.into(), &group, &oid)?, false)?;
                let names = reg.names(true)?;
                // Removing the final default leaves a valid empty MULTI_SZ.
                // Keep it queryable without advertising a provider callback.
                if names.is_empty()
                    || (oid.eq_ignore_ascii_case("default")
                        && reg.value("Dll").is_ok_and(|(kind, data)| {
                            kind == 7 && data.iter().all(|&byte| byte == 0)
                        }))
                {
                    continue;
                }
                let mut kinds = Vec::new();
                let mut values = Vec::new();
                for field in &names {
                    let (kind, data) = reg.value(field)?;
                    remaining = remaining
                        .checked_sub(data.len() + field.len() + 1)
                        .ok_or(err::ERROR_MORE_DATA)?;
                    kinds.push(kind);
                    values.push(data);
                }
                drop(reg);
                let names: Vec<_> = names.iter().map(|s| to_wide_z(s)).collect();
                let names: Vec<_> = names.iter().map(|s| s.as_ptr()).collect();
                let pointers: Vec<_> = values.iter().map(|v| v.as_ptr()).collect();
                let sizes: Vec<_> = values.iter().map(|v| v.len() as u32).collect();
                let group_z = std::ffi::CString::new(group.as_bytes()).map_err(|_| INVALID)?;
                let oid_z = std::ffi::CString::new(oid).map_err(|_| INVALID)?;
                let Some(result) = crate::call_guest9(
                    callback,
                    [
                        enc as u64,
                        group_z.as_ptr() as u64,
                        oid_z.as_ptr() as u64,
                        kinds.len() as u64,
                        kinds.as_ptr() as u64,
                        names.as_ptr() as u64,
                        pointers.as_ptr() as u64,
                        sizes.as_ptr() as u64,
                        arg as u64,
                    ],
                ) else {
                    return Err(err::ERROR_NOT_SUPPORTED);
                };
                if result as i32 == FALSE {
                    return Ok(FALSE);
                }
            }
        }
    }
    Ok(TRUE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn typed_oid_registration_keeps_metadata_separate_from_native_addresses() {
        unsafe {
            let name = c"CryptDllEncodeObject".as_ptr().cast();
            let key = c"1.2.3.4.97430.1".as_ptr().cast();
            let dll = to_wide_z("wintrust.dll");
            let decode = c"WVTAsn1SpcPeImageDataDecode".as_ptr().cast();
            let encode = c"WVTAsn1SpcPeImageDataEncode".as_ptr().cast();
            assert_eq!(
                CryptRegisterOIDFunction(1, name, key, dll.as_ptr(), decode),
                TRUE
            );
            let key_data = Key::read(key).unwrap();
            assert!(provider(ENCODE, 1, &key_data).is_none());
            assert_eq!(
                CryptRegisterOIDFunction(1, name, key, dll.as_ptr(), encode),
                TRUE
            );
            assert_eq!(
                provider(ENCODE, 1, &key_data).unwrap().encode_name,
                "WVTAsn1SpcPeImageDataEncode"
            );
            let field = to_wide_z("Version");
            let input = [9, 8, 7, 6];
            assert_eq!(
                CryptSetOIDFunctionValue(1, name, key, field.as_ptr(), 4, input.as_ptr(), 4),
                TRUE
            );
            let mut kind = 0;
            let mut size = 2;
            let mut output = [0xa5; 4];
            assert_eq!(
                value(
                    1,
                    name,
                    &key_data,
                    field.as_ptr(),
                    &mut kind,
                    output.as_mut_ptr(),
                    &mut size
                ),
                FALSE
            );
            assert_eq!((kind, size, output), (4, 4, [0xa5; 4]));
            assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
            assert_eq!(
                value(
                    1,
                    name,
                    &key_data,
                    field.as_ptr(),
                    &mut kind,
                    output.as_mut_ptr(),
                    &mut size
                ),
                TRUE
            );
            assert_eq!(output, input);
            assert_eq!(CryptUnregisterOIDFunction(1, name, key), TRUE);
            assert!(provider(ENCODE, 1, &key_data).is_none());
            assert_eq!(CryptUnregisterOIDFunction(1, name, key), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(
                CryptRegisterOIDFunction(1, name, null(), dll.as_ptr(), encode),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(
                CryptRegisterOIDFunction(1, name, 2004usize as LPCSTR, dll.as_ptr(), decode),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
        }
    }

    #[test]
    fn registered_defaults_order_duplicates_and_legacy_info() {
        unsafe {
            let name = c"LocalCodecOrder".as_ptr().cast();
            let a = to_wide_z("a.dll");
            let b = to_wide_z("b.dll");
            assert_eq!(
                CryptRegisterDefaultOIDFunction(0, name, u32::MAX, b.as_ptr()),
                TRUE
            );
            assert_eq!(
                CryptRegisterDefaultOIDFunction(0, name, 0, a.as_ptr()),
                TRUE
            );
            assert_eq!(
                CryptRegisterDefaultOIDFunction(0, name, 1, to_wide_z("B.DLL").as_ptr()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_EXISTS);
            assert_eq!(
                defaults::registered(b"localcodecorder", 0).unwrap(),
                to_wide_z("a.dll\0b.dll\0")
            );
            assert_eq!(CryptUnregisterDefaultOIDFunction(0, name, b.as_ptr()), TRUE);
            assert_eq!(CryptUnregisterDefaultOIDFunction(0, name, a.as_ptr()), TRUE);
            assert_eq!(defaults::registered(b"localcodecorder", 0).unwrap(), [0]);

            let mut info = std::mem::zeroed::<CryptOidInfo>();
            info.cb_size = 48;
            info.psz_oid = c"1.2.3.4.97430.2".as_ptr().cast();
            info.dw_group_id = 7;
            info.pwsz_name = a.as_ptr();
            info.pwsz_cng_algid = 1usize as LPCWSTR; // ignored in legacy form
            let mut bytes = [0u8; 49];
            std::ptr::copy_nonoverlapping(
                std::ptr::addr_of!(info).cast::<u8>(),
                bytes.as_mut_ptr().add(1),
                48,
            );
            let input = bytes.as_ptr().add(1).cast();
            assert_eq!(CryptRegisterOIDInfo(input, 1), TRUE);
            assert!(info_snapshot().iter().any(|i| i.oid == "1.2.3.4.97430.2"
                && i.group == 7
                && i.before
                && i.name == "a.dll"
                && i.cng.is_empty()));
            assert_eq!(CryptUnregisterOIDInfo(input), TRUE);
            assert_eq!(CryptUnregisterOIDInfo(input), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }
}
