//! Windows 2000 SP4 setupapi.dll 5.0.2195.6622, ordinal 1, RVA 0x360c3:
//! AcquireSCMLock(SC_HANDLE, SC_LOCK*) clears the output and retries only
//! ERROR_SERVICE_DATABASE_LOCKED. Both arguments are pointer-sized. XP SP3
//! pSetupAcquireSCMLock (RVA 0x466ab) adds a status query absent here.
//! Our SCM issues process-local compatibility handles as on modern Windows.

use crate::advapi32::{LockServiceDatabase, UnlockServiceDatabase};
use crate::kernel32::{guest, time::Sleep};
use crate::teb;
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_SUCCESS};
use crate::types::{BOOL, HANDLE};

const ERROR_SERVICE_DATABASE_LOCKED: u32 = 1055;
const LOCK_RETRY_DELAY_MS: u32 = 500;

unsafe fn acquire_scm_lock_impl(
    scm_handle: HANDLE,
    scm_lock: *mut HANDLE,
    mut try_lock: impl FnMut(HANDLE) -> HANDLE,
    mut unlock: impl FnMut(HANDLE) -> BOOL,
    mut sleep_fn: impl FnMut(u32),
) -> u32 {
    if guest::write(scm_lock, &0usize.to_ne_bytes()).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut retries = 5;
    loop {
        let lock = try_lock(scm_handle);
        if !lock.is_null() {
            if guest::write(scm_lock, &(lock as usize).to_ne_bytes()).is_err() {
                unlock(lock);
                return ERROR_INVALID_PARAMETER;
            }
            return ERROR_SUCCESS;
        }
        let error = teb::last_error();
        if retries == 0 || error != ERROR_SERVICE_DATABASE_LOCKED {
            return if error == 0 { ERROR_INVALID_PARAMETER } else { error };
        }
        retries -= 1;
        sleep_fn(LOCK_RETRY_DELAY_MS);
    }
}

