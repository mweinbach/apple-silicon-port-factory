//! NT LAN Manager typed service parameters. ABI: OpenNT public/internal/ds/inc/config.h
//! and ds/netapi/netlib/{allocstr,confgetb,confgetd,confgeta}.c. Use the NT
//! four-argument open (netapi32.def @16), not the older three-argument variant.
use super::*;
use crate::handles::HandleTable;
use crate::kernel32::memory::read_terminated_bytes;
use std::sync::Arc;

struct Section {
    key: usize,
    read_only: bool,
}

impl Drop for Section {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.key as HANDLE);
        }
    }
}

// A concurrent close revokes the public handle, but a reader retains its
// registry key through both calls to RegQueryValueExW.
static SECTIONS: HandleTable<Arc<Section>> = HandleTable::new(0x4e43_0000_0001, 4);

pub unsafe extern "win64" fn NetpOpenConfigData(
    out: *mut HANDLE,
    server: LPCWSTR,
    section: LPCWSTR,
    read_only: BOOL,
) -> DWORD {
    if writable(out, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    let _teb = RestoreLastError::capture();
    if let Err(e) = local_request(server) {
        return e;
    }
    let Ok(name) = parse_component(section) else {
        return ERROR_INVALID_PARAMETER;
    };
    let path = config_reg_subkey(&name);
    let access = KEY_QUERY_VALUE | if read_only == 0 { KEY_SET_VALUE } else { 0 };
    let mut key = null_mut();
    match RegOpenKeyExW(
        HKEY_LOCAL_MACHINE as HANDLE,
        path.as_ptr(),
        0,
        access,
        &mut key,
    ) {
        ERROR_SUCCESS => {
            let id = SECTIONS.insert(Arc::new(Section {
                key: key as usize,
                read_only: read_only != 0,
            }));
            out.write_unaligned(id as HANDLE);
            ERROR_SUCCESS
        }
        ERROR_FILE_NOT_FOUND => NERR_CFG_COMP_NOT_FOUND,
        e => e,
    }
}

pub unsafe extern "win64" fn NetpCloseConfigData(handle: HANDLE) -> DWORD {
    let _teb = RestoreLastError::capture();
    if SECTIONS.remove(handle as usize).is_some() {
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

unsafe fn parameter(handle: HANDLE, key: LPCWSTR) -> Result<(u32, Vec<u8>), DWORD> {
    let _teb = RestoreLastError::capture();
    let section = SECTIONS
        .get_cloned(handle as usize)
        .ok_or(ERROR_INVALID_HANDLE)?;
    read_parameter(section.key as HANDLE, &parse_param_key(key)?)
}

unsafe fn number(
    handle: HANDLE,
    key: LPCWSTR,
    default: u32,
    out: *mut u32,
    boolean: bool,
) -> DWORD {
    if writable(out, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    out.write_unaligned(default);
    let value = match parameter(handle, key) {
        Err(NERR_CFG_PARAM_NOT_FOUND) => return ERROR_SUCCESS,
        Err(e) => return e,
        Ok((REG_DWORD, data)) if data.len() == 4 => u32::from_le_bytes(data.try_into().unwrap()),
        Ok((REG_SZ, data)) => {
            let Ok(s) = decode_utf16_z(&data) else {
                return ERROR_INVALID_DATA;
            };
            match s.to_ascii_lowercase().as_str() {
                "" => default,
                "yes" | "true" if boolean => 1,
                "no" | "false" if boolean => 0,
                _ if boolean => return ERROR_INVALID_DATA,
                text => {
                    let (digits, radix) = text.strip_prefix("0x").map_or((text, 10), |n| (n, 16));
                    if !digits.chars().all(|c| c.is_digit(radix)) {
                        return ERROR_INVALID_DATA;
                    }
                    let Ok(n) = u32::from_str_radix(digits, radix) else {
                        return ERROR_INVALID_DATA;
                    };
                    n
                }
            }
        }
        _ => return ERROR_INVALID_DATA,
    };
    out.write_unaligned(value);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NetpGetConfigDword(
    h: HANDLE,
    k: LPCWSTR,
    default: DWORD,
    out: *mut DWORD,
) -> DWORD {
    number(h, k, default, out, false)
}
pub unsafe extern "win64" fn NetpGetConfigBool(
    h: HANDLE,
    k: LPCWSTR,
    default: BOOL,
    out: *mut BOOL,
) -> DWORD {
    number(h, k, default as u32, out.cast(), true)
}

unsafe fn copy_bytes(data: &[u8], out: *mut LPVOID) -> DWORD {
    let Ok(len) = u32::try_from(data.len()) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut buffer = null_mut();
    let status = NetApiBufferAllocate(len, &mut buffer);
    if status == ERROR_SUCCESS {
        std::ptr::copy_nonoverlapping(data.as_ptr(), buffer.cast(), data.len());
        out.write_unaligned(buffer);
    }
    status
}

pub unsafe extern "win64" fn NetpGetConfigValue(h: HANDLE, k: LPCWSTR, out: *mut LPWSTR) -> DWORD {
    if writable(out, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    match parameter(h, k) {
        Ok((REG_SZ, data)) => match decode_utf16_z(&data) {
            Ok(s) => allocate_name(&s, out),
            Err(e) => e,
        },
        Ok((REG_EXPAND_SZ, _)) => ERROR_NOT_SUPPORTED,
        Ok(_) => ERROR_INVALID_DATA,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn NetpGetConfigTStrArray(
    h: HANDLE,
    k: LPCWSTR,
    out: *mut LPWSTR,
) -> DWORD {
    if writable(out, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    match parameter(h, k) {
        Ok((REG_MULTI_SZ, data))
            if data.len() % 2 == 0 && (data == [0, 0] || data.ends_with(&[0; 4])) =>
        {
            copy_bytes(&data, out.cast())
        }
        Ok(_) => ERROR_INVALID_DATA,
        Err(e) => e,
    }
}

unsafe fn set(h: HANDLE, k: LPCWSTR, ty: u32, data: &[u8]) -> DWORD {
    let _teb = RestoreLastError::capture();
    let Some(section) = SECTIONS.get_cloned(h as usize) else {
        return ERROR_INVALID_HANDLE;
    };
    if section.read_only {
        return ERROR_ACCESS_DENIED;
    }
    let Ok(name) = parse_param_key(k) else {
        return ERROR_INVALID_PARAMETER;
    };
    RegSetValueExW(
        section.key as HANDLE,
        to_wide_z(&name).as_ptr(),
        0,
        ty,
        data.as_ptr(),
        data.len() as DWORD,
    )
}

pub unsafe extern "win64" fn NetpSetConfigDword(h: HANDLE, k: LPCWSTR, value: DWORD) -> DWORD {
    set(h, k, REG_DWORD, &value.to_le_bytes())
}
pub unsafe extern "win64" fn NetpSetConfigBool(h: HANDLE, k: LPCWSTR, value: BOOL) -> DWORD {
    if !matches!(value, 0 | 1) {
        return ERROR_INVALID_PARAMETER;
    }
    set(h, k, REG_DWORD, &value.to_le_bytes())
}
pub unsafe extern "win64" fn NetpSetConfigTStrArray(
    h: HANDLE,
    k: LPCWSTR,
    value: LPCWSTR,
) -> DWORD {
    let mut data = Vec::new();
    loop {
        let remaining = DEFAULT_MAX_STR_LEN - data.len() / 2;
        let Ok(part) = read_terminated_bytes::<2>(
            value.cast::<u8>().wrapping_add(data.len()) as usize,
            remaining,
        ) else {
            return ERROR_INVALID_PARAMETER;
        };
        data.extend_from_slice(&part);
        data.extend_from_slice(&[0, 0]);
        if part.is_empty() {
            break;
        }
    }
    set(h, k, REG_MULTI_SZ, &data)
}

pub unsafe extern "win64" fn NetpAllocStrFromStr(source: LPCSTR) -> LPSTR {
    let Ok(mut data) = read_terminated_bytes::<1>(source as usize, DEFAULT_MAX_STR_LEN) else {
        return null_mut();
    };
    data.push(0);
    let mut dest = null_mut();
    copy_bytes(&data, &mut dest);
    dest.cast()
}

pub unsafe extern "win64" fn NetpAllocTStrFromString(source: *const u8, out: *mut LPWSTR) -> DWORD {
    if writable(out, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    // NT STRING.Length counts bytes, not characters, and excludes the terminator.
    let Ok(header) = read(source.cast::<[u8; 16]>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let len = u16::from_le_bytes([header[0], header[1]]);
    let max = u16::from_le_bytes([header[2], header[3]]);
    let address = usize::from_le_bytes(header[8..].try_into().unwrap());
    if len > max {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(data) = crate::misc::mswsock::storage::bytes(address as LPCSTR, len.into()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let wide: Vec<u8> = String::from_utf8_lossy(&data)
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    copy_bytes(&wide, out.cast())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_strings_handle_defaults_and_malformed_numbers() {
        unsafe {
            let section = to_wide_z("NetpTypedUnit");
            let key = to_wide_z("Mode");
            let mut h = null_mut();
            assert_eq!(
                NetpOpenConfigData(&mut h, null(), section.as_ptr(), 0),
                NERR_CFG_COMP_NOT_FOUND
            );
            for (text, status, expected) in [
                ("0xFF", 0, 255),
                ("12x", ERROR_INVALID_DATA, 41),
                ("", 0, 41),
            ] {
                let mut value = to_wide_z(text);
                let info = ConfigInfo0 {
                    cfgi0_key: key.as_ptr().cast_mut(),
                    cfgi0_data: value.as_mut_ptr(),
                };
                assert_eq!(
                    NetConfigSet(
                        null(),
                        null(),
                        section.as_ptr(),
                        0,
                        0,
                        (&raw const info).cast(),
                        0
                    ),
                    0
                );
                assert_eq!(NetpOpenConfigData(&mut h, null(), section.as_ptr(), 1), 0);
                let mut n = 0;
                assert_eq!(NetpGetConfigDword(h, key.as_ptr(), 41, &mut n), status);
                assert_eq!(n, expected);
                assert_eq!(NetpSetConfigDword(h, key.as_ptr(), 33), ERROR_ACCESS_DENIED);
                assert_eq!(NetpCloseConfigData(h), 0);
                assert_eq!(
                    NetpGetConfigDword(h, key.as_ptr(), 41, &mut n),
                    ERROR_INVALID_HANDLE
                );
            }
            assert_eq!(
                crate::advapi32::RegDeleteKeyW(
                    HKEY_LOCAL_MACHINE as HANDLE,
                    config_reg_subkey("NetpTypedUnit").as_ptr()
                ),
                0
            );
        }
    }
}
