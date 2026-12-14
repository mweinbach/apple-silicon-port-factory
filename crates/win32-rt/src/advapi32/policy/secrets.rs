//! Process-local guest LSA secret objects and private-data storage.
//!
//! All secret objects live exclusively in guest process memory; no host
//! keychain, host LSA database, or external credential store is accessed.
//! Access control requires legitimate guest policy handle rights and
//! administrative token membership (`BUILTIN\Administrators`), matching
//! the Windows LSA security model.
//!
//! Factual Win64 ABI, access masks, name rules, and current/old value &
//! timestamp semantics follow Microsoft Open Specifications [MS-LSAD]
//! sections 2.2.1.1.4, 3.1.1.5, 3.1.4.6.1-3.1.4.6.6, and 3.1.4.9.4
//! (`LsarCreateSecret`, `LsarOpenSecret`, `LsarSetSecret`, `LsarQuerySecret`,
//! `LsarStorePrivateData`, `LsarRetrievePrivateData`, `LsarDeleteObject`),
//! plus Windows SDK `ntsecapi.h`.

use super::*;
use crate::ntdll::{
    STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_TYPE_MISMATCH,
};
use crate::types::FILETIME;

const STATUS_NAME_TOO_LONG: NTSTATUS = 0xC000_0106u32 as i32;
const MAX_SECRET_NAME_BYTES: usize = 256;

const SECRET_SET_VALUE: u32 = 0x0000_0001;
const SECRET_QUERY_VALUE: u32 = 0x0000_0002;
const DELETE: u32 = 0x0001_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const STANDARD_RIGHTS_REQUIRED: u32 = DELETE | READ_CONTROL | WRITE_DAC | WRITE_OWNER;
const SECRET_READ: u32 = READ_CONTROL | SECRET_QUERY_VALUE;
const SECRET_WRITE: u32 = READ_CONTROL | SECRET_SET_VALUE;
const SECRET_EXECUTE: u32 = READ_CONTROL;
const SECRET_ALL_ACCESS: u32 = STANDARD_RIGHTS_REQUIRED | SECRET_SET_VALUE | SECRET_QUERY_VALUE;

struct SecretObject {
    name: String,
    deleted: bool,
    current_value: Option<Vec<u8>>,
    current_set_time: i64,
    old_value: Option<Vec<u8>>,
    old_set_time: i64,
}

impl SecretObject {
    fn wipe_values(&mut self) {
        if let Some(mut cur) = self.current_value.take() {
            cur.fill(0);
        }
        if let Some(mut old) = self.old_value.take() {
            old.fill(0);
        }
    }
}

pub(super) struct SecretHandle {
    access: u32,
    object: Arc<Mutex<SecretObject>>,
}

