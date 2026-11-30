// Ported from Wine 11.23 dlls/srvsvc/ (LGPL-2.1-or-later)
//! `srvsvc.dll`: Windows LanmanServer service DLL and server/share/session
//! management exports backed by `crate::misc::netapi32`.

use crate::misc::netapi32;
use crate::strings::{read_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{err::*, DWORD, LPCWSTR, LPVOID, LPWSTR};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_INVALID_LEVEL: DWORD = 124;

// ---------------------------------------------------------------------------
// Service entrypoint (Wine dlls/srvsvc/srvsvc.c)
// ---------------------------------------------------------------------------

/// `ServiceMain`: LanmanServer service entry point.
pub unsafe extern "win64" fn ServiceMain(_argc: DWORD, _argv: *mut LPWSTR) {
    log::debug!("srvsvc!ServiceMain invoked");
}

// ---------------------------------------------------------------------------
// Server / Share / Session APIs delegating to crate::misc::netapi32
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetShareEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    netapi32::NetShareEnum(
        servername,
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        resume_handle,
    )
}

pub unsafe extern "win64" fn NetShareEnumSticky(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    netapi32::NetShareEnum(
        servername,
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        resume_handle,
    )
}

pub unsafe extern "win64" fn NetShareGetInfo(
    servername: LPCWSTR,
    netname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    netapi32::NetShareGetInfo(servername, netname, level, bufptr)
}

pub unsafe extern "win64" fn NetShareAdd(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    netapi32::NetShareAdd(servername, level, buf, parm_err)
}

pub unsafe extern "win64" fn NetShareDel(
    servername: LPCWSTR,
    netname: LPCWSTR,
    reserved: DWORD,
) -> DWORD {
    netapi32::NetShareDel(servername, netname, reserved)
}

pub unsafe extern "win64" fn NetShareDelSticky(
    servername: LPCWSTR,
    netname: LPCWSTR,
    reserved: DWORD,
) -> DWORD {
    netapi32::NetShareDel(servername, netname, reserved)
}

pub unsafe extern "win64" fn NetShareCheck(
    servername: LPCWSTR,
    device: LPCWSTR,
    share_type: *mut DWORD,
) -> DWORD {
    if device.is_null() || share_type.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dev = read_wide_z(device, DEFAULT_MAX_STR_LEN);
    if dev.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    // Check whether any local share matches this device path (e.g. "C:\").
    let mut buf: *mut u8 = std::ptr::null_mut();
    let mut read: DWORD = 0;
    let mut total: DWORD = 0;
    let rc = netapi32::NetShareEnum(
        servername,
        2,
        &mut buf,
        netapi32::MAX_PREFERRED_LENGTH,
        &mut read,
        &mut total,
        std::ptr::null_mut(),
    );
    if rc != netapi32::NERR_SUCCESS {
        return rc;
    }
    let norm_dev = dev.trim_end_matches('\\');
    let mut found: Option<DWORD> = None;
    if !buf.is_null() {
        let base = buf as *const netapi32::ShareInfo2;
        for i in 0..(read as usize) {
            let item = std::ptr::read_unaligned(base.add(i));
            if !item.shi2_path.is_null() {
                let p = read_wide_z(item.shi2_path, DEFAULT_MAX_STR_LEN);
                if p.trim_end_matches('\\').eq_ignore_ascii_case(norm_dev) {
                    found = Some(item.shi2_type);
                    break;
                }
            }
        }
        netapi32::NetApiBufferFree(buf as LPVOID);
    }
    match found {
        Some(ty) => {
            std::ptr::write_unaligned(share_type, ty);
            netapi32::NERR_SUCCESS
        }
        None => netapi32::NERR_NET_NAME_NOT_FOUND,
    }
}

pub unsafe extern "win64" fn NetShareSetInfo(
    _servername: LPCWSTR,
    netname: LPCWSTR,
    _level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        std::ptr::write_unaligned(parm_err, 0);
    }
    if netname.is_null() || buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_ACCESS_DENIED
}

pub unsafe extern "win64" fn NetServerGetInfo(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    netapi32::NetServerGetInfo(servername, level, bufptr)
}

