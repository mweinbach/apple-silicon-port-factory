//! Retail Windows 10 x64 `dhcpcsvc.dll` guest-local notification and option
//! query exports backed strictly by existing guest-only state (guest Win32
//! events, guest registry, process heap, and `super::find_adapter` /
//! `super::resolve_dhcp_option` / `super::dhcp_state`).
//!
//! # Verified retail ABI & behavior (`xcrun llvm-objdump -p/-d` on Win10 x64 `dhcpcsvc.dll`)
//! - `DhcpOpenGlobalEvent` (ord #39, RVA `0xefd0`):
//!   `HANDLE WINAPI DhcpOpenGlobalEvent(VOID)`.
//!   Opens existing named event `L"DHCPNEWIPADDRESS"` (`0x18001a950`) with
//!   `SYNCHRONIZE | EVENT_MODIFY_STATE` (`0x100002`), falling back to
//!   `CreateEventW(..., TRUE /* manual-reset */, FALSE, L"DHCPNEWIPADDRESS")`.
//! - `DhcpRegisterOptions` (ord #45, RVA `0x8fe0`):
//!   `DWORD WINAPI DhcpRegisterOptions(LPWSTR AdapterName, LPBYTE OptionLookup,
//!   DWORD OptionLookupSize, HANDLE *EventHandle)`.
//!   Zeroes `*EventHandle`, validates `1 <= OptionLookupSize <= 255` and
//!   non-null pointers/adapter via shared helper `0x180009368`/`0x180009500`,
//!   registers an auto-reset event in `super::dhcp_state().registrations`
//!   (signaled by `DhcpNotifyConfigChange`), and merges unique requested option
//!   bytes (up to 256 total; `>= 256` existing or overflow returns
//!   `ERROR_INVALID_PARAMETER`) into guest registry `REG_BINARY` value
//!   `HKLM\System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\<Adapter>\DhcpRequestOptions`
//!   when that interface key exists.
//! - `DhcpDeRegisterOptions` (ord #7, RVA `0x6420`):
//!   `DWORD WINAPI DhcpDeRegisterOptions(HANDLE Event)`.
//!   Tail-calls `0x180006470`, the exact same deregistration backend used by
//!   `DhcpDeRegisterParamChange` (`0x180002250`). Removes the event from
//!   `super::dhcp_state().registrations` and closes it via `CloseHandle`.
//! - `DhcpRequestOptions` (ord #54, RVA `0xb960`):
//!   `DWORD WINAPI DhcpRequestOptions(LPWSTR AdapterName, BYTE *pbRequestedOptions,
//!   DWORD dwNumberOfOptions, BYTE **ppOptionList, DWORD *pdwOptionListSize,
//!   BYTE **ppReturnedOptions, DWORD *pdwNumberOfReturnedOptions)`.
//!   Validates all 7 arguments (`dwNumberOfOptions >= 255` returns
//!   `ERROR_NO_SYSTEM_RESOURCES` / `0x5aa` at `0x18000ba31`), zeroes all four
//!   output parameters before adapter resolution, resolves options via
//!   `super::resolve_dhcp_option`, truncates per-option payloads to 255 bytes
//!   (`0x18000bd57`), and allocates `*ppReturnedOptions` (1-byte option IDs) and
//!   `*ppOptionList` (`[len_u8, payload...]` concatenated) with `LocalAlloc(LPTR, ...)`.
use super::{
    dhcp_state, find_adapter, resolve_dhcp_option, ParamChangeReg, ERROR_FILE_NOT_FOUND,
    ERROR_INVALID_PARAMETER, ERROR_SUCCESS,
};
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes, LocalAlloc, LocalFree};
use crate::kernel32::threads::{CreateEventW, OpenEventW};
use crate::strings::{to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{DWORD, FALSE, HANDLE, LPCWSTR, LPWSTR, TRUE};
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut, write_unaligned};

const ERROR_NOT_ENOUGH_MEMORY: DWORD = 8;
const ERROR_NO_SYSTEM_RESOURCES: DWORD = 1450; // 0x5aa

const SYNCHRONIZE: DWORD = 0x0010_0000;
const EVENT_MODIFY_STATE: DWORD = 0x0000_0002;
const GLOBAL_EVENT_ACCESS: DWORD = SYNCHRONIZE | EVENT_MODIFY_STATE; // 0x100002
const GLOBAL_EVENT_NAME: &str = "DHCPNEWIPADDRESS";

