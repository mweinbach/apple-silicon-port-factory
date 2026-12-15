//! Guest-local `imm32.dll!CtfImmGetTMAEFlags` implementation replacing the Wine 12 stub.
//!
//! # Static ABI & Behavior Verification
//! Verified via read-only `xcrun llvm-objdump` against SHA-256 verified retail Windows x64
//! `imm32.dll` (`676b997f913bef15fef33edf7dc93ca45649552d2b11df177a6ac5becc72d788`,
//! `imm32.pdb` `25CADF3461984B627EDDA4DCD483EFFA1`) and retail x64 `msctf.dll`
//! (`c36731b8f82b34eea648282f9ea2dc5cd6662bb44daa5cecbbfa006ae7f4eee8`,
//! `msctf.pdb` `58392545FF01604611B51A4DF33453861`):
//!
//! - **Export**: `DWORD WINAPI CtfImmGetTMAEFlags(void)` (`imm32.dll` ord `#26`, RVA `0x60b0`).
//!   Computes a 32-bit `TF_TMAE_*` / `TF_TMF_*` bitmask from four sources:
//!   1. `TF_TMAE_COMLESS` (`0x0000_0008`, bit 3) via `imm32!IsComLessMode` (RVA `0x61ec`):
//!      - `msctf!TF_GetAppCompatFlags` (RVA `0x11f50`) bit `0x4` read from
//!        `HKLM\SOFTWARE\Microsoft\CTF\Compatibility\<exe_leaf>` `REG_DWORD` value
//!        `"Compatibility"` (strings `0x105750`, `0x109bb8`), OR
//!      - Per-thread COM-less bit (`TEB+0x800` bit 13, `0x2000`), set by
//!        `imm32!CanCreateThreadMgr` (RVA `0x6024`) when `CtfImmCoInitialize` calls
//!        `CoInitializeEx(NULL, COINIT_APARTMENTTHREADED)` on an explicitly initialized
//!        MTA thread and observes `RPC_E_CHANGED_MODE` (`0x80010106`).
//!      - Note: `imm32!CtfImmSetAppCompatFlags` (RVA `0xa040`) writes `g_aimm_compat_flags`
//!        (`0x1800255f8`, bits `0x0F00_0000`), which is consumed only by
//!        `imm32!ImmGetAppCompatFlags` (RVA `0x344b`) and does **not** feed
//!        `CtfImmGetTMAEFlags`.
//!   2. `TF_TMAE_SECUREMODE` (`0x0000_0002`, bit 1):
//!      - `win32u!NtUserGetThreadState(0xd)` (`THREADSTATE_ISWINLOGON`) non-zero, OR
//!      - `imm32!IsLocalSystem` (RVA `0x6230`): `CheckTokenMembership(NULL, S-1-5-18, &member)`.
//!   3. Bit 31 (`0x8000_0000`):
//!      - `gpsi->dwSRVIFlags & 0x400`, tested together with `TF_TMAE_SECUREMODE` (`0x2`) by
//!        `msctf!IsSecureDesktop` (RVA `0x202f0`: `(flags & 0x8000_0002) == 0x8000_0002`).
//!   4. `TF_TMF_IMMERSIVEMODE` (`0x4000_0000`, bit 30) via `imm32!IsLegacyIMEDisabled`
//!      (RVA `0x6124`):
//!      - Per-thread legacy-IME-disabled bit (`TEB+0x800` bit 15 `0x8000`, set by
//!        `imm32!ImmDisableLegacyIME` at RVA `0x9e60`), checked first;
//!      - Else skipped if `CtfImmTIMActivate` already activated on the thread (`TEB+0x800`
//!        bit 8 `0x100`);
//!      - Else `user32!#2521` (`GetProcessUIContextInformation`) reporting
//!        `PROCESS_UICONTEXT_IMMERSIVE` (`1`), OR `GetProcessMitigationPolicy(
//!        GetCurrentProcess(), ProcessExtensionPointDisablePolicy /* 6 */, ...)` bit 0.
//!
//! # Real Producers & Consumers
//! - **Producers in `win32-rt`**: `imm32!ImmDisableLegacyIME` (`legacy::legacy_disabled`),
//!   guest registry `HKLM\SOFTWARE\Microsoft\CTF\Compatibility\<exe>` `"Compatibility"`,
//!   explicit MTA apartment (`ole32!CoInitializeEx(NULL, COINIT_MULTITHREADED)`) combined with
//!   successful TIM activation (`imm32!CtfImmTIMActivate`),
//!   `win32u!NtUserGetThreadState(0xd)`, `advapi32!CheckTokenMembership(NULL, S-1-5-18, ...)`,
//!   `win32u!GetProcessUIContextInformation`, and `kernel32!GetProcessMitigationPolicy(6)`.
//! - **Consumers**: Retail `imm32!CtfImmTIMActivate` (RVA `0x5ef4`) and `msctf.dll`
//!   (`TF_CreateThreadMgr` `0x22852`, `CThreadInputMgr::CreateInstance` `0x2299d`,
//!   `CThreadInputMgr::ActivateEx_P` `0x85caa`, `CicBridge::InitIMMX` `0x1484e`,
//!   `IsSecureDesktop` `0x202f0`). In `win32-rt`, `ITfThreadMgrEx::ActivateEx` /
//!   `GetActiveFlags` and `msctf!TF_GetThreadFlags` consume `TF_TMF_IMMERSIVEMODE`
//!   (`0x4000_0000` -> `TF_TFLAG_IMMERSIVEMODE = 0x4`).
//!
//! # Documented Limits
//! - Strictly guest-local: no Winlogon/secure desktop `SERVERINFO` exists in the standalone
//!   guest runtime, so bit 31 (`0x8000_0000`) stays `0` and `NtUserGetThreadState(0xd)`
//!   currently returns `0`.
//! - `HKLM\SOFTWARE\Microsoft\CTF\Compatibility\<exe>` is read live from the guest registry
//!   rather than permanently cached per-process so runtime registry updates and sibling tests
//!   stay deterministic.

