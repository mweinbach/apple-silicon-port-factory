// SPDX-License-Identifier: LGPL-2.1-or-later
//! Wine-specific action dispatch boundary and legacy cache migration.
//! Adapted from Wine 12.0-rc2 dlls/msi/{custom.c,winemsi.idl,msi.c,msi.spec}
//! and programs/msiexec/msiexec.c. Copyright 2005 Aric Stewart, 2002-2005
//! Mike McCormack for CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use crate::kernel32::memory;
use crate::misc::rpcrt4;
use std::ptr::{null, null_mut};

mod action;
mod rpc;

/// CDECL and WINAPI use the same Win64 ABI. Use only the process-local
/// ncalrpc implementation. No host process connection or DLL launch.
pub unsafe extern "win64" fn __wine_msi_call_dll_function(
    client_pid: u32,
    action: *const Guid,
) -> u32 {
    if client_pid == 0
        || action.is_null()
        || memory::inaccessible(action as usize, 16, false).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let endpoint = to_wide_z(&format!("msi{client_pid:x}"));
    let mut name = null_mut();
    let rc = rpcrt4::RpcStringBindingComposeW(
        null(),
        to_wide_z("ncalrpc").as_ptr(),
        null(),
        endpoint.as_ptr(),
        null(),
        &mut name,
    );
    if rc != 0 {
        return rc as u32;
    }
    let mut binding = 0;
    let rc = rpcrt4::RpcBindingFromStringBindingW(name, &mut binding);
    rpcrt4::RpcStringFreeW(&mut name);
    if rc != 0 {
        return rc as u32;
    }
    let rc = rpc::invoke(binding, client_pid, action.read_unaligned().to_bytes());
    rpcrt4::RpcBindingFree(&mut binding);
    rc
}

/// Compatibility entry points on Windows 11 24H2. Verified against the
/// Microsoft x64 Windows Installer 5.0.26100.1 exports #235 and #236.
/// Both return zero after an optional constant diagnostic. Neither reads
/// an argument, examines the cache, migrates data or changes last error.
/// The four ABI slots match Wine's W prototype and both MinGW imports.
pub unsafe extern "win64" fn Migrate10CachedPackagesA(
    first: LPVOID,
    second: LPVOID,
    third: LPVOID,
    fourth: u32,
) -> u32 {
    Migrate10CachedPackagesW(first, second, third, fourth)
}

pub unsafe extern "win64" fn Migrate10CachedPackagesW(
    _first: LPVOID,
    _second: LPVOID,
    _third: LPVOID,
    _fourth: u32,
) -> u32 {
    log::trace!("msi: legacy 1.0 cache migration is inactive on Windows Installer 5");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_wine_action_endpoint_never_launches_a_process() {
        let mut raw = [0xcdu8; 18];
        unsafe {
            let action = raw.as_mut_ptr().add(1).cast::<Guid>();
            assert_eq!(
                __wine_msi_call_dll_function(0, action),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                __wine_msi_call_dll_function(1, null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(__wine_msi_call_dll_function(0xfeed0123, action), 1722);
        }
        assert_eq!(raw, [0xcdu8; 18]);
    }
}