const DHCP_MAX_OPTION_LEN: usize = 255;
const DHCP_REG_MERGED_MAX_LEN: usize = 256;

const LPTR: u32 = 0x0040; // LMEM_FIXED | LMEM_ZEROINIT

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ_WRITE_DHCP: u32 = 0x0000_000f; // QUERY_VALUE | SET_VALUE | CREATE_SUB_KEY | ENUMERATE_SUB_KEYS
const REG_BINARY: u32 = 3;
const TCPIP_INTERFACES_ROOT: &str =
    r"System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
const REG_VAL_DHCP_REQUEST_OPTIONS: &str = "DhcpRequestOptions";

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

unsafe fn read_wide_checked(ptr: LPCWSTR) -> Result<String, DWORD> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, DEFAULT_MAX_STR_LEN)
        .map_err(|_| ERROR_INVALID_PARAMETER)?;
    let words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    Ok(String::from_utf16_lossy(&words))
}

unsafe fn read_bytes_checked(ptr: *const u8, len: usize) -> Result<Vec<u8>, DWORD> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if ptr.is_null() || inaccessible(ptr as usize, len, false).is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut out = vec![0u8; len];
    copy_nonoverlapping(ptr, out.as_mut_ptr(), len);
    Ok(out)
}

fn check_writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, size_of::<T>(), true).is_none()
}