use crate::advapi32::{CheckTokenMembership, RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::module::GetModuleFileNameW;
use crate::kernel32::process::{GetCurrentProcess, GetProcessMitigationPolicy};
use crate::misc::combase::CoGetApartmentType;
use crate::misc::win32u::{
    GetProcessUIContextInformation, NtUserGetThreadState, ProcessUiContextInformation,
    PROCESS_UICONTEXT_IMMERSIVE,
};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{BOOL, FALSE, HANDLE, S_OK};
use std::ffi::c_void;
use std::ptr;

const TF_TMAE_SECUREMODE: u32 = 0x0000_0002;
const TF_TMAE_COMLESS: u32 = 0x0000_0008;
const TF_TMF_IMMERSIVEMODE: u32 = 0x4000_0000;

const TF_APPCOMPAT_COMLESS: u32 = 0x0000_0004;
const THREADSTATE_ISWINLOGON: u32 = 0x0000_000d;
const PROCESS_EXTENSION_POINT_DISABLE_POLICY: u32 = 6;

const APTTYPE_MTA: i32 = 1;
const APTTYPEQUALIFIER_NONE: i32 = 0;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_DWORD: u32 = 4;
const CTF_COMPAT_KEY_PREFIX: &str = r"SOFTWARE\Microsoft\CTF\Compatibility\";

/// Well-known `NT AUTHORITY\SYSTEM` SID (`S-1-5-18`, 12 bytes).
const LOCAL_SYSTEM_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];

fn leaf_from_wide(path: &[u16]) -> Option<String> {
    let start = path
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
        .map_or(0, |i| i + 1);
    let tail = &path[start..];
    if tail.is_empty() {
        return None;
    }
    Some(String::from_utf16_lossy(tail))
}