impl handles::KObject for SecretHandle {
    fn type_name(&self) -> &'static str {
        "LsaSecret"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

static SECRETS: LazyLock<Mutex<HashMap<String, Arc<Mutex<SecretObject>>>>> =
    LazyLock::new(Mutex::default);

fn status(result: Result<(), NTSTATUS>) -> NTSTATUS {
    result.err().unwrap_or(STATUS_SUCCESS)
}

fn now_filetime() -> i64 {
    let mut ft = FILETIME::default();
    unsafe {
        crate::kernel32::time::GetSystemTimePreciseAsFileTime(&mut ft);
    }
    ft.to_u64() as i64
}

fn map_secret_access(desired: u32) -> Result<u32, NTSTATUS> {
    let mut mask = desired
        & !(GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE | GENERIC_ALL | MAXIMUM_ALLOWED);
    if desired & GENERIC_READ != 0 {
        mask |= SECRET_READ;
    }
    if desired & GENERIC_WRITE != 0 {
        mask |= SECRET_WRITE;
    }
    if desired & GENERIC_EXECUTE != 0 {
        mask |= SECRET_EXECUTE;
    }
    if desired & GENERIC_ALL != 0 {
        mask |= SECRET_ALL_ACCESS;
    }
    if mask & !SECRET_ALL_ACCESS != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    if desired & MAXIMUM_ALLOWED != 0 {
        Ok(SECRET_ALL_ACCESS)
    } else {
        Ok(mask)
    }
}

fn resolve_secret_handle(handle: HANDLE, required: u32) -> Result<Arc<SecretHandle>, NTSTATUS> {
    if let Some(secret) = handles::get_as::<SecretHandle>(handle) {
        if secret.access & required != required {
            return Err(STATUS_ACCESS_DENIED);
        }
        return Ok(secret);
    }
    if handles::get_as::<Policy>(handle).is_some()
        || accounts::is_account_handle(handle)
        || handles::get_as::<trust::TrustedDomain>(handle).is_some()
    {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    Err(STATUS_INVALID_HANDLE)
}

// MS-LSAD 3.1.1.5 & 3.1.4.6.1: secret names are case-sensitive non-empty UTF-16
// strings <= 256 bytes, with no embedded NUL or '\', no bare G$/L$/M$ prefix,
// and M$ machine secrets are reserved for the operating system.
fn parse_secret_name(addr: *const u8) -> Result<String, NTSTATUS> {
    if addr.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let raw = read::<16>(addr as usize)?;
    let len = u16::from_le_bytes([raw[0], raw[1]]) as usize;
    let max = u16::from_le_bytes([raw[2], raw[3]]) as usize;
    let buffer = usize::from_le_bytes(raw[8..].try_into().unwrap());
    if len == 0 || len > max || len & 1 != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if len > MAX_SECRET_NAME_BYTES {
        return Err(STATUS_NAME_TOO_LONG);
    }
    let mut bytes = vec![0u8; len];
    if buffer == 0 || !copy_in(buffer, &mut bytes) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|u| u16::from_le_bytes([u[0], u[1]]))
        .collect();
    let name = String::from_utf16(&units).map_err(|_| STATUS_INVALID_PARAMETER)?;
    if name.contains('\0') || name.contains('\\') {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let raw_bytes = name.as_bytes();
    if raw_bytes.len() >= 2 && raw_bytes[1] == b'$' {
        match raw_bytes[0].to_ascii_uppercase() {
            b'G' | b'L' | b'M' if raw_bytes.len() == 2 => {
                return Err(STATUS_INVALID_PARAMETER);
            }
            b'M' => {
                return Err(STATUS_ACCESS_DENIED);
            }
            _ => {}
        }
    }
    Ok(name)
}

// Secret values in LSA_UNICODE_STRING may carry arbitrary binary payloads
// (including odd byte counts or embedded NUL bytes).
fn read_optional_secret_value(addr: *const u8) -> Result<Option<Vec<u8>>, NTSTATUS> {
    if addr.is_null() {
        return Ok(None);
    }
    let raw = read::<16>(addr as usize)?;
    let len = u16::from_le_bytes([raw[0], raw[1]]) as usize;
    let max = u16::from_le_bytes([raw[2], raw[3]]) as usize;
    let buffer = usize::from_le_bytes(raw[8..].try_into().unwrap());
    if len > max {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if len == 0 {
        return Ok(Some(Vec::new()));
    }
    let mut bytes = vec![0u8; len];
    if buffer == 0 || !copy_in(buffer, &mut bytes) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(Some(bytes))
}

fn secret_value_block(bytes: &[u8]) -> Result<Block, NTSTATUS> {
    let byte_len = u16::try_from(bytes.len()).map_err(|_| STATUS_INVALID_PARAMETER)?;
    let max_len = byte_len.checked_add(2).unwrap_or(byte_len);
    let tail = (bytes.len() + 2).next_multiple_of(4);
    let mut block = Block::new(16, tail)?;
    block.put(0, &byte_len.to_le_bytes());
    block.put(2, &max_len.to_le_bytes());
    block.pointer(8, 16);
    if !bytes.is_empty() {
        block.put(16, bytes);
    }
    Ok(block)
}

pub unsafe extern "win64" fn LsaCreateSecret(
    policy: HANDLE,
    name: *const u8,
    desired_access: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    if out.is_null() || !valid_outputs(&[(out as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    status((|| {
        check_policy(policy, POLICY_CREATE_SECRET)?;
        let secret_name = parse_secret_name(name)?;
        let granted = map_secret_access(desired_access)?;
        let now = now_filetime();
        let mut store = SECRETS.lock().unwrap();
        if store.contains_key(&secret_name) {
            return Err(STATUS_OBJECT_NAME_COLLISION);
        }
        let object = Arc::new(Mutex::new(SecretObject {
            name: secret_name.clone(),
            deleted: false,
            current_value: None,
            current_set_time: now,
            old_value: None,
            old_set_time: now,
        }));
        store.insert(secret_name, Arc::clone(&object));
        drop(store);
        out.write_unaligned(handles::insert(Arc::new(SecretHandle {
            access: granted,
            object,
        })));
        Ok(())
    })())
}

pub unsafe extern "win64" fn LsaOpenSecret(
    policy: HANDLE,
    name: *const u8,
    desired_access: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    if out.is_null() || !valid_outputs(&[(out as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    status((|| {
        // MS-LSAD 3.1.4.6.2: PolicyHandle must be valid, while authorization
        // is evaluated against the target secret object's security descriptor.
        check_policy(policy, 0)?;
        let secret_name = parse_secret_name(name)?;
        let object = {
            let store = SECRETS.lock().unwrap();
            store
                .get(&secret_name)
                .cloned()
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?
        };
        if !caller_is_admin() {
            return Err(STATUS_ACCESS_DENIED);
        }
        let granted = map_secret_access(desired_access)?;
        out.write_unaligned(handles::insert(Arc::new(SecretHandle {
            access: granted,
            object,
        })));
        Ok(())
    })())
}

pub unsafe extern "win64" fn LsaSetSecret(
    handle: HANDLE,
    current: *const u8,
    old: *const u8,
) -> NTSTATUS {
    status((|| {
        let secret = resolve_secret_handle(handle, SECRET_SET_VALUE)?;
        let new_current = read_optional_secret_value(current)?;
        let new_old = read_optional_secret_value(old)?;
        let now = now_filetime();
        let mut obj = secret.object.lock().unwrap();
        if obj.deleted {
            return Err(STATUS_OBJECT_NAME_NOT_FOUND);
        }
        // MS-LSAD 3.1.4.6.3: NULL OldValue shifts prior CurrentValue and
        // CurrentValueSetTime into OldValue/OldValueSetTime.
        match new_old {
            None => {
                if let Some(mut prev_old) = obj.old_value.take() {
                    prev_old.fill(0);
                }
                obj.old_value = obj.current_value.take();
                obj.old_set_time = obj.current_set_time;
            }
            Some(bytes) => {
                if let Some(mut prev_old) = obj.old_value.take() {
                    prev_old.fill(0);
                }
                obj.old_value = Some(bytes);
                obj.old_set_time = now;
            }
        }
        if let Some(mut prev_cur) = obj.current_value.take() {
            prev_cur.fill(0);
        }
        obj.current_value = new_current;
        obj.current_set_time = now;
        Ok(())
    })())
}

pub unsafe extern "win64" fn LsaQuerySecret(
    handle: HANDLE,
    current_value: *mut *mut u8,
    current_set_time: *mut i64,
    old_value: *mut *mut u8,
    old_set_time: *mut i64,
) -> NTSTATUS {
    if !valid_outputs(&[
        (current_value as usize, 8),
        (current_set_time as usize, 8),
        (old_value as usize, 8),
        (old_set_time as usize, 8),
    ]) {
        return STATUS_INVALID_PARAMETER;
    }
    if !current_value.is_null() {
        current_value.write_unaligned(null_mut());
    }
    if !old_value.is_null() {
        old_value.write_unaligned(null_mut());
    }
    status((|| {
        let secret = resolve_secret_handle(handle, SECRET_QUERY_VALUE)?;
        let (cur_bytes, cur_time, old_bytes, old_time) = {
            let obj = secret.object.lock().unwrap();
            if obj.deleted {
                return Err(STATUS_OBJECT_NAME_NOT_FOUND);
            }
            (
                if current_value.is_null() {
                    None
                } else {
                    obj.current_value.clone()
                },
                obj.current_set_time,
                if old_value.is_null() {
                    None
                } else {
                    obj.old_value.clone()
                },
                obj.old_set_time,
            )
        };
        let cur_block = match cur_bytes {
            Some(ref bytes) => Some(secret_value_block(bytes)?),
            None => None,
        };
        let old_block = match old_bytes {
            Some(ref bytes) => Some(secret_value_block(bytes)?),
            None => None,
        };
        if !current_value.is_null() {
            if let Some(block) = cur_block {
                block.publish(current_value);
            } else {
                current_value.write_unaligned(null_mut());
            }
        }
        if !current_set_time.is_null() {
            current_set_time.write_unaligned(cur_time);
        }
        if !old_value.is_null() {
            if let Some(block) = old_block {
                block.publish(old_value);
            } else {
                old_value.write_unaligned(null_mut());
            }
        }
        if !old_set_time.is_null() {
            old_set_time.write_unaligned(old_time);
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn LsaDelete(handle: HANDLE) -> NTSTATUS {
    // MS-LSAD 3.1.4.9.4: Policy objects cannot be deleted.
    if handles::get_as::<Policy>(handle).is_some() {
        return STATUS_INVALID_PARAMETER;
    }
    if let Some(status) = accounts::delete_account_handle(handle) {
        return status;
    }
    // Trusted domain handles delete their guest TDO when DELETE right is held.
    if let Some(status) = trust::delete_handle(handle) {
        return status;
    }
    let Some(secret) = handles::get_as::<SecretHandle>(handle) else {
        return STATUS_INVALID_HANDLE;
    };
    if secret.access & DELETE == 0 {
        return STATUS_ACCESS_DENIED;
    }
    {
        let mut store = SECRETS.lock().unwrap();
        let mut obj = secret.object.lock().unwrap();
        if obj.deleted {
            return STATUS_OBJECT_NAME_NOT_FOUND;
        }
        obj.deleted = true;
        obj.wipe_values();
        let remove = store
            .get(&obj.name)
            .is_some_and(|entry| Arc::ptr_eq(entry, &secret.object));
        if remove {
            store.remove(&obj.name);
        }
    }
    if handles::close(handle) {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_HANDLE
    }
}

// Private data shares the process-local guest secret store with
// LsaCreateSecret/LsaOpenSecret/LsaSetSecret/LsaQuerySecret/LsaDelete.
pub unsafe extern "win64" fn LsaStorePrivateData(
    handle: HANDLE,
    key: *const u8,
    value: *const u8,
) -> NTSTATUS {
    if key.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        check_policy(handle, POLICY_CREATE_SECRET)?;
        let secret_name = parse_secret_name(key)?;
        let new_value = read_optional_secret_value(value)?;
        let mut store = SECRETS.lock().unwrap();
        match new_value {
            None => {
                let entry = store
                    .remove(&secret_name)
                    .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
                let mut obj = entry.lock().unwrap();
                obj.deleted = true;
                obj.wipe_values();
            }
            Some(bytes) => {
                let now = now_filetime();
                if let Some(entry) = store.get(&secret_name) {
                    let mut obj = entry.lock().unwrap();
                    if let Some(mut prev_old) = obj.old_value.take() {
                        prev_old.fill(0);
                    }
                    obj.old_value = obj.current_value.take();
                    obj.old_set_time = obj.current_set_time;
                    obj.current_value = Some(bytes);
                    obj.current_set_time = now;
                } else {
                    store.insert(
                        secret_name.clone(),
                        Arc::new(Mutex::new(SecretObject {
                            name: secret_name,
                            deleted: false,
                            current_value: Some(bytes),
                            current_set_time: now,
                            old_value: None,
                            old_set_time: now,
                        })),
                    );
                }
            }
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn LsaRetrievePrivateData(
    handle: HANDLE,
    key: *const u8,
    value: *mut *mut u8,
) -> NTSTATUS {
    if key.is_null() || value.is_null() || !valid_outputs(&[(value as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    value.write_unaligned(null_mut());
    status((|| {
        check_policy(handle, POLICY_GET_PRIVATE_INFORMATION)?;
        let secret_name = parse_secret_name(key)?;
        let entry = {
            let store = SECRETS.lock().unwrap();
            store
                .get(&secret_name)
                .cloned()
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?
        };
        let bytes = {
            let obj = entry.lock().unwrap();
            if obj.deleted {
                return Err(STATUS_OBJECT_NAME_NOT_FOUND);
            }
            obj.current_value
                .clone()
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?
        };
        let block = secret_value_block(&bytes)?;
        block.publish(value);
        Ok(())
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    unsafe fn open_policy(access: u32) -> HANDLE {
        let mut handle = null_mut();
        assert_eq!(
            LsaOpenPolicy(null(), [0; 48].as_ptr(), access, &mut handle),
            STATUS_SUCCESS
        );
        assert!(!handle.is_null());
        handle
    }

    // Build an unaligned LSA_UNICODE_STRING whose Buffer is also at an odd address.
    struct CountedBytes {
        _backing: Vec<u8>,
        raw: [u8; 18],
    }

    impl CountedBytes {
        fn utf16(text: &str) -> Self {
            let payload: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            Self::raw_bytes(&payload, payload.len() as u16)
        }

        fn raw_bytes(payload: &[u8], max_len: u16) -> Self {
            let mut backing = vec![0x5au8];
            backing.extend_from_slice(payload);
            backing.push(0x5au8);
            let mut raw = [0xa5u8; 18];
            let len = payload.len() as u16;
            raw[1..3].copy_from_slice(&len.to_le_bytes());
            raw[3..5].copy_from_slice(&max_len.to_le_bytes());
            raw[5..9].copy_from_slice(&0u32.to_le_bytes());
            let buf_ptr = if payload.is_empty() {
                0usize
            } else {
                unsafe { backing.as_ptr().add(1) as usize }
            };
            raw[9..17].copy_from_slice(&buf_ptr.to_le_bytes());
            Self {
                _backing: backing,
                raw,
            }
        }

        fn ptr(&self) -> *const u8 {
            unsafe { self.raw.as_ptr().add(1) }
        }
    }

    unsafe fn read_lsa_bytes(ptr: *const u8) -> Vec<u8> {
        let len = ptr.cast::<u16>().read_unaligned() as usize;
        let max = ptr.add(2).cast::<u16>().read_unaligned() as usize;
        let buf = ptr.add(8).cast::<*const u8>().read_unaligned();
        assert!(max >= len);
        assert!(!buf.is_null());
        std::slice::from_raw_parts(buf, len).to_vec()
    }

    #[test]
    fn secret_lifecycle_rotation_timestamps_and_unaligned_io() {
        unsafe {
            let _admin = crate::advapi32::test_admin_token();
            let policy = open_policy(POLICY_ALL_ACCESS);
            let name = CountedBytes::utf16("L$UnitTestSecret_Lifecycle");

            let mut handle_slot = [0x33u8; 10];
            let handle_out = handle_slot.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                LsaCreateSecret(policy, name.ptr(), SECRET_ALL_ACCESS, handle_out),
                STATUS_SUCCESS
            );
            assert_eq!((handle_slot[0], handle_slot[9]), (0x33, 0x33));
            let secret = handle_out.read_unaligned();
            assert!(!secret.is_null());

            // Duplicate creation fails with STATUS_OBJECT_NAME_COLLISION.
            let mut dup = 1usize as HANDLE;
            assert_eq!(
                LsaCreateSecret(policy, name.ptr(), SECRET_ALL_ACCESS, &mut dup),
                STATUS_OBJECT_NAME_COLLISION
            );
            assert!(dup.is_null());

            // Initial query returns NULL values and non-zero timestamps.
            let mut out_buf = [0x77u8; 34];
            let cur_out = out_buf.as_mut_ptr().add(1).cast::<*mut u8>();
            let cur_time_out = out_buf.as_mut_ptr().add(9).cast::<i64>();
            let old_out = out_buf.as_mut_ptr().add(17).cast::<*mut u8>();
            let old_time_out = out_buf.as_mut_ptr().add(25).cast::<i64>();
            assert_eq!(
                LsaQuerySecret(secret, cur_out, cur_time_out, old_out, old_time_out),
                STATUS_SUCCESS
            );
            assert_eq!((out_buf[0], out_buf[33]), (0x77, 0x77));
            assert!(cur_out.read_unaligned().is_null());
            assert!(old_out.read_unaligned().is_null());
            let t0 = cur_time_out.read_unaligned();
            assert!(t0 > 0);
            assert_eq!(old_time_out.read_unaligned(), t0);

            // Set binary current value with NULL old -> old stays NULL, current updated.
            let v1 = CountedBytes::raw_bytes(&[0x01, 0x00, 0x02, 0xfe, 0xff], 5);
            assert_eq!(LsaSetSecret(secret, v1.ptr(), null()), STATUS_SUCCESS);
            assert_eq!(
                LsaQuerySecret(secret, cur_out, cur_time_out, old_out, old_time_out),
                STATUS_SUCCESS
            );
            let p_cur1 = cur_out.read_unaligned();
            assert_eq!(read_lsa_bytes(p_cur1), vec![0x01, 0x00, 0x02, 0xfe, 0xff]);
            assert!(old_out.read_unaligned().is_null());
            let t1 = cur_time_out.read_unaligned();
            assert!(t1 >= t0);
            assert_eq!(old_time_out.read_unaligned(), t0);
            assert_eq!(LsaFreeMemory(p_cur1), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(p_cur1), STATUS_INVALID_PARAMETER);

            // Rotate: set v2 with NULL old -> v1 shifts to old, t1 shifts to old_time.
            let v2 = CountedBytes::utf16("RotatedSecret2");
            assert_eq!(LsaSetSecret(secret, v2.ptr(), null()), STATUS_SUCCESS);
            assert_eq!(
                LsaQuerySecret(secret, cur_out, cur_time_out, old_out, old_time_out),
                STATUS_SUCCESS
            );
            let p_cur2 = cur_out.read_unaligned();
            let p_old2 = old_out.read_unaligned();
            assert_eq!(unicode_string(p_cur2 as usize).unwrap(), "RotatedSecret2");
            assert_eq!(read_lsa_bytes(p_old2), vec![0x01, 0x00, 0x02, 0xfe, 0xff]);
            let t2 = cur_time_out.read_unaligned();
            assert!(t2 >= t1);
            assert_eq!(old_time_out.read_unaligned(), t1);
            assert_eq!(LsaFreeMemory(p_cur2), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(p_old2), STATUS_SUCCESS);

            // Explicit old + NULL current -> current cleared, explicit old stored.
            let v_old = CountedBytes::utf16("ExplicitOld");
            assert_eq!(LsaSetSecret(secret, null(), v_old.ptr()), STATUS_SUCCESS);
            assert_eq!(
                LsaQuerySecret(secret, cur_out, cur_time_out, old_out, old_time_out),
                STATUS_SUCCESS
            );
            assert!(cur_out.read_unaligned().is_null());
            let p_old3 = old_out.read_unaligned();
            assert_eq!(unicode_string(p_old3 as usize).unwrap(), "ExplicitOld");
            assert_eq!(cur_time_out.read_unaligned(), old_time_out.read_unaligned());
            assert_eq!(LsaFreeMemory(p_old3), STATUS_SUCCESS);

            // Open a query-only handle via a zero-access policy handle (MS-LSAD 3.1.4.6.2).
            let zero_pol = open_policy(0);
            let mut ro_secret = null_mut();
            assert_eq!(
                LsaOpenSecret(zero_pol, name.ptr(), SECRET_QUERY_VALUE, &mut ro_secret),
                STATUS_SUCCESS
            );
            assert_eq!(LsaClose(zero_pol), STATUS_SUCCESS);
            assert_eq!(LsaSetSecret(ro_secret, v2.ptr(), null()), STATUS_ACCESS_DENIED);
            assert_eq!(LsaDelete(ro_secret), STATUS_ACCESS_DENIED);
            assert_eq!(
                LsaQuerySecret(ro_secret, null_mut(), null_mut(), null_mut(), null_mut()),
                STATUS_SUCCESS
            );

            // Delete via handle with DELETE right removes the object and closes handle.
            assert_eq!(LsaDelete(secret), STATUS_SUCCESS);
            assert_eq!(LsaClose(secret), STATUS_INVALID_HANDLE);
            assert_eq!(LsaDelete(secret), STATUS_INVALID_HANDLE);

            // Stale open handle observes deletion and still closes cleanly.
            assert_eq!(
                LsaQuerySecret(ro_secret, cur_out, null_mut(), null_mut(), null_mut()),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(LsaClose(ro_secret), STATUS_SUCCESS);

            // Re-opening deleted secret fails with STATUS_OBJECT_NAME_NOT_FOUND.
            assert_eq!(
                LsaOpenSecret(policy, name.ptr(), SECRET_QUERY_VALUE, &mut ro_secret),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert!(ro_secret.is_null());
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
        }
    }

    #[test]
    fn private_data_and_secret_objects_share_backing_store() {
        unsafe {
            let _admin = crate::advapi32::test_admin_token();
            let policy = open_policy(POLICY_CREATE_SECRET | POLICY_GET_PRIVATE_INFORMATION);
            let key = CountedBytes::utf16("G$UnitTestSharedPrivate");
            let val = CountedBytes::utf16("SharedPayloadValue");

            // Store via LsaStorePrivateData -> open & read via LsaOpenSecret/LsaQuerySecret.
            assert_eq!(LsaStorePrivateData(policy, key.ptr(), val.ptr()), STATUS_SUCCESS);

            let mut sec = null_mut();
            assert_eq!(
                LsaOpenSecret(policy, key.ptr(), GENERIC_READ | GENERIC_WRITE, &mut sec),
                STATUS_SUCCESS
            );
            let mut cur = null_mut();
            assert_eq!(
                LsaQuerySecret(sec, &mut cur, null_mut(), null_mut(), null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(unicode_string(cur as usize).unwrap(), "SharedPayloadValue");
            assert_eq!(LsaFreeMemory(cur), STATUS_SUCCESS);

            // Update via LsaSetSecret -> read back via LsaRetrievePrivateData.
            let val2 = CountedBytes::utf16("UpdatedBySecretApi");
            assert_eq!(LsaSetSecret(sec, val2.ptr(), null()), STATUS_SUCCESS);
            let mut retrieved = null_mut();
            assert_eq!(
                LsaRetrievePrivateData(policy, key.ptr(), &mut retrieved),
                STATUS_SUCCESS
            );
            assert_eq!(
                unicode_string(retrieved as usize).unwrap(),
                "UpdatedBySecretApi"
            );
            assert_eq!(LsaFreeMemory(retrieved), STATUS_SUCCESS);

            // Delete via LsaStorePrivateData(..., NULL) removes the secret.
            assert_eq!(LsaStorePrivateData(policy, key.ptr(), null()), STATUS_SUCCESS);
            assert_eq!(
                LsaStorePrivateData(policy, key.ptr(), null()),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(
                LsaRetrievePrivateData(policy, key.ptr(), &mut retrieved),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert!(retrieved.is_null());
            assert_eq!(LsaClose(sec), STATUS_SUCCESS);
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
        }
    }

    #[test]
    fn access_enforcement_and_negative_validation_without_bypass() {
        unsafe {
            // Standard non-admin guest cannot open policy with secret rights.
            let mut pol = 1usize as HANDLE;
            assert_eq!(
                LsaOpenPolicy(null(), [0; 48].as_ptr(), POLICY_CREATE_SECRET, &mut pol),
                STATUS_ACCESS_DENIED
            );
            assert!(pol.is_null());
            assert_eq!(
                LsaOpenPolicy(
                    null(),
                    [0; 48].as_ptr(),
                    POLICY_GET_PRIVATE_INFORMATION,
                    &mut pol
                ),
                STATUS_ACCESS_DENIED
            );

            // Standard user policy handle cannot create secrets or delete Policy object.
            let std_policy = open_policy(POLICY_EXECUTE);
            let name = CountedBytes::utf16("UnitTestDeniedSecret");
            let mut sec = 1usize as HANDLE;
            assert_eq!(
                LsaCreateSecret(std_policy, name.ptr(), SECRET_ALL_ACCESS, &mut sec),
                STATUS_ACCESS_DENIED
            );
            assert!(sec.is_null());
            assert_eq!(LsaDelete(std_policy), STATUS_INVALID_PARAMETER);
            assert_eq!(
                LsaQuerySecret(std_policy, null_mut(), null_mut(), null_mut(), null_mut()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                LsaSetSecret(std_policy, null(), null()),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // Even if an admin creates a secret, dropping back to standard user denies LsaOpenSecret.
            let existing = CountedBytes::utf16("UnitTestAdminOnlySecret");
            {
                let _admin = crate::advapi32::test_admin_token();
                let admin_pol = open_policy(POLICY_CREATE_SECRET);
                let mut h = null_mut();
                assert_eq!(
                    LsaCreateSecret(admin_pol, existing.ptr(), SECRET_ALL_ACCESS, &mut h),
                    STATUS_SUCCESS
                );
                assert_eq!(LsaClose(h), STATUS_SUCCESS);
                assert_eq!(LsaClose(admin_pol), STATUS_SUCCESS);
            }
            assert_eq!(
                LsaOpenSecret(std_policy, existing.ptr(), SECRET_QUERY_VALUE, &mut sec),
                STATUS_ACCESS_DENIED
            );
            assert!(sec.is_null());

            // Case sensitivity: different casing is not found.
            let other_case = CountedBytes::utf16("unittestadminonlysecret");
            assert_eq!(
                LsaOpenSecret(std_policy, other_case.ptr(), SECRET_QUERY_VALUE, &mut sec),
                STATUS_OBJECT_NAME_NOT_FOUND
            );

            // Name & parameter validation (empty, backslash, bare prefixes, M$ machine, >256B).
            {
                let _admin = crate::advapi32::test_admin_token();
                let admin_pol = open_policy(POLICY_CREATE_SECRET);
                for bad in ["", "Bad\\Name", "G$", "L$", "M$"] {
                    let s = CountedBytes::utf16(bad);
                    assert_eq!(
                        LsaCreateSecret(admin_pol, s.ptr(), SECRET_ALL_ACCESS, &mut sec),
                        STATUS_INVALID_PARAMETER
                    );
                }
                let machine = CountedBytes::utf16("M$SystemOnly");
                assert_eq!(
                    LsaCreateSecret(admin_pol, machine.ptr(), SECRET_ALL_ACCESS, &mut sec),
                    STATUS_ACCESS_DENIED
                );
                let long_text = "A".repeat(129); // 258 bytes > 256
                let too_long = CountedBytes::utf16(&long_text);
                assert_eq!(
                    LsaCreateSecret(admin_pol, too_long.ptr(), SECRET_ALL_ACCESS, &mut sec),
                    STATUS_NAME_TOO_LONG
                );
                // Invalid access bit rejected.
                assert_eq!(
                    LsaCreateSecret(admin_pol, name.ptr(), 0x0000_0004, &mut sec),
                    STATUS_ACCESS_DENIED
                );
                // Overlapping output slots rejected by LsaQuerySecret.
                let mut cur = null_mut();
                assert_eq!(
                    LsaOpenSecret(admin_pol, existing.ptr(), SECRET_ALL_ACCESS, &mut sec),
                    STATUS_SUCCESS
                );
                assert_eq!(
                    LsaQuerySecret(sec, &mut cur, null_mut(), &mut cur, null_mut()),
                    STATUS_INVALID_PARAMETER
                );
                // Clean up created secret.
                assert_eq!(LsaDelete(sec), STATUS_SUCCESS);
                assert_eq!(LsaClose(admin_pol), STATUS_SUCCESS);
            }

            // Account handle cannot be deleted via LsaDelete (read-only account handle).
            let sid = crate::advapi32::token_user_sid();
            let mut acct = null_mut();
            assert_eq!(
                LsaOpenAccount(std_policy, sid.as_ptr(), MAXIMUM_ALLOWED, &mut acct),
                STATUS_SUCCESS
            );
            assert_eq!(LsaDelete(acct), STATUS_ACCESS_DENIED);
            assert_eq!(
                LsaQuerySecret(acct, null_mut(), null_mut(), null_mut(), null_mut()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(LsaClose(acct), STATUS_SUCCESS);

            // Non-LSA handle and NULL handle rejected by LsaDelete.
            let ev = handles::insert(Arc::new(handles::Event::new(true, false, None)));
            assert_eq!(LsaDelete(ev), STATUS_INVALID_HANDLE);
            assert_eq!(LsaDelete(null_mut()), STATUS_INVALID_HANDLE);
            assert!(handles::close(ev));
            assert_eq!(LsaClose(std_policy), STATUS_SUCCESS);
        }
    }
}
