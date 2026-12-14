//! Retail Windows 10 x64 `shdocvw.dll` guest-local implementations verified via
//! read-only `llvm-objdump -p -d --no-show-raw-insn` and the Microsoft public PDB
//! exact RVA map (`shdocvw.map`):
//!
//! - `#228` (`SafeOpenPromptForShellExec`, RVA `0x4a30`, ordinal-only `-noname`
//!   in Wine 12 `dlls/shdocvw/shdocvw.spec`):
//!   `unsafe extern "win64" fn(HWND, LPCWSTR, LPCWSTR, u32, *mut c_void) -> u32`.
//!   Evaluates bit `0x2` of `dw_flags`, classifies `psz_file`'s extension via
//!   `PathFindExtensionW` + `AssocIsDangerous`, cancels non-interactively with
//!   `ERROR_CANCELLED` (`0x4c7`) when an existing guest file has a dangerous
//!   extension and `dw_flags & 0x2 != 0` (matching retail's `DialogBoxParamW`
//!   resource `0x1140` non-`IDOK` path), and on `ERROR_SUCCESS` notifies an
//!   optional `punk_site` COM object via `QueryInterface` for
//!   `{a8cfdc36-0812-41e8-822a-0b69e430a412}` and vtable slot 10 (`0x50`) with
//!   `PROC_THREAD_ATTRIBUTE_SAFE_OPEN_PROMPT_ORIGIN_CLAIM` (`0x20011`) and the
//!   524-byte (`0x20c`) `{ claim_flags: u32, path: [u16; 260] }` payload.
//! - `DllRegisterWindowClasses` (RVA `0x16440`, named `@` export in Wine 12
//!   `shdocvw.spec`; retail ordinal `112`):
//!   `unsafe extern "win64" fn(*const c_void) -> BOOL`.
//!   Validates the 8-byte descriptor (`dwSize == 8`, `dwICC == 1`), registers
//!   the `"OCHost"` `WNDCLASSW` (`CS_GLOBALCLASS`, `cbWndExtra = 8`,
//!   `IDC_ARROW`, `hbrBackground = 2`, `DefWindowProcW`-backed wndproc), and
//!   returns `TRUE` (idempotent on repeat calls).
//!
//! # Reassessed & withheld `shdocvw.dll` Wine 12 stubs
//! - 46 remaining Wine 12 ordinal stubs (`#115..#120`, `#131`, `#139`, `#140`,
//!   `#143`, `#152`, `#153`, `#161`, `#172`, `#175`, `#176`, `#183`, `#185`,
//!   `#187`, `#188`, `#191`, `#192`, `#194..#200`, `#203`, `#204`, `#208..#217`,
//!   `#223`, `#224`, `#226`, `#227`, `#229`) forward to `SHUNIMPL.#xxx` in
//!   retail `shdocvw.dll` (retired failure-only stubs) and are rejected.
//! - `#220` is absent from retail `shdocvw.dll` and is rejected.
//! - The IEFRAME forward at `#102` resolves to PromptBrowseInNewProcess on
//!   build 17763, conflicting with Wine's CreateShortcutInDirA.
//! - `SHGetIDispatchForFolder` (RVA `0x14920`) tail-calls `SHELL32.#944`, which
//!   has no guest shell automation backend in `shell32`.
//! - Retail ordinals `107`/`108` (`DllCanUnloadNow`/`DllGetClassObject`)
//!   conflict with Wine 12 ordinals `107`/`108` (`SetShellOfflineState`/
//!   `AddUrlToFavorites`) and remain named-only.
//!
//! # Scope and limitations
//! - Strictly guest-local: no host SmartScreen (`AppReputationService`), no
//!   `Wldp` or `NtQuerySecurityPolicy` VAIL policy queries, no `WinVerifyTrust`
//!   or `WTGetSignatureInfo` host trust-store/network checks, no interactive
//!   security warning modal UI, and `"OCHost"` provides basic window-class
//!   registration without ActiveX control hosting.

use crate::com::{com_call_qi, com_call_release, com_call_slot_raw, guid, Guid};
use crate::kernel32::file::{
    GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::module::GetModuleHandleW;
use crate::misc::shell32::PathFindExtensionW;
use crate::misc::shlwapi::AssocIsDangerous;
use crate::strings::to_wide_z;
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_SUCCESS};
use crate::types::{BOOL, FALSE, HWND, LPCWSTR, TRUE};
use crate::user32::class::{RegisterClassW, WNDCLASS};
use crate::user32::cursor::LoadCursorW;
use crate::user32::defproc::DefWindowProcW;
use crate::user32::guest;
use crate::user32::{LPARAM, LRESULT, WPARAM};
use std::ffi::c_void;
use std::ptr::{null_mut, read_unaligned};

