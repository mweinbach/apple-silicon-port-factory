//! Configuration Manager (`cfgmgr32.dll`) power scheme APIs.
//!
//! ABI from Windows SDK / MinGW-w64 `cfgmgr32.h` (`WINVER >= _WIN32_WINNT_LONGHORN`)
//! and `powrprof.h` (`POWER_DATA_ACCESSOR`).
//!
//! All state is shared with `misc::powrprof::scheme` inside the process-local
//! guest registry (`HKLM\SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes`)
//! and guest virtual profile store. No host macOS/iOS power settings are modified.

mod hive;

use crate::kernel32::memory;
use crate::misc::powrprof::{
    self,
    scheme::{self, Id, Source},
};
use crate::types::{err, LPCWSTR};
use std::ffi::c_void;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::ptr;

// CONFIGRET codes (cfgmgr32.h)
const CR_SUCCESS: u32 = 0x0000_0000;
const CR_INVALID_POINTER: u32 = 0x0000_0003;
const CR_FAILURE: u32 = 0x0000_0013;
const CR_INVALID_DATA: u32 = 0x0000_001F;
const CR_NO_SUCH_REGISTRY_KEY: u32 = 0x0000_002E;

// POWER_DATA_ACCESSOR values (powrprof.h)
const ACCESS_AC_POWER_SETTING_INDEX: u32 = 0;
const ACCESS_DC_POWER_SETTING_INDEX: u32 = 1;
const ACCESS_FRIENDLY_NAME: u32 = 2;
const ACCESS_DESCRIPTION: u32 = 3;
const ACCESS_SCHEME: u32 = 16;
const ACCESS_ACTIVE_SCHEME: u32 = 19;
const ACCESS_MAX_KNOWN: u32 = 27;

const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;

const MAX_TEXT_BYTES: usize = 65_536;
const MAX_PATH_CHARS: usize = 32_768;
const MAX_POW_FILE_BYTES: u64 = 1024 * 1024;

fn accessible(address: usize, size: usize, write: bool) -> bool {
    size == 0 || (address != 0 && memory::inaccessible(address, size, write).is_none())
}

unsafe fn check_error_out(error: *mut u32) -> bool {
    !error.is_null() && accessible(error as usize, std::mem::size_of::<u32>(), true)
}

unsafe fn write_error(error: *mut u32, code: u32) -> u32 {
    error.write_unaligned(code);
    CR_SUCCESS
}

unsafe fn read_required_guid(ptr: *const c_void) -> Option<Id> {
    if ptr.is_null() || !accessible(ptr as usize, 16, false) {
        return None;
    }
    Some(ptr.cast::<Id>().read_unaligned())
}

unsafe fn read_optional_guid(ptr: *const c_void) -> Result<Option<Id>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    if !accessible(ptr as usize, 16, false) {
        return Err(());
    }
    Ok(Some(ptr.cast::<Id>().read_unaligned()))
}

enum DestGuid {
    Allocate,
    Provided(Id),
}

unsafe fn read_dest_guid(dest: *mut *mut c_void) -> Option<DestGuid> {
    if dest.is_null() || !accessible(dest as usize, std::mem::size_of::<*mut c_void>(), true) {
        return None;
    }
    let existing = dest.read_unaligned();
    if existing.is_null() {
        Some(DestGuid::Allocate)
    } else {
        read_required_guid(existing.cast_const()).map(DestGuid::Provided)
    }
}

unsafe fn commit_dest_guid(
    dest: *mut *mut c_void,
    mode: DestGuid,
    produce: impl FnOnce(Option<Id>) -> Result<Id, u32>,
) -> u32 {
    match mode {
        DestGuid::Provided(requested) => produce(Some(requested)).err().unwrap_or(0),
        DestGuid::Allocate => {
            let mem = memory::LocalAlloc(0, 16) as *mut u8;
            if mem.is_null() {
                return err::ERROR_NOT_ENOUGH_MEMORY;
            }
            match produce(None) {
                Ok(id) => {
                    ptr::copy_nonoverlapping(id.as_ptr(), mem, 16);
                    dest.write_unaligned(mem.cast::<c_void>());
                    0
                }
                Err(rc) => {
                    memory::LocalFree(mem.cast::<c_void>());
                    rc
                }
            }
        }
    }
}

fn io_error(e: std::io::Error) -> u32 {
    match e.raw_os_error() {
        Some(libc::ELOOP) => err::ERROR_ACCESS_DENIED,
        Some(code) => crate::types::errno_to_win32(code),
        None => err::ERROR_GEN_FAILURE,
    }
}

