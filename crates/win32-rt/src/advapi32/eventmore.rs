//! Additional guest-local Advapi32 entry points with corroborated Win64 ABIs.
//!
//! Implemented:
//! - `GetSiteSidFromToken`: extracts the first restricted SID bearing
//!   `SECURITY_INTERNETSITE_AUTHORITY` (`S-1-7-*`) from an access token.
//!   Corroborated by MinGW-w64 `lib32/advapi32.def` (`GetSiteSidFromToken@4`),
//!   Geoff Chappell's `advapi32.dll` 5.0 export history, `[MS-DTYP]` §2.4.2.4,
//!   and ReactOS `dll/win32/advapi32/token/token.c`.
//!
//! Blocked Wine 12 stubs intentionally left untouched:
//! - `ElfDeregisterEventSourceW`: absent on Windows (only `ElfDeregisterEventSource`,
//!   already implemented in `advapi32/eventlog.rs`).
//! - `I_ScSetServiceBit`: absent on Windows (only plural `I_ScSetServiceBits{A,W}`,
//!   already implemented in `advapi32/service_config.rs`).
//! - `RegRemapPreDefKey`: undocumented Win9x-only (`4.0–4.90`) VMM service with
//!   no corroborated Win64 ABI or primary-source parameter-order contract.
//! - `IsProcessRestricted`: Win2000-only (`IsProcessRestricted@0`); no primary
//!   corroboration of process-vs-thread token scope and no guest API can restrict
//!   the runtime's primary process token for positive verification.
//!
//! Scope & security boundaries:
//! - Guest-local token state only; never queries host tokens or network sites.
//! - Returned SIDs are allocated on the guest process heap via `LocalAlloc(LMEM_FIXED)`
//!   so `LocalFree`, `HeapFree(GetProcessHeap(), 0, p)`, `RtlFreeHeap`, and `FreeSid`
//!   all release them cleanly.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{err, guest_io as io, TokenObj};
use crate::kernel32::memory::{LocalAlloc, LocalFree};
use crate::types::err::ERROR_NOT_ENOUGH_MEMORY;
use crate::types::HANDLE;
use std::ffi::c_void;
use std::ptr::null_mut;

const TOKEN_QUERY: u32 = 0x0008;
const SID_REVISION: u8 = 1;
const SID_MAX_SUB_AUTHORITIES: usize = 15;
const SECURITY_INTERNETSITE_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 7];
const LMEM_FIXED: u32 = 0;

fn is_internet_site_sid(sid: &[u8]) -> bool {
    if sid.len() < 8 || sid[0] != SID_REVISION {
        return false;
    }
    let sub_count = sid[1] as usize;
    sub_count <= SID_MAX_SUB_AUTHORITIES
        && sid.len() == 8 + sub_count * 4
        && sid[2..8] == SECURITY_INTERNETSITE_AUTHORITY
}

