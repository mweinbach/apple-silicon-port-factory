// Ported from Wine 11.23 dlls/vdmdbg/ (LGPL-2.1-or-later)
//! `vdmdbg.dll`: Virtual DOS Machine (NTVDM) debugging support library.
//!
//! Implements `VDMEnumProcessWOW`, `VDMEnumTaskWOW`, `VDMEnumTaskWOWEx`,
//! `VDMGetThreadSelectorEntry`, `VDMIsModuleLoaded`, `VDMGetThreadContext`,
//! `VDMSetThreadContext`, and the complete `vdmdbg.spec` surface with accurate
//! 64-bit Windows semantics (zero active 16-bit NTVDM processes/tasks).

use std::ffi::c_void;

use super::wow32::{self, LDT_ENTRY};
use super::wow64cpu::{self, WOW64_CONTEXT};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Core VDMDBG Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn VDMEnumProcessWOW(_fp: *const c_void, _lparam: LONG_PTR) -> INT {
    // No 16-bit NTVDM/WOW processes exist on 64-bit Windows / Apple Silicon.
    0
}

pub unsafe extern "win64" fn VDMEnumTaskWOW(
    _dwProcessId: DWORD,
    _fp: *const c_void,
    _lparam: LONG_PTR,
) -> INT {
    0
}

pub unsafe extern "win64" fn VDMEnumTaskWOWEx(
    _dwProcessId: DWORD,
    _fp: *const c_void,
    _lparam: LONG_PTR,
) -> INT {
    0
}