pub unsafe extern "win64" fn NetServerSetInfo(
    _servername: LPCWSTR,
    _level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        std::ptr::write_unaligned(parm_err, 0);
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_ACCESS_DENIED
}

/// `NetServerDiskEnum`: enumerates available local disk drives (`C:\0\0`).
pub unsafe extern "win64" fn NetServerDiskEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    _resume_handle: *mut DWORD,
) -> DWORD {
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    std::ptr::write_unaligned(entriesread, 0);
    std::ptr::write_unaligned(totalentries, 0);
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    // Validate server name via NetServerGetInfo(100).
    let mut probe: *mut u8 = std::ptr::null_mut();
    let rc = netapi32::NetServerGetInfo(servername, 100, &mut probe);
    if rc != netapi32::NERR_SUCCESS {
        return rc;
    }
    if !probe.is_null() {
        netapi32::NetApiBufferFree(probe as LPVOID);
    }
    // Format: 3 WCHARs per drive ("C:\0") + final terminating NUL.
    let data: [u16; 4] = [b'C' as u16, b':' as u16, 0, 0];
    let mut raw: LPVOID = std::ptr::null_mut();
    let st = netapi32::NetApiBufferAllocate((data.len() * 2) as DWORD, &mut raw);
    if st != netapi32::NERR_SUCCESS {
        return st;
    }
    let dst = raw as *mut u16;
    for (i, &u) in data.iter().enumerate() {
        std::ptr::write_unaligned(dst.add(i), u);
    }
    std::ptr::write_unaligned(bufptr, raw as *mut u8);
    std::ptr::write_unaligned(entriesread, 1);
    std::ptr::write_unaligned(totalentries, 1);
    netapi32::NERR_SUCCESS
}

pub unsafe extern "win64" fn NetSessionEnum(
    servername: LPCWSTR,
    unc_client_name: LPCWSTR,
    username: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    netapi32::NetSessionEnum(
        servername,
        unc_client_name,
        username,
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        resume_handle,
    )
}

pub unsafe extern "win64" fn NetSessionGetInfo(
    _servername: LPCWSTR,
    unc_client_name: LPCWSTR,
    username: LPCWSTR,
    _level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if unc_client_name.is_null() || username.is_null() || bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    netapi32::NERR_NET_NAME_NOT_FOUND
}

pub unsafe extern "win64" fn NetSessionDel(
    _servername: LPCWSTR,
    unc_client_name: LPCWSTR,
    username: LPCWSTR,
) -> DWORD {
    if unc_client_name.is_null() && username.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    netapi32::NERR_NET_NAME_NOT_FOUND
}

pub unsafe extern "win64" fn NetConnectionEnum(
    _servername: LPCWSTR,
    qualifier: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    _resume_handle: *mut DWORD,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if !entriesread.is_null() {
        std::ptr::write_unaligned(entriesread, 0);
    }
    if !totalentries.is_null() {
        std::ptr::write_unaligned(totalentries, 0);
    }
    if qualifier.is_null() || bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    netapi32::NERR_SUCCESS
}

pub unsafe extern "win64" fn NetFileEnum(
    _servername: LPCWSTR,
    _basepath: LPCWSTR,
    _username: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    _resume_handle: *mut usize,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if !entriesread.is_null() {
        std::ptr::write_unaligned(entriesread, 0);
    }
    if !totalentries.is_null() {
        std::ptr::write_unaligned(totalentries, 0);
    }
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(level, 2 | 3) {
        return ERROR_INVALID_LEVEL;
    }
    netapi32::NERR_SUCCESS
}

pub unsafe extern "win64" fn NetFileGetInfo(
    _servername: LPCWSTR,
    _fileid: DWORD,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(level, 2 | 3) {
        return ERROR_INVALID_LEVEL;
    }
    ERROR_FILE_NOT_FOUND
}

pub unsafe extern "win64" fn NetFileClose(_servername: LPCWSTR, _fileid: DWORD) -> DWORD {
    ERROR_FILE_NOT_FOUND
}

