//! Native Wi-Fi service settings in the guest process. No host radio,
//! profiles or policy are consulted. ABI from wlanapi.h and wlantypes.h.
//! See Microsoft Learn, Native Wifi API Permissions and WlanSetFilterList.
use super::*;
use crate::advapi32::{self, Security};
use crate::misc::mswsock::storage::{read, readable, string, writable};
use crate::strings::to_wide_z;
use crate::types::{err, LPCWSTR, LPWSTR};

const OBJECTS: usize = 17;
const READ: u32 = 0x0002_0001;
const EXECUTE: u32 = 0x0002_0021;
const WRITE: u32 = 0x0007_0023;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const SET_BY_USER: DWORD = 2;
const QUERY_ONLY: DWORD = 0;
const DACL: u32 = 4;
const ERROR_INVALID_SECURITY_DESCR: u32 = 1338;

// Process-local lists and visibility are user writable by default.
// Other objects allow only guest administrators to change their DACL.
const USER_POLICY: &str = "D:(A;;0x70023;;;SY)(A;;0x70023;;;BA)(A;;0x70023;;;AU)";
const ADMIN_POLICY: &str = "D:(A;;0x70023;;;SY)(A;;0x70023;;;BA)(A;;0x20001;;;AU)";

struct Policy {
    text: String,
    descriptor: Vec<u8>,
}

impl Policy {
    fn parse(text: String) -> Result<Self, DWORD> {
        // WlanSetSecuritySettings changes a DACL. Owner, group and audit
        // policies belong to the service and cannot be replaced here.
        if !text.starts_with("D:") || ["S:", "G:", "O:"].iter().any(|s| text.contains(*s)) {
            return Err(ERROR_INVALID_SECURITY_DESCR);
        }
        let units = to_wide_z(&text);
        let mut raw = ptr::null_mut();
        unsafe {
            if advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(
                units.as_ptr(),
                1,
                &mut raw,
                ptr::null_mut(),
            ) == 0
            {
                return Err(crate::teb::last_error());
            }
            let access = Security::read(raw.cast(), DACL);
            crate::kernel32::memory::LocalFree(raw);
            let mut sd = Security::default();
            sd.merge(DACL, &access?);
            Ok(Self {
                text,
                descriptor: sd.selected(7),
            })
        }
    }

    fn granted(&self) -> Result<u32, DWORD> {
        advapi32::user_object_check(
            &self.descriptor,
            MAXIMUM_ALLOWED,
            [READ, WRITE, EXECUTE, WRITE],
        )
        .map(|mask| mask & WRITE)
    }
}

#[derive(Default)]
struct Config {
    settings: [Option<DWORD>; 7],
    filters: [Vec<[u8; 40]>; 2],
    policy: [Option<Policy>; OBJECTS],
}

fn config() -> &'static Mutex<Config> {
    static CONFIG: OnceLock<Mutex<Config>> = OnceLock::new();
    CONFIG.get_or_init(Default::default)
}

impl Config {
    fn policy(&mut self, object: usize) -> Result<&Policy, DWORD> {
        let entry = self.policy.get_mut(object).ok_or(ERROR_INVALID_PARAMETER)?;
        if entry.is_none() {
            let default = if matches!(object, 0 | 1 | 5) {
                USER_POLICY
            } else {
                ADMIN_POLICY
            };
            *entry = Some(Policy::parse(default.into())?);
        }
        Ok(entry.as_ref().unwrap())
    }

    fn authorize(&mut self, object: usize, required: DWORD) -> Result<(), DWORD> {
        if self.policy(object)?.granted()? & required != required {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        Ok(())
    }
}

pub(super) fn validate(handle: HANDLE, reserved: *mut c_void) -> Result<(), DWORD> {
    if handle.is_null() || !reserved.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !wlan_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(handle as usize))
    {
        return Err(ERROR_INVALID_HANDLE);
    }
    Ok(())
}

unsafe fn buffer(size: usize) -> Result<*mut u8, DWORD> {
    let size = DWORD::try_from(size).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    let output = WlanAllocateMemory(size).cast::<u8>();
    if output.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok(output)
}

unsafe fn get_security(
    handle: HANDLE,
    object: DWORD,
    kind: *mut DWORD,
    text: *mut LPWSTR,
    access: *mut DWORD,
) -> Result<(), DWORD> {
    validate(handle, ptr::null_mut())?;
    if writable(text, 1).is_err()
        || writable(access, 1).is_err()
        || (!kind.is_null() && writable(kind, 1).is_err())
        || !read(text).map_err(|_| ERROR_INVALID_PARAMETER)?.is_null()
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut service = config().lock().unwrap_or_else(|e| e.into_inner());
    let policy = service.policy(object as usize)?;
    let granted = policy.granted()?;
    let units = to_wide_z(&policy.text);
    let dst = buffer(units.len() * 2)?.cast::<WCHAR>();
    ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len());
    text.write_unaligned(dst);
    access.write_unaligned(granted);
    if !kind.is_null() {
        kind.write_unaligned(SET_BY_USER);
    }
    Ok(())
}

