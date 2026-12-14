//! TPM Base Services for a guest without a TPM device or TBS driver.
//! The runtime exposes no TPM contexts, device identities or hardware operations.
//!
//! Wine 12.0-rc2 dlls/tbs/tbs.spec, dlls/tbs/tbs.c and include/tbs.h
//! (Copyright 2021 Alex Henrie, LGPL-2.1-or-later). The Windows SDK tbs.h
//! supplies the signatures for the two Tbsip functions listed as Wine stubs.

use crate::kernel32::memory::inaccessible;
use std::ffi::c_void;
use std::mem::size_of;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

mod retail;
pub use retail::{Tbsi_Create_Attestation_From_Log, Tbsi_FilterLog, Tbsi_ShaHash};
// @exports Tbsi_Create_Attestation_From_Log Tbsi_FilterLog Tbsi_ShaHash

const TBS_E_BAD_PARAMETER: u32 = 0x8028_4002;
const TBS_E_INVALID_OUTPUT_POINTER: u32 = 0x8028_4003;
const TBS_E_INVALID_CONTEXT: u32 = 0x8028_4004;
const TBS_E_INVALID_CONTEXT_PARAM: u32 = 0x8028_4007;
const TBS_E_TPM_NOT_FOUND: u32 = 0x8028_400F;

const TBS_CONTEXT_VERSION_ONE: u32 = 1;
const TBS_CONTEXT_VERSION_TWO: u32 = 2;
const TPM_DEVICE_INFO_SIZE: usize = 4 * size_of::<u32>();

fn invalid_output<T>(out: *mut T) -> bool {
    out.is_null() || inaccessible(out as usize, size_of::<T>(), true).is_some()
}

pub unsafe extern "win64" fn Tbsi_Context_Create(
    context_params: *const c_void,
    ph_context: *mut *mut c_void,
) -> u32 {
    if invalid_output(ph_context) {
        return TBS_E_INVALID_OUTPUT_POINTER;
    }
    // Keep the runtime's NULL-parameter presence probe. Both SDK structures
    // begin with a UINT32 version. No requested TPM type can be serviced here.
    let status = if context_params.is_null() {
        TBS_E_TPM_NOT_FOUND
    } else if inaccessible(context_params as usize, size_of::<u32>(), false).is_some() {
        TBS_E_BAD_PARAMETER
    } else {
        match context_params.cast::<u32>().read_unaligned() {
            TBS_CONTEXT_VERSION_ONE | TBS_CONTEXT_VERSION_TWO => TBS_E_TPM_NOT_FOUND,
            _ => TBS_E_INVALID_CONTEXT_PARAM,
        }
    };
    ph_context.write_unaligned(std::ptr::null_mut());
    status
}

pub unsafe extern "win64" fn Tbsip_Context_Close(_h_context: *mut c_void) -> u32 {
    // Creation never produces a valid handle. An arbitrary handle is opaque.
    log::debug!("Tbsip_Context_Close -> TBS_E_INVALID_CONTEXT (guest has no TPM)");
    TBS_E_INVALID_CONTEXT
}

pub unsafe extern "win64" fn Tbsip_Submit_Command(
    _h_context: *mut c_void,
    _locality: u32,
    _priority: u32,
    _command_buf: *const u8,
    _command_buf_len: u32,
    _result_buf: *mut u8,
    result_buf_len: *mut u32,
) -> u32 {
    if invalid_output(result_buf_len) {
        return TBS_E_INVALID_OUTPUT_POINTER;
    }
    // There is no response. Do not read a command or touch a result buffer.
    result_buf_len.write_unaligned(0);
    log::debug!("Tbsip_Submit_Command -> TBS_E_TPM_NOT_FOUND (guest has no TPM)");
    TBS_E_TPM_NOT_FOUND
}

pub unsafe extern "win64" fn Tbsi_GetDeviceInfo(size: u32, info: *mut c_void) -> u32 {
    // Keep the zero-size NULL presence probe. A supplied TPM_DEVICE_INFO
    // must fit four UINT32s. Leave it untouched when the device is absent.
    if size == 0 && info.is_null() {
        return TBS_E_TPM_NOT_FOUND;
    }
    if info.is_null()
        || (size as usize) < TPM_DEVICE_INFO_SIZE
        || inaccessible(info as usize, TPM_DEVICE_INFO_SIZE, true).is_some()
    {
        return TBS_E_BAD_PARAMETER;
    }
    TBS_E_TPM_NOT_FOUND
}