unsafe fn current_exe_leaf_name() -> Option<String> {
    let mut buf = [0u16; 1024];
    let len = GetModuleFileNameW(ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) as usize;
    if len > 0 && len < buf.len() {
        if let Some(leaf) = leaf_from_wide(&buf[..len]) {
            return Some(leaf);
        }
    }
    crate::process::try_config().and_then(|cfg| {
        let leaf = cfg.exe_path.rsplit(['\\', '/']).next().unwrap_or("");
        (!leaf.is_empty()).then(|| leaf.to_owned())
    })
}

unsafe fn ctf_compat_flags_for_exe(exe_leaf: &str) -> u32 {
    if exe_leaf.is_empty() {
        return 0;
    }
    let subkey = to_wide_z(&format!("{CTF_COMPAT_KEY_PREFIX}{exe_leaf}"));
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        KEY_READ,
        &mut hkey,
    ) != 0
        || hkey.is_null()
    {
        return 0;
    }
    let value_name = to_wide_z("Compatibility");
    let mut reg_type: u32 = 0;
    let mut data = [0u8; 4];
    let mut data_len: u32 = 4;
    let status = RegQueryValueExW(
        hkey,
        value_name.as_ptr(),
        ptr::null_mut(),
        &mut reg_type,
        data.as_mut_ptr(),
        &mut data_len,
    );
    let _ = RegCloseKey(hkey);
    if status == 0 && reg_type == REG_DWORD && data_len == 4 {
        u32::from_le_bytes(data)
    } else {
        0
    }
}

pub(super) unsafe fn is_explicit_mta_apartment() -> bool {
    let mut apt_type: i32 = 0;
    let mut qualifier: i32 = 0;
    CoGetApartmentType(&mut apt_type, &mut qualifier) == S_OK
        && apt_type == APTTYPE_MTA
        && qualifier == APTTYPEQUALIFIER_NONE
}

unsafe fn is_com_less_mode() -> bool {
    if let Some(leaf) = current_exe_leaf_name() {
        if (ctf_compat_flags_for_exe(&leaf) & TF_APPCOMPAT_COMLESS) != 0 {
            return true;
        }
    }
    // Retail `CanCreateThreadMgr` (RVA `0x6024`) latches COM-less mode (TEB+0x800 bit 13)
    // when activating TSF on an explicit MTA thread where `CoInitializeEx(STA)` fails with
    // `RPC_E_CHANGED_MODE`.
    super::ctf::tim_comless()
}

unsafe fn is_local_system() -> bool {
    let mut is_member: BOOL = FALSE;
    let ok = CheckTokenMembership(
        ptr::null_mut(),
        LOCAL_SYSTEM_SID.as_ptr().cast::<c_void>(),
        &mut is_member,
    );
    ok != FALSE && is_member != FALSE
}

unsafe fn is_legacy_ime_disabled() -> bool {
    // Retail `IsLegacyIMEDisabled` (RVA `0x6124`):
    // 1. `ImmDisableLegacyIME` (TEB+0x800 bit 15) takes precedence even after TIM activation.
    if super::legacy::legacy_disabled() {
        return true;
    }
    // 2. Once Cicero/TIM is already active on this thread (TEB+0x800 bit 8), do not
    //    retroactively flip legacy-IME-disabled from process UI/mitigation policy.
    if super::ctf::cicero_started_in_thread() {
        return false;
    }
    let process = GetCurrentProcess();
    let mut ui_ctx = ProcessUiContextInformation::default();
    if GetProcessUIContextInformation(process, &mut ui_ctx) != FALSE
        && ui_ctx.process_ui_context == PROCESS_UICONTEXT_IMMERSIVE
    {
        return true;
    }
    let mut ext_policy: u32 = 0;
    if GetProcessMitigationPolicy(
        process,
        PROCESS_EXTENSION_POINT_DISABLE_POLICY,
        (&mut ext_policy as *mut u32).cast::<c_void>(),
        std::mem::size_of::<u32>(),
    ) != FALSE
        && (ext_policy & 1) != 0
    {
        return true;
    }
    false
}

