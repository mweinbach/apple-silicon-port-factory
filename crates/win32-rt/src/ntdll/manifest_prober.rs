//! DLL manifest prober registration (`ntdll!LdrSetDllManifestProber`) and
//! loader integration with guest activation contexts.
//!
//! Corroborated Win64 ABI and semantics:
//! - Wine 12.0-rc2 `dlls/ntdll/ntdll.spec` (`@ stub LdrSetDllManifestProber`),
//!   `dlls/ntdll/loader.c` (`ActivationContext` lifecycle around load notifications,
//!   initialization, and unload), `dlls/ntdll/actctx.c` (`find_query_actctx`), and
//!   `include/winternl.h` (`LDR_DATA_TABLE_ENTRY.ActivationContext` at offset `0x88`).
//! - System Informer PHNT `include/ntldr.h`, Geoff Chappell NTDLL loader notes,
//!   ReactOS `dll/ntdll/ldr/{ldrapi,ldrpe}.c`, and Windows 7/10/11 `ntdll`:
//!   `VOID NTAPI LdrSetDllManifestProber(PLDR_MANIFEST_PROBER_ROUTINE ManifestProberRoutine,
//!   PLDR_ACTX_LANGUAGE_ROUTINE CreateActCtxLanguageRoutine,
//!   PLDR_RELEASE_ACT_ROUTINE ReleaseActCtxRoutine)`.
//! - Prober callback: `NTSTATUS NTAPI (PVOID DllBase, PCWSTR FullDllPath, PVOID *ActivationContext)`.
//! - Release callback: `VOID NTAPI (PVOID ActivationContext)`.

use super::activation::{self, RtlReleaseActivationContext};
use super::registry;
use super::{
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_SUCH_FILE,
    STATUS_SUCCESS,
};
use crate::kernel32::memory::inaccessible;
use crate::teb;
use crate::types::{HANDLE, INVALID_HANDLE_VALUE, NTSTATUS};
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::sync::Mutex;

/// Offset of `LDR_DATA_TABLE_ENTRY.EntryPointActivationContext` on Win64.
const LDR_ENTRY_ACTCTX_OFFSET: usize = 0x88;

const _: () = {
    assert!(offset_of!(teb::LdrEntry, time_date_stamp) == 0x80);
    assert!(size_of::<teb::LdrEntry>() >= LDR_ENTRY_ACTCTX_OFFSET + size_of::<usize>());
};

/// Benign `NTSTATUS` values from `PLDR_MANIFEST_PROBER_ROUTINE` indicating the
/// module has no manifest rather than a fatal loader failure (ReactOS
/// `dll/ntdll/ldr/ldrpe.c` and Windows 7/10 `ntdll!LdrpCreateActCtx`).
const STATUS_RESOURCE_DATA_NOT_FOUND: NTSTATUS = 0xC000_0089u32 as i32;
const STATUS_RESOURCE_TYPE_NOT_FOUND: NTSTATUS = 0xC000_008Au32 as i32;
const STATUS_RESOURCE_NAME_NOT_FOUND: NTSTATUS = 0xC000_008Bu32 as i32;
const STATUS_RESOURCE_LANG_NOT_FOUND: NTSTATUS = 0xC000_0204u32 as i32;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct ProberCallbacks {
    prober: usize,
    create_actctx_language: usize,
    release_actctx: usize,
}

static PROBER: Mutex<ProberCallbacks> = Mutex::new(ProberCallbacks {
    prober: 0,
    create_actctx_language: 0,
    release_actctx: 0,
});