// tbs.h exposes these as HRESULTs, unlike the TBS_RESULT log queries.
// There is no guest attestation identity, including a software fallback.
// Keep Wine's GetDeviceIDString E_NOTIMPL and preserve every caller buffer.
fn device_id<T>(buf: *mut T, count: u32, used: *mut u32, protected: *mut i32) -> i32 {
    if invalid_output(used)
        || (!protected.is_null() && invalid_output(protected))
        || (count != 0
            && (buf.is_null()
                || inaccessible(buf as usize, count as usize * size_of::<T>(), true).is_some()))
    {
        return crate::types::E_INVALIDARG;
    }
    log::warn!("TBS device identity: no guest TPM or attestation provider (E_NOTIMPL)");
    crate::types::E_NOTIMPL
}

pub unsafe extern "win64" fn GetDeviceIDString(
    buf: *mut u16,
    count: u32,
    used: *mut u32,
    protected: *mut i32,
) -> i32 {
    device_id(buf, count, used, protected)
}

pub unsafe extern "win64" fn GetDeviceID(
    buf: *mut u8,
    size: u32,
    used: *mut u32,
    protected: *mut i32,
) -> i32 {
    device_id(buf, size, used, protected)
}

// Context-taking APIs cannot accept an arbitrary handle in this profile.
// No TBS context can be opened. In particular, never inspect a command or
// write caller state when rejecting an invalid handle.
pub unsafe extern "win64" fn Tbsip_Cancel_Commands(_context: *const c_void) -> u32 {
    TBS_E_INVALID_CONTEXT
}

pub unsafe extern "win64" fn Tbsi_Get_OwnerAuth(
    _context: *const c_void,
    auth: u32,
    _out: *mut u8,
    size: *mut u32,
) -> u32 {
    if invalid_output(size) {
        return TBS_E_INVALID_OUTPUT_POINTER;
    }
    if !matches!(auth, 1..=4 | 12 | 13) {
        return TBS_E_BAD_PARAMETER;
    }
    TBS_E_INVALID_CONTEXT
}

pub unsafe extern "win64" fn Tbsi_Get_TCG_Log(
    _context: *const c_void,
    _out: *mut u8,
    size: *mut u32,
) -> u32 {
    if invalid_output(size) {
        return TBS_E_INVALID_OUTPUT_POINTER;
    }
    TBS_E_INVALID_CONTEXT
}

pub unsafe extern "win64" fn Tbsi_Physical_Presence_Command(
    _context: *const c_void,
    input: *const u8,
    len: u32,
    _out: *mut u8,
    size: *mut u32,
) -> u32 {
    if invalid_output(size) {
        return TBS_E_INVALID_OUTPUT_POINTER;
    }
    if input.is_null() || len == 0 {
        return TBS_E_BAD_PARAMETER;
    }
    TBS_E_INVALID_CONTEXT
}

pub unsafe extern "win64" fn Tbsi_Get_TCG_Log_Ex(kind: u32, _out: *mut u8, size: *mut u32) -> u32 {
    if invalid_output(size) {
        return TBS_E_INVALID_OUTPUT_POINTER;
    }
    if kind > 5 {
        return TBS_E_BAD_PARAMETER;
    }
    TBS_E_TPM_NOT_FOUND
}

// Windows 8.1 SDK Tbsi_Get_TCG_Logs has two UINT32 output slots and
// accepts a null buffer with zero size for a size query.
pub unsafe extern "win64" fn Tbsi_Get_TCG_Logs(
    _first: u32,
    next: *mut u32,
    out: *mut u8,
    size: u32,
    result: *mut u32,
    flags: u32,
) -> u32 {
    if invalid_output(result)
        || (!next.is_null() && invalid_output(next))
        || (out.is_null() && size != 0)
        || flags & !1 != 0
    {
        return TBS_E_BAD_PARAMETER;
    }
    TBS_E_TPM_NOT_FOUND
}

