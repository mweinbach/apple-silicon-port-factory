//! In-memory NetAPI buffer packing, LAN Manager name validation, double-NUL
//! list traversal, status translation, local timezone offset, config path
//! formatting, and NetBIOS name canonicalization helpers.
//! References: [MS-SRVS] 3.1.1.9 & 3.1.4.33, MinGW-w64 lib32/{netutils,netapi32}.def,
//! Wine 12.0-rc2 include/{lmcons,lmerr,nb30}.h, and ReactOS dll/win32/netapi32/misc.c.

use super::*;
use crate::misc::mswsock::storage::{readable, string, writable};
use crate::types::NTSTATUS;
use std::ptr::null_mut;

const NAMETYPE_USER: DWORD = 1;
const NAMETYPE_GROUP: DWORD = 3;
const NAMETYPE_SHARE: DWORD = 9;

const NERR_USER_IN_GROUP: DWORD = NERR_BASE + 136;
const NERR_USER_NOT_IN_GROUP: DWORD = NERR_BASE + 137;
const NERR_LAST_ADMIN: DWORD = NERR_BASE + 152;
const ERROR_MEMBER_NOT_IN_ALIAS: DWORD = 1377;
const ERROR_MEMBER_IN_ALIAS: DWORD = 1378;
const ERROR_MR_MID_NOT_FOUND: DWORD = 317;

const NETBIOS_NAME_LEN: usize = 16;

// ---------------------------------------------------------------------------
// Name validation helpers (netutils.dll)
// ---------------------------------------------------------------------------

unsafe fn valid_lm_name(name: LPCWSTR, kind: DWORD) -> BOOL {
    if name.is_null() || readable(name, 1).is_err() {
        return 0;
    }
    BOOL::from(checked_name(name, kind).is_ok())
}

pub unsafe extern "win64" fn NetpIsComputerNameValid(computer: LPCWSTR) -> BOOL {
    valid_lm_name(computer, NAMETYPE_COMPUTER)
}

pub unsafe extern "win64" fn NetpIsDomainNameValid(domain: LPCWSTR) -> BOOL {
    valid_lm_name(domain, NAMETYPE_DOMAIN)
}

pub unsafe extern "win64" fn NetpIsGroupNameValid(group: LPCWSTR) -> BOOL {
    valid_lm_name(group, NAMETYPE_GROUP)
}

pub unsafe extern "win64" fn NetpIsShareNameValid(share: LPCWSTR) -> BOOL {
    valid_lm_name(share, NAMETYPE_SHARE)
}

pub unsafe extern "win64" fn NetpIsUserNameValid(user: LPCWSTR) -> BOOL {
    valid_lm_name(user, NAMETYPE_USER)
}

/// Validates a UNC remote resource name (`\\computer\share[\...]`).
pub unsafe extern "win64" fn NetpIsRemoteNameValid(remote: LPCWSTR) -> BOOL {
    if remote.is_null() || readable(remote, 1).is_err() {
        return 0;
    }
    if paths::path_type(remote, 0) != Ok(paths::UNC) {
        return 0;
    }
    let units = crate::strings::read_wide_units_z(remote, 261);
    let Some(rest) = units.strip_prefix(&[b'\\' as u16, b'\\' as u16]) else {
        return 0;
    };
    let mut parts = rest.split(|&u| u == b'\\' as u16);
    let (Some(host), Some(share)) = (parts.next(), parts.next()) else {
        return 0;
    };
    let mut host_z = host.to_vec();
    host_z.push(0);
    let mut share_z = share.to_vec();
    share_z.push(0);
    BOOL::from(
        checked_name(host_z.as_ptr(), NAMETYPE_COMPUTER).is_ok()
            && checked_name(share_z.as_ptr(), NAMETYPE_SHARE).is_ok(),
    )
}

// ---------------------------------------------------------------------------
// Double-NUL list traversal (netutils.dll / netapi32.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetpwListTraverse(
    reserved: LPCWSTR,
    list: *mut LPWSTR,
    flags: DWORD,
) -> LPWSTR {
    if !reserved.is_null() || flags != 0 || writable(list, 1).is_err() {
        return null_mut();
    }
    let cur = list.read_unaligned();
    if cur.is_null() || readable(cur, 1).is_err() {
        return null_mut();
    }
    if cur.read_unaligned() == 0 {
        return null_mut();
    }
    let mut len = 0usize;
    while len < DEFAULT_MAX_STR_LEN {
        if readable(cur.add(len), 1).is_err() {
            return null_mut();
        }
        if cur.add(len).read_unaligned() == 0 {
            list.write_unaligned(cur.add(len + 1));
            return cur;
        }
        len += 1;
    }
    null_mut()
}