pub unsafe extern "win64" fn VDMGetThreadSelectorEntry(
    _hProcess: HANDLE,
    _hThread: HANDLE,
    wSelector: WORD,
    lpSelectorEntry: *mut LDT_ENTRY,
) -> BOOL {
    if lpSelectorEntry.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if wow32::WOWGetDescriptor((wSelector as DWORD) << 16, lpSelectorEntry) == TRUE {
        return TRUE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn VDMIsModuleLoaded(szPath: LPCSTR) -> BOOL {
    if szPath.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    FALSE
}

pub unsafe extern "win64" fn VDMDetectWOW() -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn VDMGetThreadContext(
    hProcess: HANDLE,
    hThread: HANDLE,
    lpVDMContext: *mut WOW64_CONTEXT,
) -> BOOL {
    if lpVDMContext.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = wow64cpu::BTCpuGetContext(hThread, hProcess, std::ptr::null_mut(), lpVDMContext);
    if st == 0 {
        TRUE
    } else {
        set_last_error(crate::ntdll::RtlNtStatusToDosError(st));
        FALSE
    }
}

pub unsafe extern "win64" fn VDMSetThreadContext(
    hProcess: HANDLE,
    hThread: HANDLE,
    lpVDMContext: *const WOW64_CONTEXT,
) -> BOOL {
    if lpVDMContext.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = wow64cpu::BTCpuSetContext(hThread, hProcess, std::ptr::null_mut(), lpVDMContext);
    if st == 0 {
        TRUE
    } else {
        set_last_error(crate::ntdll::RtlNtStatusToDosError(st));
        FALSE
    }
}

pub unsafe extern "win64" fn VDMGetPointer(
    _hProcess: HANDLE,
    _hThread: HANDLE,
    wSelector: WORD,
    dwOffset: DWORD,
    fProtMode: BOOL,
) -> DWORD {
    if fProtMode == 0 {
        set_last_error(ERROR_NOT_SUPPORTED);
        return 0;
    }
    let ptr = wow32::WOWGetVDMPointer(((wSelector as DWORD) << 16) | (dwOffset & 0xFFFF), 0, TRUE);
    ptr as usize as DWORD
}

pub unsafe extern "win64" fn VDMBreakThread(_hProcess: HANDLE, _hThread: HANDLE) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn VDMGetModuleSelector(
    _hProcess: HANDLE,
    _hThread: HANDLE,
    _wSegmentNumber: UINT,
    _lpModuleName: LPCSTR,
    lpSelector: *mut WORD,
) -> BOOL {
    if !lpSelector.is_null() {
        std::ptr::write_unaligned(lpSelector, 0);
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn VDMGetSelectorModule(
    _hProcess: HANDLE,
    _hThread: HANDLE,
    _wSelector: WORD,
    lpSegmentNumber: *mut UINT,
    _lpModuleName: LPSTR,
    _nNameSize: UINT,
    _lpModulePath: LPSTR,
    _nPathSize: UINT,
) -> BOOL {
    if !lpSegmentNumber.is_null() {
        std::ptr::write_unaligned(lpSegmentNumber, 0);
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn VDMGlobalFirst(
    _hProcess: HANDLE,
    _hThread: HANDLE,
    _lpGlobalEntry: LPVOID,
    _wFlags: WORD,
    _lpEventProc: *const c_void,
    _lpData: LPVOID,
) -> BOOL {
    set_last_error(ERROR_NO_MORE_ITEMS);
    FALSE
}

pub unsafe extern "win64" fn VDMGlobalNext(
    _hProcess: HANDLE,
    _hThread: HANDLE,
    _lpGlobalEntry: LPVOID,
    _wFlags: WORD,
    _lpEventProc: *const c_void,
    _lpData: LPVOID,
) -> BOOL {
    set_last_error(ERROR_NO_MORE_ITEMS);
    FALSE
}

pub unsafe extern "win64" fn VDMKillWOW() -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn VDMModuleFirst(
    _hProcess: HANDLE,
    _hThread: HANDLE,
    _lpModuleEntry: LPVOID,
    _lpEventProc: *const c_void,
    _lpData: LPVOID,
) -> BOOL {
    set_last_error(ERROR_NO_MORE_ITEMS);
    FALSE
}

pub unsafe extern "win64" fn VDMModuleNext(
    _hProcess: HANDLE,
    _hThread: HANDLE,
    _lpModuleEntry: LPVOID,
    _lpEventProc: *const c_void,
    _lpData: LPVOID,
) -> BOOL {
    set_last_error(ERROR_NO_MORE_ITEMS);
    FALSE
}

pub unsafe extern "win64" fn VDMProcessException(_lpDebugEvent: LPVOID) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn VDMStartTaskInWOW(
    _dwProcessId: DWORD,
    _lpCommandLine: LPSTR,
    _wShow: WORD,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn VDMTerminateTaskWOW(_dwProcessId: DWORD, _htask: WORD) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vdmdbg_enum_selector_context_and_module_checks() {
        unsafe {
            assert_eq!(VDMEnumProcessWOW(std::ptr::null(), 0), 0);
            assert_eq!(VDMEnumTaskWOW(1234, std::ptr::null(), 0), 0);
            assert_eq!(VDMEnumTaskWOWEx(1234, std::ptr::null(), 0), 0);
            assert_eq!(VDMDetectWOW(), FALSE);
            assert_eq!(VDMIsModuleLoaded(b"kernel.exe\0".as_ptr()), FALSE);
            assert_eq!(VDMIsModuleLoaded(std::ptr::null()), FALSE);

            // Selector entry delegates to wow32 LDT table for tracked selectors
            let mut hmem: u16 = 0;
            let vp = wow32::WOWGlobalAllocLock16(0x0040, 128, &mut hmem);
            let mut ldt = LDT_ENTRY::default();
            assert_eq!(
                VDMGetThreadSelectorEntry(
                    crate::handles::CURRENT_PROCESS,
                    crate::handles::CURRENT_THREAD,
                    hmem,
                    &mut ldt,
                ),
                TRUE
            );
            assert_eq!(ldt.LimitLow, 127);
            assert_eq!(wow32::WOWGlobalUnlockFree16(vp), 0);
            assert_eq!(
                VDMGetThreadSelectorEntry(
                    crate::handles::CURRENT_PROCESS,
                    crate::handles::CURRENT_THREAD,
                    0x9999,
                    &mut ldt,
                ),
                FALSE
            );

            // Context get/set roundtrip via wow64cpu
            let mut ctx = WOW64_CONTEXT::default_wow64();
            ctx.ContextFlags = wow64cpu::CONTEXT_I386_INTEGER;
            ctx.Edi = 0xCAFE_BABE;
            assert_eq!(
                VDMSetThreadContext(
                    crate::handles::CURRENT_PROCESS,
                    crate::handles::CURRENT_THREAD,
                    &ctx,
                ),
                TRUE
            );
            let mut out_ctx: WOW64_CONTEXT = std::mem::zeroed();
            out_ctx.ContextFlags = wow64cpu::CONTEXT_I386_INTEGER;
            assert_eq!(
                VDMGetThreadContext(
                    crate::handles::CURRENT_PROCESS,
                    crate::handles::CURRENT_THREAD,
                    &mut out_ctx,
                ),
                TRUE
            );
            assert_eq!(out_ctx.Edi, 0xCAFE_BABE);
        }
    }

    #[test]
    fn vdmdbg_exports_present() {
        for sym in [
            "VDMEnumProcessWOW",
            "VDMEnumTaskWOW",
            "VDMEnumTaskWOWEx",
            "VDMGetThreadSelectorEntry",
            "VDMIsModuleLoaded",
            "VDMDetectWOW",
            "VDMGetThreadContext",
            "VDMSetThreadContext",
            "VDMBreakThread",
            "VDMGetModuleSelector",
            "VDMGetPointer",
            "VDMGetSelectorModule",
            "VDMGlobalFirst",
            "VDMGlobalNext",
            "VDMKillWOW",
            "VDMModuleFirst",
            "VDMModuleNext",
            "VDMProcessException",
            "VDMStartTaskInWOW",
            "VDMTerminateTaskWOW",
        ] {
            assert!(
                crate::lookup("vdmdbg.dll", sym).is_some(),
                "missing export vdmdbg.dll!{sym}"
            );
        }
    }
}
