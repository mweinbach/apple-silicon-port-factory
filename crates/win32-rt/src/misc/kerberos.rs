// Ported from Wine 11.23 dlls/kerberos/ (LGPL-2.1-or-later)

//! `kerberos.dll`: Kerberos 5 Authentication Package / SSPI provider.
//!
//! Exports `SpLsaModeInitialize` (3), `SpUserModeInitialize` (4),
//! `SpInitialize` (1), `KerbDomainChangeCallback` (2), `SpInstanceInit` (32),
//! `DllMain`, `KerbCreateTokenFromTicket`, `KerbIsInitialized`,
//! `KerbKdcCallBack`, `KerbMakeKdcCall`, and `Kerberos`.

use crate::types::{BOOL, NTSTATUS, TRUE};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "SpInitialize"),
    (2, "KerbDomainChangeCallback"),
    (3, "SpLsaModeInitialize"),
    (4, "SpUserModeInitialize"),
    (32, "SpInstanceInit"),
];

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;

const SEC_E_INVALID_HANDLE: NTSTATUS = 0x8009_0301u32 as NTSTATUS;
const SEC_E_UNSUPPORTED_FUNCTION: NTSTATUS = 0x8009_0302u32 as NTSTATUS;
const SEC_E_NO_CREDENTIALS: NTSTATUS = 0x8009_030Eu32 as NTSTATUS;

const SECPKG_INTERFACE_VERSION: u32 = 0x0001_0000;
const RPC_C_AUTHN_GSS_KERBEROS: u16 = 16;
const KERBEROS_MAX_TOKEN: u32 = 48_000;

const KERBEROS_CAPS: u32 = 0x0000_0001 // INTEGRITY
    | 0x0000_0002 // PRIVACY
    | 0x0000_0004 // TOKEN_ONLY
    | 0x0000_0008 // DATAGRAM
    | 0x0000_0010 // CONNECTION
    | 0x0000_0020 // MULTI_REQUIRED
    | 0x0000_0080 // EXTENDED_ERROR
    | 0x0000_0100 // IMPERSONATION
    | 0x0000_0200 // ACCEPT_WIN32_NAME
    | 0x0000_0800 // NEGOTIABLE
    | 0x0000_1000 // GSS_COMPATIBLE
    | 0x0000_2000 // MUTUAL_AUTH
    | 0x0000_4000 // DELEGATION
    | 0x0000_8000 // READONLY_WITH_CHECKSUM
    | 0x0001_0000 // RESTRICTED_TOKENS
    | 0x0004_0000; // LOGON

static INITIALIZED: AtomicBool = AtomicBool::new(false);