/// Resolve a guest `.pow` path strictly within mounted local guest drives,
/// rejecting UNC/device paths, symlinks, and host-private keystores.
fn resolve_guest_pow_path(name: &str) -> Result<PathBuf, u32> {
    use crate::path;
    if name.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let guest = path::absolute(name);
    if !matches!(guest.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic())
        || path::is_unc_path(name)
        || path::is_volume_guid_path(name)
        || name.replace('/', "\\").starts_with(r"\\.\")
        || guest[3..].split('\\').any(|s| {
            s.contains([':', '*', '?', '"', '<', '>', '|'])
                || s.chars().any(char::is_control)
                || s.ends_with(['.', ' '])
                || path::device_name(s).is_some()
        })
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let (_, mount) = path::list_mounts()
        .into_iter()
        .find(|(prefix, _)| {
            guest
                .get(..prefix.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
                && (guest.len() == prefix.len() || guest.as_bytes()[prefix.len()] == b'\\')
        })
        .ok_or(err::ERROR_PATH_NOT_FOUND)?;
    let root = mount.canonicalize().map_err(io_error)?;
    if !mount.is_absolute() || root.parent().is_none() || path::is_host_private_keystore_path(&root)
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let host = path::to_host(&guest).ok_or(err::ERROR_PATH_NOT_FOUND)?;
    let suffix = host
        .strip_prefix(&mount)
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;
    let mut out = root;
    for part in suffix.components() {
        let std::path::Component::Normal(seg) = part else {
            return Err(err::ERROR_ACCESS_DENIED);
        };
        out.push(seg);
        if out.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
    }
    if path::is_host_private_keystore_path(&out) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(out)
}

fn read_guest_pow_file(win_path: &str) -> Result<Vec<u8>, u32> {
    let host = resolve_guest_pow_path(win_path)?;
    let meta = host.symlink_metadata().map_err(io_error)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(&host)
        .map_err(io_error)?;
    let meta = file.metadata().map_err(io_error)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if meta.len() > MAX_POW_FILE_BYTES {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(meta.len() as usize)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    file.read_to_end(&mut buf).map_err(io_error)?;
    Ok(buf)
}

fn normalize_utf16_sz(raw: &[u8]) -> Result<Vec<u8>, u32> {
    if raw.len() < 2 || raw.len() % 2 != 0 || raw.len() > MAX_TEXT_BYTES {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if let Some(nul) = units.iter().position(|&u| u == 0) {
        units.truncate(nul);
    }
    units.push(0);
    let mut out = Vec::new();
    out.try_reserve_exact(units.len() * 2)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    Ok(out)
}

/// Apply the currently active guest virtual power scheme's pending settings
/// and notify registered `PowerSettingRegisterNotification` listeners of any
/// changed values. Never alters host OS power configuration.
pub unsafe extern "win64" fn CM_Apply_PowerScheme() -> u32 {
    match scheme::cm_apply(|guid, payload| powrprof::dispatch_power_setting_change(guid, payload)) {
        Ok(()) => CR_SUCCESS,
        Err(err::ERROR_FILE_NOT_FOUND) => CR_NO_SUCH_REGISTRY_KEY,
        Err(err::ERROR_INVALID_DATA) => CR_INVALID_DATA,
        Err(_) => CR_FAILURE,
    }
}

/// Write a user power key value into the shared guest power scheme registry.
pub unsafe extern "win64" fn CM_Write_UserPowerKey(
    scheme_guid: *const c_void,
    subgroup_guid: *const c_void,
    setting_guid: *const c_void,
    access_flags: u32,
    ty: u32,
    buffer: *const u8,
    buffer_size: u32,
    error: *mut u32,
) -> u32 {
    if !check_error_out(error) {
        return CR_INVALID_POINTER;
    }
    let Ok(scheme_id) = read_optional_guid(scheme_guid) else {
        return CR_INVALID_POINTER;
    };
    let Ok(subgroup_id) = read_optional_guid(subgroup_guid) else {
        return CR_INVALID_POINTER;
    };
    let Ok(setting_id) = read_optional_guid(setting_guid) else {
        return CR_INVALID_POINTER;
    };
    if buffer_size > 0 && (buffer.is_null() || !accessible(buffer as usize, buffer_size as usize, false)) {
        return CR_INVALID_POINTER;
    }

    let rc = match access_flags {
        ACCESS_AC_POWER_SETTING_INDEX | ACCESS_DC_POWER_SETTING_INDEX => {
            let (Some(sid), Some(sub), Some(set)) = (scheme_id, subgroup_id, setting_id) else {
                return write_error(error, err::ERROR_INVALID_PARAMETER);
            };
            if ty != REG_DWORD || buffer.is_null() || buffer_size != 4 {
                return write_error(error, err::ERROR_INVALID_PARAMETER);
            }
            let mut raw = [0u8; 4];
            ptr::copy_nonoverlapping(buffer, raw.as_mut_ptr(), 4);
            let value = u32::from_le_bytes(raw);
            let source = if access_flags == ACCESS_AC_POWER_SETTING_INDEX {
                Source::Ac
            } else {
                Source::Dc
            };
            scheme::cm_write_index(source, sid, sub, set, value)
        }
        ACCESS_FRIENDLY_NAME | ACCESS_DESCRIPTION => {
            let Some(sid) = scheme_id else {
                return write_error(error, err::ERROR_INVALID_PARAMETER);
            };
            if subgroup_id.is_some() || setting_id.is_some() {
                return write_error(error, err::ERROR_NOT_SUPPORTED);
            }
            if ty != REG_SZ || buffer.is_null() || buffer_size < 2 || buffer_size % 2 != 0 {
                return write_error(error, err::ERROR_INVALID_PARAMETER);
            }
            let len = buffer_size as usize;
            if len > MAX_TEXT_BYTES {
                return write_error(error, err::ERROR_BAD_LENGTH);
            }
            let raw = std::slice::from_raw_parts(buffer, len);
            let normalized = match normalize_utf16_sz(raw) {
                Ok(bytes) => bytes,
                Err(code) => return write_error(error, code),
            };
            let value_name = if access_flags == ACCESS_FRIENDLY_NAME {
                "FriendlyName"
            } else {
                "Description"
            };
            scheme::cm_write_text(sid, value_name, &normalized)
        }
        ACCESS_SCHEME..=ACCESS_ACTIVE_SCHEME => err::ERROR_INVALID_PARAMETER,
        other if other <= ACCESS_MAX_KNOWN => err::ERROR_NOT_SUPPORTED,
        _ => err::ERROR_INVALID_PARAMETER,
    };
    write_error(error, rc)
}

/// Select an existing guest virtual power scheme as the active scheme.
pub unsafe extern "win64" fn CM_Set_ActiveScheme(
    scheme_guid: *const c_void,
    error: *mut u32,
) -> u32 {
    if !check_error_out(error) {
        return CR_INVALID_POINTER;
    }
    let Some(id) = read_required_guid(scheme_guid) else {
        return CR_INVALID_POINTER;
    };
    let rc = scheme::cm_set_active(id);
    write_error(error, rc)
}

/// Restore a single built-in default power scheme (`GUID_TYPICAL_POWER_SAVINGS`)
/// to its pristine guest default state.
pub unsafe extern "win64" fn CM_Restore_DefaultPowerScheme(
    scheme_guid: *const c_void,
    error: *mut u32,
) -> u32 {
    if !check_error_out(error) {
        return CR_INVALID_POINTER;
    }
    let Some(id) = read_required_guid(scheme_guid) else {
        return CR_INVALID_POINTER;
    };
    let rc = scheme::cm_restore_default(id);
    write_error(error, rc)
}

/// Restore all guest power schemes to the default Balanced scheme.
pub unsafe extern "win64" fn CM_RestoreAll_DefaultPowerSchemes(error: *mut u32) -> u32 {
    if !check_error_out(error) {
        return CR_INVALID_POINTER;
    }
    let rc = scheme::cm_restore_all();
    write_error(error, rc)
}

/// Duplicate an existing guest virtual power scheme to a caller-supplied GUID
/// or a newly allocated (`LocalAlloc`) v4 GUID.
pub unsafe extern "win64" fn CM_Duplicate_PowerScheme(
    source_scheme_guid: *const c_void,
    destination_scheme_guid: *mut *mut c_void,
    error: *mut u32,
) -> u32 {
    if !check_error_out(error) {
        return CR_INVALID_POINTER;
    }
    let Some(src) = read_required_guid(source_scheme_guid) else {
        return CR_INVALID_POINTER;
    };
    let Some(mode) = read_dest_guid(destination_scheme_guid) else {
        return CR_INVALID_POINTER;
    };
    let rc = commit_dest_guid(destination_scheme_guid, mode, |dst| {
        scheme::cm_duplicate(src, dst)
    });
    write_error(error, rc)
}

/// Delete an inactive guest virtual power scheme.
pub unsafe extern "win64" fn CM_Delete_PowerScheme(
    scheme_guid: *const c_void,
    error: *mut u32,
) -> u32 {
    if !check_error_out(error) {
        return CR_INVALID_POINTER;
    }
    let Some(id) = read_required_guid(scheme_guid) else {
        return CR_INVALID_POINTER;
    };
    let rc = scheme::cm_delete(id);
    write_error(error, rc)
}

/// Import a Windows `.pow` REGF binary hive from the guest VFS into a new or
/// caller-specified guest virtual power scheme GUID.
pub unsafe extern "win64" fn CM_Import_PowerScheme(
    import_file_name_path: LPCWSTR,
    destination_scheme_guid: *mut *mut c_void,
    error: *mut u32,
) -> u32 {
    if !check_error_out(error) {
        return CR_INVALID_POINTER;
    }
    if import_file_name_path.is_null() {
        return CR_INVALID_POINTER;
    }
    let Some(mode) = read_dest_guid(destination_scheme_guid) else {
        return CR_INVALID_POINTER;
    };
    let raw_path = match memory::read_terminated_bytes::<2>(
        import_file_name_path as usize,
        MAX_PATH_CHARS,
    ) {
        Ok(bytes) => bytes,
        Err(err::ERROR_NOACCESS) => return CR_INVALID_POINTER,
        Err(err::ERROR_INSUFFICIENT_BUFFER) => return write_error(error, err::ERROR_INVALID_NAME),
        Err(code) => return write_error(error, code),
    };
    let units: Vec<u16> = raw_path
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let Ok(win_path) = String::from_utf16(&units) else {
        return write_error(error, err::ERROR_INVALID_NAME);
    };
    if win_path.is_empty() {
        return write_error(error, err::ERROR_INVALID_PARAMETER);
    }
    let bytes = match read_guest_pow_file(&win_path) {
        Ok(b) => b,
        Err(rc) => return write_error(error, rc),
    };
    let parsed = match hive::parse_pow_hive(&bytes) {
        Ok(p) => p,
        Err(rc) => return write_error(error, rc),
    };
    let rc = commit_dest_guid(destination_scheme_guid, mode, |dst| {
        scheme::cm_import(
            dst,
            parsed.friendly_name.as_deref(),
            parsed.description.as_deref(),
            &parsed.settings,
        )
    });
    write_error(error, rc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32;
    use crate::com::guid;
    use crate::misc::powrprof::{
        PowerEnumerate, PowerGetActiveScheme, PowerReadACValueIndex, PowerReadDCValueIndex,
        PowerReadFriendlyName, PowerSetActiveScheme, PowerSettingRegisterNotification,
        PowerSettingUnregisterNotification,
    };
    use crate::strings::to_wide_z;
    use crate::types::{HANDLE, NULL};
    use std::sync::Mutex;

    const BALANCED: Id = guid("381b4222-f694-41f0-9685-ff5bb260df2e").to_bytes();
    const SLEEP_SUBGROUP: Id = guid("238c9fa8-0aad-41ed-83f4-97be242c8f20").to_bytes();
    const SLEEP_SETTING: Id = guid("29f6c1db-86da-48c5-9fdb-f2b67b1f44da").to_bytes();
    const DISPLAY_SUBGROUP: Id = guid("7516b95f-f776-4464-8c53-06167f40cc99").to_bytes();
    const DISPLAY_DIM: Id = guid("17aaa29b-8b43-4b94-aafe-35f64daaf1ee").to_bytes();
    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const ERROR_ACCESS_DISABLED_BY_POLICY: u32 = 1260;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    struct RestoreGuard;

    impl RestoreGuard {
        fn new() -> Self {
            let mut err_code = u32::MAX;
            let cr = unsafe { CM_RestoreAll_DefaultPowerSchemes(&mut err_code) };
            assert_eq!((cr, err_code), (CR_SUCCESS, 0));
            Self
        }
    }

    impl Drop for RestoreGuard {
        fn drop(&mut self) {
            let mut err_code = u32::MAX;
            let _ = unsafe { CM_RestoreAll_DefaultPowerSchemes(&mut err_code) };
        }
    }

    #[test]
    fn all_eight_powercfg_exports_resolve_natively_on_cfgmgr32() {
        let exports: [(&str, *const ()); 8] = [
            ("CM_Apply_PowerScheme", CM_Apply_PowerScheme as *const ()),
            ("CM_Write_UserPowerKey", CM_Write_UserPowerKey as *const ()),
            ("CM_Set_ActiveScheme", CM_Set_ActiveScheme as *const ()),
            (
                "CM_Restore_DefaultPowerScheme",
                CM_Restore_DefaultPowerScheme as *const (),
            ),
            (
                "CM_RestoreAll_DefaultPowerSchemes",
                CM_RestoreAll_DefaultPowerSchemes as *const (),
            ),
            (
                "CM_Duplicate_PowerScheme",
                CM_Duplicate_PowerScheme as *const (),
            ),
            ("CM_Delete_PowerScheme", CM_Delete_PowerScheme as *const ()),
            ("CM_Import_PowerScheme", CM_Import_PowerScheme as *const ()),
        ];
        for (name, expected) in exports {
            let resolved = crate::lookup("cfgmgr32.dll", name);
            assert_eq!(resolved, Some(expected), "cfgmgr32.dll!{name}");
            assert!(!crate::is_wine_stub(expected));
        }
    }

    #[test]
    fn duplicate_activate_write_delete_and_restore_share_powrprof_state() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreGuard::new();
        unsafe {
            // Unaligned source GUID and error out-param.
            let mut raw = [0xeeu8; 32];
            raw[1..17].copy_from_slice(&BALANCED);
            let src_ptr = raw.as_ptr().add(1).cast::<c_void>();
            let err_ptr = raw.as_mut_ptr().add(19).cast::<u32>();

            // Duplicate Balanced with auto-allocated GUID.
            let mut dup_ptr: *mut c_void = ptr::null_mut();
            assert_eq!(CM_Duplicate_PowerScheme(src_ptr, &mut dup_ptr, err_ptr), CR_SUCCESS);
            assert_eq!(err_ptr.read_unaligned(), 0);
            assert!(!dup_ptr.is_null());
            let dup_id = dup_ptr.cast::<Id>().read_unaligned();
            assert_ne!(dup_id, BALANCED);

            // Duplicate into the same explicit GUID -> ERROR_ALREADY_EXISTS.
            let mut existing_ptr = dup_ptr;
            assert_eq!(
                CM_Duplicate_PowerScheme(src_ptr, &mut existing_ptr, err_ptr),
                CR_SUCCESS
            );
            assert_eq!(err_ptr.read_unaligned(), err::ERROR_ALREADY_EXISTS);

            // Both schemes are enumerated by powrprof::PowerEnumerate.
            let mut enum_buf = [0u8; 16];
            let mut enum_sz = 16u32;
            assert_eq!(
                PowerEnumerate(NULL, ptr::null(), ptr::null(), ACCESS_SCHEME, 0, enum_buf.as_mut_ptr(), &mut enum_sz),
                0
            );
            assert_eq!(enum_buf, BALANCED);
            enum_sz = 16;
            assert_eq!(
                PowerEnumerate(NULL, ptr::null(), ptr::null(), ACCESS_SCHEME, 1, enum_buf.as_mut_ptr(), &mut enum_sz),
                0
            );
            assert_eq!(enum_buf, dup_id);
            enum_sz = 16;
            assert_eq!(
                PowerEnumerate(NULL, ptr::null(), ptr::null(), ACCESS_SCHEME, 2, enum_buf.as_mut_ptr(), &mut enum_sz),
                err::ERROR_NO_MORE_ITEMS
            );

            // Rename duplicated scheme via CM_Write_UserPowerKey and read back via PowerReadFriendlyName.
            let name_w = to_wide_z("Gaming Custom");
            let name_bytes: Vec<u8> = name_w.iter().flat_map(|u| u.to_le_bytes()).collect();
            assert_eq!(
                CM_Write_UserPowerKey(
                    dup_ptr,
                    ptr::null(),
                    ptr::null(),
                    ACCESS_FRIENDLY_NAME,
                    REG_SZ,
                    name_bytes.as_ptr(),
                    name_bytes.len() as u32,
                    err_ptr,
                ),
                CR_SUCCESS
            );
            assert_eq!(err_ptr.read_unaligned(), 0);

            let mut out_name = [0u8; 64];
            let mut out_sz = out_name.len() as u32;
            assert_eq!(
                PowerReadFriendlyName(NULL, dup_ptr, ptr::null(), ptr::null(), out_name.as_mut_ptr(), &mut out_sz),
                0
            );
            assert_eq!(&out_name[..out_sz as usize], name_bytes.as_slice());

            // Write AC/DC sleep timers via CM_Write_UserPowerKey and read via powrprof.
            let ac_val = 480u32.to_le_bytes();
            let dc_val = 120u32.to_le_bytes();
            assert_eq!(
                CM_Write_UserPowerKey(
                    dup_ptr,
                    SLEEP_SUBGROUP.as_ptr().cast(),
                    SLEEP_SETTING.as_ptr().cast(),
                    ACCESS_AC_POWER_SETTING_INDEX,
                    REG_DWORD,
                    ac_val.as_ptr(),
                    4,
                    err_ptr,
                ),
                CR_SUCCESS
            );
            assert_eq!(err_ptr.read_unaligned(), 0);
            assert_eq!(
                CM_Write_UserPowerKey(
                    dup_ptr,
                    SLEEP_SUBGROUP.as_ptr().cast(),
                    SLEEP_SETTING.as_ptr().cast(),
                    ACCESS_DC_POWER_SETTING_INDEX,
                    REG_DWORD,
                    dc_val.as_ptr(),
                    4,
                    err_ptr,
                ),
                CR_SUCCESS
            );
            assert_eq!(err_ptr.read_unaligned(), 0);

            let mut read_ac = 0u32;
            let mut read_dc = 0u32;
            assert_eq!(
                PowerReadACValueIndex(
                    NULL,
                    dup_ptr,
                    SLEEP_SUBGROUP.as_ptr().cast(),
                    SLEEP_SETTING.as_ptr().cast(),
                    &mut read_ac,
                ),
                0
            );
            assert_eq!(
                PowerReadDCValueIndex(
                    NULL,
                    dup_ptr,
                    SLEEP_SUBGROUP.as_ptr().cast(),
                    SLEEP_SETTING.as_ptr().cast(),
                    &mut read_dc,
                ),
                0
            );
            assert_eq!((read_ac, read_dc), (480, 120));

            // Activate duplicated scheme via CM_Set_ActiveScheme -> visible in PowerGetActiveScheme.
            assert_eq!(CM_Set_ActiveScheme(dup_ptr, err_ptr), CR_SUCCESS);
            assert_eq!(err_ptr.read_unaligned(), 0);

            let mut active_ptr: *mut c_void = ptr::null_mut();
            assert_eq!(PowerGetActiveScheme(NULL, &mut active_ptr), 0);
            assert_eq!(active_ptr.cast::<Id>().read_unaligned(), dup_id);
            memory::LocalFree(active_ptr);

            // Deleting the active scheme is denied.
            assert_eq!(CM_Delete_PowerScheme(dup_ptr, err_ptr), CR_SUCCESS);
            assert_eq!(err_ptr.read_unaligned(), err::ERROR_ACCESS_DENIED);

            // Deleting Balanced while dup is active succeeds, then CM_Restore_DefaultPowerScheme restores it.
            assert_eq!(CM_Delete_PowerScheme(src_ptr, err_ptr), CR_SUCCESS);
            assert_eq!(err_ptr.read_unaligned(), 0);
            assert_eq!(CM_Set_ActiveScheme(src_ptr, err_ptr), CR_SUCCESS);
            assert_eq!(err_ptr.read_unaligned(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(CM_Restore_DefaultPowerScheme(src_ptr, err_ptr), CR_SUCCESS);
            assert_eq!(err_ptr.read_unaligned(), 0);
            // Non-default GUID cannot be restored individually.
            assert_eq!(CM_Restore_DefaultPowerScheme(dup_ptr, err_ptr), CR_SUCCESS);
            assert_eq!(err_ptr.read_unaligned(), err::ERROR_FILE_NOT_FOUND);

            // Switch back via powrprof::PowerSetActiveScheme, then delete dup.
            assert_eq!(PowerSetActiveScheme(NULL, src_ptr), 0);
            assert_eq!(CM_Delete_PowerScheme(dup_ptr, err_ptr), CR_SUCCESS);
            assert_eq!(err_ptr.read_unaligned(), 0);
            // Second delete reports ERROR_FILE_NOT_FOUND.
            assert_eq!(CM_Delete_PowerScheme(dup_ptr, err_ptr), CR_SUCCESS);
            assert_eq!(err_ptr.read_unaligned(), err::ERROR_FILE_NOT_FOUND);

            memory::LocalFree(dup_ptr);
        }
    }

    #[test]
    fn apply_power_scheme_delivers_setting_notifications_only_on_change() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreGuard::new();

        #[derive(Default)]
        struct Capture {
            calls: usize,
            last_guid: Id,
            last_value: u32,
        }

        unsafe extern "win64" fn on_power(
            context: *mut c_void,
            _event_type: u32,
            setting: *const c_void,
        ) -> u32 {
            let cap = &mut *(context as *mut Capture);
            let base = setting as *const u8;
            let mut g = [0u8; 16];
            ptr::copy_nonoverlapping(base, g.as_mut_ptr(), 16);
            let len = base.add(16).cast::<u32>().read_unaligned();
            if len == 4 {
                cap.last_value = base.add(20).cast::<u32>().read_unaligned();
            }
            cap.last_guid = g;
            cap.calls += 1;
            0
        }

        unsafe {
            crate::com::register_vtable_ptrs(&[on_power as *const () as usize]);
            let mut cap = Capture::default();
            let params: [usize; 2] = [
                on_power as *const () as usize,
                ptr::addr_of_mut!(cap) as usize,
            ];
            let mut reg_handle: *mut c_void = ptr::null_mut();
            assert_eq!(
                PowerSettingRegisterNotification(
                    SLEEP_SETTING.as_ptr().cast(),
                    2, // DEVICE_NOTIFY_CALLBACK
                    params.as_ptr() as HANDLE,
                    &mut reg_handle,
                ),
                0
            );
            assert_eq!(cap.calls, 0);

            // Pending writes do not fire notification until CM_Apply_PowerScheme.
            let mut err_code = 0u32;
            let v1 = 360u32.to_le_bytes();
            for acc in [ACCESS_AC_POWER_SETTING_INDEX, ACCESS_DC_POWER_SETTING_INDEX] {
                assert_eq!(
                    CM_Write_UserPowerKey(
                        BALANCED.as_ptr().cast(),
                        SLEEP_SUBGROUP.as_ptr().cast(),
                        SLEEP_SETTING.as_ptr().cast(),
                        acc,
                        REG_DWORD,
                        v1.as_ptr(),
                        4,
                        &mut err_code,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(err_code, 0);
            }
            assert_eq!(cap.calls, 0);

            assert_eq!(CM_Apply_PowerScheme(), CR_SUCCESS);
            assert_eq!(cap.calls, 1);
            assert_eq!(cap.last_guid, SLEEP_SETTING);
            assert_eq!(cap.last_value, 360);

            // Re-applying with no pending change does not emit duplicate notification.
            assert_eq!(CM_Apply_PowerScheme(), CR_SUCCESS);
            assert_eq!(cap.calls, 1);

            // Changing value and re-applying fires once with the new value.
            let v2 = 900u32.to_le_bytes();
            for acc in [ACCESS_AC_POWER_SETTING_INDEX, ACCESS_DC_POWER_SETTING_INDEX] {
                assert_eq!(
                    CM_Write_UserPowerKey(
                        BALANCED.as_ptr().cast(),
                        SLEEP_SUBGROUP.as_ptr().cast(),
                        SLEEP_SETTING.as_ptr().cast(),
                        acc,
                        REG_DWORD,
                        v2.as_ptr(),
                        4,
                        &mut err_code,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(err_code, 0);
            }
            assert_eq!(CM_Apply_PowerScheme(), CR_SUCCESS);
            assert_eq!(cap.calls, 2);
            assert_eq!(cap.last_value, 900);

            assert_eq!(PowerSettingUnregisterNotification(reg_handle), 0);

            // Corrupting ActivePowerScheme in guest registry causes CM_Apply_PowerScheme to fail honestly.
            let mut key: HANDLE = NULL;
            let schemes_w =
                to_wide_z(r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes");
            assert_eq!(
                advapi32::RegCreateKeyExW(
                    HKLM,
                    schemes_w.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    0x0002_001F,
                    ptr::null_mut(),
                    &mut key,
                    ptr::null_mut(),
                ),
                0
            );
            let bad_val: Vec<u8> = to_wide_z("not-a-valid-guid")
                .iter()
                .flat_map(|u| u.to_le_bytes())
                .collect();
            let active_w = to_wide_z("ActivePowerScheme");
            assert_eq!(
                advapi32::RegSetValueExW(
                    key,
                    active_w.as_ptr(),
                    0,
                    REG_SZ,
                    bad_val.as_ptr(),
                    bad_val.len() as u32,
                ),
                0
            );
            advapi32::RegCloseKey(key);
            assert_eq!(CM_Apply_PowerScheme(), CR_INVALID_DATA);
        }
    }

    #[test]
    fn import_power_scheme_reads_regf_pow_and_rejects_bad_inputs() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreGuard::new();

        let dir = std::env::temp_dir().join(format!("powercfg-import-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::path::add_mount("P:", &dir);

        let pow_bytes = hive::tests::build_pow(
            "381b4222-f694-41f0-9685-ff5bb260df2e",
            Some("Synthetic Imported"),
            Some("Test plan"),
            &[
                (
                    "7516b95f-f776-4464-8c53-06167f40cc99",
                    "17aaa29b-8b43-4b94-aafe-35f64daaf1ee",
                    Some(240),
                    Some(60),
                ),
            ],
        );
        std::fs::write(dir.join("valid.pow"), &pow_bytes).unwrap();
        std::fs::write(dir.join("junk.pow"), b"not a registry hive").unwrap();

        unsafe {
            let mut err_code = u32::MAX;
            let mut imported_ptr: *mut c_void = ptr::null_mut();
            let valid_w = to_wide_z(r"P:\valid.pow");
            assert_eq!(
                CM_Import_PowerScheme(valid_w.as_ptr(), &mut imported_ptr, &mut err_code),
                CR_SUCCESS
            );
            assert_eq!(err_code, 0);
            assert!(!imported_ptr.is_null());

            // Verify friendly name and timer values through powrprof.
            let mut buf = [0u8; 64];
            let mut sz = buf.len() as u32;
            assert_eq!(
                PowerReadFriendlyName(NULL, imported_ptr, ptr::null(), ptr::null(), buf.as_mut_ptr(), &mut sz),
                0
            );
            let expect_w: Vec<u8> = to_wide_z("Synthetic Imported")
                .iter()
                .flat_map(|u| u.to_le_bytes())
                .collect();
            assert_eq!(&buf[..sz as usize], expect_w.as_slice());

            let mut ac = 0u32;
            let mut dc = 0u32;
            assert_eq!(
                PowerReadACValueIndex(
                    NULL,
                    imported_ptr,
                    DISPLAY_SUBGROUP.as_ptr().cast(),
                    DISPLAY_DIM.as_ptr().cast(),
                    &mut ac,
                ),
                0
            );
            assert_eq!(
                PowerReadDCValueIndex(
                    NULL,
                    imported_ptr,
                    DISPLAY_SUBGROUP.as_ptr().cast(),
                    DISPLAY_DIM.as_ptr().cast(),
                    &mut dc,
                ),
                0
            );
            assert_eq!((ac, dc), (240, 60));

            // Collision on existing GUID -> ERROR_ALREADY_EXISTS.
            let mut collide_ptr = imported_ptr;
            assert_eq!(
                CM_Import_PowerScheme(valid_w.as_ptr(), &mut collide_ptr, &mut err_code),
                CR_SUCCESS
            );
            assert_eq!(err_code, err::ERROR_ALREADY_EXISTS);

            // Corrupt non-REGF file -> ERROR_INVALID_DATA, no allocation leak.
            let mut junk_ptr: *mut c_void = ptr::null_mut();
            let junk_w = to_wide_z(r"P:\junk.pow");
            assert_eq!(
                CM_Import_PowerScheme(junk_w.as_ptr(), &mut junk_ptr, &mut err_code),
                CR_SUCCESS
            );
            assert_eq!(err_code, err::ERROR_INVALID_DATA);
            assert!(junk_ptr.is_null());

            // Missing file -> ERROR_FILE_NOT_FOUND.
            let missing_w = to_wide_z(r"P:\missing.pow");
            assert_eq!(
                CM_Import_PowerScheme(missing_w.as_ptr(), &mut junk_ptr, &mut err_code),
                CR_SUCCESS
            );
            assert_eq!(err_code, err::ERROR_FILE_NOT_FOUND);

            memory::LocalFree(imported_ptr);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pointer_validation_unsupported_accessors_and_gpo_override() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreGuard::new();
        unsafe {
            let bad = usize::MAX as *const c_void;
            let mut err_code = 0x5555u32;
            let mut out_ptr: *mut c_void = ptr::null_mut();

            assert_eq!(CM_Set_ActiveScheme(BALANCED.as_ptr().cast(), ptr::null_mut()), CR_INVALID_POINTER);
            assert_eq!(CM_Set_ActiveScheme(ptr::null(), &mut err_code), CR_INVALID_POINTER);
            assert_eq!(CM_Set_ActiveScheme(bad, &mut err_code), CR_INVALID_POINTER);
            assert_eq!(CM_Delete_PowerScheme(ptr::null(), &mut err_code), CR_INVALID_POINTER);
            assert_eq!(CM_Restore_DefaultPowerScheme(ptr::null(), &mut err_code), CR_INVALID_POINTER);
            assert_eq!(CM_RestoreAll_DefaultPowerSchemes(ptr::null_mut()), CR_INVALID_POINTER);
            assert_eq!(
                CM_Duplicate_PowerScheme(BALANCED.as_ptr().cast(), ptr::null_mut(), &mut err_code),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Import_PowerScheme(ptr::null(), &mut out_ptr, &mut err_code),
                CR_INVALID_POINTER
            );
            assert_eq!(err_code, 0x5555);

            // Unsupported POWER_DATA_ACCESSOR returns ERROR_NOT_SUPPORTED (no fake success).
            let dummy = 1u32.to_le_bytes();
            assert_eq!(
                CM_Write_UserPowerKey(
                    BALANCED.as_ptr().cast(),
                    ptr::null(),
                    ptr::null(),
                    14, // ACCESS_DEFAULT_SECURITY_DESCRIPTOR
                    REG_DWORD,
                    dummy.as_ptr(),
                    4,
                    &mut err_code,
                ),
                CR_SUCCESS
            );
            assert_eq!(err_code, err::ERROR_NOT_SUPPORTED);

            // GPO policy override blocks CM_Write_UserPowerKey with ERROR_ACCESS_DISABLED_BY_POLICY.
            let gpo_sub = to_wide_z(
                r"SOFTWARE\Policies\Microsoft\Power\PowerSettings\29f6c1db-86da-48c5-9fdb-f2b67b1f44da",
            );
            let mut key: HANDLE = NULL;
            assert_eq!(
                advapi32::RegCreateKeyExW(
                    HKLM,
                    gpo_sub.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    0x0002_001F,
                    ptr::null_mut(),
                    &mut key,
                    ptr::null_mut(),
                ),
                0
            );
            let enforced = 777u32.to_le_bytes();
            let val_name = to_wide_z("ACSettingIndex");
            assert_eq!(
                advapi32::RegSetValueExW(key, val_name.as_ptr(), 0, REG_DWORD, enforced.as_ptr(), 4),
                0
            );
            advapi32::RegCloseKey(key);

            assert_eq!(
                CM_Write_UserPowerKey(
                    BALANCED.as_ptr().cast(),
                    SLEEP_SUBGROUP.as_ptr().cast(),
                    SLEEP_SETTING.as_ptr().cast(),
                    ACCESS_AC_POWER_SETTING_INDEX,
                    REG_DWORD,
                    dummy.as_ptr(),
                    4,
                    &mut err_code,
                ),
                CR_SUCCESS
            );
            assert_eq!(err_code, ERROR_ACCESS_DISABLED_BY_POLICY);

            let _ = advapi32::RegDeleteTreeW(HKLM, gpo_sub.as_ptr());
        }
    }
}
