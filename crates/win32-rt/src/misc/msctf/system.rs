//! Guest-local TSF system helpers for `msctf.dll`.
//!
//! Covers verified entry points from Microsoft TSF / ReactOS `base/ctf/msctf`
//! (`TF_GetGlobalCompartment`, `TF_GetInputScope`, `TF_InvalidAssemblyListCache`,
//! `TF_CreateCicLoadMutex`, `TF_InitSystem`, `TF_IsCtfmonRunning`).
//!
//! All state stays strictly guest-local: no host `ctfmon.exe` process probing,
//! no WinLogon / host session inspection. Only a guest can run the input applet.

use super::{input_scope, mlng, thread_mgr};
use crate::kernel32::threads;
use crate::strings::to_wide_z;
use crate::types::*;
use crate::user32::guest;
use std::ffi::c_void;
use std::ptr::{null_mut, write_unaligned};
use std::sync::atomic::{AtomicBool, Ordering};

static TSF_SYSTEM_INITIALIZED: AtomicBool = AtomicBool::new(false);

pub unsafe extern "win64" fn TF_GetGlobalCompartment(pp_comp_mgr: *mut *mut c_void) -> HRESULT {
    thread_mgr::global_compartment_mgr(pp_comp_mgr)
}

pub unsafe extern "win64" fn TF_GetInputScope(
    hwnd: HWND,
    pp_input_scope: *mut *mut c_void,
) -> HRESULT {
    input_scope::get_interface(hwnd, pp_input_scope)
}

pub unsafe extern "win64" fn TF_InvalidAssemblyListCache() -> HRESULT {
    mlng::invalidate_cache();
    S_OK
}