/// Returns the Cicero / TSF Thread Manager activation flags (`TF_TMAE_*` / `TF_TMF_*`)
/// for the calling thread (`imm32.dll` ord `#26`, RVA `0x60b0`).
pub unsafe extern "win64" fn CtfImmGetTMAEFlags() -> u32 {
    let saved_err = last_error();
    let mut flags = 0u32;

    if is_com_less_mode() {
        flags |= TF_TMAE_COMLESS;
    }
    if NtUserGetThreadState(THREADSTATE_ISWINLOGON) != 0 || is_local_system() {
        flags |= TF_TMAE_SECUREMODE;
    }
    if is_legacy_ime_disabled() {
        flags |= TF_TMF_IMMERSIVEMODE;
    }

    set_last_error(saved_err);
    flags
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::threads::GetCurrentThreadId;
    use super::super::ctf::{
        CtfImmLastEnabledWndDestroy, CtfImmSetAppCompatFlags, CtfImmSetCiceroStartInThread,
        CtfImmTIMActivate,
    };
    use super::super::legacy::{ImmDisableLegacyIME, ImmDisableTextFrameService};
    use crate::misc::msctf::{TF_CreateThreadMgr, TF_GetThreadFlags};
    use crate::misc::ole32::{CoInitializeEx, CoUninitialize};
    use crate::types::{HRESULT, HWND, TRUE};

    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_SZ: u32 = 1;
    const COINIT_MULTITHREADED: u32 = 0;
    const COINIT_APARTMENTTHREADED: u32 = 2;
    const TF_TMF_ACTIVATED: u32 = 0x8000_0000;
    const TF_TFLAG_IMMERSIVEMODE: u32 = 0x0000_0004;

    #[repr(C)]
    struct TestThreadMgrExVtbl {
        _query_interface: unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT,
        _add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
        release: unsafe extern "win64" fn(*mut c_void) -> u32,
        _activate: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT,
        deactivate: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
        _create_document_mgr: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        _enum_document_mgrs: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        _get_focus: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        _set_focus: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT,
        _associate_focus: unsafe extern "win64" fn(*mut c_void, HWND, *mut c_void, *mut *mut c_void) -> HRESULT,
        _is_thread_focus: unsafe extern "win64" fn(*mut c_void, *mut BOOL) -> HRESULT,
        _get_function_provider: unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT,
        _enum_function_providers: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        _get_global_compartment: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        activate_ex: unsafe extern "win64" fn(*mut c_void, *mut u32, u32) -> HRESULT,
        get_active_flags: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT,
    }
    const _: () = assert!(std::mem::size_of::<TestThreadMgrExVtbl>() == 16 * std::mem::size_of::<usize>());

    #[test]
    fn tmae_flags_export_binds_and_is_not_wine_stub() {
        let ptr = crate::lookup("imm32.dll", "CtfImmGetTMAEFlags")
            .expect("CtfImmGetTMAEFlags export");
        assert_eq!(ptr, CtfImmGetTMAEFlags as *const ());
        assert!(
            !crate::is_wine_stub(ptr),
            "CtfImmGetTMAEFlags must not be wine stub"
        );
    }

    #[test]
    fn tmae_flags_legacy_disable_thread_isolation_and_msctf_consumer() {
        // Fresh thread: default flags are 0, LastError is preserved, ImmDisableLegacyIME sets
        // TF_TMF_IMMERSIVEMODE (0x4000_0000), and msctf consumes that exact flag.
        std::thread::spawn(|| unsafe {
            set_last_error(0x5a5a_1234);
            assert_eq!(CtfImmGetTMAEFlags(), 0);
            assert_eq!(last_error(), 0x5a5a_1234);

            // CtfImmSetAppCompatFlags writes g_aimm_compat_flags (not TMAE flags).
            CtfImmSetAppCompatFlags(0x0300_0000);
            assert_eq!(CtfImmGetTMAEFlags(), 0);
            CtfImmSetAppCompatFlags(0x0000_0004);
            assert_eq!(CtfImmGetTMAEFlags(), 0);
            CtfImmSetAppCompatFlags(0);

            // Enable legacy IME disable before any top-level window creation.
            assert_eq!(ImmDisableLegacyIME(), TRUE);
            let flags = CtfImmGetTMAEFlags();
            assert_eq!(flags, TF_TMF_IMMERSIVEMODE);
            assert_eq!(last_error(), 0x5a5a_1234);

            // Feed CtfImmGetTMAEFlags() into msctf ITfThreadMgrEx::ActivateEx and observe
            // both GetActiveFlags and TF_GetThreadFlags.
            let mut tm_raw: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm_raw), S_OK);
            assert!(!tm_raw.is_null());
            let vt = &*(*(tm_raw as *const *const TestThreadMgrExVtbl));
            let mut cid = 0u32;
            assert_eq!((vt.activate_ex)(tm_raw, &mut cid, flags), S_OK);
            let mut active = 0u32;
            assert_eq!((vt.get_active_flags)(tm_raw, &mut active), S_OK);
            assert_eq!(active, TF_TMF_IMMERSIVEMODE | TF_TMF_ACTIVATED);

            let mut f1 = 0u32;
            assert_eq!(
                TF_GetThreadFlags(GetCurrentThreadId(), &mut f1, ptr::null_mut(), ptr::null_mut()),
                TRUE
            );
            assert_ne!(f1 & TF_TFLAG_IMMERSIVEMODE, 0);

            // Calling CtfImmTIMActivate after ImmDisableLegacyIME keeps TF_TMF_IMMERSIVEMODE.
            assert_eq!(CtfImmTIMActivate(0x0409_0409), S_OK);
            assert_eq!(CtfImmGetTMAEFlags(), TF_TMF_IMMERSIVEMODE);

            assert_eq!(CtfImmLastEnabledWndDestroy(FALSE), S_OK);
            assert_eq!((vt.deactivate)(tm_raw), S_OK);
            (vt.release)(tm_raw);
        })
        .join()
        .unwrap();

        // Sibling thread remains unaffected (strict per-thread isolation).
        std::thread::spawn(|| unsafe {
            assert_eq!(CtfImmGetTMAEFlags(), 0);

            // Late ImmDisableLegacyIME after top-level window creation fails and leaves flags 0.
            super::super::initialize_window_context();
            assert_eq!(ImmDisableLegacyIME(), FALSE);
            assert_eq!(CtfImmGetTMAEFlags(), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn tim_owns_only_its_own_activation() {
        std::thread::spawn(|| unsafe {
            let mut tm = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm), S_OK);
            let vt = &*(*(tm as *const *const TestThreadMgrExVtbl));
            let mut cid = 0;
            assert_eq!((vt.activate_ex)(tm, &mut cid, 0), S_OK);
            assert_eq!(CtfImmTIMActivate(0), S_OK);
            assert_eq!(CtfImmLastEnabledWndDestroy(TRUE), S_OK);
            assert_eq!(CtfImmLastEnabledWndDestroy(FALSE), S_OK);
            super::super::clear_thread_state();
            // The bridge detached, but the direct activation still belongs to us.
            assert_eq!(CtfImmLastEnabledWndDestroy(FALSE), S_OK);
            assert_eq!((vt.deactivate)(tm), S_OK);
            let mut flags = u32::MAX;
            assert_eq!((vt.get_active_flags)(tm, &mut flags), S_OK);
            assert_eq!(flags, 0);
            assert_eq!((vt.release)(tm), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn tmae_flags_comless_from_mta_and_registry_compat() {
        // Explicit MTA + active TSF sets TF_TMAE_COMLESS (0x8); MTA before TSF activation,
        // CtfImmSetCiceroStartInThread alone, disabled TSF, and STA + TSF all stay 0.
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(ptr::null_mut(), COINIT_MULTITHREADED), S_OK);
            assert_eq!(CtfImmGetTMAEFlags(), 0);

            // Override bit 9 alone does not latch COM-less mode.
            CtfImmSetCiceroStartInThread(TRUE);
            assert_eq!(CtfImmGetTMAEFlags(), 0);
            CtfImmSetCiceroStartInThread(FALSE);

            // Activating TSF on an MTA thread reports TF_TMAE_COMLESS; deactivating clears it.
            assert_eq!(CtfImmTIMActivate(0x0409_0409), S_OK);
            assert_eq!(CtfImmGetTMAEFlags(), TF_TMAE_COMLESS);
            assert_eq!(CtfImmLastEnabledWndDestroy(FALSE), S_OK);
            assert_eq!(CtfImmGetTMAEFlags(), 0);

            // Combine ImmDisableLegacyIME with MTA + TSF activation on the same thread.
            assert_eq!(ImmDisableLegacyIME(), TRUE);
            assert_eq!(CtfImmGetTMAEFlags(), TF_TMF_IMMERSIVEMODE);
            assert_eq!(CtfImmTIMActivate(0x0409_0409), S_OK);
            assert_eq!(CtfImmGetTMAEFlags(), TF_TMF_IMMERSIVEMODE | TF_TMAE_COMLESS);

            assert_eq!(CtfImmLastEnabledWndDestroy(FALSE), S_OK);
            CoUninitialize();
        })
        .join()
        .unwrap();

        // Negative contrast: STA + TSF does not set TF_TMAE_COMLESS.
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(CtfImmTIMActivate(0x0409_0409), S_OK);
            assert_eq!(CtfImmGetTMAEFlags(), 0);
            assert_eq!(CtfImmLastEnabledWndDestroy(FALSE), S_OK);
            CoUninitialize();
        })
        .join()
        .unwrap();

        // Negative contrast: disabled TSF on MTA prevents activation and keeps TF_TMAE_COMLESS 0.
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(ptr::null_mut(), COINIT_MULTITHREADED), S_OK);
            assert_eq!(ImmDisableTextFrameService(0), TRUE);
            assert_eq!(CtfImmTIMActivate(0x0409_0409), S_OK);
            assert_eq!(CtfImmGetTMAEFlags(), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();

        // Registry producer: HKLM\SOFTWARE\Microsoft\CTF\Compatibility\<exe> "Compatibility".
        unsafe {
            let exe = "flags273_unit_probe.exe";
            let subkey = to_wide_z(&format!("{CTF_COMPAT_KEY_PREFIX}{exe}"));
            let value = to_wide_z("Compatibility");

            assert_eq!(ctf_compat_flags_for_exe(exe), 0);

            let mut hk: HANDLE = ptr::null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_WRITE,
                    ptr::null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                0
            );

            // Wrong type (REG_SZ) is rejected.
            let bad_str = to_wide_z("4");
            assert_eq!(
                RegSetValueExW(
                    hk,
                    value.as_ptr(),
                    0,
                    REG_SZ,
                    bad_str.as_ptr().cast(),
                    (bad_str.len() * 2) as u32,
                ),
                0
            );
            assert_eq!(ctf_compat_flags_for_exe(exe), 0);

            // DWORD without bit 0x4 (0x3) leaves COM-less clear.
            let non_comless = 0x0000_0003u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(
                    hk,
                    value.as_ptr(),
                    0,
                    REG_DWORD,
                    non_comless.as_ptr(),
                    4,
                ),
                0
            );
            assert_eq!(ctf_compat_flags_for_exe(exe) & TF_APPCOMPAT_COMLESS, 0);

            // DWORD with bit 0x4 (0x14) reports TF_APPCOMPAT_COMLESS.
            let comless = 0x0000_0014u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(
                    hk,
                    value.as_ptr(),
                    0,
                    REG_DWORD,
                    comless.as_ptr(),
                    4,
                ),
                0
            );
            assert_ne!(ctf_compat_flags_for_exe(exe) & TF_APPCOMPAT_COMLESS, 0);

            assert_eq!(RegDeleteValueW(hk, value.as_ptr()), 0);
            assert_eq!(RegCloseKey(hk), 0);
            assert_eq!(RegDeleteKeyW(HKEY_LOCAL_MACHINE, subkey.as_ptr()), 0);
            assert_eq!(ctf_compat_flags_for_exe(exe), 0);
        }
    }
}