const ERROR_CANCELLED: u32 = 1223; // 0x4c7
const SAFE_OPEN_FLAG_CHECK_PROMPT: u32 = 0x2;
const ORIGIN_CLAIM_FLAG_BASE: u32 = 0x1;
const ORIGIN_CLAIM_FLAG_DANGEROUS_FALLBACK: u32 = 0x4;
const ORIGIN_CLAIM_FLAG_CHECKED: u32 = 0x80;
const PROC_THREAD_ATTRIBUTE_SAFE_OPEN_PROMPT_ORIGIN_CLAIM: u32 = 0x0002_0011;
const ORIGIN_CLAIM_PATH_CHARS: usize = 260;
const MAX_WIDE_SCAN: usize = 32768;

const CS_GLOBALCLASS: u32 = 0x4000;
const IDC_ARROW: usize = 0x7f00;
const COLOR_DESKTOP_PLUS_ONE: usize = 2;
const SHDOCVW_INIT_INFO_SIZE: u32 = 8;
const SHDOCVW_INIT_ICC_OCHOST: u32 = 1;

const IID_PROCESS_CREATION_PROPERTIES: Guid = guid("a8cfdc36-0812-41e8-822a-0b69e430a412");

#[repr(C)]
struct SafeOpenPromptOriginClaim {
    flags: u32,
    path: [u16; ORIGIN_CLAIM_PATH_CHARS],
}

const _: () = assert!(std::mem::size_of::<SafeOpenPromptOriginClaim>() == 0x20c);

/// Checked page-by-page unaligned reader for a NUL-terminated UTF-16 guest string.
/// Returns `Ok(None)` for a null pointer, `Ok(Some(units_without_nul))` for a valid
/// readable string, and `Err(())` for an invalid or unmapped non-null pointer.
unsafe fn read_wide_checked(ptr: LPCWSTR, max_units: usize) -> Result<Option<Vec<u16>>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, max_units).map_err(|_| ())?;
    Ok(Some(
        bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect(),
    ))
}

unsafe fn valid_com_vtable(obj: *mut c_void, min_slots: usize) -> bool {
    let ptr_size = std::mem::size_of::<usize>();
    if !guest::valid(obj as usize, ptr_size, false) {
        return false;
    }
    let vtbl = read_unaligned(obj as *const *const usize);
    let Some(vtbl_bytes) = min_slots.checked_mul(ptr_size) else {
        return false;
    };
    !vtbl.is_null() && guest::valid(vtbl as usize, vtbl_bytes, false)
}

unsafe fn is_dangerous_file(units: &[u16]) -> bool {
    if units.is_empty() {
        return false;
    }
    let mut wide_z = Vec::with_capacity(units.len() + 1);
    wide_z.extend_from_slice(units);
    wide_z.push(0);
    let ext = PathFindExtensionW(wide_z.as_ptr());
    if ext.is_null() || read_unaligned(ext) == 0 {
        return false;
    }
    AssocIsDangerous(ext) != FALSE
}

unsafe fn guest_regular_file_exists(units: &[u16]) -> bool {
    if units.is_empty() {
        return false;
    }
    let mut wide_z = Vec::with_capacity(units.len() + 1);
    wide_z.extend_from_slice(units);
    wide_z.push(0);
    let attrs = GetFileAttributesW(wide_z.as_ptr());
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0
}

unsafe fn deliver_origin_claim(punk_site: *mut c_void, claim_flags: u32, file_units: &[u16]) {
    let mut p_attr: *mut c_void = null_mut();
    let hr = com_call_qi(punk_site, &IID_PROCESS_CREATION_PROPERTIES, &mut p_attr);
    if hr < 0 || p_attr.is_null() {
        return;
    }
    let mut claim = SafeOpenPromptOriginClaim {
        flags: claim_flags,
        path: [0u16; ORIGIN_CLAIM_PATH_CHARS],
    };
    let copy_len = file_units.len().min(ORIGIN_CLAIM_PATH_CHARS - 1);
    claim.path[..copy_len].copy_from_slice(&file_units[..copy_len]);
    if valid_com_vtable(p_attr, 11) {
        let _ = com_call_slot_raw(
            p_attr,
            10,
            &[
                PROC_THREAD_ATTRIBUTE_SAFE_OPEN_PROMPT_ORIGIN_CLAIM as u64,
                &claim as *const SafeOpenPromptOriginClaim as u64,
                std::mem::size_of::<SafeOpenPromptOriginClaim>() as u64,
            ],
        );
    }
    if valid_com_vtable(p_attr, 3) {
        let _ = com_call_release(p_attr);
    }
}