/// Mirrors retail `DhcpRegisterOptions` (`0x1800090af..0x180009155`) guest
/// registry merge on `HKLM\System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\<adapter>\DhcpRequestOptions`.
/// When the guest interface registry key does not exist, leaves the registry
/// untouched so callers using discovered adapters without pre-populated
/// registry keys continue cleanly.
unsafe fn merge_guest_dhcp_request_options(
    adapter_key: &str,
    new_opts: &[u8],
) -> Result<(), DWORD> {
    let subkey = format!("{TCPIP_INTERFACES_ROOT}\\{adapter_key}");
    let subkey_w = to_wide_z(&subkey);
    let mut hkey: HANDLE = null_mut();
    let open_rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey_w.as_ptr(),
        0,
        KEY_READ_WRITE_DHCP,
        &mut hkey,
    );
    if open_rc == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if open_rc != ERROR_SUCCESS {
        return Err(open_rc);
    }
    if hkey.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let _guard = RegKeyGuard(hkey);

    let val_w = to_wide_z(REG_VAL_DHCP_REQUEST_OPTIONS);
    let mut ty: DWORD = 0;
    let mut existing_len: DWORD = 0;
    let q_rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut existing_len,
    );

    if q_rc != ERROR_SUCCESS && q_rc != ERROR_FILE_NOT_FOUND {
        return Err(q_rc);
    }
    if q_rc == ERROR_SUCCESS && ty != REG_BINARY {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let to_write: Vec<u8> = if q_rc == ERROR_SUCCESS && ty == REG_BINARY && existing_len > 0 {
        let len = existing_len as usize;
        // Retail 0x1800090de: cmpl $0x100, %ebx; jae ERROR_INVALID_PARAMETER.
        if len >= DHCP_REG_MERGED_MAX_LEN {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut merged = vec![0u8; len];
        let mut actual: DWORD = existing_len;
        let mut actual_ty: DWORD = 0;
        let r_rc = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            null_mut(),
            &mut actual_ty,
            merged.as_mut_ptr(),
            &mut actual,
        );
        if r_rc != ERROR_SUCCESS {
            return Err(r_rc);
        }
        if actual_ty != REG_BINARY {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if actual > 0 {
            let actual_len = (actual as usize).min(merged.len());
            merged.truncate(actual_len);
            if merged.len() >= DHCP_REG_MERGED_MAX_LEN {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let orig = merged.clone();
            for &opt in new_opts {
                if !merged.contains(&opt) {
                    // Retail 0x18000911f: cmpl $0x100, %ebx; jae ERROR_INVALID_PARAMETER.
                    if merged.len() >= DHCP_REG_MERGED_MAX_LEN {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    merged.push(opt);
                }
            }
            if merged == orig {
                return Ok(());
            }
            merged
        } else {
            new_opts.to_vec()
        }
    } else {
        new_opts.to_vec()
    };

    let set_rc = RegSetValueExW(
        hkey,
        val_w.as_ptr(),
        0,
        REG_BINARY,
        to_write.as_ptr(),
        to_write.len() as DWORD,
    );
    if set_rc != ERROR_SUCCESS {
        return Err(set_rc);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Exported retail Win10 x64 dhcpcsvc.dll functions
// ---------------------------------------------------------------------------

/// Retail ord #39 (`DhcpOpenGlobalEvent`, RVA `0xefd0`).
/// Opens or creates the guest named manual-reset event `L"DHCPNEWIPADDRESS"`.
pub unsafe extern "win64" fn DhcpOpenGlobalEvent() -> HANDLE {
    let name_w = to_wide_z(GLOBAL_EVENT_NAME);
    let existing = OpenEventW(GLOBAL_EVENT_ACCESS, FALSE, name_w.as_ptr());
    if !existing.is_null() {
        return existing;
    }
    CreateEventW(null_mut(), TRUE, FALSE, name_w.as_ptr())
}

/// Retail ord #45 (`DhcpRegisterOptions`, RVA `0x8fe0`).
/// Registers an auto-reset change-notification event in `dhcp_state().registrations`
/// for `adapter_name` and merges requested option IDs into the guest interface
/// `DhcpRequestOptions` registry value when present.
pub unsafe extern "win64" fn DhcpRegisterOptions(
    adapter_name: LPWSTR,
    option_lookup: *const u8,
    option_lookup_size: DWORD,
    event_handle: *mut HANDLE,
) -> DWORD {
    if !check_writable(event_handle) {
        return ERROR_INVALID_PARAMETER;
    }
    write_unaligned(event_handle, null_mut());

    let opt_len = option_lookup_size as usize;
    if opt_len == 0 || opt_len > DHCP_MAX_OPTION_LEN {
        return ERROR_INVALID_PARAMETER;
    }
    let opts = match read_bytes_checked(option_lookup, opt_len) {
        Ok(b) => b,
        Err(rc) => return rc,
    };
    let adapter_str = match read_wide_checked(adapter_name as LPCWSTR) {
        Ok(s) if !s.trim().is_empty() => s,
        _ => return ERROR_INVALID_PARAMETER,
    };
    let Some(adapter) = find_adapter(&adapter_str) else {
        return ERROR_FILE_NOT_FOUND;
    };

    let ev = CreateEventW(null_mut(), FALSE, FALSE, null_mut());
    if ev.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    // Serialize the registry read/merge/write with competing registrations.
    // A failed update must not leave an event or publish a handle.
    let mut state = dhcp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !state.has_registration_capacity() {
        drop(state);
        crate::kernel32::threads::CloseHandle(ev);
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    if let Err(rc) = merge_guest_dhcp_request_options(adapter_str.trim(), &opts) {
        drop(state);
        crate::kernel32::threads::CloseHandle(ev);
        return rc;
    }
    state.registrations.insert(
        ev as usize,
        ParamChangeReg {
            adapter: Some(adapter.name),
        },
    );
    write_unaligned(event_handle, ev);
    ERROR_SUCCESS
}

/// Retail ord #7 (`DhcpDeRegisterOptions`, RVA `0x6420`).
/// Deregisters and closes an event handle registered via `DhcpRegisterOptions`
/// (or `DhcpRegisterParamChange`, matching retail shared backend `0x180006470`).
pub unsafe extern "win64" fn DhcpDeRegisterOptions(event: HANDLE) -> DWORD {
    super::DhcpDeRegisterParamChange(0, null_mut(), event)
}

/// Retail ord #54 (`DhcpRequestOptions`, RVA `0xb960`).
/// Queries requested DHCP options for `adapter_name` from existing guest adapter
/// option resolution (`super::resolve_dhcp_option`), allocating `*pp_option_list`
/// (`[len_u8, payload...]`) and `*pp_returned_options` (1-byte option IDs) via
/// `LocalAlloc(LPTR, ...)`.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn DhcpRequestOptions(
    adapter_name: LPWSTR,
    pb_requested_options: *const u8,
    dw_number_of_options: DWORD,
    pp_option_list: *mut *mut u8,
    pdw_option_list_size: *mut DWORD,
    pp_returned_options: *mut *mut u8,
    pdw_number_of_returned_options: *mut DWORD,
) -> DWORD {
    if !check_writable(pp_option_list)
        || !check_writable(pdw_option_list_size)
        || !check_writable(pp_returned_options)
        || !check_writable(pdw_number_of_returned_options)
    {
        return ERROR_INVALID_PARAMETER;
    }
    if adapter_name.is_null() || pb_requested_options.is_null() || dw_number_of_options == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    // Retail 0x18000ba31: cmpl $0xff, %ebx; jb ...; else ERROR_NO_SYSTEM_RESOURCES (0x5aa).
    if (dw_number_of_options as usize) >= DHCP_MAX_OPTION_LEN {
        return ERROR_NO_SYSTEM_RESOURCES;
    }

    let req_opts = match read_bytes_checked(pb_requested_options, dw_number_of_options as usize) {
        Ok(b) => b,
        Err(rc) => return rc,
    };
    let adapter_str = match read_wide_checked(adapter_name as LPCWSTR) {
        Ok(s) => s,
        Err(rc) => return rc,
    };

    // Retail 0x18000ba43..0x18000ba5c zeroes all four outputs before adapter resolution.
    write_unaligned(pdw_option_list_size, 0);
    write_unaligned(pdw_number_of_returned_options, 0);
    write_unaligned(pp_option_list, null_mut());
    write_unaligned(pp_returned_options, null_mut());

    if adapter_str.trim().is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(adapter) = find_adapter(&adapter_str) else {
        return ERROR_FILE_NOT_FOUND;
    };

    let mut seen = [false; 256];
    let mut returned: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut total_list_bytes: usize = 0;

    for opt_id in req_opts {
        if seen[opt_id as usize] {
            continue;
        }
        seen[opt_id as usize] = true;
        // Only report options backed by adapter metadata or guest configuration.
        // DNS, search domains, routes and lease durations need a guest DHCP service.
        if !matches!(
            opt_id as DWORD,
            super::OPTION_SUBNET_MASK
                | super::OPTION_HOST_NAME
                | super::OPTION_DEFAULT_TTL
                | super::OPTION_MTU
                | super::OPTION_BROADCAST_ADDRESS
        ) {
            continue;
        }
        if let Some(mut data) = resolve_dhcp_option(&adapter, opt_id as DWORD) {
            if data.len() > DHCP_MAX_OPTION_LEN {
                data.truncate(DHCP_MAX_OPTION_LEN);
            }
            total_list_bytes = total_list_bytes.saturating_add(1 + data.len());
            returned.push((opt_id, data));
        }
    }

    let ret_opts_ptr = LocalAlloc(LPTR, returned.len().max(1)).cast::<u8>();
    if ret_opts_ptr.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let opt_list_ptr = LocalAlloc(LPTR, total_list_bytes.max(1)).cast::<u8>();
    if opt_list_ptr.is_null() {
        let _ = LocalFree(ret_opts_ptr.cast());
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    let mut off = 0usize;
    for (idx, (opt_id, data)) in returned.iter().enumerate() {
        *ret_opts_ptr.add(idx) = *opt_id;
        *opt_list_ptr.add(off) = data.len() as u8;
        off += 1;
        if !data.is_empty() {
            copy_nonoverlapping(data.as_ptr(), opt_list_ptr.add(off), data.len());
            off += data.len();
        }
    }

    write_unaligned(pdw_number_of_returned_options, returned.len() as DWORD);
    write_unaligned(pp_returned_options, ret_opts_ptr);
    write_unaligned(pdw_option_list_size, off as DWORD);
    write_unaligned(pp_option_list, opt_list_ptr);
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Unit tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::{
        enumerate_host_adapters, DhcpCapiParams, DhcpCapiParamsArray, DhcpDeRegisterParamChange,
        DhcpNotifyConfigChange, DhcpRegisterParamChange, DHCPCAPI_REGISTER_HANDLE_EVENT,
        OPTION_DEFAULT_TTL, OPTION_HOST_NAME, OPTION_MTU, OPTION_SUBNET_MASK,
    };
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW};
    use crate::kernel32::threads::{CloseHandle, ResetEvent};
    use crate::kernel32::threads::{SetEvent, WaitForSingleObject};
    use crate::types::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::ptr::read_unaligned;

    fn pick_ipv4_adapter() -> super::super::HostAdapterInfo {
        let adapters = enumerate_host_adapters();
        adapters
            .into_iter()
            .find(|a| a.ipv4_addr.is_some())
            .expect("expected at least one IPv4 interface")
    }

    #[test]
    fn open_global_event_creates_and_shares_manual_reset_event() {
        unsafe {
            let h1 = DhcpOpenGlobalEvent();
            assert!(!h1.is_null());
            let h2 = DhcpOpenGlobalEvent();
            assert!(!h2.is_null());

            let name_w = to_wide_z(GLOBAL_EVENT_NAME);
            let h3 = OpenEventW(GLOBAL_EVENT_ACCESS, FALSE, name_w.as_ptr());
            assert!(!h3.is_null());

            assert_eq!(ResetEvent(h1), TRUE);
            assert_eq!(WaitForSingleObject(h2, 0), WAIT_TIMEOUT);
            assert_eq!(SetEvent(h1), TRUE);
            // Manual-reset: remains signaled across multiple waits until ResetEvent.
            assert_eq!(WaitForSingleObject(h2, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h3, 0), WAIT_OBJECT_0);
            assert_eq!(ResetEvent(h3), TRUE);
            assert_eq!(WaitForSingleObject(h1, 0), WAIT_TIMEOUT);

            assert_eq!(CloseHandle(h3), TRUE);
            assert_eq!(CloseHandle(h2), TRUE);
            assert_eq!(CloseHandle(h1), TRUE);
        }
    }

    #[test]
    fn register_and_deregister_options_validation_signaling_and_registry_merge() {
        unsafe {
            let adapter = pick_ipv4_adapter();
            let mut adapter_w = to_wide_z(&adapter.name);
            let opts: [u8; 3] = [
                OPTION_SUBNET_MASK as u8,
                OPTION_HOST_NAME as u8,
                OPTION_MTU as u8,
            ];

            // Negative validation checks.
            assert_eq!(
                DhcpRegisterOptions(adapter_w.as_mut_ptr(), opts.as_ptr(), 3, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpRegisterOptions(
                    adapter_w.as_mut_ptr(),
                    opts.as_ptr(),
                    3,
                    0x1000usize as *mut HANDLE,
                ),
                ERROR_INVALID_PARAMETER
            );

            let mut ev: HANDLE = 0x1234usize as HANDLE;
            assert_eq!(
                DhcpRegisterOptions(adapter_w.as_mut_ptr(), opts.as_ptr(), 0, &mut ev),
                ERROR_INVALID_PARAMETER
            );
            assert!(ev.is_null(), "event_handle must be zeroed on error");

            ev = 0x1234usize as HANDLE;
            assert_eq!(
                DhcpRegisterOptions(adapter_w.as_mut_ptr(), opts.as_ptr(), 256, &mut ev),
                ERROR_INVALID_PARAMETER
            );
            assert!(ev.is_null());

            ev = 0x1234usize as HANDLE;
            assert_eq!(
                DhcpRegisterOptions(adapter_w.as_mut_ptr(), null_mut(), 2, &mut ev),
                ERROR_INVALID_PARAMETER
            );
            assert!(ev.is_null());

            ev = 0x1234usize as HANDLE;
            assert_eq!(
                DhcpRegisterOptions(adapter_w.as_mut_ptr(), 0x1000usize as *const u8, 2, &mut ev),
                ERROR_INVALID_PARAMETER
            );
            assert!(ev.is_null());

            ev = 0x1234usize as HANDLE;
            assert_eq!(
                DhcpRegisterOptions(null_mut(), opts.as_ptr(), 2, &mut ev),
                ERROR_INVALID_PARAMETER
            );
            assert!(ev.is_null());

            let mut bad_adapter_w = to_wide_z("nonexistent_retail_if99");
            ev = 0x1234usize as HANDLE;
            assert_eq!(
                DhcpRegisterOptions(bad_adapter_w.as_mut_ptr(), opts.as_ptr(), 2, &mut ev),
                ERROR_FILE_NOT_FOUND
            );
            assert!(ev.is_null());

            assert_eq!(DhcpDeRegisterOptions(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                DhcpDeRegisterOptions(0x5555usize as HANDLE),
                ERROR_INVALID_PARAMETER
            );

            // Positive registration with unaligned HANDLE slot + DhcpNotifyConfigChange signaling.
            let mut handle_slab = [0xAAu8; size_of::<HANDLE>() + 2];
            let unaligned_handle = handle_slab.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                DhcpRegisterOptions(
                    adapter_w.as_mut_ptr(),
                    opts.as_ptr(),
                    opts.len() as DWORD,
                    unaligned_handle
                ),
                ERROR_SUCCESS
            );
            assert_eq!(handle_slab[0], 0xAA);
            assert_eq!(handle_slab[handle_slab.len() - 1], 0xAA);
            let reg_ev = read_unaligned(unaligned_handle);
            assert!(!reg_ev.is_null());
            assert_eq!(WaitForSingleObject(reg_ev, 0), WAIT_TIMEOUT);

            assert_eq!(
                DhcpNotifyConfigChange(null_mut(), adapter_w.as_ptr(), FALSE, 0, 0, 0, 1),
                ERROR_SUCCESS
            );
            assert_eq!(WaitForSingleObject(reg_ev, 0), WAIT_OBJECT_0);
            assert_eq!(DhcpDeRegisterOptions(reg_ev), ERROR_SUCCESS);
            assert_eq!(DhcpDeRegisterOptions(reg_ev), ERROR_INVALID_PARAMETER);

            // Cross-compatibility with DhcpRegisterParamChange / DhcpDeRegisterParamChange.
            let mut p_ev: HANDLE = null_mut();
            let mut param = DhcpCapiParams {
                flags: 0,
                option_id: OPTION_MTU,
                is_vendor: FALSE,
                data: null_mut(),
                n_bytes_data: 0,
            };
            let arr = DhcpCapiParamsArray {
                n_params: 1,
                params: &mut param,
            };
            assert_eq!(
                DhcpRegisterParamChange(
                    DHCPCAPI_REGISTER_HANDLE_EVENT,
                    null_mut(),
                    adapter_w.as_ptr(),
                    null_mut(),
                    &arr,
                    &mut p_ev,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(DhcpDeRegisterOptions(p_ev), ERROR_SUCCESS);

            let mut r_ev: HANDLE = null_mut();
            assert_eq!(
                DhcpRegisterOptions(adapter_w.as_mut_ptr(), opts.as_ptr(), 1, &mut r_ev),
                ERROR_SUCCESS
            );
            assert_eq!(
                DhcpDeRegisterParamChange(0, null_mut(), r_ev),
                ERROR_SUCCESS
            );

            // Guest registry merge & 256-byte cap verification under Tcpip\Parameters\Interfaces\<guid>.
            let mut guid_w = to_wide_z(&adapter.guid_str);
            let subkey = format!("{TCPIP_INTERFACES_ROOT}\\{}", adapter.guid_str);
            let subkey_w = to_wide_z(&subkey);
            let val_w = to_wide_z(REG_VAL_DHCP_REQUEST_OPTIONS);
            let mut hk: HANDLE = null_mut();
            let mut disp: DWORD = 0;
            let create_rc = RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                subkey_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_READ_WRITE_DHCP,
                null_mut(),
                &mut hk,
                &mut disp,
            );
            assert_eq!(create_rc, ERROR_SUCCESS);
            let initial = [1u8, 6u8];
            assert_eq!(
                RegSetValueExW(
                    hk,
                    val_w.as_ptr(),
                    0,
                    REG_BINARY,
                    initial.as_ptr(),
                    initial.len() as DWORD,
                ),
                ERROR_SUCCESS
            );

            let merge_opts = [6u8, 12u8, 26u8, 12u8];
            let mut m_ev: HANDLE = null_mut();
            assert_eq!(
                DhcpRegisterOptions(
                    guid_w.as_mut_ptr(),
                    merge_opts.as_ptr(),
                    merge_opts.len() as DWORD,
                    &mut m_ev,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(DhcpDeRegisterOptions(m_ev), ERROR_SUCCESS);

            let mut out_ty: DWORD = 0;
            let mut out_buf = [0u8; 16];
            let mut out_len: DWORD = out_buf.len() as DWORD;
            assert_eq!(
                RegQueryValueExW(
                    hk,
                    val_w.as_ptr(),
                    null_mut(),
                    &mut out_ty,
                    out_buf.as_mut_ptr(),
                    &mut out_len,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(out_ty, REG_BINARY);
            assert_eq!(&out_buf[..out_len as usize], &[1u8, 6u8, 12u8, 26u8]);

            // Existing 256-byte value is rejected with ERROR_INVALID_PARAMETER (0x1800090de).
            let full_256: Vec<u8> = (0u8..=255u8).collect();
            assert_eq!(
                RegSetValueExW(
                    hk,
                    val_w.as_ptr(),
                    0,
                    REG_BINARY,
                    full_256.as_ptr(),
                    full_256.len() as DWORD,
                ),
                ERROR_SUCCESS
            );
            let mut overflow_ev: HANDLE = 0x9999usize as HANDLE;
            let extra_opt = [15u8];
            assert_eq!(
                DhcpRegisterOptions(guid_w.as_mut_ptr(), extra_opt.as_ptr(), 1, &mut overflow_ev),
                ERROR_INVALID_PARAMETER
            );
            assert!(overflow_ev.is_null());

            // Existing 255 bytes (missing 0 and 255) + 2 new unique bytes overflows >= 256 mid-merge.
            let mut existing_255_dup: Vec<u8> = (1u8..255u8).collect();
            existing_255_dup.push(1u8); // length 255, neither 0 nor 255 present
            assert_eq!(existing_255_dup.len(), 255);
            assert_eq!(
                RegSetValueExW(
                    hk,
                    val_w.as_ptr(),
                    0,
                    REG_BINARY,
                    existing_255_dup.as_ptr(),
                    existing_255_dup.len() as DWORD,
                ),
                ERROR_SUCCESS
            );
            let two_missing = [0u8, 255u8];
            let mut mid_ov_ev: HANDLE = 0x7777usize as HANDLE;
            assert_eq!(
                DhcpRegisterOptions(guid_w.as_mut_ptr(), two_missing.as_ptr(), 2, &mut mid_ov_ev),
                ERROR_INVALID_PARAMETER
            );
            assert!(mid_ov_ev.is_null());

            // Adding only 1 missing byte reaches 256 and succeeds.
            let one_missing = [255u8];
            let mut cap_ev: HANDLE = null_mut();
            assert_eq!(
                DhcpRegisterOptions(guid_w.as_mut_ptr(), one_missing.as_ptr(), 1, &mut cap_ev),
                ERROR_SUCCESS
            );
            assert_eq!(DhcpDeRegisterOptions(cap_ev), ERROR_SUCCESS);

            assert_eq!(RegCloseKey(hk), ERROR_SUCCESS);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr());
        }
    }

    #[test]
    fn request_options_positive_framing_and_negative_bounds() {
        unsafe {
            let adapter = pick_ipv4_adapter();
            let mut adapter_w = to_wide_z(&adapter.name);
            let req: [u8; 6] = [
                OPTION_SUBNET_MASK as u8,
                OPTION_HOST_NAME as u8,
                OPTION_DEFAULT_TTL as u8,
                OPTION_MTU as u8,
                OPTION_MTU as u8, // duplicate
                250,              // unbacked option ID
            ];

            let mut opt_list: *mut u8 = 0x1111usize as *mut u8;
            let mut opt_list_sz: DWORD = 0x2222;
            let mut ret_opts: *mut u8 = 0x3333usize as *mut u8;
            let mut ret_count: DWORD = 0x4444;

            // Negative checks.
            assert_eq!(
                DhcpRequestOptions(
                    null_mut(),
                    req.as_ptr(),
                    4,
                    &mut opt_list,
                    &mut opt_list_sz,
                    &mut ret_opts,
                    &mut ret_count,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpRequestOptions(
                    adapter_w.as_mut_ptr(),
                    req.as_ptr(),
                    0,
                    &mut opt_list,
                    &mut opt_list_sz,
                    &mut ret_opts,
                    &mut ret_count,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpRequestOptions(
                    adapter_w.as_mut_ptr(),
                    req.as_ptr(),
                    4,
                    null_mut(),
                    &mut opt_list_sz,
                    &mut ret_opts,
                    &mut ret_count,
                ),
                ERROR_INVALID_PARAMETER
            );
            // Retail 0x18000ba31: >= 255 options -> ERROR_NO_SYSTEM_RESOURCES (1450).
            let big_req = [1u8; 255];
            assert_eq!(
                DhcpRequestOptions(
                    adapter_w.as_mut_ptr(),
                    big_req.as_ptr(),
                    255,
                    &mut opt_list,
                    &mut opt_list_sz,
                    &mut ret_opts,
                    &mut ret_count,
                ),
                ERROR_NO_SYSTEM_RESOURCES
            );

            // Unknown adapter returns ERROR_FILE_NOT_FOUND after zeroing outputs.
            let mut bad_w = to_wide_z("nonexistent_req_if77");
            assert_eq!(
                DhcpRequestOptions(
                    bad_w.as_mut_ptr(),
                    req.as_ptr(),
                    4,
                    &mut opt_list,
                    &mut opt_list_sz,
                    &mut ret_opts,
                    &mut ret_count,
                ),
                ERROR_FILE_NOT_FOUND
            );
            assert!(opt_list.is_null());
            assert_eq!(opt_list_sz, 0);
            assert!(ret_opts.is_null());
            assert_eq!(ret_count, 0);

            // Positive query with unaligned output pointers.
            let mut list_slab = [0xCCu8; size_of::<*mut u8>() + 2];
            let mut sz_slab = [0xDDu8; size_of::<DWORD>() + 2];
            let mut ret_slab = [0xEEu8; size_of::<*mut u8>() + 2];
            let mut cnt_slab = [0xFFu8; size_of::<DWORD>() + 2];

            let p_list = list_slab.as_mut_ptr().add(1).cast::<*mut u8>();
            let p_sz = sz_slab.as_mut_ptr().add(1).cast::<DWORD>();
            let p_ret = ret_slab.as_mut_ptr().add(1).cast::<*mut u8>();
            let p_cnt = cnt_slab.as_mut_ptr().add(1).cast::<DWORD>();

            assert_eq!(
                DhcpRequestOptions(
                    adapter_w.as_mut_ptr(),
                    req.as_ptr(),
                    req.len() as DWORD,
                    p_list,
                    p_sz,
                    p_ret,
                    p_cnt,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(list_slab[0], 0xCC);
            assert_eq!(sz_slab[0], 0xDD);
            assert_eq!(ret_slab[0], 0xEE);
            assert_eq!(cnt_slab[0], 0xFF);

            let out_list = read_unaligned(p_list);
            let out_sz = read_unaligned(p_sz) as usize;
            let out_ret = read_unaligned(p_ret);
            let out_cnt = read_unaligned(p_cnt) as usize;
            assert!(!out_list.is_null());
            assert!(!out_ret.is_null());
            assert_eq!(out_cnt, 4);

            let returned_ids = std::slice::from_raw_parts(out_ret, out_cnt);
            assert_eq!(
                returned_ids,
                &[
                    OPTION_SUBNET_MASK as u8,
                    OPTION_HOST_NAME as u8,
                    OPTION_DEFAULT_TTL as u8,
                    OPTION_MTU as u8,
                ]
            );

            let packed = std::slice::from_raw_parts(out_list, out_sz);
            let mut pos = 0usize;
            for &id in returned_ids {
                assert!(pos < packed.len());
                let len = packed[pos] as usize;
                pos += 1;
                assert!(pos + len <= packed.len());
                let expected = resolve_dhcp_option(&adapter, id as DWORD).unwrap();
                assert_eq!(
                    &packed[pos..pos + len],
                    &expected[..expected.len().min(255)]
                );
                pos += len;
            }
            assert_eq!(pos, out_sz);

            assert!(LocalFree(out_list.cast()).is_null());
            assert!(LocalFree(out_ret.cast()).is_null());

            // Querying only an unbacked option returns 0 entries cleanly.
            let absent_only = [250u8];
            assert_eq!(
                DhcpRequestOptions(
                    adapter_w.as_mut_ptr(),
                    absent_only.as_ptr(),
                    1,
                    &mut opt_list,
                    &mut opt_list_sz,
                    &mut ret_opts,
                    &mut ret_count,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ret_count, 0);
            assert_eq!(opt_list_sz, 0);
            assert!(!opt_list.is_null());
            assert!(!ret_opts.is_null());
            assert!(LocalFree(opt_list.cast()).is_null());
            assert!(LocalFree(ret_opts.cast()).is_null());
        }
    }
}