// ---------------------------------------------------------------------------
// In-memory trailing-buffer string packers (netapi32.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetpCopyStringToBuffer(
    src: LPCWSTR,
    character_count: DWORD,
    fixed_data_end: *const u8,
    end_of_variable_data: *mut LPWSTR,
    variable_data_pointer: *mut LPWSTR,
) -> BOOL {
    if fixed_data_end.is_null()
        || writable(end_of_variable_data, 1).is_err()
        || writable(variable_data_pointer, 1).is_err()
    {
        return 0;
    }
    let end = end_of_variable_data.read_unaligned();
    if end.is_null() {
        variable_data_pointer.write_unaligned(null_mut());
        return 0;
    }
    let chars = if src.is_null() {
        0usize
    } else {
        character_count as usize
    };
    if chars > 0 && readable(src, character_count).is_err() {
        variable_data_pointer.write_unaligned(null_mut());
        return 0;
    }
    let Some(units) = chars.checked_add(1) else {
        variable_data_pointer.write_unaligned(null_mut());
        return 0;
    };
    let Some(bytes) = units.checked_mul(2) else {
        variable_data_pointer.write_unaligned(null_mut());
        return 0;
    };
    let end_addr = end as usize;
    let fixed_addr = fixed_data_end as usize;
    if end_addr < fixed_addr || end_addr - fixed_addr < bytes {
        variable_data_pointer.write_unaligned(null_mut());
        return 0;
    }
    let dest = (end_addr - bytes) as LPWSTR;
    if writable(dest, units).is_err() {
        variable_data_pointer.write_unaligned(null_mut());
        return 0;
    }
    if chars > 0 {
        std::ptr::copy(src.cast::<u8>(), dest.cast::<u8>(), chars * 2);
    }
    dest.add(chars).write_unaligned(0);
    end_of_variable_data.write_unaligned(dest);
    variable_data_pointer.write_unaligned(dest);
    1
}

/// Legacy NetAPI32 export (NT logonp.h, VOID/LPWSTR/DWORD/PCHAR*).
/// Treat the limit as a byte budget including alignment and the terminator.
/// Stage the complete field before modifying either output on a short buffer.
pub unsafe extern "win64" fn NetpLogonPutUnicodeString(
    source: LPCWSTR,
    max_bytes: DWORD,
    cursor: *mut *mut u8,
) {
    if readable(cursor, 1).is_err() || writable(cursor, 1).is_err() {
        return;
    }
    let dest = cursor.read_unaligned();
    let pad = dest as usize & 1;
    let units = (max_bytes as usize).saturating_sub(pad) / 2;
    if dest.is_null() || units == 0 {
        return;
    }
    let bytes = if source.is_null() {
        Vec::new()
    } else {
        // Keep raw UTF-16 code units. A single string must fit the NT
        // counted-string length even when the enclosing buffer is larger.
        let Ok(bytes) = crate::kernel32::memory::read_terminated_bytes::<2>(
            source as usize, units.min(32768),
        ) else { return };
        bytes
    };
    let len = pad + bytes.len() + 2;
    let Some(end) = (dest as usize).checked_add(len) else { return };
    if ((cursor as usize) < end && (cursor as usize).saturating_add(size_of::<usize>()) > dest as usize)
        || writable(dest, len).is_err()
    {
        return;
    }
    dest.write_bytes(0, pad);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dest.add(pad), bytes.len());
    dest.add(len - 2).cast::<u16>().write_unaligned(0);
    cursor.write_unaligned(dest.add(len));
}

pub unsafe extern "win64" fn NetpPackString(
    string_ptr: *mut LPWSTR,
    fixed_data_end: *const u8,
    end_of_variable_data: *mut LPWSTR,
) -> BOOL {
    if fixed_data_end.is_null()
        || writable(string_ptr, 1).is_err()
        || writable(end_of_variable_data, 1).is_err()
    {
        return 0;
    }
    let src = string_ptr.read_unaligned();
    if src.is_null() {
        return 1;
    }
    let mut len = 0usize;
    loop {
        if len >= DEFAULT_MAX_STR_LEN || readable(src.add(len), 1).is_err() {
            string_ptr.write_unaligned(null_mut());
            return 0;
        }
        if src.add(len).read_unaligned() == 0 {
            break;
        }
        len += 1;
    }
    NetpCopyStringToBuffer(
        src,
        len as DWORD,
        fixed_data_end,
        end_of_variable_data,
        string_ptr,
    )
}