pub unsafe extern "win64" fn AcquireSCMLock(scm_handle: HANDLE, scm_lock: *mut HANDLE) -> u32 {
    acquire_scm_lock_impl(
        scm_handle,
        scm_lock,
        |h| LockServiceDatabase(h),
        |h| UnlockServiceDatabase(h),
        |ms| Sleep(ms),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    use crate::advapi32::{CloseServiceHandle, OpenSCManagerW};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE};
    use crate::types::{TRUE, FALSE};

    const SC_MANAGER_CONNECT: u32 = 0x0001;
    const SC_MANAGER_LOCK: u32 = 0x0008;
    const SC_MANAGER_ALL_ACCESS: u32 = 0x000F_003F;
    const GENERIC_EXECUTE: u32 = 0x2000_0000;
    const ERROR_INVALID_SERVICE_LOCK: u32 = 1071;
    const PAGE_STRIDE: usize = 0x4000;

    #[test]
    fn acquire_scm_lock_roundtrips_with_guest_scm_and_checks_access() {
        unsafe {
            // 1. Exact SC_MANAGER_LOCK access acquires a real DatabaseLock handle.
            let scm_lock_only = OpenSCManagerW(null(), null(), SC_MANAGER_LOCK);
            assert!(!scm_lock_only.is_null());

            let mut lock: HANDLE = 0xDEAD_BEEF_1122_3344usize as HANDLE;
            assert_eq!(AcquireSCMLock(scm_lock_only, &mut lock), ERROR_SUCCESS);
            assert!(!lock.is_null());
            assert_ne!(lock, 0xDEAD_BEEF_1122_3344usize as HANDLE);

            // Passing a DatabaseLock handle as hSCManager fails with ERROR_INVALID_HANDLE
            // and clears the output pointer.
            let mut bad_out: HANDLE = 0xCAFE_BABE_0000_0001usize as HANDLE;
            assert_eq!(AcquireSCMLock(lock, &mut bad_out), ERROR_INVALID_HANDLE);
            assert!(bad_out.is_null());

            // Unlock succeeds once, then fails with ERROR_INVALID_SERVICE_LOCK.
            assert_eq!(UnlockServiceDatabase(lock), TRUE);
            assert_eq!(UnlockServiceDatabase(lock), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_SERVICE_LOCK);

            // Re-acquiring on the same handle works cleanly.
            let mut lock2: HANDLE = null_mut();
            assert_eq!(AcquireSCMLock(scm_lock_only, &mut lock2), ERROR_SUCCESS);
            assert!(!lock2.is_null());
            assert_eq!(UnlockServiceDatabase(lock2), TRUE);
            assert_eq!(CloseServiceHandle(scm_lock_only), TRUE);

            // 2. Closed SCM handle fails with ERROR_INVALID_HANDLE and clears output.
            let mut stale_out: HANDLE = 0x1234_5678usize as HANDLE;
            assert_eq!(
                AcquireSCMLock(scm_lock_only, &mut stale_out),
                ERROR_INVALID_HANDLE
            );
            assert!(stale_out.is_null());

            // 3. GENERIC_EXECUTE and SC_MANAGER_ALL_ACCESS both grant lock rights.
            let scm_exec = OpenSCManagerW(null(), null(), GENERIC_EXECUTE);
            assert!(!scm_exec.is_null());
            let mut exec_lock: HANDLE = null_mut();
            assert_eq!(AcquireSCMLock(scm_exec, &mut exec_lock), ERROR_SUCCESS);
            assert!(!exec_lock.is_null());
            assert_eq!(UnlockServiceDatabase(exec_lock), TRUE);
            assert_eq!(CloseServiceHandle(scm_exec), TRUE);

            let scm_all = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
            assert!(!scm_all.is_null());
            let mut all_lock: HANDLE = null_mut();
            assert_eq!(AcquireSCMLock(scm_all, &mut all_lock), ERROR_SUCCESS);
            assert!(!all_lock.is_null());
            assert_eq!(UnlockServiceDatabase(all_lock), TRUE);
            assert_eq!(CloseServiceHandle(scm_all), TRUE);

            // 4. SC_MANAGER_CONNECT without SC_MANAGER_LOCK returns ERROR_ACCESS_DENIED
            // and clears caller sentinel.
            let scm_ro = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
            assert!(!scm_ro.is_null());
            let mut denied_out: HANDLE = 0x5555_6666_7777_8888usize as HANDLE;
            assert_eq!(AcquireSCMLock(scm_ro, &mut denied_out), ERROR_ACCESS_DENIED);
            assert!(denied_out.is_null());
            assert_eq!(CloseServiceHandle(scm_ro), TRUE);

            // 5. NULL / bogus SCM handles fail with ERROR_INVALID_HANDLE and clear output.
            let mut null_out: HANDLE = 0x9999_AAAAusize as HANDLE;
            assert_eq!(
                AcquireSCMLock(null_mut(), &mut null_out),
                ERROR_INVALID_HANDLE
            );
            assert!(null_out.is_null());

            let mut bogus_out: HANDLE = 0xBBBB_CCCCusize as HANDLE;
            assert_eq!(
                AcquireSCMLock(0xDEAD_0001usize as HANDLE, &mut bogus_out),
                ERROR_INVALID_HANDLE
            );
            assert!(bogus_out.is_null());
        }
    }

    #[test]
    fn acquire_scm_lock_handles_unaligned_and_guard_page_outputs() {
        unsafe {
            let scm = OpenSCManagerW(null(), null(), SC_MANAGER_LOCK);
            assert!(!scm.is_null());

            // NULL output pointer fails without faulting or leaking.
            assert_eq!(AcquireSCMLock(scm, null_mut()), ERROR_INVALID_PARAMETER);

            // Odd-aligned (+1) output buffer with canary bytes on both sides.
            let mut odd = [0xA5u8; 1 + size_of::<HANDLE>() + 1];
            let odd_ptr = odd.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(AcquireSCMLock(scm, odd_ptr), ERROR_SUCCESS);
            assert_eq!(odd[0], 0xA5);
            assert_eq!(odd[odd.len() - 1], 0xA5);
            let odd_lock = odd_ptr.read_unaligned();
            assert!(!odd_lock.is_null());
            assert_eq!(UnlockServiceDatabase(odd_lock), TRUE);

            // Failing call into odd-aligned buffer clears handle without touching canaries.
            assert_eq!(AcquireSCMLock(null_mut(), odd_ptr), ERROR_INVALID_HANDLE);
            assert_eq!(odd[0], 0xA5);
            assert_eq!(odd[odd.len() - 1], 0xA5);
            assert!(odd_ptr.read_unaligned().is_null());

            // 3 contiguous 0x4000-byte pages: [0] RW, [1] PAGE_NOACCESS, [2] PAGE_READONLY.
            let base = VirtualAlloc(
                null_mut(),
                3 * PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!base.is_null());
            let noacc = base.add(PAGE_STRIDE);
            let ro = base.add(2 * PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(noacc.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            assert_eq!(
                VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            // Exact tail placement right before PAGE_NOACCESS succeeds.
            let tail_out = noacc.sub(size_of::<HANDLE>()).cast::<HANDLE>();
            assert_eq!(AcquireSCMLock(scm, tail_out), ERROR_SUCCESS);
            let tail_lock = tail_out.read_unaligned();
            assert!(!tail_lock.is_null());
            assert_eq!(UnlockServiceDatabase(tail_lock), TRUE);

            // Guard-page and read-only output rejections without faulting.
            assert_eq!(
                AcquireSCMLock(scm, noacc.cast::<HANDLE>()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AcquireSCMLock(scm, ro.cast::<HANDLE>()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AcquireSCMLock(scm, noacc.sub(4).cast::<HANDLE>()),
                ERROR_INVALID_PARAMETER
            );

            assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);
        }
    }

    #[test]
    fn acquire_scm_lock_retries_locked_database_and_revalidates_output() {
        unsafe {
            let fake_scm = 0x1000usize as HANDLE;
            let fake_lock = 0x2000usize as HANDLE;

            // 1. Transient ERROR_SERVICE_DATABASE_LOCKED succeeds on 3rd attempt (2 sleeps of 500ms).
            let mut out: HANDLE = 0x9999usize as HANDLE;
            let mut tries = 0usize;
            let mut sleeps = Vec::new();
            let rc = acquire_scm_lock_impl(
                fake_scm,
                &mut out,
                |_| {
                    tries += 1;
                    if tries < 3 {
                        teb::set_last_error(ERROR_SERVICE_DATABASE_LOCKED);
                        null_mut()
                    } else {
                        fake_lock
                    }
                },
                |_| TRUE,
                |ms| sleeps.push(ms),
            );
            assert_eq!(rc, ERROR_SUCCESS);
            assert_eq!(out, fake_lock);
            assert_eq!(tries, 3);
            assert_eq!(sleeps, vec![LOCK_RETRY_DELAY_MS, LOCK_RETRY_DELAY_MS]);

            // The unprefixed Windows 2000 export stops after five retries.
            let mut tries = 0;
            let mut delays = Vec::new();
            let status = acquire_scm_lock_impl(
                fake_scm, &mut out,
                |_| {
                    tries += 1;
                    teb::set_last_error(ERROR_SERVICE_DATABASE_LOCKED);
                    null_mut()
                },
                |_| panic!("no lock acquired"),
                |ms| delays.push(ms),
            );
            assert_eq!(status, ERROR_SERVICE_DATABASE_LOCKED);
            assert!(out.is_null());
            assert_eq!(tries, 6);
            assert_eq!(delays, [500; 5]);

            // If output page becomes read-only before publication, releases lock cleanly.
            let page = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut HANDLE;
            assert!(!page.is_null());
            let mut unlocked: Vec<HANDLE> = Vec::new();
            let rc4 = acquire_scm_lock_impl(
                fake_scm,
                page,
                |_| {
                    let mut old = 0u32;
                    assert_eq!(
                        VirtualProtect(page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
                        TRUE
                    );
                    fake_lock
                },
                |h| {
                    unlocked.push(h);
                    TRUE
                },
                |_| {},
            );
            assert_eq!(rc4, ERROR_INVALID_PARAMETER);
            assert_eq!(unlocked, vec![fake_lock]);
            assert_eq!(VirtualFree(page.cast(), 0, MEM_RELEASE), TRUE);
        }
    }
}