#[repr(C)]
#[derive(Clone, Copy)]
struct SecPkgInfoW {
    f_capabilities: u32,
    w_version: u16,
    w_rpcid: u16,
    cb_max_token: u32,
    _pad: u32,
    name: usize,
    comment: usize,
}
const _: () = assert!(std::mem::size_of::<SecPkgInfoW>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
struct SecPkgFunctionTable {
    slots: [usize; 38],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SecPkgUserFunctionTable {
    slots: [usize; 14],
}

fn static_wide_z(s: &str) -> usize {
    let v: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    Box::leak(v.into_boxed_slice()).as_ptr() as usize
}

unsafe extern "win64" fn kerb_sp_initialize(
    _pkg_id: usize,
    _params: *mut c_void,
    _fn_table: *mut c_void,
) -> NTSTATUS {
    INITIALIZED.store(true, Ordering::Release);
    STATUS_SUCCESS
}

unsafe extern "win64" fn kerb_sp_shutdown() -> NTSTATUS {
    INITIALIZED.store(false, Ordering::Release);
    STATUS_SUCCESS
}

unsafe extern "win64" fn kerb_sp_get_info(info: *mut SecPkgInfoW) -> NTSTATUS {
    if info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static NAME: OnceLock<usize> = OnceLock::new();
    static COMMENT: OnceLock<usize> = OnceLock::new();
    let name = *NAME.get_or_init(|| static_wide_z("Kerberos"));
    let comment = *COMMENT.get_or_init(|| static_wide_z("Microsoft Kerberos V1.0"));
    std::ptr::write_unaligned(
        info,
        SecPkgInfoW {
            f_capabilities: KERBEROS_CAPS,
            w_version: 1,
            w_rpcid: RPC_C_AUTHN_GSS_KERBEROS,
            cb_max_token: KERBEROS_MAX_TOKEN,
            _pad: 0,
            name,
            comment,
        },
    );
    STATUS_SUCCESS
}

unsafe extern "win64" fn kerb_sp_acquire_cred() -> NTSTATUS {
    SEC_E_NO_CREDENTIALS
}

unsafe extern "win64" fn kerb_sp_invalid_handle() -> NTSTATUS {
    SEC_E_INVALID_HANDLE
}

unsafe extern "win64" fn kerb_sp_unsupported() -> NTSTATUS {
    SEC_E_UNSUPPORTED_FUNCTION
}

unsafe extern "win64" fn kerb_sp_instance_init(
    _version: u32,
    _fn_table: *mut c_void,
    _user_fns: *mut *mut c_void,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "win64" fn kerb_sp_delete_user_ctx(_handle: usize) -> NTSTATUS {
    STATUS_SUCCESS
}

// ============================================================================
// Exported Win64 APIs (kerberos.spec)
// ============================================================================

pub unsafe extern "win64" fn DllMain(
    _hinst: *mut c_void,
    _reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SpInitialize(
    pkg_id: usize,
    params: *mut c_void,
    fn_table: *mut c_void,
) -> NTSTATUS {
    kerb_sp_initialize(pkg_id, params, fn_table)
}

pub unsafe extern "win64" fn SpInstanceInit(
    version: u32,
    fn_table: *mut c_void,
    user_fns: *mut *mut c_void,
) -> NTSTATUS {
    kerb_sp_instance_init(version, fn_table, user_fns)
}

pub unsafe extern "win64" fn SpLsaModeInitialize(
    _lsa_version: u32,
    package_version: *mut u32,
    pp_tables: *mut *mut c_void,
    pc_tables: *mut u32,
) -> NTSTATUS {
    if package_version.is_null() || pp_tables.is_null() || pc_tables.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static TABLE: OnceLock<usize> = OnceLock::new();
    let ptr = *TABLE.get_or_init(|| {
        let f_init = kerb_sp_initialize as *const () as usize;
        let f_shut = kerb_sp_shutdown as *const () as usize;
        let f_info = kerb_sp_get_info as *const () as usize;
        let f_acq = kerb_sp_acquire_cred as *const () as usize;
        let f_inv = kerb_sp_invalid_handle as *const () as usize;
        let f_uns = kerb_sp_unsupported as *const () as usize;
        for f in [f_init, f_shut, f_info, f_acq, f_inv, f_uns] {
            crate::register_native_va(f as u64, f);
        }
        let mut t = SecPkgFunctionTable { slots: [0; 38] };
        t.slots[2] = f_uns; // CallPackage
        t.slots[4] = f_uns; // CallPackageUntrusted
        t.slots[5] = f_uns; // CallPackagePassthrough
        t.slots[8] = f_init; // Initialize
        t.slots[9] = f_shut; // Shutdown
        t.slots[10] = f_info; // GetInfo
        t.slots[12] = f_acq; // SpAcquireCredentialsHandle
        t.slots[13] = f_inv; // SpQueryCredentialsAttributes
        t.slots[14] = f_inv; // FreeCredentialsHandle
        t.slots[18] = f_inv; // InitLsaModeContext
        t.slots[19] = f_inv; // AcceptLsaModeContext
        t.slots[20] = f_inv; // DeleteContext
        t.slots[24] = f_inv; // SpQueryContextAttributes
        Box::into_raw(Box::new(t)) as usize
    });
    INITIALIZED.store(true, Ordering::Release);
    std::ptr::write_unaligned(package_version, SECPKG_INTERFACE_VERSION);
    std::ptr::write_unaligned(pp_tables, ptr as *mut c_void);
    std::ptr::write_unaligned(pc_tables, 1);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SpUserModeInitialize(
    _lsa_version: u32,
    package_version: *mut u32,
    pp_tables: *mut *mut c_void,
    pc_tables: *mut u32,
) -> NTSTATUS {
    if package_version.is_null() || pp_tables.is_null() || pc_tables.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static TABLE: OnceLock<usize> = OnceLock::new();
    let ptr = *TABLE.get_or_init(|| {
        let f_inst = kerb_sp_instance_init as *const () as usize;
        let f_inv = kerb_sp_invalid_handle as *const () as usize;
        let f_del = kerb_sp_delete_user_ctx as *const () as usize;
        for f in [f_inst, f_inv, f_del] {
            crate::register_native_va(f as u64, f);
        }
        let mut t = SecPkgUserFunctionTable { slots: [0; 14] };
        t.slots[0] = f_inst; // InstanceInit
        t.slots[1] = f_inv; // InitUserModeContext
        t.slots[2] = f_inv; // MakeSignature
        t.slots[3] = f_inv; // VerifySignature
        t.slots[4] = f_inv; // SealMessage
        t.slots[5] = f_inv; // UnsealMessage
        t.slots[9] = f_del; // DeleteUserModeContext
        Box::into_raw(Box::new(t)) as usize
    });
    std::ptr::write_unaligned(package_version, SECPKG_INTERFACE_VERSION);
    std::ptr::write_unaligned(pp_tables, ptr as *mut c_void);
    std::ptr::write_unaligned(pc_tables, 1);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn KerbDomainChangeCallback(_domain_info: *mut c_void) -> NTSTATUS {
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn KerbIsInitialized() -> BOOL {
    if INITIALIZED.load(Ordering::Acquire) { TRUE } else { 0 }
}

pub unsafe extern "win64" fn KerbCreateTokenFromTicket(
    _ticket: *mut c_void,
    _token: *mut *mut c_void,
) -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn KerbKdcCallBack(_ctx: *mut c_void) -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn KerbMakeKdcCall(
    _realm: *const c_void,
    _account: *const c_void,
    _req: *const c_void,
    _req_size: u32,
    _resp: *mut *mut c_void,
    _resp_size: *mut u32,
) -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn Kerberos() -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kerberos_lsa_and_user_tables() {
        unsafe {
            let mut ver = 0u32;
            let mut tbl: *mut c_void = std::ptr::null_mut();
            let mut cnt = 0u32;
            assert_eq!(SpLsaModeInitialize(SECPKG_INTERFACE_VERSION, &mut ver, &mut tbl, &mut cnt), STATUS_SUCCESS);
            assert_eq!(ver, SECPKG_INTERFACE_VERSION);
            assert_eq!(cnt, 1);
            assert_eq!(KerbIsInitialized(), TRUE);

            let lsa = std::ptr::read_unaligned(tbl as *const SecPkgFunctionTable);
            let get_info: unsafe extern "win64" fn(*mut SecPkgInfoW) -> NTSTATUS =
                std::mem::transmute(lsa.slots[10]);
            let mut info = std::mem::zeroed::<SecPkgInfoW>();
            assert_eq!(get_info(&mut info), STATUS_SUCCESS);
            assert_eq!(info.w_rpcid, RPC_C_AUTHN_GSS_KERBEROS);
            assert_eq!(crate::strings::from_wide(info.name as *const u16), "Kerberos");

            let mut utbl: *mut c_void = std::ptr::null_mut();
            let mut ucnt = 0u32;
            assert_eq!(SpUserModeInitialize(SECPKG_INTERFACE_VERSION, &mut ver, &mut utbl, &mut ucnt), STATUS_SUCCESS);
            assert_eq!(ucnt, 1);
            assert!(!utbl.is_null());
        }
    }
}