// ---------------------------------------------------------------------------
// NTSTATUS <-> NET_API_STATUS translation (netapi32.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetpNtStatusToApiStatus(status: NTSTATUS) -> DWORD {
    match status as u32 {
        0x0000_0000 => NERR_SUCCESS,
        0x0000_0105 => ERROR_MORE_DATA,           // STATUS_MORE_ENTRIES
        0xC000_0023 => NERR_BUF_TOO_SMALL,        // STATUS_BUFFER_TOO_SMALL
        0xC000_0063 => NERR_USER_EXISTS,          // STATUS_USER_EXISTS
        0xC000_0064 => NERR_USER_NOT_FOUND,       // STATUS_NO_SUCH_USER
        0xC000_0065 => NERR_GROUP_EXISTS,         // STATUS_GROUP_EXISTS
        0xC000_0066 => NERR_GROUP_NOT_FOUND,      // STATUS_NO_SUCH_GROUP
        0xC000_0067 => NERR_USER_IN_GROUP,        // STATUS_MEMBER_IN_GROUP
        0xC000_0068 => NERR_USER_NOT_IN_GROUP,    // STATUS_MEMBER_NOT_IN_GROUP
        0xC000_0069 => NERR_LAST_ADMIN,           // STATUS_LAST_ADMIN
        0xC000_006A => ERROR_INVALID_PASSWORD,    // STATUS_WRONG_PASSWORD
        0xC000_006B | 0xC000_006C => NERR_PASSWORD_TOO_SHORT, // STATUS_ILL_FORMED_PASSWORD / STATUS_PASSWORD_RESTRICTION
        0xC000_00DF => ERROR_NO_SUCH_DOMAIN,      // STATUS_NO_SUCH_DOMAIN
        0xC000_0122 => NERR_INVALID_COMPUTER,     // STATUS_INVALID_COMPUTER_NAME
        0xC000_0151 => ERROR_ALIAS_EXISTS,        // STATUS_ALIAS_EXISTS
        0xC000_0152 => ERROR_NO_SUCH_ALIAS,       // STATUS_NO_SUCH_ALIAS
        0xC000_0153 => ERROR_MEMBER_IN_ALIAS,     // STATUS_MEMBER_IN_ALIAS
        0xC000_0154 => ERROR_MEMBER_NOT_IN_ALIAS, // STATUS_MEMBER_NOT_IN_ALIAS
        0xC000_015D => ERROR_NO_LOGON_SERVERS,    // STATUS_NO_LOGON_SERVERS
        raw => {
            let dos = crate::ntdll::RtlNtStatusToDosErrorNoTeb(status);
            if dos == ERROR_MR_MID_NOT_FOUND && raw != 0xC000_013D {
                NERR_INTERNAL_ERROR
            } else {
                dos
            }
        }
    }
}

