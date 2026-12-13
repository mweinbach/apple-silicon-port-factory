//! Win64 registry reflection, KTM and hive entry points.
//! See Wine 12.0-rc2 dlls/{kernelbase,advapi32}/registry.c and winreg.h.
//! Hive backup and restore are privileged. Never open the destination for
//! truncation while deciding whether the caller is entitled to save a key.

use super::{guest_io as io, resolve_key_path};
use crate::types::{err::*, BOOL, FALSE, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE};
use std::ffi::c_void;
use std::ptr::null_mut;

const SE_BACKUP_PRIVILEGE: u32 = 17;
const SE_RESTORE_PRIVILEGE: u32 = 18;
const ERROR_BADDB: u32 = 1009;
const ERROR_NOT_REGISTRY_FILE: u32 = 1017;
const ERROR_TRANSACTIONAL_OPEN_NOT_ALLOWED: u32 = 6832;

unsafe fn required_name(s: *const u8, wide: bool) -> Result<String, u32> {
    let text = io::name(s, wide, 32_768)?;
    if text.is_empty() {
        Err(ERROR_INVALID_PARAMETER)
    } else {
        Ok(text)
    }
}

unsafe fn require_hive_right(luid: u32) -> Result<(), u32> {
    crate::kernel32::guest::require_privilege(luid)?;
    // The standalone guest token holds neither SeBackupPrivilege nor SeRestorePrivilege.
    // Even if a future token granted them, privileged REGF import/export has no provider.
    log::warn!(
        "advapi32!registry_hives: privileged REGF hive import/export (luid={luid}) requires a guest REGF provider"
    );
    Err(ERROR_CALL_NOT_IMPLEMENTED)
}

// The ANSI version is specified to always fail, including on Windows.
// https://learn.microsoft.com/windows/win32/api/winreg/nf-winreg-regloadmuistringa
pub unsafe extern "win64" fn RegLoadMUIStringA(
    _key: HANDLE,
    _value: LPCSTR,
    _output: LPSTR,
    _bytes: u32,
    _required: *mut u32,
    _flags: u32,
    _directory: LPCSTR,
) -> u32 {
    ERROR_CALL_NOT_IMPLEMENTED
}

// This runtime has a single registry view. As in Wine, disabling reflection
// is idempotent, querying reports TRUE with the unsupported status, and
// enabling a second view is unavailable.
pub unsafe extern "win64" fn RegDisableReflectionKey(key: HANDLE) -> u32 {
    io::status(resolve_key_path(key).map(drop))
}

pub unsafe extern "win64" fn RegEnableReflectionKey(key: HANDLE) -> u32 {
    io::status(resolve_key_path(key).and_then(|_| {
        log::warn!(
            "advapi32!RegEnableReflectionKey: single-view Win64 registry has no WOW64 reflected view"
        );
        Err(ERROR_CALL_NOT_IMPLEMENTED)
    }))
}

