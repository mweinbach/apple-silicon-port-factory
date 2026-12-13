//! SetupAPI process state and guest logs. API behavior adapted from Wine
//! 12.0-rc2 dlls/setupapi/{misc.c,tests/misc.c}, copyright 2005 Eric Kohl and
//! 2007 Hans Leidekker. LGPL-2.1-or-later.
use super::*;
use crate::advapi32::{
    AdjustTokenPrivileges, CheckTokenMembership, GetTokenInformation, LookupPrivilegeValueW,
    OpenProcessToken,
};
use crate::kernel32::file::{CreateFileW, MoveFileExW, SetFilePointer, WriteFile};
use crate::kernel32::sysinfo::WINDOWS_DIR;
use crate::kernel32::threads::CloseHandle;
use crate::strings::to_wide_z;
use crate::teb::last_error;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

mod helpers;
pub use helpers::*;

static GLOBAL_FLAGS: AtomicU32 = AtomicU32::new(0);

pub extern "win64" fn pSetupGetGlobalFlags() -> u32 {
    GLOBAL_FLAGS.load(Ordering::Relaxed)
}

pub extern "win64" fn pSetupSetGlobalFlags(flags: u32) {
    GLOBAL_FLAGS.store(flags, Ordering::Relaxed);
}

pub unsafe extern "win64" fn AssertFail(file: LPCSTR, line: u32, message: LPCSTR) {
    let text = |p| {
        devices::optional_input(p)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    log::error!(
        "SetupAPI assertion at {:?} line {line}: {:?}",
        text(file),
        text(message)
    );
}

// Test BUILTIN\Administrators (S-1-5-32-544) on the effective guest token.
pub unsafe extern "win64" fn IsUserAdmin() -> BOOL {
    let administrators = [1u8, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
    let mut member = FALSE;
    let ok = CheckTokenMembership(null_mut(), administrators.as_ptr().cast(), &mut member);
    (ok != FALSE && member != FALSE) as BOOL
}
pub use self::IsUserAdmin as pSetupIsUserAdmin;

// Reflect the same rights and LUIDs as Advapi32. An adjustment can
// complete with ERROR_NOT_ALL_ASSIGNED, which survives closing the token.
unsafe fn privilege(name: LPCWSTR, enable: Option<BOOL>) -> BOOL {
    let Ok(Some(name)) = devices::optional_input(name) else {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut luid = 0;
    if LookupPrivilegeValueW(null(), to_wide_z(&name).as_ptr(), &mut luid) == FALSE {
        return FALSE;
    }
    let access = if enable.is_some() { 0x28 } else { 8 };
    let mut token = null_mut();
    if OpenProcessToken(crate::handles::CURRENT_PROCESS, access, &mut token) == FALSE {
        return FALSE;
    }
    let result = if let Some(enable) = enable {
        let request = [
            1,
            luid as u32,
            (luid >> 32) as u32,
            if enable == 0 { 0 } else { 2 },
        ];
        AdjustTokenPrivileges(token, FALSE, request.as_ptr(), 0, null_mut(), null_mut())
    } else {
        let mut bytes = 0;
        GetTokenInformation(token, 3, null_mut(), 0, &mut bytes);
        if !(4..=65536).contains(&bytes) {
            FALSE
        } else {
            let mut data = vec![0u8; bytes as usize];
            if GetTokenInformation(token, 3, data.as_mut_ptr(), bytes, &mut bytes) == FALSE {
                FALSE
            } else {
                let count = data.as_ptr().cast::<u32>().read_unaligned() as usize;
                data[4..]
                    .chunks_exact(12)
                    .take(count)
                    .any(|entry| entry.as_ptr().cast::<u64>().read_unaligned() == luid)
                    as BOOL
            }
        }
    };
    let error = last_error();
    CloseHandle(token);
    set_err(error);
    result
}

pub unsafe extern "win64" fn DoesUserHavePrivilege(name: LPCWSTR) -> BOOL {
    privilege(name, None)
}

pub unsafe extern "win64" fn EnablePrivilege(name: LPCWSTR, enable: BOOL) -> BOOL {
    privilege(name, Some(enable))
}

pub unsafe extern "win64" fn DelayedMove(source: LPCWSTR, target: LPCWSTR) -> BOOL {
    let (Ok(Some(from)), Ok(to)) = (
        devices::optional_input(source),
        devices::optional_input(target),
    ) else {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let to = to.map(|path| to_wide_z(&path));
    // A denied scheduling request must never trigger an immediate rename.
    MoveFileExW(
        to_wide_z(&from).as_ptr(),
        to.as_ref().map_or(null(), |p| p.as_ptr()),
        5,
    )
}

pub extern "win64" fn RegistryDelnode(first: u32, second: u32) -> BOOL {
    // Wine 12 setupapi.spec declares two 32-bit DWORDs and returns FALSE.
    // Neither can describe a full Win64 string pointer; never infer an HKEY
    // or delete a registry tree from truncated arguments.
    log::warn!(
        "setupapi!RegistryDelnode({first:#x}, {second:#x}): legacy 32-bit signature has no supported Win64 registry operation"
    );
    set_err(120);
    FALSE
}

struct LogFile(usize);

impl Drop for LogFile {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as HANDLE);
        }
    }
}

impl LogFile {
    unsafe fn open(leaf: &str) -> Result<Self, u32> {
        let name = to_wide_z(&format!(r"{WINDOWS_DIR}\{leaf}"));
        let raw = CreateFileW(
            name.as_ptr(),
            0x4000_0000,
            3,
            null_mut(),
            4,
            0x80,
            null_mut(),
        );
        if raw == INVALID_HANDLE_VALUE {
            return Err(last_error());
        }
        let file = Self(raw as usize);
        set_err(0);
        if SetFilePointer(raw, 0, null_mut(), 2) == u32::MAX && last_error() != 0 {
            return Err(last_error());
        }
        Ok(file)
    }

    unsafe fn write(&self, data: &[u8]) -> bool {
        let mut written = 0u32;
        if WriteFile(
            self.0 as HANDLE,
            data.as_ptr().cast(),
            data.len() as u32,
            &mut written,
            null_mut(),
        ) == FALSE
        {
            return false;
        }
        if written as usize != data.len() {
            set_err(29); // ERROR_WRITE_FAULT
            return false;
        }
        true
    }
}

// One pair per guest process. Opening twice does not add a reference.
// Both handles are published together and closed together on every path.
static LOG: Mutex<Option<(LogFile, LogFile)>> = Mutex::new(None);

pub unsafe extern "win64" fn SetupOpenLog(_reserved: BOOL) -> BOOL {
    let mut logs = LOG.lock().unwrap();
    if logs.is_some() {
        return TRUE;
    }
    let prior = last_error();
    let opened = LogFile::open("setupact.log")
        .and_then(|activity| LogFile::open("setuperr.log").map(|errors| (activity, errors)));
    match opened {
        Ok(pair) => {
            *logs = Some(pair);
            set_err(prior);
            TRUE
        }
        Err(code) => {
            set_err(code);
            FALSE
        }
    }
}

pub extern "win64" fn SetupCloseLog() {
    drop(LOG.lock().unwrap().take());
}

unsafe fn log_error<T: cfgmgr::Unit>(message: *const T, severity: u32) -> BOOL {
    let logs = LOG.lock().unwrap();
    let Some((activity, errors)) = &*logs else {
        set_err(1006); // ERROR_FILE_INVALID
        return FALSE;
    };
    let Ok(message) = devices::optional_input(message) else {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let bytes = message.as_deref().unwrap_or("(null)").as_bytes();
    let previous = last_error();
    if !activity.write(bytes) {
        return FALSE;
    }
    // Wine's misc.c tests require an invalid severity to leave last-error
    // unchanged. Information is written to the activity log alone.
    if severity >= 4 {
        set_err(previous);
        return FALSE;
    }
    (severity == 0 || errors.write(bytes)) as BOOL
}

pub unsafe extern "win64" fn SetupLogErrorA(message: LPCSTR, severity: u32) -> BOOL {
    log_error(message, severity)
}

pub unsafe extern "win64" fn SetupLogErrorW(message: LPCWSTR, severity: u32) -> BOOL {
    log_error(message, severity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_manager_forwards_share_the_provider() {
        for name in ["CM_Create_DevNodeW", "CM_Set_Class_Registry_PropertyW"] {
            let cm = crate::lookup("cfgmgr32.dll", name);
            assert!(cm.is_some(), "{name}");
            assert_eq!(crate::lookup("setupapi.dll", name), cm);
        }
    }

    #[test]
    fn flags_privilege_lookup_and_closed_log_errors() {
        let saved = pSetupGetGlobalFlags();
        pSetupSetGlobalFlags(0x8765_4321);
        assert_eq!(pSetupGetGlobalFlags(), 0x8765_4321);
        pSetupSetGlobalFlags(saved);
        unsafe {
            assert_eq!(
                crate::lookup("setupapi.dll", "pSetupIsUserAdmin"),
                Some(IsUserAdmin as *const ())
            );
            assert_eq!(IsUserAdmin(), FALSE);
            let mut name = vec![0xcc];
            name.extend(
                "SeChangeNotifyPrivilege\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            );
            assert_eq!(DoesUserHavePrivilege(name.as_ptr().add(1).cast()), TRUE);
            assert_eq!(
                DoesUserHavePrivilege(to_wide_z("SeLoadDriverPrivilege").as_ptr()),
                FALSE
            );
            assert_eq!(DoesUserHavePrivilege(null()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                DelayedMove(to_wide_z("pending.tmp").as_ptr(), null()),
                FALSE
            );
            assert_eq!(last_error(), 5);
            SetupCloseLog();
            assert_eq!(SetupLogErrorW(null(), 1), FALSE);
            assert_eq!(last_error(), 1006);
            assert_eq!(RegistryDelnode(0, 0), FALSE);
            assert_eq!(last_error(), 120);
            assert_eq!(RegistryDelnode(0x8000_0001, 0x1234), FALSE);
            assert_eq!(last_error(), 120);
        }
    }
}