/// Retail `#228` (`SafeOpenPromptForShellExec`, RVA `0x4a30`, Wine 12 `-noname`).
pub(super) unsafe extern "win64" fn safe_open_prompt_for_shell_exec(
    _hwnd: HWND,
    psz_file: LPCWSTR,
    psz_source: LPCWSTR,
    dw_flags: u32,
    punk_site: *mut c_void,
) -> u32 {
    let Ok(file_opt) = read_wide_checked(psz_file, MAX_WIDE_SCAN) else {
        return ERROR_INVALID_PARAMETER;
    };
    if read_wide_checked(psz_source, MAX_WIDE_SCAN).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if !punk_site.is_null() && !valid_com_vtable(punk_site, 1) {
        return ERROR_INVALID_PARAMETER;
    }
    let file_units = file_opt.as_deref().unwrap_or(&[]);

    let mut claim_flags = ORIGIN_CLAIM_FLAG_BASE;
    let mut result = ERROR_SUCCESS;

    if (dw_flags & SAFE_OPEN_FLAG_CHECK_PROMPT) != 0 {
        if is_dangerous_file(file_units) {
            claim_flags |= ORIGIN_CLAIM_FLAG_DANGEROUS_FALLBACK;
            if guest_regular_file_exists(file_units) {
                // Retail displays the modal "Open File - Security Warning" dialog
                // (resource 0x1140) and returns ERROR_CANCELLED when not confirmed.
                result = ERROR_CANCELLED;
            }
        }
        claim_flags |= ORIGIN_CLAIM_FLAG_CHECKED;
    }

    if result == ERROR_SUCCESS && !punk_site.is_null() {
        deliver_origin_claim(punk_site, claim_flags, file_units);
    }

    result
}

unsafe extern "win64" fn oc_host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Retail `DllRegisterWindowClasses` (RVA `0x16440`, named `@` export in Wine 12).
pub(super) unsafe extern "win64" fn dll_register_window_classes(p_info: *const c_void) -> BOOL {
    if p_info.is_null() || !guest::valid(p_info as usize, 8, false) {
        return FALSE;
    }
    let raw = p_info.cast::<u8>();
    let dw_size = read_unaligned(raw.cast::<u32>());
    let dw_icc = read_unaligned(raw.add(4).cast::<u32>());
    if dw_size != SHDOCVW_INIT_INFO_SIZE || dw_icc != SHDOCVW_INIT_ICC_OCHOST {
        return FALSE;
    }

    let wndproc = crate::user32::register_typed_host_wndproc(oc_host_wndproc);

    let dll_name = to_wide_z("shdocvw.dll");
    let class_name = to_wide_z("OCHost");
    let hinst = GetModuleHandleW(dll_name.as_ptr()) as usize;
    let cursor = LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR);

    let wc = WNDCLASS {
        style: CS_GLOBALCLASS,
        wndproc,
        cls_extra: 0,
        wnd_extra: std::mem::size_of::<usize>() as i32,
        instance: hinst,
        icon: 0,
        cursor,
        background: COLOR_DESKTOP_PLUS_ONE,
        menu_name: 0,
        class_name: class_name.as_ptr() as usize,
    };
    if RegisterClassW(&wc) != 0 {
        return TRUE;
    }
    // Only an existing registration of our own class is idempotent.
    let mut existing: WNDCLASS = std::mem::zeroed();
    (crate::user32::class::GetClassInfoW(hinst as _, class_name.as_ptr(), &mut existing) != FALSE
        && existing.wndproc == wndproc
        && existing.wnd_extra == wc.wnd_extra) as BOOL
}