pub unsafe extern "win64" fn NetRemoteTOD(servername: LPCWSTR, bufptr: *mut *mut u8) -> DWORD {
    netapi32::NetRemoteTOD(servername, bufptr)
}

pub unsafe extern "win64" fn NetStatisticsGet(
    server: LPCWSTR,
    service: LPCWSTR,
    level: DWORD,
    options: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    netapi32::NetStatisticsGet(server, service, level, options, bufptr)
}

pub unsafe extern "win64" fn NetServerTransportEnum(
    _servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    _resume_handle: *mut DWORD,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if !entriesread.is_null() {
        std::ptr::write_unaligned(entriesread, 0);
    }
    if !totalentries.is_null() {
        std::ptr::write_unaligned(totalentries, 0);
    }
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    netapi32::NERR_SUCCESS
}

pub unsafe extern "win64" fn NetServerComputerNameAdd(
    _server_name: LPCWSTR,
    _emulated_domain_name: LPCWSTR,
    emulated_server_name: LPCWSTR,
) -> DWORD {
    if emulated_server_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn NetServerComputerNameDel(
    _server_name: LPCWSTR,
    emulated_server_name: LPCWSTR,
) -> DWORD {
    if emulated_server_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn srvsvc_delegates_to_netapi32() {
        unsafe {
            // NetServerGetInfo
            let mut srv: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                NetServerGetInfo(std::ptr::null(), 101, &mut srv),
                netapi32::NERR_SUCCESS
            );
            assert!(!srv.is_null());
            let info = std::ptr::read_unaligned(srv as *const netapi32::ServerInfo101);
            assert_eq!(info.sv101_platform_id, netapi32::PLATFORM_ID_NT);
            assert!(!read_wide_z(info.sv101_name, 128).is_empty());
            netapi32::NetApiBufferFree(srv as LPVOID);

            // NetShareEnum
            let mut buf: *mut u8 = std::ptr::null_mut();
            let mut read = 0u32;
            let mut total = 0u32;
            assert_eq!(
                NetShareEnum(
                    std::ptr::null(),
                    1,
                    &mut buf,
                    netapi32::MAX_PREFERRED_LENGTH,
                    &mut read,
                    &mut total,
                    std::ptr::null_mut(),
                ),
                netapi32::NERR_SUCCESS
            );
            assert!(read >= 2);
            assert_eq!(read, total);
            netapi32::NetApiBufferFree(buf as LPVOID);

            // NetShareCheck for C:\
            let dev = to_wide_z("C:\\");
            let mut ty = 0u32;
            assert_eq!(
                NetShareCheck(std::ptr::null(), dev.as_ptr(), &mut ty),
                netapi32::NERR_SUCCESS
            );
            assert_eq!(ty, netapi32::STYPE_DISKTREE | netapi32::STYPE_SPECIAL);

            // NetSessionEnum returns 0 sessions cleanly.
            let mut sess: *mut u8 = std::ptr::null_mut();
            let mut sread = 99u32;
            let mut stotal = 99u32;
            assert_eq!(
                NetSessionEnum(
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    10,
                    &mut sess,
                    netapi32::MAX_PREFERRED_LENGTH,
                    &mut sread,
                    &mut stotal,
                    std::ptr::null_mut(),
                ),
                netapi32::NERR_SUCCESS
            );
            assert!(sess.is_null());
            assert_eq!(sread, 0);
            assert_eq!(stotal, 0);

            // NetServerDiskEnum
            let mut disks: *mut u8 = std::ptr::null_mut();
            let mut dread = 0u32;
            let mut dtotal = 0u32;
            assert_eq!(
                NetServerDiskEnum(
                    std::ptr::null(),
                    0,
                    &mut disks,
                    netapi32::MAX_PREFERRED_LENGTH,
                    &mut dread,
                    &mut dtotal,
                    std::ptr::null_mut(),
                ),
                netapi32::NERR_SUCCESS
            );
            assert_eq!(dread, 1);
            assert_eq!(read_wide_z(disks as *const u16, 4), "C:");
            netapi32::NetApiBufferFree(disks as LPVOID);

            // ServiceMain is non-blocking.
            ServiceMain(0, std::ptr::null_mut());
        }
    }
}