pub unsafe extern "win64" fn NetpApiStatusToNtStatus(api_status: DWORD) -> NTSTATUS {
    let raw: u32 = match api_status {
        NERR_SUCCESS => 0x0000_0000,                   // STATUS_SUCCESS
        ERROR_FILE_NOT_FOUND => 0xC000_000F,           // STATUS_NO_SUCH_FILE
        ERROR_PATH_NOT_FOUND => 0xC000_003A,           // STATUS_OBJECT_PATH_NOT_FOUND
        ERROR_ACCESS_DENIED => 0xC000_0022,            // STATUS_ACCESS_DENIED
        ERROR_INVALID_HANDLE => 0xC000_0008,           // STATUS_INVALID_HANDLE
        ERROR_NOT_ENOUGH_MEMORY | ERROR_OUTOFMEMORY => 0xC000_0017, // STATUS_NO_MEMORY
        ERROR_SHARING_VIOLATION => 0xC000_0043,        // STATUS_SHARING_VIOLATION
        ERROR_NOT_SUPPORTED => 0xC000_00BB,            // STATUS_NOT_SUPPORTED
        ERROR_BAD_NETPATH => 0xC000_00BE,              // STATUS_BAD_NETWORK_PATH
        ERROR_BAD_NET_NAME => 0xC000_00CC,             // STATUS_BAD_NETWORK_NAME
        ERROR_INVALID_PASSWORD => 0xC000_006A,         // STATUS_WRONG_PASSWORD
        ERROR_INVALID_PARAMETER => 0xC000_000D,        // STATUS_INVALID_PARAMETER
        ERROR_INSUFFICIENT_BUFFER => 0xC000_0023,      // STATUS_BUFFER_TOO_SMALL
        ERROR_INVALID_NAME => 0xC000_0033,             // STATUS_OBJECT_NAME_INVALID
        ERROR_INVALID_LEVEL => 0xC000_0003,            // STATUS_INVALID_INFO_CLASS
        ERROR_ALREADY_EXISTS => 0xC000_0035,           // STATUS_OBJECT_NAME_COLLISION
        ERROR_MORE_DATA => 0x0000_0105,                // STATUS_MORE_ENTRIES
        ERROR_NO_MORE_ITEMS => 0x8000_001A,            // STATUS_NO_MORE_ENTRIES
        ERROR_NO_LOGON_SERVERS => 0xC000_015D,         // STATUS_NO_LOGON_SERVERS
        ERROR_PASSWORD_RESTRICTION => 0xC000_006C,     // STATUS_PASSWORD_RESTRICTION
        ERROR_NO_SUCH_DOMAIN => 0xC000_00DF,           // STATUS_NO_SUCH_DOMAIN
        ERROR_NO_SUCH_ALIAS => 0xC000_0152,            // STATUS_NO_SUCH_ALIAS
        ERROR_MEMBER_NOT_IN_ALIAS => 0xC000_0154,      // STATUS_MEMBER_NOT_IN_ALIAS
        ERROR_MEMBER_IN_ALIAS => 0xC000_0153,          // STATUS_MEMBER_IN_ALIAS
        ERROR_ALIAS_EXISTS => 0xC000_0151,             // STATUS_ALIAS_EXISTS
        NERR_BUF_TOO_SMALL => 0xC000_0023,             // STATUS_BUFFER_TOO_SMALL
        NERR_GROUP_NOT_FOUND => 0xC000_0066,           // STATUS_NO_SUCH_GROUP
        NERR_USER_NOT_FOUND => 0xC000_0064,            // STATUS_NO_SUCH_USER
        NERR_GROUP_EXISTS => 0xC000_0065,              // STATUS_GROUP_EXISTS
        NERR_USER_EXISTS => 0xC000_0063,               // STATUS_USER_EXISTS
        NERR_USER_IN_GROUP => 0xC000_0067,             // STATUS_MEMBER_IN_GROUP
        NERR_USER_NOT_IN_GROUP => 0xC000_0068,         // STATUS_MEMBER_NOT_IN_GROUP
        NERR_PASSWORD_TOO_SHORT => 0xC000_006C,        // STATUS_PASSWORD_RESTRICTION
        NERR_LAST_ADMIN => 0xC000_0069,                // STATUS_LAST_ADMIN
        NERR_INVALID_COMPUTER => 0xC000_0122,          // STATUS_INVALID_COMPUTER_NAME
        _ => 0xC000_0001,                              // STATUS_UNSUCCESSFUL
    };
    raw as NTSTATUS
}

// ---------------------------------------------------------------------------
// Local timezone offset, domain name, config path & NetBIOS name helpers
// ---------------------------------------------------------------------------

/// Returns the local timezone bias in seconds west of UTC (positive west,
/// negative east), matching `NetRemoteTOD`'s `tod_timezone * 60`.
pub unsafe extern "win64" fn NetpLocalTimeZoneOffset() -> LONG {
    let mut tzi = [0u8; 172];
    let state = crate::kernel32::time::GetTimeZoneInformation(tzi.as_mut_ptr());
    let bias = tzi.as_ptr().cast::<i32>().read_unaligned();
    let minutes = match state {
        1 => bias.saturating_add(tzi.as_ptr().add(84).cast::<i32>().read_unaligned()),
        2 => bias.saturating_add(tzi.as_ptr().add(168).cast::<i32>().read_unaligned()),
        0 => bias,
        _ => return 0,
    };
    minutes.saturating_mul(60)
}

