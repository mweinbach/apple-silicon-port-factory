//! Process status APIs, using the K32 imports declared in Wine 12.0-rc2
//! dlls/psapi/psapi.spec and dlls/kernel32/kernel32.spec.
//! Copyright 1993-2026 the Wine project authors. LGPL-2.1-or-later.

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// @exports EnumProcessModules EnumProcessModulesEx GetMappedFileNameA GetMappedFileNameW
// @exports GetModuleBaseNameA GetModuleBaseNameW GetModuleFileNameExA GetModuleFileNameExW
// @exports GetModuleInformation GetProcessMemoryInfo GetProcessImageFileNameA GetProcessImageFileNameW
// @exports EnumProcesses QueryWorkingSet QueryWorkingSetEx
pub use crate::kernel32::module::{
    K32EnumProcessModules as EnumProcessModules, K32EnumProcessModulesEx as EnumProcessModulesEx,
    K32GetMappedFileNameA as GetMappedFileNameA, K32GetMappedFileNameW as GetMappedFileNameW,
    K32GetModuleBaseNameA as GetModuleBaseNameA, K32GetModuleBaseNameW as GetModuleBaseNameW,
    K32GetModuleFileNameExA as GetModuleFileNameExA,
    K32GetModuleFileNameExW as GetModuleFileNameExW,
    K32GetModuleInformation as GetModuleInformation,
};
pub use crate::kernel32::process::{
    K32GetProcessImageFileNameW as GetProcessImageFileNameW,
    K32GetProcessMemoryInfo as GetProcessMemoryInfo,
};
pub use crate::kernel32::psapi::{
    K32EnumProcesses as EnumProcesses, K32GetProcessImageFileNameA as GetProcessImageFileNameA,
    K32QueryWorkingSet as QueryWorkingSet, K32QueryWorkingSetEx as QueryWorkingSetEx,
};

// @exports EnumDeviceDrivers EnumPageFilesA EnumPageFilesW GetDeviceDriverBaseNameA
// @exports GetDeviceDriverBaseNameW GetDeviceDriverFileNameA GetDeviceDriverFileNameW
// @exports GetPerformanceInfo
pub use crate::kernel32::psapi::{
    K32EnumDeviceDrivers as EnumDeviceDrivers, K32EnumPageFilesA as EnumPageFilesA,
    K32EnumPageFilesW as EnumPageFilesW, K32GetDeviceDriverBaseNameA as GetDeviceDriverBaseNameA,
    K32GetDeviceDriverBaseNameW as GetDeviceDriverBaseNameW,
    K32GetDeviceDriverFileNameA as GetDeviceDriverFileNameA,
    K32GetDeviceDriverFileNameW as GetDeviceDriverFileNameW,
    K32GetPerformanceInfo as GetPerformanceInfo,
};

// @exports EmptyWorkingSet GetWsChanges GetWsChangesEx InitializeProcessForWsWatch
pub use crate::kernel32::psapi::{
    K32EmptyWorkingSet as EmptyWorkingSet, K32GetWsChanges as GetWsChanges,
    K32GetWsChangesEx as GetWsChangesEx,
    K32InitializeProcessForWsWatch as InitializeProcessForWsWatch,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BOOL;

    #[test]
    fn psapi_exposes_its_own_imports_and_no_unrelated_kernel32_names() {
        let dll = crate::find_builtin("psapi.dll").unwrap();
        assert_eq!(dll.name, "psapi.dll");
        for entry in dll.exports {
            let name = format!("K32{}", entry.name);
            assert_eq!(
                crate::lookup("kernel32.dll", &name),
                Some(entry.ptr.0),
                "{name}"
            );
        }
        assert!(crate::lookup("psapi.dll", "GetCurrentProcessId").is_none());
        assert!(crate::lookup("psapi.dll", "K32EnumProcesses").is_none());
        let enumerate: unsafe extern "win64" fn(*mut u32, u32, *mut u32) -> BOOL = EnumProcesses;
        let mut id = 0;
        let mut written = 0;
        unsafe {
            assert_ne!(enumerate(&mut id, 4, &mut written), 0);
            assert_eq!(id, crate::kernel32::process::GetCurrentProcessId());
        }
        assert_eq!(written, 4);
    }
}