pub unsafe extern "win64" fn WlanGetSecuritySettings(
    handle: HANDLE,
    object: DWORD,
    kind: *mut DWORD,
    text: *mut LPWSTR,
    access: *mut DWORD,
) -> DWORD {
    get_security(handle, object, kind, text, access)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

unsafe fn set_security(handle: HANDLE, object: DWORD, text: LPCWSTR) -> Result<(), DWORD> {
    validate(handle, ptr::null_mut())?;
    if object as usize >= OBJECTS || text.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let replacement =
        Policy::parse(string(text.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?)?;
    let mut service = config().lock().unwrap_or_else(|e| e.into_inner());
    service.authorize(object as usize, WRITE)?;
    service.policy[object as usize] = Some(replacement);
    Ok(())
}

pub unsafe extern "win64" fn WlanSetSecuritySettings(
    handle: HANDLE,
    object: DWORD,
    text: LPCWSTR,
) -> DWORD {
    set_security(handle, object, text)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

fn option_access(state: &mut Config, op: DWORD, required: DWORD) -> Result<(), DWORD> {
    match op {
        1 => state.authorize(5, required),
        6 => state.authorize(15, required),
        4 | 5 => Ok(()),
        2 | 3 if required == READ => Ok(()),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

unsafe fn query(
    handle: HANDLE,
    op: DWORD,
    reserved: *mut c_void,
    size: *mut DWORD,
    data: *mut *mut c_void,
    kind: *mut DWORD,
) -> Result<(), DWORD> {
    validate(handle, reserved)?;
    if writable(size, 1).is_err()
        || writable(data, 1).is_err()
        || (!kind.is_null() && writable(kind, 1).is_err())
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut state = config().lock().unwrap_or_else(|e| e.into_inner());
    option_access(&mut state, op, READ)?;
    // The guest has no group policy, active power saving or prior
    // connection failures. Virtual-station extensibility defaults on.
    let current = state.settings[op as usize].unwrap_or(u32::from(op == 6));
    let output = buffer(4)?;
    output.cast::<DWORD>().write_unaligned(current);
    data.write_unaligned(output.cast());
    size.write_unaligned(4);
    if !kind.is_null() {
        kind.write_unaligned(if matches!(op, 2 | 3) {
            QUERY_ONLY
        } else {
            SET_BY_USER
        });
    }
    Ok(())
}

pub unsafe extern "win64" fn WlanQueryAutoConfigParameter(
    handle: HANDLE,
    op: DWORD,
    reserved: *mut c_void,
    size: *mut DWORD,
    data: *mut *mut c_void,
    kind: *mut DWORD,
) -> DWORD {
    query(handle, op, reserved, size, data, kind)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

unsafe fn set(
    handle: HANDLE,
    op: DWORD,
    size: DWORD,
    data: *const c_void,
    reserved: *mut c_void,
) -> Result<(), DWORD> {
    validate(handle, reserved)?;
    if size != 4 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let value = read(data.cast::<DWORD>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let mut state = config().lock().unwrap_or_else(|e| e.into_inner());
    option_access(&mut state, op, WRITE)?;
    state.settings[op as usize] = Some(if op == 5 {
        value
    } else {
        u32::from(value != 0)
    });
    Ok(())
}

pub unsafe extern "win64" fn WlanSetAutoConfigParameter(
    handle: HANDLE,
    op: DWORD,
    size: DWORD,
    data: *const c_void,
    reserved: *mut c_void,
) -> DWORD {
    set(handle, op, size, data, reserved)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

unsafe fn list_entries(input: *const u8) -> Result<Vec<[u8; 40]>, DWORD> {
    if input.is_null() {
        return Ok(Vec::new());
    }
    let [count, index] = read(input.cast::<[DWORD; 2]>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if (count == 0 && index != 0) || (count != 0 && index >= count) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let size = count
        .checked_mul(40)
        .and_then(|n| n.checked_add(8))
        .ok_or(ERROR_INVALID_PARAMETER)?;
    readable(input, size).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let mut networks = Vec::new();
    networks
        .try_reserve_exact(count as usize)
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    for i in 0..count as usize {
        let mut entry = input.add(8 + i * 40).cast::<[u8; 40]>().read_unaligned();
        let len = DWORD::from_le_bytes(entry[..4].try_into().unwrap()) as usize;
        let bss = DWORD::from_le_bytes(entry[36..].try_into().unwrap());
        if len > 32 || !matches!(bss, 1..=3) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        entry[4 + len..36].fill(0);
        networks.push(entry);
    }
    Ok(networks)
}

unsafe fn set_filters(
    handle: HANDLE,
    kind: DWORD,
    input: *const u8,
    reserved: *mut c_void,
) -> Result<(), DWORD> {
    validate(handle, reserved)?;
    if !matches!(kind, 2 | 3) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let index = (kind - 2) as usize;
    let mut service = config().lock().unwrap_or_else(|e| e.into_inner());
    service.authorize(index, WRITE)?;
    service.filters[index] = list_entries(input)?;
    Ok(())
}

pub unsafe extern "win64" fn WlanSetFilterList(
    handle: HANDLE,
    kind: DWORD,
    input: *const u8,
    reserved: *mut c_void,
) -> DWORD {
    set_filters(handle, kind, input, reserved)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

unsafe fn get_filters(
    handle: HANDLE,
    kind: DWORD,
    reserved: *mut c_void,
    output: *mut *mut u8,
) -> Result<(), DWORD> {
    validate(handle, reserved)?;
    if kind > 3 || writable(output, 1).is_err() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let index = (kind & 1) as usize;
    let mut service = config().lock().unwrap_or_else(|e| e.into_inner());
    service.authorize(index, READ)?;
    let entries: &[[u8; 40]] = if kind < 2 {
        &[]
    } else {
        &service.filters[index]
    };
    let bytes = 8 + entries.len().max(1) * 40;
    let dst = buffer(bytes)?;
    dst.write_bytes(0, bytes);
    dst.cast::<DWORD>().write_unaligned(entries.len() as DWORD);
    ptr::copy_nonoverlapping(entries.as_ptr(), dst.add(8).cast(), entries.len());
    output.write_unaligned(dst);
    Ok(())
}

pub unsafe extern "win64" fn WlanGetFilterList(
    handle: HANDLE,
    kind: DWORD,
    reserved: *mut c_void,
    output: *mut *mut u8,
) -> DWORD {
    get_filters(handle, kind, reserved, output)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn open() -> HANDLE {
        let mut handle = null_mut();
        assert_eq!(WlanOpenHandle(2, null_mut(), &mut 0, &mut handle), 0);
        handle
    }

    #[test]
    fn autocfg_is_shared_and_preserves_outputs_on_bad_queries() {
        unsafe {
            let a = open();
            let b = open();
            let mut option = [0x5au8; 6];
            let src = option.as_mut_ptr().add(1).cast::<u32>();
            src.write_unaligned(190);
            assert_eq!(
                WlanSetAutoConfigParameter(a, 2, 4, src.cast(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanSetAutoConfigParameter(a, 5, 3, src.cast(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanSetAutoConfigParameter(a, 5, 4, src.cast(), null_mut()),
                0
            );
            assert_eq!(WlanCloseHandle(a, null_mut()), 0);
            let mut output = null_mut();
            let mut len = 0x5a;
            let mut kind = 0x5a;
            assert_eq!(
                WlanQueryAutoConfigParameter(a, 5, null_mut(), &mut len, &mut output, &mut kind),
                ERROR_INVALID_HANDLE
            );
            assert!(output.is_null());
            assert_eq!((len, kind), (0x5a, 0x5a));
            assert_eq!(
                WlanQueryAutoConfigParameter(b, 5, null_mut(), &mut len, &mut output, &mut kind),
                0
            );
            assert_eq!(
                (len, kind, output.cast::<u32>().read_unaligned()),
                (4, SET_BY_USER, 190)
            );
            WlanFreeMemory(output);
            src.write_unaligned(0);
            assert_eq!(
                WlanSetAutoConfigParameter(b, 5, 4, src.cast(), null_mut()),
                0
            );
            assert_eq!(WlanCloseHandle(b, null_mut()), 0);
        }
    }

    #[test]
    fn filter_metadata_copies_input_and_checks_guest_policy_before_writing() {
        unsafe {
            let h = open();
            let mut fixture = [0u8; 50];
            let raw = fixture.as_mut_ptr().add(1);
            raw.write(1);
            raw.add(8).write(4);
            raw.add(12).cast::<[u8; 4]>().write_unaligned(*b"test");
            raw.add(44).write(1);
            assert_eq!(
                WlanSetFilterList(h, 0, raw, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(WlanSetFilterList(h, 2, raw, null_mut()), 0);
            raw.add(8).write(33);
            assert_eq!(
                WlanSetFilterList(h, 2, raw, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            let mut copy = null_mut();
            assert_eq!(WlanGetFilterList(h, 2, null_mut(), &mut copy), 0);
            assert_eq!(copy.add(8).read(), 4);
            assert_eq!(copy.add(12).cast::<[u8; 4]>().read_unaligned(), *b"test");
            WlanFreeMemory(copy.cast());
            let mut security = null_mut();
            let mut granted = 0;
            assert_eq!(
                WlanGetSecuritySettings(h, 0, null_mut(), &mut security, &mut granted),
                0
            );
            assert_eq!(granted & WRITE, WRITE);
            assert_eq!(crate::strings::from_wide(security), USER_POLICY);
            WlanFreeMemory(security.cast());
            assert_eq!(
                WlanSetSecuritySettings(h, 0, to_wide_z("invalid").as_ptr()),
                ERROR_INVALID_SECURITY_DESCR
            );
            assert_eq!(
                WlanSetSecuritySettings(h, 0, to_wide_z("D:(A;;GR;;;WD)").as_ptr()),
                0
            );
            assert_eq!(
                WlanSetFilterList(h, 2, null(), null_mut()),
                err::ERROR_ACCESS_DENIED
            );
            config().lock().unwrap().policy[0] = None;
            assert_eq!(WlanSetFilterList(h, 2, null(), null_mut()), 0);
            assert_eq!(WlanCloseHandle(h, null_mut()), 0);
        }
    }
}