/// SHDOCVW #167 forwards to IEFRAME #167. Matching IEFRAME 11.00.17763.55
/// public symbols identify IsIEDefaultBrowser (RVA 34d20, BOOL WINAPI(void)).
/// The modern path gates on IconsVisible (34e4c) then compares the effective
/// HTTP association with IE.HTTP (34d68). Read current guest state rather
/// than caching across registry overrides.
pub(super) unsafe extern "win64" fn is_ie_default_browser() -> BOOL {
    let key = to_wide_z(r"SOFTWARE\Clients\StartMenuInternet\IEXPLORE.EXE\InstallInfo");
    let mut visible = 0u32;
    let mut len = 4u32;
    let status = crate::advapi32::RegGetValueW(
        0x8000_0002usize as _,
        key.as_ptr(),
        to_wide_z("IconsVisible").as_ptr(),
        0x10, // RRF_RT_REG_DWORD
        null_mut(),
        std::ptr::addr_of_mut!(visible).cast(),
        &mut len,
    );
    if status != ERROR_SUCCESS || len != 4 || visible == 0 {
        return FALSE;
    }
    crate::misc::shlwapi::assoc::effective_protocol("http")
        .is_ok_and(|id| id.eq_ignore_ascii_case("IE.HTTP")) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
    use crate::types::{E_NOINTERFACE, HRESULT, S_OK};
    use crate::user32::class::{GetClassInfoW, UnregisterClassW};
    use crate::user32::window::{
        CreateWindowExW, DestroyWindow, GetWindowLongPtrW, SetWindowLongPtrW,
    };
    use std::ptr::{null, write_unaligned};
    use std::sync::Mutex;
    use std::sync::OnceLock;

    #[test]
    fn browser_query_has_only_its_wine_ordinal() {
        assert_eq!(crate::lookup_ordinal("shdocvw.dll", 167), Some(is_ie_default_browser as *const ()));
        assert_eq!(crate::lookup("shdocvw.dll", "IsIEDefaultBrowser"), None);
    }

    struct ClaimRecorder {
        accept_iid: bool,
        qi_calls: Mutex<u32>,
        calls: Mutex<Vec<(u32, u32, u32, String)>>,
    }

    type RecorderObj = ComObj<ClaimRecorder>;
    static RECORDER_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

    unsafe extern "win64" fn rec_qi(
        this: *mut RecorderObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        *(*this).inner.qi_calls.lock().unwrap() += 1;
        if !(*this).inner.accept_iid {
            if !ppv.is_null() {
                write_unaligned(ppv, null_mut());
            }
            return E_NOINTERFACE;
        }
        qi_helper(this, riid, ppv, &[IID_PROCESS_CREATION_PROPERTIES])
    }

    unsafe extern "win64" fn rec_noop(_this: *mut RecorderObj) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn rec_update_attr(
        this: *mut RecorderObj,
        attr: usize,
        value: *const u8,
        cb_size: u32,
    ) -> HRESULT {
        let mut flags = 0u32;
        let mut path_str = String::new();
        if !value.is_null() && cb_size == 0x20c {
            flags = read_unaligned(value.cast::<u32>());
            let mut units = Vec::new();
            for i in 0..ORIGIN_CLAIM_PATH_CHARS {
                let u = read_unaligned(value.add(4 + i * 2).cast::<u16>());
                if u == 0 {
                    break;
                }
                units.push(u);
            }
            path_str = String::from_utf16_lossy(&units);
        }
        (*this)
            .inner
            .calls
            .lock()
            .unwrap()
            .push((attr as u32, cb_size, flags, path_str));
        S_OK
    }

    fn recorder_vtbl() -> *const usize {
        register_vtable_once(&RECORDER_VTBL, || {
            let noop = rec_noop as *const () as usize;
            [
                rec_qi as *const () as usize,
                com_add_ref::<ClaimRecorder> as *const () as usize,
                com_release::<ClaimRecorder> as *const () as usize,
                noop,
                noop,
                noop,
                noop,
                noop,
                noop,
                noop,
                rec_update_attr as *const () as usize,
            ]
        })
    }

    unsafe fn make_recorder(accept_iid: bool) -> *mut RecorderObj {
        ComObj::new(
            recorder_vtbl(),
            ClaimRecorder {
                accept_iid,
                qi_calls: Mutex::new(0),
                calls: Mutex::new(Vec::new()),
            },
        )
    }

    #[test]
    fn safe_open_prompt_for_shell_exec_origin_claims_danger_and_validation() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("pf_shdocvw_ret_{}_{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("note.txt"), b"hello").unwrap();
        std::fs::write(dir.join("payload.exe"), b"MZ").unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ShdocvwRetail", &dir);

        unsafe {
            // Ordinal-only visibility per Wine 12 spec (`228 stub -noname`).
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 228),
                Some(safe_open_prompt_for_shell_exec as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "SafeOpenPromptForShellExec").is_none());
            assert!(crate::lookup("shdocvw.dll", "#228").is_none());

            // Negative pointer validation (checked unaligned access).
            assert_eq!(
                safe_open_prompt_for_shell_exec(
                    null_mut(),
                    0x1234usize as LPCWSTR,
                    null(),
                    0,
                    null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                safe_open_prompt_for_shell_exec(
                    null_mut(),
                    null(),
                    0x1234usize as LPCWSTR,
                    0,
                    null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                safe_open_prompt_for_shell_exec(
                    null_mut(),
                    null(),
                    null(),
                    0,
                    0x1234usize as *mut c_void
                ),
                ERROR_INVALID_PARAMETER
            );

            let rec = make_recorder(true);
            let rec_ptr = rec as *mut c_void;

            // 1. dwFlags bit 0x2 clear: skips prompt even for existing .exe, claim_flags == 0x01.
            let existing_exe = to_wide_z(r"Q:\ShdocvwRetail\payload.exe");
            assert_eq!(
                safe_open_prompt_for_shell_exec(
                    null_mut(),
                    existing_exe.as_ptr(),
                    null(),
                    0,
                    rec_ptr
                ),
                ERROR_SUCCESS
            );
            {
                let calls = (*rec).inner.calls.lock().unwrap();
                assert_eq!(calls.len(), 1);
                assert_eq!(
                    calls[0],
                    (
                        PROC_THREAD_ATTRIBUTE_SAFE_OPEN_PROMPT_ORIGIN_CLAIM,
                        0x20c,
                        0x01,
                        r"Q:\ShdocvwRetail\payload.exe".to_string(),
                    )
                );
            }

            // 2. dwFlags = 0x2 on existing .exe: requires modal confirmation -> ERROR_CANCELLED, no claim.
            assert_eq!(
                safe_open_prompt_for_shell_exec(
                    null_mut(),
                    existing_exe.as_ptr(),
                    null(),
                    0x2,
                    rec_ptr
                ),
                ERROR_CANCELLED
            );
            assert_eq!((*rec).inner.calls.lock().unwrap().len(), 1);

            // 3. dwFlags = 0x2 on existing benign .txt via unaligned pointer -> ERROR_SUCCESS, claim_flags == 0x81.
            let benign_w = to_wide_z(r"Q:\ShdocvwRetail\note.txt");
            let mut unaligned = vec![0x5au8; benign_w.len() * 2 + 2];
            for (i, &u) in benign_w.iter().enumerate() {
                write_unaligned(unaligned.as_mut_ptr().add(1 + i * 2).cast::<u16>(), u);
            }
            assert_eq!(
                safe_open_prompt_for_shell_exec(
                    null_mut(),
                    unaligned.as_ptr().add(1).cast::<u16>(),
                    null(),
                    0x2,
                    rec_ptr,
                ),
                ERROR_SUCCESS
            );
            assert_eq!((unaligned[0], *unaligned.last().unwrap()), (0x5a, 0x5a));
            {
                let calls = (*rec).inner.calls.lock().unwrap();
                assert_eq!(calls.len(), 2);
                assert_eq!(calls[1].2, 0x81);
                assert_eq!(calls[1].3, r"Q:\ShdocvwRetail\note.txt");
            }

            // 4. dwFlags = 0x2 on nonexistent .exe -> WTGetSignatureInfo fallback returns ERROR_SUCCESS, 0x85.
            let missing_exe = to_wide_z(r"Q:\ShdocvwRetail\missing.exe");
            assert_eq!(
                safe_open_prompt_for_shell_exec(
                    null_mut(),
                    missing_exe.as_ptr(),
                    null(),
                    0x2,
                    rec_ptr
                ),
                ERROR_SUCCESS
            );
            {
                let calls = (*rec).inner.calls.lock().unwrap();
                assert_eq!(calls.len(), 3);
                assert_eq!(calls[2].2, 0x85);
                assert_eq!(calls[2].3, r"Q:\ShdocvwRetail\missing.exe");
            }

            // 5. Overlong path (> 260 WCHARs) truncates to 259 WCHARs + NUL.
            let long_path = format!(r"Q:\ShdocvwRetail\{}.txt", "a".repeat(270));
            let long_w = to_wide_z(&long_path);
            assert_eq!(
                safe_open_prompt_for_shell_exec(null_mut(), long_w.as_ptr(), null(), 0x2, rec_ptr),
                ERROR_SUCCESS
            );
            {
                let calls = (*rec).inner.calls.lock().unwrap();
                assert_eq!(calls.len(), 4);
                assert_eq!(calls[3].2, 0x81);
                assert_eq!(calls[3].3.len(), 259);
                assert_eq!(calls[3].3, long_path[..259]);
            }

            // 6. NULL file with dwFlags = 0x2 delivers empty path and 0x81.
            assert_eq!(
                safe_open_prompt_for_shell_exec(null_mut(), null(), null(), 0x2, rec_ptr),
                ERROR_SUCCESS
            );
            {
                let calls = (*rec).inner.calls.lock().unwrap();
                assert_eq!(calls.len(), 5);
                assert_eq!(calls[4].2, 0x81);
                assert!(calls[4].3.is_empty());
            }

            // 7. Site rejecting IID still returns ERROR_SUCCESS without invoking slot 10.
            let no_iface = make_recorder(false);
            assert_eq!(
                safe_open_prompt_for_shell_exec(
                    null_mut(),
                    benign_w.as_ptr(),
                    null(),
                    0x2,
                    no_iface as *mut c_void,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(*(*no_iface).inner.qi_calls.lock().unwrap(), 1);
            assert!((*no_iface).inner.calls.lock().unwrap().is_empty());

            // Balanced refcounts on both COM objects.
            assert_eq!(com_call_release(no_iface as *mut c_void), 0);
            assert_eq!(com_call_release(rec_ptr), 0);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dll_register_window_classes_validates_descriptor_and_registers_ochost() {
        unsafe {
            assert!(crate::lookup("shdocvw.dll", "DllRegisterWindowClasses").is_some());
            assert!(crate::lookup_ordinal("shdocvw.dll", 112).is_none());

            let class_w = to_wide_z("OCHost");
            let _ = UnregisterClassW(class_w.as_ptr(), null_mut());

            // Negative checks: null, bad pointer, wrong cbSize, wrong dwICC.
            assert_eq!(dll_register_window_classes(null()), FALSE);
            assert_eq!(
                dll_register_window_classes(0x1234usize as *const c_void),
                FALSE
            );

            let bad_size: [u32; 2] = [4, 1];
            let bad_icc: [u32; 2] = [8, 0];
            let bad_icc2: [u32; 2] = [8, 2];
            assert_eq!(dll_register_window_classes(bad_size.as_ptr().cast()), FALSE);
            assert_eq!(dll_register_window_classes(bad_icc.as_ptr().cast()), FALSE);
            assert_eq!(dll_register_window_classes(bad_icc2.as_ptr().cast()), FALSE);

            let mut wc = std::mem::zeroed::<WNDCLASS>();
            assert_eq!(GetClassInfoW(null_mut(), class_w.as_ptr(), &mut wc), FALSE);

            // Unaligned valid descriptor (dwSize == 8, dwICC == 1).
            let mut raw = [0xa5u8; 10];
            write_unaligned(raw.as_mut_ptr().add(1).cast::<u32>(), 8);
            write_unaligned(raw.as_mut_ptr().add(5).cast::<u32>(), 1);
            assert_eq!(
                dll_register_window_classes(raw.as_ptr().add(1).cast()),
                TRUE
            );
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));

            // Idempotent repeat registration.
            assert_eq!(
                dll_register_window_classes(raw.as_ptr().add(1).cast()),
                TRUE
            );

            assert_ne!(GetClassInfoW(null_mut(), class_w.as_ptr(), &mut wc), FALSE);
            assert_eq!(wc.style, CS_GLOBALCLASS);
            assert_eq!(wc.cls_extra, 0);
            assert_eq!(wc.wnd_extra, std::mem::size_of::<usize>() as i32);
            assert_eq!(wc.background, COLOR_DESKTOP_PLUS_ONE);
            assert_ne!(wc.wndproc, 0);
            assert_ne!(wc.cursor, 0);

            // Create and destroy an OCHost window and exercise its 8-byte cbWndExtra slot.
            let empty_w = to_wide_z("");
            let hwnd = CreateWindowExW(
                0,
                class_w.as_ptr(),
                empty_w.as_ptr(),
                0x8000_0000, // WS_POPUP
                0,
                0,
                16,
                16,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            let _ = SetWindowLongPtrW(hwnd, 0, 0x1234_5678isize);
            assert_eq!(GetWindowLongPtrW(hwnd, 0), 0x1234_5678isize);
            assert_ne!(DestroyWindow(hwnd), FALSE);
            let _ = UnregisterClassW(class_w.as_ptr(), null_mut());
        }
    }
}