pub unsafe extern "win64" fn TF_CreateCicLoadMutex(pf_winlogon: *mut BOOL) -> HANDLE {
    if !pf_winlogon.is_null() {
        if !guest::valid(pf_winlogon as usize, std::mem::size_of::<BOOL>(), true) {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        // Synthetic guest-local interactive desktop, never a host WinLogon desktop.
        write_unaligned(pf_winlogon, FALSE);
    }
    let name = to_wide_z("Local\\MSCTF.CicLoadMutex");
    threads::CreateMutexW(null_mut(), FALSE, name.as_ptr())
}

pub unsafe extern "win64" fn TF_InitSystem() -> BOOL {
    let hr = mlng::TF_InitMlngInfo();
    if hr < 0 {
        return FALSE;
    }
    TSF_SYSTEM_INITIALIZED.store(true, Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn TF_IsCtfmonRunning() -> BOOL {
    TSF_SYSTEM_INITIALIZED.load(Ordering::Acquire) as BOOL
}

// Keep a read share through process creation. Neither image may come from
// PATH, a DOS device redirect, a link, or a removable mount.
fn system_image(name: &str) -> Option<(std::fs::File, std::sync::Arc<crate::kernel32::file::FileShareLease>)> {
    use crate::kernel32::file::{guest_dos_target, reserve_file_share};
    use std::os::fd::AsFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let root = crate::path::fixed_mount_root(name)?.canonicalize().ok()?;
    let host = crate::misc::shell32::checked_host(name, false).ok()?;
    if guest_dos_target(name.to_owned()) != name
        || crate::path::to_host(name)? != host
        || !host.canonicalize().ok()?.starts_with(root)
    {
        return None;
    }
    let before = host.symlink_metadata().ok()?;
    if !before.is_file() {
        return None;
    }
    let mut file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&host).ok()?;
    let lease = reserve_file_share(file.as_fd(), 0x8000_0000, 1).ok()?;
    let opened = file.metadata().ok()?;
    if (opened.dev(), opened.ino()) != (before.dev(), before.ino())
        || pe_image::probe_pe_arch_open(&mut file).ok()? != pe_image::PeArchProbe::Amd64Pe32Plus
    {
        return None;
    }
    Some((file, lease))
}

// msctf x64 0x94c90 / 0xbbc48. The HRESULT describes launching the
// interactive user's guest process. The applet runs asynchronously.
pub unsafe extern "win64" fn TF_RunInputCPL() -> HRESULT {
    const INTERACTIVE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 4, 0, 0, 0];
    const APP: &str = r"C:\Windows\System32\Rundll32.exe";
    const INPUT: &str = r"C:\Windows\System32\input.dll";
    let mut member = FALSE;
    if crate::advapi32::CheckTokenMembership(null_mut(), INTERACTIVE.as_ptr().cast(), &mut member)
        == FALSE || member == FALSE
    {
        return E_FAIL;
    }
    let (Some(_app), Some(_input)) = (system_image(APP), system_image(INPUT)) else {
        return E_FAIL;
    };
    let app = to_wide_z(APP);
    let mut cmd = to_wide_z(&format!("RunDll32.exe shell32.dll,Control_RunDLL {INPUT}"));
    let mut startup = [0u8; 104];
    startup[..4].copy_from_slice(&104u32.to_le_bytes());
    startup[60..64].copy_from_slice(&1u32.to_le_bytes()); // STARTF_USESHOWWINDOW
    startup[64..66].copy_from_slice(&5u16.to_le_bytes()); // SW_SHOW
    let mut info = [0usize; 3]; // PROCESS_INFORMATION: two handles and two DWORDs
    if crate::kernel32::process::CreateProcessW(
        app.as_ptr(), cmd.as_mut_ptr(), null_mut(), null_mut(), FALSE,
        0x20, null_mut(), std::ptr::null(), startup.as_mut_ptr().cast(), info.as_mut_ptr().cast(),
    ) == FALSE {
        return E_FAIL;
    }
    threads::CloseHandle(info[1] as HANDLE);
    threads::CloseHandle(info[0] as HANDLE);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msctf::abi::{guid_as_ptr, ITfCompartmentMgrVtbl};
    use crate::misc::msctf::context::ITfCompartmentVtbl;
    use crate::misc::msctf::{
        SetInputScope, TF_CreateThreadMgr, TF_InitMlngInfo, TF_MlngInfoCount,
    };
    use crate::misc::ole32::CoTaskMemFree;
    use crate::user32::window::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

    #[repr(C)]
    #[allow(dead_code)]
    struct TestInputScopeVtbl {
        qi: unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
        release: unsafe extern "win64" fn(*mut c_void) -> u32,
        get_scopes: unsafe extern "win64" fn(*mut c_void, *mut *mut i32, *mut u32) -> HRESULT,
    }

    #[test]
    fn verified_msctf_exports_bind_and_blocked_stay_wine_stubs() {
        for (name, expected) in [
            ("TF_GetGlobalCompartment", TF_GetGlobalCompartment as *const ()),
            ("TF_GetInputScope", TF_GetInputScope as *const ()),
            (
                "TF_InvalidAssemblyListCache",
                TF_InvalidAssemblyListCache as *const (),
            ),
            ("TF_CreateCicLoadMutex", TF_CreateCicLoadMutex as *const ()),
            ("TF_InitSystem", TF_InitSystem as *const ()),
            ("TF_IsCtfmonRunning", TF_IsCtfmonRunning as *const ()),
            ("TF_RunInputCPL", TF_RunInputCPL as *const ()),
            (
                "TF_GetMlngIconIndex",
                mlng::TF_GetMlngIconIndex as *const (),
            ),
            ("TF_InatExtractIcon", mlng::TF_InatExtractIcon as *const ()),
        ] {
            let ptr = crate::lookup("msctf.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        for blocked in [
            "TF_DllDetachInOther",
            "TF_IsInMarshaling",
        ] {
            let ptr = crate::lookup("msctf.dll", blocked).expect(blocked);
            assert!(crate::is_wine_stub(ptr), "{blocked} must remain wine stub");
        }
    }

    #[test]
    fn global_compartment_shares_store_and_handles_unaligned_output() {
        unsafe {
            assert_eq!(TF_GetGlobalCompartment(null_mut()), E_INVALIDARG);

            let mut raw = [0xaau8; 16];
            let unaligned_out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(TF_GetGlobalCompartment(unaligned_out), S_OK);
            let mgr = unaligned_out.read_unaligned();
            assert!(!mgr.is_null());

            let guid = crate::com::guid("4b6c92d4-37f6-4b88-90ce-1234567890ab");
            let vt = &*(*(mgr as *const *const ITfCompartmentMgrVtbl));
            let mut comp: *mut c_void = null_mut();
            assert_eq!((vt.get_compartment)(mgr, guid_as_ptr(&guid), &mut comp), S_OK);
            assert!(!comp.is_null());

            let cvt = &*(*(comp as *const *const ITfCompartmentVtbl));
            let mut var_in = [0u8; 24];
            var_in[0..2].copy_from_slice(&3u16.to_le_bytes()); // VT_I4
            var_in[8..12].copy_from_slice(&0x42i32.to_le_bytes());
            assert_eq!((cvt.set_value)(comp, 1, var_in.as_ptr()), S_OK);

            // Read back through a second TF_GetGlobalCompartment handle.
            let mut mgr2: *mut c_void = null_mut();
            assert_eq!(TF_GetGlobalCompartment(&mut mgr2), S_OK);
            let vt2 = &*(*(mgr2 as *const *const ITfCompartmentMgrVtbl));
            let mut comp2: *mut c_void = null_mut();
            assert_eq!((vt2.get_compartment)(mgr2, guid_as_ptr(&guid), &mut comp2), S_OK);
            let cvt2 = &*(*(comp2 as *const *const ITfCompartmentVtbl));
            let mut var_out = [0u8; 24];
            assert_eq!((cvt2.get_value)(comp2, var_out.as_mut_ptr()), S_OK);
            assert_eq!(u16::from_le_bytes([var_out[0], var_out[1]]), 3);
            assert_eq!(
                i32::from_le_bytes([var_out[8], var_out[9], var_out[10], var_out[11]]),
                0x42
            );

            (cvt2.release)(comp2);
            (vt2.release)(mgr2);
            (cvt.release)(comp);
            (vt.release)(mgr);

            // Confirm TF_CreateThreadMgr still works cleanly alongside global compartment.
            let mut tm: *mut c_void = null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm), S_OK);
            assert!(!tm.is_null());
            let tm_vt = &*(*(tm as *const *const crate::misc::msctf::thread_mgr::ITfThreadMgrExVtbl));
            (tm_vt.release)(tm);
        }
    }

    #[test]
    fn get_input_scope_returns_default_and_assigned_scopes() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(TF_GetInputScope(null_mut(), null_mut()), E_INVALIDARG);
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(TF_GetInputScope(null_mut(), &mut out), E_INVALIDARG);
            assert!(out.is_null());

            let hwnd = CreateWindowExW(
                0,
                to_wide_z("Static").as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                10,
                10,
                HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());

            // Unassigned window -> default scope [0].
            assert_eq!(TF_GetInputScope(hwnd, &mut out), S_OK);
            assert!(!out.is_null());
            let vt = &*(*(out as *const *const TestInputScopeVtbl));
            let mut ids: *mut i32 = null_mut();
            let mut count = 0u32;
            assert_eq!((vt.get_scopes)(out, &mut ids, &mut count), S_OK);
            assert_eq!(count, 1);
            assert_eq!(ids.read_unaligned(), 0);
            CoTaskMemFree(ids.cast());
            (vt.release)(out);

            // Assign IS_NUMBER (29) and read via unaligned out pointer.
            assert_eq!(SetInputScope(hwnd, 29), S_OK);
            let mut raw = [0u8; 16];
            let unaligned = raw.as_mut_ptr().add(3).cast::<*mut c_void>();
            assert_eq!(TF_GetInputScope(hwnd, unaligned), S_OK);
            let obj = unaligned.read_unaligned();
            let vt2 = &*(*(obj as *const *const TestInputScopeVtbl));
            assert_eq!((vt2.get_scopes)(obj, &mut ids, &mut count), S_OK);
            assert_eq!(count, 1);
            assert_eq!(ids.read_unaligned(), 29);
            CoTaskMemFree(ids.cast());
            (vt2.release)(obj);

            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn cic_mutex_init_system_and_assembly_cache_invalidation_work() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Unaligned BOOL output for TF_CreateCicLoadMutex.
            let mut raw = [0x7fu8; 8];
            let flag_ptr = raw.as_mut_ptr().add(1).cast::<BOOL>();
            let h = TF_CreateCicLoadMutex(flag_ptr);
            assert!(!h.is_null());
            assert_eq!(flag_ptr.read_unaligned(), FALSE);
            assert_eq!((raw[0], raw[5]), (0x7f, 0x7f));
            assert_eq!(threads::CloseHandle(h), TRUE);

            // Null flag pointer is allowed.
            let h2 = TF_CreateCicLoadMutex(null_mut());
            assert!(!h2.is_null());
            assert_eq!(threads::CloseHandle(h2), TRUE);

            // Cache invalidation clears mlng snapshot; TF_InitSystem repopulates and sets ctfmon state.
            assert_eq!(TF_InitMlngInfo(), S_OK);
            assert!(TF_MlngInfoCount() > 0);
            assert_eq!(TF_InvalidAssemblyListCache(), S_OK);
            assert_eq!(TF_MlngInfoCount(), 0);
            assert_eq!(TF_InitSystem(), TRUE);
            assert!(TF_MlngInfoCount() > 0);
            assert_eq!(TF_IsCtfmonRunning(), TRUE);
        }
    }
}