pub unsafe extern "win64" fn GetSiteSidFromToken(token: HANDLE) -> *mut c_void {
    let tok = match TokenObj::resolve(token, TOKEN_QUERY) {
        Ok(tok) => tok,
        Err(code) => return err(code, null_mut()),
    };
    let matched = {
        let state = tok.state.lock().unwrap();
        state
            .restricted
            .iter()
            .find(|(sid, _)| is_internet_site_sid(sid))
            .map(|(sid, _)| sid.clone())
    };
    let Some(sid) = matched else {
        return null_mut();
    };
    let out = LocalAlloc(LMEM_FIXED, sid.len());
    if out.is_null() {
        return err(ERROR_NOT_ENOUGH_MEMORY, null_mut());
    }
    if let Err(code) = io::write(out.cast(), &sid) {
        LocalFree(out);
        return err(code, null_mut());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        build_sid, CreateRestrictedToken, DuplicateTokenEx, EqualSid, GetLengthSid,
        ImpersonateAnonymousToken, IsValidSid, OpenProcessToken, RevertToSelf, SetThreadToken,
        SECURITY_IMPERSONATION, SE_GROUP_ENABLED, TOKEN_IMPERSONATION,
    };
    use crate::handles;
    use crate::kernel32::memory::{GetProcessHeap, HeapFree};
    use crate::kernel32::process::GetCurrentProcess;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, GetCurrentThread};
    use crate::ntdll::RtlFreeHeap;
    use crate::teb;
    use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE};
    use crate::types::{FALSE, TRUE};
    use std::ptr::null;

    const TOKEN_DUPLICATE: u32 = 0x0002;
    const TOKEN_IMPERSONATE_ACCESS: u32 = 0x0004;
    const ERROR_NO_TOKEN: u32 = 1008;
    const ERROR_CANT_OPEN_ANONYMOUS: u32 = 1347;
    const CURRENT_PROCESS_TOKEN: HANDLE = (-4isize) as HANDLE;
    const CURRENT_THREAD_TOKEN: HANDLE = (-5isize) as HANDLE;
    const CURRENT_THREAD_EFFECTIVE_TOKEN: HANDLE = (-6isize) as HANDLE;

    struct RevertGuard;
    impl Drop for RevertGuard {
        fn drop(&mut self) {
            unsafe {
                RevertToSelf();
            }
        }
    }

    unsafe fn pack_sid_attrs(sids: &[&[u8]]) -> Vec<u8> {
        // Offset by 1 byte in caller buffers when testing unaligned guest input.
        let mut buf = vec![0u8; sids.len() * 16];
        for (i, sid) in sids.iter().enumerate() {
            let entry = buf.as_mut_ptr().add(i * 16);
            entry.cast::<*const u8>().write_unaligned(sid.as_ptr());
        }
        buf
    }

    #[test]
    fn get_site_sid_extracts_first_internet_site_restricted_sid_and_frees_cleanly() {
        unsafe {
            let mut proc_tok = null_mut();
            assert_eq!(
                OpenProcessToken(
                    GetCurrentProcess(),
                    TOKEN_QUERY | TOKEN_DUPLICATE,
                    &mut proc_tok
                ),
                TRUE
            );

            // Unrestricted process token has no site SID and does not overwrite LastError.
            teb::set_last_error(0x1357);
            assert!(GetSiteSidFromToken(proc_tok).is_null());
            assert_eq!(teb::last_error(), 0x1357);

            // Regular group SIDs with authority 7 must not be returned (only TokenRestrictedSids).
            let mut dup_tok = null_mut();
            assert_eq!(
                DuplicateTokenEx(
                    proc_tok,
                    TOKEN_QUERY | TOKEN_DUPLICATE,
                    null_mut(),
                    SECURITY_IMPERSONATION,
                    super::super::TOKEN_PRIMARY,
                    &mut dup_tok,
                ),
                TRUE
            );
            let site_a = build_sid(7, &[10, 20]);
            let site_b = build_sid(7, &[30, 40]);
            let non_site = build_sid(5, &[12]);
            {
                let obj = TokenObj::resolve(dup_tok, TOKEN_QUERY).unwrap();
                obj.state
                    .lock()
                    .unwrap()
                    .groups
                    .push((site_a.clone(), SE_GROUP_ENABLED));
            }
            teb::set_last_error(0x2468);
            assert!(GetSiteSidFromToken(dup_tok).is_null());
            assert_eq!(teb::last_error(), 0x2468);

            // Restricted token containing only a non-site SID returns NULL.
            let non_site_rows = pack_sid_attrs(&[&non_site]);
            let mut non_site_tok = null_mut();
            assert_eq!(
                CreateRestrictedToken(
                    proc_tok,
                    0,
                    0,
                    null(),
                    0,
                    null(),
                    1,
                    non_site_rows.as_ptr(),
                    &mut non_site_tok,
                ),
                TRUE
            );
            teb::set_last_error(0x369c);
            assert!(GetSiteSidFromToken(non_site_tok).is_null());
            assert_eq!(teb::last_error(), 0x369c);

            // Restricted token with [non_site, site_a, site_b] returns a copy of site_a.
            let mixed = pack_sid_attrs(&[&non_site, &site_a, &site_b]);
            let mut unaligned = vec![0xAAu8; 1 + mixed.len()];
            unaligned[1..].copy_from_slice(&mixed);
            let mut restricted = null_mut();
            assert_eq!(
                CreateRestrictedToken(
                    proc_tok,
                    0,
                    0,
                    null(),
                    0,
                    null(),
                    3,
                    unaligned.as_ptr().add(1),
                    &mut restricted,
                ),
                TRUE
            );

            let got_local = GetSiteSidFromToken(restricted);
            assert!(!got_local.is_null());
            assert_eq!(IsValidSid(got_local.cast()), TRUE);
            assert_eq!(GetLengthSid(got_local.cast()), site_a.len() as u32);
            assert_eq!(EqualSid(got_local.cast(), site_a.as_ptr()), TRUE);
            assert_eq!(EqualSid(got_local.cast(), site_b.as_ptr()), FALSE);
            assert!(LocalFree(got_local).is_null());

            // Also verify HeapFree and RtlFreeHeap against the process heap.
            let got_heap = GetSiteSidFromToken(restricted);
            assert!(!got_heap.is_null());
            assert_eq!(EqualSid(got_heap.cast(), site_a.as_ptr()), TRUE);
            assert_eq!(HeapFree(GetProcessHeap(), 0, got_heap), TRUE);

            let got_rtl = GetSiteSidFromToken(restricted);
            assert!(!got_rtl.is_null());
            assert_eq!(EqualSid(got_rtl.cast(), site_a.as_ptr()), TRUE);
            assert_ne!(RtlFreeHeap(GetProcessHeap(), 0, got_rtl), 0);

            assert_eq!(CloseHandle(restricted), TRUE);
            assert_eq!(CloseHandle(non_site_tok), TRUE);
            assert_eq!(CloseHandle(dup_tok), TRUE);
            assert_eq!(CloseHandle(proc_tok), TRUE);
        }
    }

    #[test]
    fn get_site_sid_handles_impersonation_and_pseudo_tokens() {
        unsafe {
            let _revert = RevertGuard;
            RevertToSelf();

            // Not impersonating: -5 fails with ERROR_NO_TOKEN, -4 and -6 return NULL cleanly.
            teb::set_last_error(0);
            assert!(GetSiteSidFromToken(CURRENT_THREAD_TOKEN).is_null());
            assert_eq!(teb::last_error(), ERROR_NO_TOKEN);

            teb::set_last_error(0x4242);
            assert!(GetSiteSidFromToken(CURRENT_PROCESS_TOKEN).is_null());
            assert_eq!(teb::last_error(), 0x4242);
            assert!(GetSiteSidFromToken(CURRENT_THREAD_EFFECTIVE_TOKEN).is_null());
            assert_eq!(teb::last_error(), 0x4242);

            let mut proc_tok = null_mut();
            assert_eq!(
                OpenProcessToken(
                    GetCurrentProcess(),
                    TOKEN_QUERY | TOKEN_DUPLICATE,
                    &mut proc_tok
                ),
                TRUE
            );
            let site = build_sid(7, &[42, 99, 7]);
            let rows = pack_sid_attrs(&[&site]);
            let mut restricted = null_mut();
            assert_eq!(
                CreateRestrictedToken(
                    proc_tok,
                    0,
                    0,
                    null(),
                    0,
                    null(),
                    1,
                    rows.as_ptr(),
                    &mut restricted,
                ),
                TRUE
            );
            let mut imp_tok = null_mut();
            assert_eq!(
                DuplicateTokenEx(
                    restricted,
                    TOKEN_QUERY | TOKEN_IMPERSONATE_ACCESS,
                    null_mut(),
                    SECURITY_IMPERSONATION,
                    TOKEN_IMPERSONATION,
                    &mut imp_tok,
                ),
                TRUE
            );
            assert_eq!(SetThreadToken(null(), imp_tok), TRUE);

            for pseudo in [CURRENT_THREAD_TOKEN, CURRENT_THREAD_EFFECTIVE_TOKEN] {
                let got = GetSiteSidFromToken(pseudo);
                assert!(!got.is_null());
                assert_eq!(EqualSid(got.cast(), site.as_ptr()), TRUE);
                assert!(LocalFree(got).is_null());
            }
            assert!(GetSiteSidFromToken(CURRENT_PROCESS_TOKEN).is_null());

            // Anonymous impersonation cannot be opened via -5 or -6.
            assert_eq!(ImpersonateAnonymousToken(GetCurrentThread()), TRUE);
            for pseudo in [CURRENT_THREAD_TOKEN, CURRENT_THREAD_EFFECTIVE_TOKEN] {
                teb::set_last_error(0);
                assert!(GetSiteSidFromToken(pseudo).is_null());
                assert_eq!(teb::last_error(), ERROR_CANT_OPEN_ANONYMOUS);
            }
            assert_eq!(RevertToSelf(), TRUE);

            assert_eq!(CloseHandle(imp_tok), TRUE);
            assert_eq!(CloseHandle(restricted), TRUE);
            assert_eq!(CloseHandle(proc_tok), TRUE);
        }
    }

    #[test]
    fn get_site_sid_rejects_invalid_closed_wrong_type_and_denied_handles() {
        unsafe {
            for bad in [null_mut(), (-1isize) as HANDLE, 0x1234_5678usize as HANDLE] {
                teb::set_last_error(0);
                assert!(GetSiteSidFromToken(bad).is_null());
                assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
            }

            // Non-token kernel handle -> ERROR_INVALID_HANDLE.
            let event = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!event.is_null());
            teb::set_last_error(0);
            assert!(GetSiteSidFromToken(event).is_null());
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(CloseHandle(event), TRUE);

            // Token handle without TOKEN_QUERY -> ERROR_ACCESS_DENIED.
            let mut no_query = null_mut();
            assert_eq!(
                OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &mut no_query),
                TRUE
            );
            teb::set_last_error(0);
            assert!(GetSiteSidFromToken(no_query).is_null());
            assert_eq!(teb::last_error(), ERROR_ACCESS_DENIED);

            // Closed token handle -> ERROR_INVALID_HANDLE.
            assert!(handles::close(no_query));
            teb::set_last_error(0);
            assert!(GetSiteSidFromToken(no_query).is_null());
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
        }
    }
}