pub unsafe extern "win64" fn NetpGetDomainName(domain_name_ptr: *mut LPWSTR) -> DWORD {
    if writable(domain_name_ptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    domain_name_ptr.write_unaligned(null_mut());
    allocate_name(&workgroup(), domain_name_ptr)
}

pub unsafe extern "win64" fn NetpAllocConfigName(
    database_name: LPCWSTR,
    service_name: LPCWSTR,
    area_under_service_name: LPCWSTR,
    full_config_name: *mut LPWSTR,
) -> DWORD {
    if writable(full_config_name, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    full_config_name.write_unaligned(null_mut());
    if service_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(service) = string(service_name.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if service.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    if !database_name.is_null() {
        let Ok(db) = string(database_name.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if !db.is_empty() && !db.eq_ignore_ascii_case("ServicesActive") {
            return ERROR_INVALID_PARAMETER;
        }
    }
    let area = if area_under_service_name.is_null() {
        Some("Parameters".to_string())
    } else {
        let Ok(a) = string(area_under_service_name.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if a.is_empty() {
            None
        } else {
            Some(a)
        }
    };
    let path = match area {
        Some(sub) => format!(r"System\CurrentControlSet\Services\{service}\{sub}"),
        None => format!(r"System\CurrentControlSet\Services\{service}"),
    };
    allocate_name(&path, full_config_name)
}

pub unsafe extern "win64" fn NetpStringToNetBiosName(
    netbios_name: *mut u8,
    src: LPCWSTR,
    canonicalize_type: DWORD,
    suffix: DWORD,
) -> DWORD {
    if writable(netbios_name, NETBIOS_NAME_LEN).is_err() || src.is_null() || suffix > 0xFF {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(text) = string(src.cast(), true) else {
        return ERROR_INVALID_NAME;
    };
    let wide = crate::strings::to_wide_z(&text);
    let units = match checked_name(wide.as_ptr(), canonicalize_type) {
        Ok(u) => u,
        Err(e) => return e,
    };
    if units.len() > NETBIOS_NAME_LEN - 1 {
        return ERROR_INVALID_NAME;
    }
    let mut out = [b' '; NETBIOS_NAME_LEN];
    for (i, &u) in units.iter().enumerate() {
        let up = crate::strings::wupper(u);
        if up > 0x7F {
            return ERROR_NOT_SUPPORTED;
        }
        out[i] = up as u8;
    }
    out[NETBIOS_NAME_LEN - 1] = suffix as u8;
    std::ptr::copy_nonoverlapping(out.as_ptr(), netbios_name, NETBIOS_NAME_LEN);
    NERR_SUCCESS
}

/// NT Messenger's in-memory SMB1 shape check (OpenNT public/internal/ds/inc/msgrutil.h,
/// ds/netapi/netlib/msgrutil.c). This uses the caller's frame length as the limit,
/// not the embedded ByteCount. There is no connection or I/O involved.
pub unsafe extern "win64" fn NetpSmbCheck(
    buffer: *const u8,
    size: u16,
    command: u8,
    words: i32,
    fields: *const u8,
) -> i32 {
    if size < 32 || readable(buffer, size.into()).is_err() {
        return 2;
    }
    let frame = std::slice::from_raw_parts(buffer, size as usize);
    if frame[0] != 0xff {
        return 3;
    }
    if &frame[1..4] != b"SMB" {
        return 4;
    }
    if frame[4] != command {
        return 5;
    }
    if frame.get(32) != Some(&(words as u8)) {
        return 6;
    }
    let Some(mut data) = frame.get(35 + usize::from(words as u8) * 2..) else {
        return 7;
    };
    // Every valid descriptor consumes at least one byte. Bound both walks,
    // including the last NUL, even when the supplied vector is malformed.
    for i in 0..=data.len() {
        let field = fields.wrapping_add(i);
        if readable(field, 1).is_err() {
            return 12;
        }
        let desc = field.read();
        if desc == 0 {
            return i32::from(!data.is_empty());
        }
        let Some((&tag, payload)) = data.split_first() else {
            return 12;
        };
        let consumed = match desc {
            b'b' => {
                if !matches!(tag, 1 | 5) {
                    return 8;
                }
                let [lo, hi, ..] = payload else { return 12 };
                2 + usize::from(u16::from_le_bytes([*lo, *hi]))
            }
            b'd' | b'p' | b's' => {
                let expected = match desc { b'd' => 2, b'p' => 3, _ => 4 };
                if tag != expected {
                    return 7 + i32::from(expected);
                }
                let Some(end) = payload.iter().position(|&b| b == 0) else { return 12 };
                end + 1
            }
            _ => return 12,
        };
        let Some(rest) = payload.get(consumed..) else { return 12 };
        data = rest;
    }
    12
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    #[test]
    fn logon_unicode_fields_charge_alignment_and_terminator() {
        unsafe {
            let mut words = [0xa5a5u16; 6];
            let start = words.as_mut_ptr().cast::<u8>().add(1);
            let mut cursor = start;
            let text = [0xd83du16, 0xde03, 0];
            NetpLogonPutUnicodeString(text.as_ptr(), 6, &mut cursor);
            assert_eq!(cursor, start);
            assert_eq!(words, [0xa5a5; 6]);
            NetpLogonPutUnicodeString(text.as_ptr(), 7, &mut cursor);
            assert_eq!(cursor, start.add(7));
            NetpLogonPutUnicodeString(null(), 2, &mut cursor);
            assert_eq!(cursor, start.add(9));
            assert_eq!(words, [0xa5, 0xd83d, 0xde03, 0, 0, 0xa5a5]);
        }
    }

    #[test]
    fn messenger_validates_typed_fields_within_the_supplied_frame() {
        let mut raw = vec![0; 36];
        raw[1..6].copy_from_slice(b"\xffSMB\x72");
        raw.extend_from_slice(b"\x02a\0\x03b\0\x04c\0\x05\x02\x00hi");
        let check = |end, desc: &[u8]| unsafe {
            NetpSmbCheck(raw.as_ptr().add(1), end, 0x72, 0, desc.as_ptr())
        };
        assert_eq!(check(49, b"dpsb\0"), 0);
        assert_eq!(check(49, b"dps\0"), 1);
        assert_eq!(check(49, b"b\0"), 8);
        assert_eq!(check(49, b"p\0"), 10);
        assert_eq!(check(49, b"s\0"), 11);
        assert_eq!(check(34, b"\0"), 7);
        for end in 35..49 {
            assert_eq!(check(end, b"dpsb\0"), 12);
        }
        assert_eq!(unsafe { NetpSmbCheck(null(), 40, 0, 0, null()) }, 2);
    }

    #[test]
    fn name_validators_match_ms_srvs_rules() {
        unsafe {
            assert_eq!(NetpIsComputerNameValid(null()), 0);
            assert_eq!(NetpIsComputerNameValid(to_wide_z("").as_ptr()), 0);
            assert_eq!(NetpIsComputerNameValid(to_wide_z("WORKSTATION01").as_ptr()), 1);
            assert_eq!(NetpIsComputerNameValid(to_wide_z(" BAD").as_ptr()), 0);
            assert_eq!(NetpIsComputerNameValid(to_wide_z("BAD*HOST").as_ptr()), 0);
            assert_eq!(NetpIsComputerNameValid(to_wide_z(r"\\WORKSTATION01").as_ptr()), 0);

            assert_eq!(NetpIsDomainNameValid(to_wide_z("WORKGROUP").as_ptr()), 1);
            assert_eq!(NetpIsDomainNameValid(to_wide_z("TOO_LONG_DOMAIN_NAME").as_ptr()), 0);
            assert_eq!(NetpIsDomainNameValid(to_wide_z("BAD DOMAIN").as_ptr()), 0);

            assert_eq!(NetpIsGroupNameValid(to_wide_z("Developers").as_ptr()), 1);
            assert_eq!(NetpIsGroupNameValid(to_wide_z("bad/group").as_ptr()), 0);

            assert_eq!(NetpIsShareNameValid(to_wide_z("PublicShare").as_ptr()), 1);
            assert_eq!(NetpIsShareNameValid(to_wide_z("a:b").as_ptr()), 0);

            assert_eq!(NetpIsUserNameValid(to_wide_z("alice").as_ptr()), 1);
            assert_eq!(NetpIsUserNameValid(to_wide_z("...").as_ptr()), 0);

            assert_eq!(NetpIsRemoteNameValid(to_wide_z(r"\\host\share").as_ptr()), 1);
            assert_eq!(NetpIsRemoteNameValid(to_wide_z(r"\\host\share\dir").as_ptr()), 1);
            assert_eq!(NetpIsRemoteNameValid(to_wide_z(r"\\host").as_ptr()), 0);
            assert_eq!(NetpIsRemoteNameValid(to_wide_z(r"\\host\*").as_ptr()), 0);
            assert_eq!(NetpIsRemoteNameValid(to_wide_z(r"C:\local").as_ptr()), 0);
            assert_eq!(NetpIsRemoteNameValid(null()), 0);
        }
    }

    #[test]
    fn list_traverse_walks_double_nul_list_including_unaligned_cursor() {
        unsafe {
            let mut list: Vec<u16> = "alpha\0beta\0gamma\0\0".encode_utf16().collect();
            let mut raw_slot = [0xAAu8; 10];
            let cursor = raw_slot.as_mut_ptr().add(1).cast::<LPWSTR>();
            cursor.write_unaligned(list.as_mut_ptr());

            assert!(NetpwListTraverse(to_wide_z("bad").as_ptr(), cursor, 0).is_null());
            assert!(NetpwListTraverse(null(), cursor, 1).is_null());
            assert!(NetpwListTraverse(null(), null_mut(), 0).is_null());

            let a = NetpwListTraverse(null(), cursor, 0);
            assert_eq!(read_wide_z(a, 16), "alpha");
            let b = NetpwListTraverse(null(), cursor, 0);
            assert_eq!(read_wide_z(b, 16), "beta");
            let c = NetpwListTraverse(null(), cursor, 0);
            assert_eq!(read_wide_z(c, 16), "gamma");
            assert!(NetpwListTraverse(null(), cursor, 0).is_null());
            assert_eq!((raw_slot[0], raw_slot[9]), (0xAA, 0xAA));
        }
    }

    #[test]
    fn copy_and_pack_string_manage_bounds_and_unaligned_slots() {
        unsafe {
            let mut backing = [0x5Au8; 64];
            let fixed_end = backing.as_ptr().add(16);
            let mut end_slot = [0xCCu8; 10];
            let end_ptr = end_slot.as_mut_ptr().add(1).cast::<LPWSTR>();
            end_ptr.write_unaligned(backing.as_mut_ptr().add(64).cast::<u16>());

            let mut out_slot = [0xDDu8; 10];
            let out_ptr = out_slot.as_mut_ptr().add(1).cast::<LPWSTR>();

            let first = to_wide_z("hello");
            assert_eq!(
                NetpCopyStringToBuffer(first.as_ptr(), 5, fixed_end, end_ptr, out_ptr),
                1
            );
            let p1 = out_ptr.read_unaligned();
            assert_eq!(read_wide_z(p1, 16), "hello");
            assert_eq!(p1, end_ptr.read_unaligned());

            // Pack via NetpPackString
            let second = to_wide_z("world");
            out_ptr.write_unaligned(second.as_ptr().cast_mut());
            assert_eq!(NetpPackString(out_ptr, fixed_end, end_ptr), 1);
            let p2 = out_ptr.read_unaligned();
            assert_eq!(read_wide_z(p2, 16), "world");
            assert!(p2 < p1);

            // Null string in NetpPackString succeeds and stays null
            out_ptr.write_unaligned(null_mut());
            assert_eq!(NetpPackString(out_ptr, fixed_end, end_ptr), 1);
            assert!(out_ptr.read_unaligned().is_null());

            // Overflow fails without moving end_of_variable_data
            let saved_end = end_ptr.read_unaligned();
            let too_long = to_wide_z("0123456789abcdef0123456789");
            assert_eq!(
                NetpCopyStringToBuffer(too_long.as_ptr(), 26, fixed_end, end_ptr, out_ptr),
                0
            );
            assert!(out_ptr.read_unaligned().is_null());
            assert_eq!(end_ptr.read_unaligned(), saved_end);
            assert_eq!((end_slot[0], end_slot[9]), (0xCC, 0xCC));
            assert_eq!((out_slot[0], out_slot[9]), (0xDD, 0xDD));
        }
    }

    #[test]
    fn status_translation_round_trips_core_netapi_codes() {
        unsafe {
            assert_eq!(NetpNtStatusToApiStatus(0), NERR_SUCCESS);
            assert_eq!(NetpApiStatusToNtStatus(NERR_SUCCESS), 0);

            for (nt, api) in [
                (0x0000_0105u32, ERROR_MORE_DATA),
                (0xC000_0023, NERR_BUF_TOO_SMALL),
                (0xC000_0063, NERR_USER_EXISTS),
                (0xC000_0064, NERR_USER_NOT_FOUND),
                (0xC000_0065, NERR_GROUP_EXISTS),
                (0xC000_0066, NERR_GROUP_NOT_FOUND),
                (0xC000_006A, ERROR_INVALID_PASSWORD),
                (0xC000_0122, NERR_INVALID_COMPUTER),
                (0xC000_0151, ERROR_ALIAS_EXISTS),
                (0xC000_0152, ERROR_NO_SUCH_ALIAS),
            ] {
                assert_eq!(NetpNtStatusToApiStatus(nt as NTSTATUS), api);
                assert_eq!(NetpApiStatusToNtStatus(api), nt as NTSTATUS);
            }
            assert_eq!(NetpApiStatusToNtStatus(ERROR_ACCESS_DENIED), 0xC000_0022u32 as NTSTATUS);
            assert_eq!(NetpNtStatusToApiStatus(0xC000_0022u32 as NTSTATUS), ERROR_ACCESS_DENIED);
        }
    }

    #[test]
    fn timezone_domain_config_and_netbios_helpers_are_guest_local() {
        unsafe {
            let offset = NetpLocalTimeZoneOffset();
            assert!((-14 * 3600..=14 * 3600).contains(&offset));
            assert_eq!(offset % 60, 0);

            let mut dom_slot = [0xE1u8; 10];
            let dom_out = dom_slot.as_mut_ptr().add(1).cast::<LPWSTR>();
            assert_eq!(NetpGetDomainName(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(NetpGetDomainName(dom_out), NERR_SUCCESS);
            let dom_ptr = dom_out.read_unaligned();
            assert_eq!(read_wide_z(dom_ptr, 64), workgroup());
            assert_eq!(NetApiBufferFree(dom_ptr.cast()), NERR_SUCCESS);
            assert_eq!((dom_slot[0], dom_slot[9]), (0xE1, 0xE1));

            let mut cfg_ptr = null_mut();
            let svc = to_wide_z("LanmanServer");
            let area = to_wide_z("Shares");
            let empty = to_wide_z("");
            let active = to_wide_z("ServicesActive");
            let bad_db = to_wide_z("OtherDb");
            assert_eq!(NetpAllocConfigName(null(), null(), null(), &mut cfg_ptr), ERROR_INVALID_PARAMETER);
            assert_eq!(NetpAllocConfigName(bad_db.as_ptr(), svc.as_ptr(), null(), &mut cfg_ptr), ERROR_INVALID_PARAMETER);
            assert_eq!(NetpAllocConfigName(active.as_ptr(), svc.as_ptr(), null(), &mut cfg_ptr), NERR_SUCCESS);
            assert_eq!(read_wide_z(cfg_ptr, 128), r"System\CurrentControlSet\Services\LanmanServer\Parameters");
            assert_eq!(NetApiBufferFree(cfg_ptr.cast()), NERR_SUCCESS);
            assert_eq!(NetpAllocConfigName(null(), svc.as_ptr(), area.as_ptr(), &mut cfg_ptr), NERR_SUCCESS);
            assert_eq!(read_wide_z(cfg_ptr, 128), r"System\CurrentControlSet\Services\LanmanServer\Shares");
            assert_eq!(NetApiBufferFree(cfg_ptr.cast()), NERR_SUCCESS);
            assert_eq!(NetpAllocConfigName(null(), svc.as_ptr(), empty.as_ptr(), &mut cfg_ptr), NERR_SUCCESS);
            assert_eq!(read_wide_z(cfg_ptr, 128), r"System\CurrentControlSet\Services\LanmanServer");
            assert_eq!(NetApiBufferFree(cfg_ptr.cast()), NERR_SUCCESS);

            let mut nb = [0u8; 18];
            let nb_unaligned = nb.as_mut_ptr().add(1);
            assert_eq!(
                NetpStringToNetBiosName(nb_unaligned, to_wide_z("host01").as_ptr(), NAMETYPE_COMPUTER, 0x20),
                NERR_SUCCESS
            );
            assert_eq!(&nb[1..17], b"HOST01         \x20");
            assert_eq!((nb[0], nb[17]), (0, 0));
            assert_eq!(
                NetpStringToNetBiosName(nb_unaligned, to_wide_z("SIXTEEN_CHAR_HOST").as_ptr(), NAMETYPE_COMPUTER, 0x00),
                ERROR_INVALID_NAME
            );
            assert_eq!(
                NetpStringToNetBiosName(nb_unaligned, to_wide_z("host").as_ptr(), NAMETYPE_COMPUTER, 0x100),
                ERROR_INVALID_PARAMETER
            );
        }
    }
}