pub unsafe extern "win64" fn Tbsi_Create_Windows_Key(_key_handle: u32) -> u32 {
    log::debug!("Tbsi_Create_Windows_Key: no guest TPM");
    TBS_E_TPM_NOT_FOUND
}

pub unsafe extern "win64" fn Tbsi_Revoke_Attestation() -> u32 {
    log::debug!("Tbsi_Revoke_Attestation: no guest TPM");
    TBS_E_TPM_NOT_FOUND
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_guest_aik_or_log_leaves_output_untouched() {
        use std::ptr::null_mut;
        unsafe {
            let mut bytes = [0xabu8; 30];
            let buf = bytes.as_mut_ptr().add(1);
            let used = buf.add(16).cast::<u32>();
            let protected = buf.add(20).cast::<i32>();
            assert_eq!(
                GetDeviceIDString(buf.cast(), 8, used, protected),
                crate::types::E_NOTIMPL
            );
            assert_eq!(
                GetDeviceID(buf, 16, used, protected),
                crate::types::E_NOTIMPL
            );
            assert_eq!(
                GetDeviceIDString(null_mut(), 1, used, protected),
                crate::types::E_INVALIDARG
            );
            assert_eq!(
                GetDeviceID(null_mut(), 0, null_mut(), null_mut()),
                crate::types::E_INVALIDARG
            );
            assert_eq!(Tbsi_Get_TCG_Log_Ex(0, buf, used), TBS_E_TPM_NOT_FOUND);
            assert_eq!(Tbsi_Get_TCG_Log_Ex(6, buf, used), TBS_E_BAD_PARAMETER);
            assert_eq!(
                Tbsi_Get_TCG_Log_Ex(2, buf, null_mut()),
                TBS_E_INVALID_OUTPUT_POINTER
            );
            assert_eq!(
                Tbsi_Get_TCG_Logs(0, null_mut(), null_mut(), 0, used, 0),
                TBS_E_TPM_NOT_FOUND
            );
            assert_eq!(
                Tbsi_Get_TCG_Logs(0, null_mut(), null_mut(), 1, used, 0),
                TBS_E_BAD_PARAMETER
            );
            assert_eq!(
                Tbsi_Get_TCG_Log(std::ptr::null(), buf, used),
                TBS_E_INVALID_CONTEXT
            );
            assert_eq!(
                Tbsi_Get_OwnerAuth(std::ptr::null(), 1, buf, used),
                TBS_E_INVALID_CONTEXT
            );
            assert_eq!(
                Tbsi_Get_OwnerAuth(std::ptr::null(), 99, buf, used),
                TBS_E_BAD_PARAMETER
            );
            assert_eq!(
                Tbsip_Cancel_Commands(std::ptr::null()),
                TBS_E_INVALID_CONTEXT
            );
            assert_eq!(bytes, [0xab; 30]);
        }
    }

    #[test]
    fn tbs_reports_tpm_not_found() {
        unsafe {
            let mut ctx = 0x1234usize as *mut c_void;
            assert_eq!(
                Tbsi_Context_Create(std::ptr::null(), &mut ctx),
                TBS_E_TPM_NOT_FOUND
            );
            assert!(ctx.is_null());
            assert_eq!(Tbsip_Context_Close(ctx), TBS_E_INVALID_CONTEXT);
            let mut out_len = 99u32;
            assert_eq!(
                Tbsip_Submit_Command(
                    std::ptr::null_mut(),
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut out_len
                ),
                TBS_E_TPM_NOT_FOUND
            );
            assert_eq!(out_len, 0);

            // A non-null handle is also invalid when no context can exist.
            assert_eq!(
                Tbsip_Context_Close(0x1234usize as *mut c_void),
                TBS_E_INVALID_CONTEXT
            );
            assert_eq!(
                Tbsi_GetDeviceInfo(0, std::ptr::null_mut()),
                TBS_E_TPM_NOT_FOUND
            );
        }
    }

    #[test]
    fn context_versions_and_unaligned_output_only_clear_the_handle() {
        unsafe {
            let mut params = [0xa5u8; 10];
            let input = params.as_mut_ptr().add(1).cast::<u32>();
            input.add(1).write_unaligned(0x06); // includeTpm12 and includeTpm20
            let mut output = [0x5au8; 10];
            let handle = output.as_mut_ptr().add(1).cast::<*mut c_void>();
            for (version, expected) in [
                (1, TBS_E_TPM_NOT_FOUND),
                (2, TBS_E_TPM_NOT_FOUND),
                (u32::MAX, TBS_E_INVALID_CONTEXT_PARAM),
            ] {
                input.write_unaligned(version);
                let before = params;
                output.fill(0x5a);
                assert_eq!(Tbsi_Context_Create(input.cast(), handle), expected);
                assert!(handle.read_unaligned().is_null());
                assert_eq!(params, before);
                assert_eq!((output[0], output[9]), (0x5a, 0x5a));
            }
            assert_eq!(
                Tbsi_Context_Create(input.cast(), std::ptr::null_mut()),
                TBS_E_INVALID_OUTPUT_POINTER
            );
            assert_eq!(
                Tbsi_Context_Create(usize::MAX as *const c_void, handle),
                TBS_E_BAD_PARAMETER
            );
            assert_eq!(
                Tbsi_Context_Create(std::ptr::null(), usize::MAX as *mut *mut c_void),
                TBS_E_INVALID_OUTPUT_POINTER
            );
        }
    }

    #[test]
    fn no_device_data_or_command_response_is_written() {
        unsafe {
            let mut bytes = [0xa5u8; 18];
            let data = bytes.as_mut_ptr().add(1);
            assert_eq!(Tbsi_GetDeviceInfo(15, data.cast()), TBS_E_BAD_PARAMETER);
            assert_eq!(
                Tbsi_GetDeviceInfo(16, std::ptr::null_mut()),
                TBS_E_BAD_PARAMETER
            );
            assert_eq!(Tbsi_GetDeviceInfo(16, data.cast()), TBS_E_TPM_NOT_FOUND);
            assert_eq!(bytes, [0xa5; 18]);

            let mut length_bytes = [0x5au8; 6];
            let length = length_bytes.as_mut_ptr().add(1).cast::<u32>();
            length.write_unaligned(16);
            let probe = |len| {
                Tbsip_Submit_Command(std::ptr::null_mut(), 0, 0, std::ptr::null(), 0, data, len)
            };
            assert_eq!(probe(std::ptr::null_mut()), TBS_E_INVALID_OUTPUT_POINTER);
            assert_eq!(probe(usize::MAX as *mut u32), TBS_E_INVALID_OUTPUT_POINTER);
            assert_eq!(probe(length), TBS_E_TPM_NOT_FOUND);
            assert_eq!(length_bytes, [0x5a, 0, 0, 0, 0, 0x5a]);
            assert_eq!(bytes, [0xa5; 18]);
        }
    }

    #[test]
    fn named_win64_exports_belong_to_tbs_only() {
        macro_rules! check {
            ($name:ident, $result:expr, $($arg:ty),+) => {{
                type Entry = unsafe extern "win64" fn($($arg),+) -> u32;
                let _: Entry = $name;
                let ptr = crate::lookup("tbs.dll", stringify!($name)).unwrap();
                unsafe {
                    let handler: Entry = std::mem::transmute(ptr);
                    assert_eq!(handler($(std::mem::zeroed::<$arg>()),+), $result);
                }
                assert_eq!(crate::lookup("wintrust.dll", stringify!($name)), None);
            }};
        }
        check!(
            Tbsi_Context_Create,
            TBS_E_INVALID_OUTPUT_POINTER,
            *const c_void,
            *mut *mut c_void
        );
        check!(Tbsip_Context_Close, TBS_E_INVALID_CONTEXT, *mut c_void);
        check!(Tbsi_GetDeviceInfo, TBS_E_TPM_NOT_FOUND, u32, *mut c_void);
        check!(
            Tbsip_Submit_Command,
            TBS_E_INVALID_OUTPUT_POINTER,
            *mut c_void,
            u32,
            u32,
            *const u8,
            u32,
            *mut u8,
            *mut u32
        );
        assert_eq!(crate::canonical_dll("TBS.DLL"), "tbs.dll");
        assert_eq!(crate::lookup("tbs.dll", "WinVerifyTrust"), None);
        assert_eq!(crate::lookup("tbs.dll", "SfcIsFileProtected"), None);
        assert!(ORDINALS.is_empty());
    }
}