pub unsafe extern "win64" fn RegQueryReflectionKey(key: HANDLE, disabled: *mut BOOL) -> u32 {
    io::status(resolve_key_path(key).and_then(|_| {
        io::write(disabled.cast(), &TRUE.to_le_bytes())?;
        Err(ERROR_CALL_NOT_IMPLEMENTED)
    }))
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_transacted(
    key: HANDLE,
    sub: *const u8,
    reserved: u32,
    class: *const u8,
    options: u32,
    access: u32,
    attrs: *mut c_void,
    out: *mut HANDLE,
    disposition: *mut u32,
    transaction: HANDLE,
    extended: *mut c_void,
    wide: bool,
) -> Result<(), u32> {
    use crate::misc::ktmw32;
    if reserved != 0 || !extended.is_null() || options & !0xf != 0 || access & 0x300 == 0x300 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    resolve_key_path(key)?;
    io::output(out)?;
    if !disposition.is_null() {
        io::output(disposition)?;
    }
    if !sub.is_null() {
        io::name(sub, wide, 32768)?;
    }
    if !class.is_null() {
        io::name(class, wide, 32768)?;
    }
    if !attrs.is_null() {
        io::check(attrs as usize, 24, false)?;
    }
    let saved = crate::teb::last_error();
    let mut outcome = 0;
    let found = ktmw32::GetTransactionInformation(
        transaction,
        &mut outcome,
        null_mut(),
        null_mut(),
        null_mut(),
        0,
        null_mut(),
    );
    crate::teb::set_last_error(saved);
    if found == FALSE {
        return Err(ERROR_INVALID_HANDLE);
    }
    if outcome != ktmw32::TRANSACTION_OUTCOME_UNDETERMINED {
        return Err(ktmw32::ERROR_TRANSACTION_NOT_ACTIVE);
    }
    // An ordinary create would remain visible after RollbackTransaction.
    log::warn!(
        "advapi32!RegCreateKeyTransacted: guest registry has no KTM resource-manager enlistment"
    );
    Err(ERROR_TRANSACTIONAL_OPEN_NOT_ALLOWED)
}

pub unsafe extern "win64" fn RegCreateKeyTransactedA(
    key: HANDLE,
    sub: LPCSTR,
    reserved: u32,
    class: LPSTR,
    options: u32,
    access: u32,
    attrs: *mut c_void,
    out: *mut HANDLE,
    disposition: *mut u32,
    transaction: HANDLE,
    extended: *mut c_void,
) -> u32 {
    io::status(create_transacted(
        key,
        sub,
        reserved,
        class,
        options,
        access,
        attrs,
        out,
        disposition,
        transaction,
        extended,
        false,
    ))
}

pub unsafe extern "win64" fn RegCreateKeyTransactedW(
    key: HANDLE,
    sub: LPCWSTR,
    reserved: u32,
    class: LPWSTR,
    options: u32,
    access: u32,
    attrs: *mut c_void,
    out: *mut HANDLE,
    disposition: *mut u32,
    transaction: HANDLE,
    extended: *mut c_void,
) -> u32 {
    io::status(create_transacted(
        key,
        sub.cast(),
        reserved,
        class.cast(),
        options,
        access,
        attrs,
        out,
        disposition,
        transaction,
        extended,
        true,
    ))
}

fn valid_regf_base_block(block: &[u8; 512]) -> bool {
    let mut sum = 0u32;
    for chunk in block[..508].chunks_exact(4) {
        sum ^= u32::from_le_bytes(chunk.try_into().unwrap());
    }
    let expected = match sum {
        0xffff_ffff => 0xffff_fffe,
        0 => 1,
        value => value,
    };
    u32::from_le_bytes(block[508..512].try_into().unwrap()) == expected
}

unsafe fn load_app(
    file: *const u8,
    out: *mut HANDLE,
    access: u32,
    options: u32,
    reserved: u32,
    wide: bool,
) -> Result<(), u32> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if options & !1 != 0 || reserved != 0 || access & 0x300 == 0x300 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if access & 0x200 != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    io::output(out)?;
    let file = required_name(file, wide)?;
    let host = io::local_path(&file, true)?;
    match host.symlink_metadata() {
        Ok(meta) => {
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(ERROR_ACCESS_DENIED);
            }
            let mut source = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
                .open(host)
                .map_err(io::io_error)?;
            let meta = source.metadata().map_err(io::io_error)?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(ERROR_ACCESS_DENIED);
            }
            if meta.len() < 4096 {
                return Err(ERROR_NOT_REGISTRY_FILE);
            }
            let mut base_block = [0u8; 512];
            source.read_exact(&mut base_block).map_err(io::io_error)?;
            if &base_block[..4] != b"regf" {
                return Err(ERROR_NOT_REGISTRY_FILE);
            }
            if !valid_regf_base_block(&base_block) {
                return Err(ERROR_BADDB);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !host.parent().is_some_and(|p| p.is_dir()) {
                return Err(ERROR_PATH_NOT_FOUND);
            }
        }
        Err(e) => return Err(io::io_error(e)),
    }
    // RegLoadAppKey must create a missing REGF file, enforce the hive's common
    // security descriptor and flush updates back on last-handle close. Avoid
    // returning a detached in-memory root or creating an empty non-hive file.
    log::warn!(
        "advapi32!RegLoadAppKey: standalone guest has no REGF binary hive persistence provider"
    );
    Err(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn RegLoadAppKeyA(
    file: LPCSTR,
    out: *mut HANDLE,
    access: u32,
    options: u32,
    reserved: u32,
) -> u32 {
    io::status(load_app(file, out, access, options, reserved, false))
}
pub unsafe extern "win64" fn RegLoadAppKeyW(
    file: LPCWSTR,
    out: *mut HANDLE,
    access: u32,
    options: u32,
    reserved: u32,
) -> u32 {
    io::status(load_app(file.cast(), out, access, options, reserved, true))
}

unsafe fn mount_key(
    key: HANDLE,
    sub: *const u8,
    file: Option<*const u8>,
    wide: bool,
) -> Result<(), u32> {
    let base = resolve_key_path(key)?;
    if !matches!(base.as_str(), "hklm" | "hku") {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = required_name(sub, wide)?;
    if name.trim_matches(['\\', '/']).is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if let Some(file) = file {
        required_name(file, wide)?;
    }
    require_hive_right(SE_RESTORE_PRIVILEGE)
}

pub unsafe extern "win64" fn RegLoadKeyA(key: HANDLE, sub: LPCSTR, file: LPCSTR) -> u32 {
    io::status(mount_key(key, sub, Some(file), false))
}
pub unsafe extern "win64" fn RegLoadKeyW(key: HANDLE, sub: LPCWSTR, file: LPCWSTR) -> u32 {
    io::status(mount_key(key, sub.cast(), Some(file.cast()), true))
}
pub unsafe extern "win64" fn RegUnLoadKeyA(key: HANDLE, sub: LPCSTR) -> u32 {
    io::status(mount_key(key, sub, None, false))
}
pub unsafe extern "win64" fn RegUnLoadKeyW(key: HANDLE, sub: LPCWSTR) -> u32 {
    io::status(mount_key(key, sub.cast(), None, true))
}

unsafe fn replace_key(
    key: HANDLE,
    sub: *const u8,
    new: *const u8,
    old: *const u8,
    wide: bool,
) -> Result<(), u32> {
    resolve_key_path(key)?;
    if !sub.is_null() {
        io::name(sub, wide, 32768)?;
    }
    required_name(new, wide)?;
    required_name(old, wide)?;
    require_hive_right(SE_RESTORE_PRIVILEGE)
}

pub unsafe extern "win64" fn RegReplaceKeyA(
    key: HANDLE,
    sub: LPCSTR,
    new: LPCSTR,
    old: LPCSTR,
) -> u32 {
    io::status(replace_key(key, sub, new, old, false))
}
pub unsafe extern "win64" fn RegReplaceKeyW(
    key: HANDLE,
    sub: LPCWSTR,
    new: LPCWSTR,
    old: LPCWSTR,
) -> u32 {
    io::status(replace_key(key, sub.cast(), new.cast(), old.cast(), true))
}

unsafe fn restore_key(key: HANDLE, file: *const u8, flags: u32, wide: bool) -> Result<(), u32> {
    required_name(file, wide)?;
    resolve_key_path(key)?;
    // REG_WHOLE_HIVE_VOLATILE, REG_REFRESH_HIVE, REG_FORCE_RESTORE
    if flags & !0xb != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    require_hive_right(SE_RESTORE_PRIVILEGE)
}

pub unsafe extern "win64" fn RegRestoreKeyA(key: HANDLE, file: LPCSTR, flags: u32) -> u32 {
    io::status(restore_key(key, file, flags, false))
}
pub unsafe extern "win64" fn RegRestoreKeyW(key: HANDLE, file: LPCWSTR, flags: u32) -> u32 {
    io::status(restore_key(key, file.cast(), flags, true))
}

unsafe fn save_key(
    key: HANDLE,
    file: *const u8,
    attrs: *mut c_void,
    flags: u32,
    wide: bool,
) -> Result<(), u32> {
    required_name(file, wide)?;
    resolve_key_path(key)?;
    if !matches!(flags, 0 | 1 | 2 | 4) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !attrs.is_null() {
        io::check(attrs as usize, 24, false)?;
    }
    require_hive_right(SE_BACKUP_PRIVILEGE)
}

pub unsafe extern "win64" fn RegSaveKeyExA(
    key: HANDLE,
    file: LPCSTR,
    attrs: *mut c_void,
    flags: u32,
) -> u32 {
    io::status(save_key(key, file, attrs, flags, false))
}
pub unsafe extern "win64" fn RegSaveKeyExW(
    key: HANDLE,
    file: LPCWSTR,
    attrs: *mut c_void,
    flags: u32,
) -> u32 {
    io::status(save_key(key, file.cast(), attrs, flags, true))
}
pub unsafe extern "win64" fn RegSaveKeyA(key: HANDLE, file: LPCSTR, attrs: *mut c_void) -> u32 {
    RegSaveKeyExA(key, file, attrs, 0)
}
pub unsafe extern "win64" fn RegSaveKeyW(key: HANDLE, file: LPCWSTR, attrs: *mut c_void) -> u32 {
    RegSaveKeyExW(key, file, attrs, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    const USER: HANDLE = 0x80000001usize as HANDLE;
    const MACHINE: HANDLE = 0x80000002usize as HANDLE;

    #[test]
    fn reflection_uses_a_single_live_view_and_unaligned_output() {
        unsafe {
            let mut out = [0x92; 6];
            let slot = out.as_mut_ptr().add(1).cast::<BOOL>();
            assert_eq!(RegDisableReflectionKey(USER), ERROR_SUCCESS);
            assert_eq!(RegEnableReflectionKey(USER), ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(
                RegQueryReflectionKey(null_mut(), slot),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(out, [0x92; 6]);
            assert_eq!(
                RegQueryReflectionKey(USER, slot),
                ERROR_CALL_NOT_IMPLEMENTED
            );
            assert_eq!(out, [0x92, 1, 0, 0, 0, 0x92]);
            assert_eq!(
                RegLoadMUIStringA(USER, null(), out.as_mut_ptr(), 6, null_mut(), 0, null()),
                ERROR_CALL_NOT_IMPLEMENTED
            );
            assert_eq!(out, [0x92, 1, 0, 0, 0, 0x92]);
        }
    }

    #[test]
    fn privileged_hive_operations_validate_before_io() {
        unsafe {
            let name = b"RegistryHivesLocal\0".as_ptr();
            let mut key = USER;
            assert_eq!(
                RegSaveKeyExA(USER, name, null_mut(), 3),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                RegSaveKeyA(USER, name, null_mut()),
                ERROR_PRIVILEGE_NOT_HELD
            );
            assert_eq!(RegLoadKeyA(USER, name, name), ERROR_INVALID_PARAMETER);
            assert_eq!(RegLoadKeyA(MACHINE, name, name), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(RegUnLoadKeyA(MACHINE, name), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(RegRestoreKeyA(USER, null(), 0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                RegReplaceKeyA(USER, null(), name, name),
                ERROR_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                RegLoadAppKeyA(name, &mut key, 1, 0, 1),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(key, USER);
        }
    }

    #[test]
    fn transaction_rejection_does_not_create_a_nontransactional_key() {
        use crate::misc::ktmw32;
        unsafe {
            let txn = ktmw32::CreateTransaction(null(), null(), 0, 0, 0, 0, null());
            let mut key = USER;
            let mut disp = 42;
            let name = b"RegistryHiveTransactionCheck\0".as_ptr();
            let mut attempt = |transaction| {
                RegCreateKeyTransactedA(
                    USER,
                    name,
                    0,
                    null_mut(),
                    0,
                    1,
                    null_mut(),
                    &mut key,
                    &mut disp,
                    transaction,
                    null_mut(),
                )
            };
            crate::teb::set_last_error(0x1234);
            assert_eq!(attempt(null_mut()), ERROR_INVALID_HANDLE);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(attempt(txn), ERROR_TRANSACTIONAL_OPEN_NOT_ALLOWED);
            assert_eq!(ktmw32::RollbackTransaction(txn), TRUE);
            assert_eq!(attempt(txn), ktmw32::ERROR_TRANSACTION_NOT_ACTIVE);
            assert!(crate::handles::close(txn));
            assert_eq!(key, USER);
            assert_eq!(disp, 42);
            assert_eq!(
                super::super::RegOpenKeyExA(USER, name, 0, 1, &mut key),
                ERROR_FILE_NOT_FOUND
            );
        }
    }

    #[test]
    fn load_app_validates_regf_checksum_and_never_creates_empty_files() {
        let dir = std::env::temp_dir().join(format!("reg-app-hive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\AppHive", &dir);
        let missing = b"Q:\\AppHive\\new.dat\0";
        let bad_hive = dir.join("hive.dat");
        let existing = b"Q:\\AppHive\\hive.dat\0";
        let mut key = USER;
        unsafe {
            assert_eq!(
                RegLoadAppKeyA(missing.as_ptr(), &mut key, 1, 0, 0),
                ERROR_NOT_SUPPORTED
            );
            assert!(!dir.join("new.dat").exists());
            assert_eq!(key, USER);

            std::fs::write(&bad_hive, [0u8; 16]).unwrap();
            assert_eq!(
                RegLoadAppKeyA(existing.as_ptr(), &mut key, 1, 0, 0),
                ERROR_NOT_REGISTRY_FILE
            );

            let mut block = vec![0u8; 4096];
            block[..4].copy_from_slice(b"regf");
            std::fs::write(&bad_hive, &block).unwrap();
            assert_eq!(
                RegLoadAppKeyA(existing.as_ptr(), &mut key, 1, 0, 0),
                ERROR_BADDB
            );

            let checksum = u32::from_le_bytes(*b"regf").to_le_bytes();
            block[508..512].copy_from_slice(&checksum);
            std::fs::write(&bad_hive, &block).unwrap();
            assert_eq!(
                RegLoadAppKeyA(existing.as_ptr(), &mut key, 1, 0, 0),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(key, USER);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