thread_local! {
    static ACTIVE_PROBES: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

fn valid_callback(addr: usize) -> bool {
    addr != 0 && !crate::is_unregistered_host_text(addr) && inaccessible(addr, 1, false).is_none()
}

fn is_benign_probe_failure(status: NTSTATUS) -> bool {
    matches!(
        status,
        STATUS_NO_SUCH_FILE
            | STATUS_RESOURCE_DATA_NOT_FOUND
            | STATUS_RESOURCE_TYPE_NOT_FOUND
            | STATUS_RESOURCE_NAME_NOT_FOUND
            | STATUS_RESOURCE_LANG_NOT_FOUND
            | STATUS_NOT_SUPPORTED
    )
}

fn find_ldr_entry(base: usize) -> usize {
    crate::try_loader()
        .and_then(|loader| {
            loader
                .loaded_module_entries()
                .into_iter()
                .find(|row| row.0 == base)
                .map(|row| row.1)
        })
        .unwrap_or(0)
}

unsafe fn write_ldr_entry_actctx(entry: usize, actctx: usize) {
    if let Some(addr) = entry.checked_add(LDR_ENTRY_ACTCTX_OFFSET) {
        let _ = registry::write(addr as *mut u8, &actctx.to_le_bytes());
    }
}

unsafe fn release_context(actctx: usize, release_cb: usize) {
    if actctx == 0 || actctx == INVALID_HANDLE_VALUE as usize {
        return;
    }
    if release_cb != 0 && valid_callback(release_cb) {
        let saved_error = teb::last_error();
        let _ = crate::call_guest8(release_cb, actctx as u64, 0, 0, 0, 0, 0, 0, 0);
        teb::set_last_error(saved_error);
    } else {
        RtlReleaseActivationContext(actctx as HANDLE);
    }
}

/// Register (or clear when all arguments are NULL) the process DLL manifest
/// prober, optional language-regeneration callback, and activation context
/// release callback.
///
/// Any non-NULL callback pointer that is inaccessible or points into
/// unregistered host text is rejected without disturbing the existing state.
pub unsafe extern "win64" fn LdrSetDllManifestProber(
    manifest_prober_routine: *const c_void,
    create_actctx_language_routine: *const c_void,
    release_actctx_routine: *const c_void,
) {
    let prober = manifest_prober_routine as usize;
    let create_actctx_language = create_actctx_language_routine as usize;
    let release_actctx = release_actctx_routine as usize;

    for (label, addr) in [
        ("ManifestProberRoutine", prober),
        ("CreateActCtxLanguageRoutine", create_actctx_language),
        ("ReleaseActCtxRoutine", release_actctx),
    ] {
        if addr != 0 && !valid_callback(addr) {
            log::warn!("LdrSetDllManifestProber: rejecting invalid {label} callback {addr:#x}");
            return;
        }
    }

    let state = ProberCallbacks {
        prober,
        create_actctx_language,
        release_actctx,
    };
    log::debug!(
        "LdrSetDllManifestProber: prober={:#x} create_lang={:#x} release={:#x}",
        state.prober,
        state.create_actctx_language,
        state.release_actctx
    );
    *PROBER.lock().unwrap() = state;
}

unsafe fn probe_module_with_entry(base: usize, path: &str, ldr_entry: usize) -> NTSTATUS {
    if base == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let callbacks = *PROBER.lock().unwrap();
    let prober = callbacks.prober;
    if prober == 0 || !valid_callback(prober) {
        return STATUS_SUCCESS;
    }

    let entered = ACTIVE_PROBES.with(|set| {
        let mut active = set.borrow_mut();
        if active.contains(&base) {
            false
        } else {
            active.push(base);
            true
        }
    });
    if !entered {
        return STATUS_SUCCESS;
    }
    struct ProbeGuard(usize);
    impl Drop for ProbeGuard {
        fn drop(&mut self) {
            ACTIVE_PROBES.with(|set| {
                let mut active = set.borrow_mut();
                if let Some(pos) = active.iter().rposition(|&b| b == self.0) {
                    active.swap_remove(pos);
                }
            });
        }
    }
    let _guard = ProbeGuard(base);

    let wide_path: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut actctx: usize = 0;

    let saved_error = teb::last_error();
    let raw_status = crate::call_guest8(
        prober,
        base as u64,
        wide_path.as_ptr() as u64,
        (&mut actctx as *mut usize) as u64,
        0,
        0,
        0,
        0,
        0,
    );
    teb::set_last_error(saved_error);
    let status = (raw_status as u32) as NTSTATUS;
    let actctx = std::ptr::read_volatile(&actctx);

    if status < 0 {
        if is_benign_probe_failure(status) {
            return STATUS_SUCCESS;
        }
        log::warn!(
            "LdrSetDllManifestProber: prober failed for {path} (base {base:#x}) with status {status:#x}"
        );
        return status;
    }

    if actctx == 0 || actctx == INVALID_HANDLE_VALUE as usize {
        return STATUS_SUCCESS;
    }

    if !activation::is_valid_context(actctx) {
        log::warn!(
            "LdrSetDllManifestProber: ignoring invalid activation context handle {actctx:#x} for {path}"
        );
        return STATUS_INVALID_HANDLE;
    }

    if ldr_entry != 0 {
        write_ldr_entry_actctx(ldr_entry, actctx);
    }
    if let Some(prev) =
        activation::set_module_context(base, actctx, ldr_entry, callbacks.release_actctx)
    {
        release_context(prev.context, prev.release);
    }
    STATUS_SUCCESS
}

/// Probe a newly loaded DLL using the currently registered manifest prober and
/// bind any returned activation context to the module and its `LDR_DATA_TABLE_ENTRY`.
///
/// # Safety
/// Must be called on a guest-capable thread with no loader-list or activation
/// locks held.
pub(super) unsafe fn probe_module(base: usize, path: &str) -> NTSTATUS {
    if PROBER.lock().unwrap().prober == 0 {
        return STATUS_SUCCESS;
    }
    probe_module_with_entry(base, path, find_ldr_entry(base))
}

/// RAII guard holding a module's probed activation context active on the
/// current thread for the duration of load notification or `DllMain` execution.
#[must_use]
pub struct ActiveModuleActCtx(Option<usize>);

impl Drop for ActiveModuleActCtx {
    fn drop(&mut self) {
        if let Some(cookie) = self.0.take() {
            unsafe { activation::deactivate_module_context(cookie) };
        }
    }
}

/// Activate `base`'s probed activation context on the current thread (if any)
/// until the returned guard is dropped.
///
/// # Safety
/// Must be called on a thread with an initialized guest TEB.
pub unsafe fn activate_module(base: usize) -> ActiveModuleActCtx {
    ActiveModuleActCtx(activation::activate_module_context(base))
}

/// Detach and release `base`'s probed activation context when the module unloads,
/// invoking the registered `ReleaseActCtxRoutine` or falling back to
/// `RtlReleaseActivationContext`.
///
/// # Safety
/// Must be called on a guest-capable thread with no loader-list or activation
/// locks held.
pub(super) unsafe fn release_module(base: usize) {
    let Some(binding) = activation::take_module_context(base) else {
        return;
    };
    if binding.ldr_entry != 0 {
        write_ldr_entry_actctx(binding.ldr_entry, 0);
    }
    release_context(binding.context, binding.release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::activation::{
        context_from_xml, module_context, RtlActivateActivationContext,
        RtlFindActivationContextSectionString, RtlGetActiveActivationContext,
        RtlIsActivationContextActive, RtlZombifyActivationContext,
    };
    use crate::ntdll::{STATUS_ACCESS_DENIED, UNICODE_STRING};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SAMPLE_XML: &[u8] =
        br#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
        <assemblyIdentity name="ProberTest" type="win32" version="1.0.0.0"/>
        <file name="probed.dll"/>
    </assembly>"#;

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static PROBE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LAST_BASE: AtomicUsize = AtomicUsize::new(0);
    static LAST_PATH_LEN: AtomicUsize = AtomicUsize::new(0);
    static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0);
    static NEXT_STATUS: AtomicUsize = AtomicUsize::new(0);
    static RELEASE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LAST_RELEASED: AtomicUsize = AtomicUsize::new(0);
    static NESTED_BASE: AtomicUsize = AtomicUsize::new(0);

    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            unsafe { LdrSetDllManifestProber(null(), null(), null()) };
            PROBE_CALLS.store(0, Ordering::SeqCst);
            LAST_BASE.store(0, Ordering::SeqCst);
            LAST_PATH_LEN.store(0, Ordering::SeqCst);
            NEXT_HANDLE.store(0, Ordering::SeqCst);
            NEXT_STATUS.store(0, Ordering::SeqCst);
            RELEASE_CALLS.store(0, Ordering::SeqCst);
            LAST_RELEASED.store(0, Ordering::SeqCst);
            NESTED_BASE.store(0, Ordering::SeqCst);
        }
    }

    unsafe extern "win64" fn test_prober(
        base: u64,
        full_path: u64,
        actctx_out: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        PROBE_CALLS.fetch_add(1, Ordering::SeqCst);
        LAST_BASE.store(base as usize, Ordering::SeqCst);
        let mut len = 0usize;
        let ptr = full_path as *const u16;
        while ptr.add(len).read_unaligned() != 0 {
            len += 1;
        }
        LAST_PATH_LEN.store(len, Ordering::SeqCst);
        teb::set_last_error(0x1357);

        let nested = NESTED_BASE.swap(0, Ordering::SeqCst);
        if nested != 0 {
            let _ = probe_module_with_entry(nested, "C:\\Windows\\System32\\nested.dll", 0);
        }

        let handle = NEXT_HANDLE.load(Ordering::SeqCst);
        (actctx_out as *mut usize).write_unaligned(handle);
        // Poison upper 32 bits to verify only the low 32-bit NTSTATUS is read.
        0xDEAD_BEEF_0000_0000u64 | (NEXT_STATUS.load(Ordering::SeqCst) as u32 as u64)
    }

    unsafe extern "win64" fn test_lang(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        0
    }

    unsafe extern "win64" fn test_release(
        actctx: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        RELEASE_CALLS.fetch_add(1, Ordering::SeqCst);
        LAST_RELEASED.store(actctx as usize, Ordering::SeqCst);
        teb::set_last_error(0x2468);
        RtlReleaseActivationContext(actctx as usize as HANDLE);
        0
    }

    #[test]
    fn probe_activates_binds_ldr_entry_and_invokes_custom_release() {
        let _lock = TEST_LOCK.lock().unwrap();
        let _reset = ResetGuard;
        unsafe {
            let ctx = context_from_xml(SAMPLE_XML).unwrap();
            NEXT_HANDLE.store(ctx, Ordering::SeqCst);
            NEXT_STATUS.store(STATUS_SUCCESS as u32 as usize, Ordering::SeqCst);

            LdrSetDllManifestProber(
                test_prober as *const c_void,
                test_lang as *const c_void,
                test_release as *const c_void,
            );
            assert_eq!(
                *PROBER.lock().unwrap(),
                ProberCallbacks {
                    prober: test_prober as *const () as usize,
                    create_actctx_language: test_lang as *const () as usize,
                    release_actctx: test_release as *const () as usize,
                }
            );

            // Unaligned mock LDR_DATA_TABLE_ENTRY with guard canaries around +0x88.
            let mut raw = [0xABu8; 0x130];
            let entry = raw.as_mut_ptr().add(1) as usize;
            let base = 0x6001_0000usize;
            let path = "C:\\Windows\\System32\\sample.dll";

            teb::set_last_error(0x9876);
            assert_eq!(probe_module_with_entry(base, path, entry), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x9876);
            assert_eq!(PROBE_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(LAST_BASE.load(Ordering::SeqCst), base);
            assert_eq!(
                LAST_PATH_LEN.load(Ordering::SeqCst),
                path.encode_utf16().count()
            );
            assert_eq!(module_context(base), ctx);
            assert_eq!(
                ((entry + LDR_ENTRY_ACTCTX_OFFSET) as *const usize).read_unaligned(),
                ctx
            );
            assert_eq!(raw[LDR_ENTRY_ACTCTX_OFFSET], 0xAB);
            assert_eq!(raw[LDR_ENTRY_ACTCTX_OFFSET + 9], 0xAB);

            {
                let _active = activate_module(base);
                assert_eq!(RtlIsActivationContextActive(ctx as HANDLE), 1);
                let mut cur = null_mut();
                assert_eq!(RtlGetActiveActivationContext(&mut cur), STATUS_SUCCESS);
                assert_eq!(cur as usize, ctx);
                RtlReleaseActivationContext(cur);

                let mut wide = crate::strings::to_wide_z("PROBED.DLL");
                let key = UNICODE_STRING {
                    len: 20,
                    max: 22,
                    buf: wide.as_mut_ptr(),
                };
                assert_eq!(
                    RtlFindActivationContextSectionString(0, null(), 2, &key, null_mut()),
                    STATUS_SUCCESS
                );
            }
            assert_eq!(RtlIsActivationContextActive(ctx as HANDLE), 0);

            // Changing registration must not transfer ownership of this
            // already-probed module to the next callback.
            LdrSetDllManifestProber(null(), null(), null());
            teb::set_last_error(0x5432);
            release_module(base);
            assert_eq!(teb::last_error(), 0x5432);
            assert_eq!(RELEASE_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(LAST_RELEASED.load(Ordering::SeqCst), ctx);
            assert_eq!(module_context(base), 0);
            assert_eq!(
                ((entry + LDR_ENTRY_ACTCTX_OFFSET) as *const usize).read_unaligned(),
                0
            );
            assert_eq!(raw[LDR_ENTRY_ACTCTX_OFFSET], 0xAB);
            assert_eq!(raw[LDR_ENTRY_ACTCTX_OFFSET + 9], 0xAB);

            let mut cookie = 0usize;
            assert_eq!(
                RtlActivateActivationContext(0, ctx as HANDLE, &mut cookie),
                STATUS_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn null_release_falls_back_to_rtl_release_and_clear_disables_prober() {
        let _lock = TEST_LOCK.lock().unwrap();
        let _reset = ResetGuard;
        unsafe {
            let ctx = context_from_xml(SAMPLE_XML).unwrap();
            NEXT_HANDLE.store(ctx, Ordering::SeqCst);
            NEXT_STATUS.store(STATUS_SUCCESS as u32 as usize, Ordering::SeqCst);

            LdrSetDllManifestProber(test_prober as *const c_void, null(), null());
            let base = 0x6002_0000usize;
            assert_eq!(
                probe_module_with_entry(base, "C:\\a.dll", 0),
                STATUS_SUCCESS
            );
            assert_eq!(module_context(base), ctx);

            release_module(base);
            assert_eq!(RELEASE_CALLS.load(Ordering::SeqCst), 0);
            assert_eq!(module_context(base), 0);
            let mut cookie = 0usize;
            assert_eq!(
                RtlActivateActivationContext(0, ctx as HANDLE, &mut cookie),
                STATUS_INVALID_HANDLE
            );

            // Clearing registration prevents subsequent callbacks.
            LdrSetDllManifestProber(null(), null(), null());
            assert_eq!(
                probe_module_with_entry(base, "C:\\a.dll", 0),
                STATUS_SUCCESS
            );
            assert_eq!(PROBE_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(module_context(base), 0);
        }
    }

    #[test]
    fn reentrant_other_module_and_same_module_recursion_guard() {
        let _lock = TEST_LOCK.lock().unwrap();
        let _reset = ResetGuard;
        unsafe {
            LdrSetDllManifestProber(test_prober as *const c_void, null(), null());
            NEXT_HANDLE.store(0, Ordering::SeqCst);
            NEXT_STATUS.store(STATUS_SUCCESS as u32 as usize, Ordering::SeqCst);

            // Nested load of a different module executes cleanly without deadlock.
            let outer = 0x6003_0000usize;
            let inner = 0x6004_0000usize;
            NESTED_BASE.store(inner, Ordering::SeqCst);
            assert_eq!(
                probe_module_with_entry(outer, "C:\\outer.dll", 0),
                STATUS_SUCCESS
            );
            assert_eq!(PROBE_CALLS.load(Ordering::SeqCst), 2);

            // Self-reentry for the exact same module is suppressed.
            PROBE_CALLS.store(0, Ordering::SeqCst);
            NESTED_BASE.store(outer, Ordering::SeqCst);
            assert_eq!(
                probe_module_with_entry(outer, "C:\\outer.dll", 0),
                STATUS_SUCCESS
            );
            assert_eq!(PROBE_CALLS.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn negative_invalid_callbacks_handles_and_status_codes() {
        let _lock = TEST_LOCK.lock().unwrap();
        let _reset = ResetGuard;
        unsafe {
            // Invalid base rejected.
            assert_eq!(
                probe_module_with_entry(0, "C:\\a.dll", 0),
                STATUS_INVALID_PARAMETER
            );

            LdrSetDllManifestProber(
                test_prober as *const c_void,
                null(),
                test_release as *const c_void,
            );
            let before = *PROBER.lock().unwrap();

            // Inaccessible pointers in any parameter are rejected without clobbering state.
            let bad = 0x1000usize as *const c_void;
            LdrSetDllManifestProber(bad, null(), null());
            assert_eq!(*PROBER.lock().unwrap(), before);
            LdrSetDllManifestProber(test_prober as *const c_void, bad, null());
            assert_eq!(*PROBER.lock().unwrap(), before);
            LdrSetDllManifestProber(test_prober as *const c_void, null(), bad);
            assert_eq!(*PROBER.lock().unwrap(), before);

            let base = 0x6005_0000usize;

            // Benign "no manifest" statuses succeed without attaching a context.
            for status in [
                STATUS_NO_SUCH_FILE,
                STATUS_RESOURCE_DATA_NOT_FOUND,
                STATUS_RESOURCE_TYPE_NOT_FOUND,
                STATUS_RESOURCE_NAME_NOT_FOUND,
                STATUS_RESOURCE_LANG_NOT_FOUND,
                STATUS_NOT_SUPPORTED,
            ] {
                NEXT_HANDLE.store(0, Ordering::SeqCst);
                NEXT_STATUS.store(status as u32 as usize, Ordering::SeqCst);
                assert_eq!(
                    probe_module_with_entry(base, "C:\\none.dll", 0),
                    STATUS_SUCCESS
                );
                assert_eq!(module_context(base), 0);
            }

            // Fatal error status is surfaced and attaches nothing.
            NEXT_STATUS.store(STATUS_ACCESS_DENIED as u32 as usize, Ordering::SeqCst);
            assert_eq!(
                probe_module_with_entry(base, "C:\\denied.dll", 0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(module_context(base), 0);

            // NULL and INVALID_HANDLE_VALUE with STATUS_SUCCESS leave no context.
            NEXT_STATUS.store(STATUS_SUCCESS as u32 as usize, Ordering::SeqCst);
            for empty in [0usize, INVALID_HANDLE_VALUE as usize] {
                NEXT_HANDLE.store(empty, Ordering::SeqCst);
                assert_eq!(
                    probe_module_with_entry(base, "C:\\empty.dll", 0),
                    STATUS_SUCCESS
                );
                assert_eq!(module_context(base), 0);
            }

            // Bogus non-existent handle is rejected.
            NEXT_HANDLE.store(0xDEAD_BEEF, Ordering::SeqCst);
            assert_eq!(
                probe_module_with_entry(base, "C:\\bogus.dll", 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(module_context(base), 0);

            // Zombified activation context handle is rejected.
            let z = context_from_xml(SAMPLE_XML).unwrap();
            assert_eq!(RtlZombifyActivationContext(z as HANDLE), STATUS_SUCCESS);
            NEXT_HANDLE.store(z, Ordering::SeqCst);
            assert_eq!(
                probe_module_with_entry(base, "C:\\zombie.dll", 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(module_context(base), 0);
            RtlReleaseActivationContext(z as HANDLE);
        }
    }
}
