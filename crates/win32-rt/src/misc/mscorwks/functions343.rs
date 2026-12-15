//! CLR workstation helper lookup. Retail x64 mscorwks RVA 0x2114a8
//! compares four case-sensitive names. Public symbols give the parameter
//! widths; CLRLoadLibraryEx calls LoadLibraryExW at 0x1faf57.

use crate::heap::ProcessView;
use crate::kernel32::{memory, module};
use crate::types::{BOOL, LPCSTR, LPVOID};
use std::ptr::null_mut;
use std::sync::OnceLock;

// EEHeapAllocInProcessHeap@@YAPEAXK_K@Z and EEHeapFreeInProcessHeap@@YAHKPEAX@Z
// (0x1842b0 and 0x1839f0) supply the process heap themselves.
unsafe extern "win64" fn allocate(flags: u32, bytes: usize) -> LPVOID {
    memory::HeapAlloc(memory::GetProcessHeap(), flags, bytes)
}

unsafe extern "win64" fn release(flags: u32, ptr: LPVOID) -> BOOL {
    memory::HeapFree(memory::GetProcessHeap(), flags, ptr)
}

pub unsafe extern "win64" fn GetCLRFunction(name: LPCSTR) -> LPVOID {
    let Ok(name) = memory::read_terminated_text(name as usize, false, 64) else {
        return null_mut();
    };
    let target = match name.as_str() {
        "EEHeapAllocInProcessHeap" => allocate as *const (),
        "EEHeapFreeInProcessHeap" => release as *const (),
        "CLRLoadLibraryEx" => module::LoadLibraryExW as *const (),
        "CLRFreeLibrary" => module::FreeLibrary as *const (),
        _ => return null_mut(),
    };
    crate::register_native_va(target as u64, target as usize);
    target.cast_mut().cast()
}

/// `?GetAddrOfContractShutoffFlag@@YAPEAEXZ` returns BYTE*, not BOOL*.
/// Both mscorwks (0x501bc0) and clr (0x3f5ea0) return the address of a
/// zero-initialized data cell. Keep its backing private for process lifetime.
pub unsafe extern "win64" fn GetAddrOfContractShutoffFlag() -> *mut u8 {
    static FLAG: OnceLock<ProcessView> = OnceLock::new();
    if FLAG.get().is_none() {
        let Some(cell) = ProcessView::new(1) else {
            return null_mut();
        };
        let _ = FLAG.set(cell);
    }
    FLAG.get().unwrap().as_ptr().cast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_names_are_exact_and_flag_storage_is_borrowed() {
        unsafe {
            assert_eq!(
                GetCLRFunction(c"EEHeapFreeInProcessHeap".as_ptr().cast()),
                release as *const () as LPVOID
            );
            assert!(GetCLRFunction(c"eeheapfreeinprocessheap".as_ptr().cast()).is_null());
            assert!(GetCLRFunction(std::ptr::null()).is_null());
            let cell = GetAddrOfContractShutoffFlag();
            assert!(!cell.is_null());
            assert_eq!(release(0, cell.cast()), 0);
            assert_eq!(cell, GetAddrOfContractShutoffFlag());
        }
    }
}
