//! Additional guest-local SCM entry points with corroborated Win64 ABIs:
//! - `NotifyServiceStatusChange` (un-suffixed sechost export matching `NotifyServiceStatusChangeW`)
//! - `WaitServiceState` (Windows 8+ `winsvc.h` / Microsoft Learn)
//! - `I_QueryTagInformation` (`subprocesstag.h` / System Informer `phnt` & ReactOS)
//!
//! All state stays strictly within the runtime's in-memory guest service table;
//! no host SCM, RPC, or external process inspection is performed.

use super::{
    err, guest_io as io, handles, is_local_machine, service_notify, service_query, services,
    ServiceEntry, ServiceHandleObj, ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_NOT_FOUND, SERVICE_STOPPED,
};
use crate::kernel32::memory::LocalAlloc;
use crate::strings::to_wide_z;
use crate::types::err::{ERROR_NOT_ENOUGH_MEMORY, ERROR_TIMEOUT};
use crate::types::{HANDLE, INFINITE, LPCWSTR};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SERVICE_QUERY_STATUS: u32 = 0x0004;
const SERVICE_STATE_MASK: u32 = 0x007f;
const ERROR_CANCELLED: u32 = 1223;
const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
const WAIT_POLL_SLICE: Duration = Duration::from_millis(1);

// TAG_INFO_LEVEL (subprocesstag.h)
const TAG_INFO_LEVEL_NAME_FROM_TAG: u32 = 1;
const TAG_INFO_LEVEL_NAMES_REFERENCING_MODULE: u32 = 2;
const TAG_INFO_LEVEL_NAME_TAG_MAPPING: u32 = 3;

// TAG_TYPE (subprocesstag.h)
const TAG_TYPE_SERVICE: u32 = 1;

// Win64 structure sizes (subprocesstag.h)
const NAME_FROM_TAG_SIZE: usize = 24;
const NAMES_REFERENCING_MODULE_SIZE: usize = 32;
const NAME_TAG_MAPPING_SIZE: usize = 16;
const MAPPING_OUT_HEADER_SIZE: usize = 16;
const MAPPING_ELEMENT_SIZE: usize = 24;

#[inline]
fn state_bit(state: u32) -> u32 {
    if (1..=7).contains(&state) {
        1u32 << (state - 1)
    } else {
        0
    }
}

fn is_live_service(entry: &Arc<ServiceEntry>) -> bool {
    let table = services().lock().unwrap();
    table
        .get(&entry.name.to_ascii_lowercase())
        .is_some_and(|live| Arc::ptr_eq(live, entry))
}

struct ActiveServiceTag {
    tag: u32,
    name: String,
    binary_path: String,
    load_group: String,
}

fn active_service_tags() -> Vec<ActiveServiceTag> {
    let entries: Vec<Arc<ServiceEntry>> = {
        let table = services().lock().unwrap();
        table.values().cloned().collect()
    };
    let mut out = Vec::new();
    for entry in entries {
        let state = entry.status.lock().unwrap().dwCurrentState;
        if state == SERVICE_STOPPED {
            continue;
        }
        let cfg = entry.config.lock().unwrap();
        out.push(ActiveServiceTag {
            tag: entry.sequence,
            name: entry.name.clone(),
            binary_path: cfg.binary_path.clone(),
            load_group: cfg.load_group.clone(),
        });
    }
    out.sort_by_key(|item| item.tag);
    out
}

fn extract_image_path(binary_path: &str) -> &str {
    let trimmed = binary_path.trim_start();
    if let Some(rest) = trimmed.strip_prefix('"') {
        match rest.find('"') {
            Some(end) => &rest[..end],
            None => rest,
        }
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    }
}

fn normalize_slashes(s: &str) -> String {
    s.trim().trim_matches('"').replace('/', "\\")
}

fn module_matches(binary_path: &str, query: &str) -> bool {
    let image = normalize_slashes(extract_image_path(binary_path));
    let needle = normalize_slashes(query);
    if image.is_empty() || needle.is_empty() {
        return false;
    }
    if image.eq_ignore_ascii_case(&needle) {
        return true;
    }
    if !needle.contains('\\') {
        let base = image.rsplit('\\').next().unwrap_or(&image);
        return base.eq_ignore_ascii_case(&needle);
    }
    false
}

unsafe fn alloc_wide_units(units: &[u16]) -> Result<*mut u16, u32> {
    let bytes = units.len().checked_mul(2).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let raw = LocalAlloc(0, bytes);
    if raw.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let dst = raw.cast::<u16>();
    for (i, &unit) in units.iter().enumerate() {
        dst.add(i).write_unaligned(unit);
    }
    Ok(dst)
}

unsafe fn query_name_from_tag(tag_info: *mut u8) -> Result<(), u32> {
    io::check(tag_info as usize, NAME_FROM_TAG_SIZE, true)?;
    let input = io::read::<8>(tag_info)?;
    let pid = u32::from_le_bytes(input[0..4].try_into().unwrap());
    let tag = u32::from_le_bytes(input[4..8].try_into().unwrap());
    if pid == 0 || tag == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    io::write(tag_info.add(8), &[0u8; 16])?;
    if pid != std::process::id() {
        return Err(ERROR_NOT_FOUND);
    }
    let Some(found) = active_service_tags().into_iter().find(|s| s.tag == tag) else {
        return Err(ERROR_NOT_FOUND);
    };
    let units = to_wide_z(&found.name);
    let name_ptr = alloc_wide_units(&units)?;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&TAG_TYPE_SERVICE.to_le_bytes());
    out[8..16].copy_from_slice(&(name_ptr as usize).to_le_bytes());
    if let Err(code) = io::write(tag_info.add(8), &out) {
        crate::kernel32::memory::LocalFree(name_ptr.cast());
        return Err(code);
    }
    Ok(())
}

unsafe fn query_names_referencing_module(tag_info: *mut u8) -> Result<(), u32> {
    io::check(tag_info as usize, NAMES_REFERENCING_MODULE_SIZE, true)?;
    let input = io::read::<16>(tag_info)?;
    let pid = u32::from_le_bytes(input[0..4].try_into().unwrap());
    let module_ptr = usize::from_le_bytes(input[8..16].try_into().unwrap()) as *const u8;
    if pid == 0 || module_ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let module_name = io::name(module_ptr, true, 1024)?;
    if module_name.trim().is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    io::write(tag_info.add(16), &[0u8; 16])?;
    if pid != std::process::id() {
        return Err(ERROR_NOT_FOUND);
    }
    let matched: Vec<ActiveServiceTag> = active_service_tags()
        .into_iter()
        .filter(|s| module_matches(&s.binary_path, &module_name))
        .collect();
    if matched.is_empty() {
        return Err(ERROR_NOT_FOUND);
    }
    let mut multi_sz = Vec::new();
    for svc in &matched {
        multi_sz.extend_from_slice(&to_wide_z(&svc.name));
    }
    multi_sz.push(0);
    let names_ptr = alloc_wide_units(&multi_sz)?;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&TAG_TYPE_SERVICE.to_le_bytes());
    out[8..16].copy_from_slice(&(names_ptr as usize).to_le_bytes());
    if let Err(code) = io::write(tag_info.add(16), &out) {
        crate::kernel32::memory::LocalFree(names_ptr.cast());
        return Err(code);
    }
    Ok(())
}

unsafe fn query_name_tag_mapping(tag_info: *mut u8) -> Result<(), u32> {
    io::check(tag_info as usize, NAME_TAG_MAPPING_SIZE, true)?;
    let input = io::read::<4>(tag_info)?;
    let pid = u32::from_le_bytes(input);
    if pid == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    io::write(tag_info.add(8), &[0u8; 8])?;
    if pid != std::process::id() {
        return Err(ERROR_NOT_FOUND);
    }
    let active = active_service_tags();
    if active.is_empty() {
        return Err(ERROR_NOT_FOUND);
    }

    let encoded: Vec<(u32, Vec<u16>, Option<Vec<u16>>)> = active
        .into_iter()
        .map(|svc| {
            let name = to_wide_z(&svc.name);
            let group = if svc.load_group.is_empty() {
                None
            } else {
                Some(to_wide_z(&svc.load_group))
            };
            (svc.tag, name, group)
        })
        .collect();

    let count = encoded.len();
    let elems_bytes = count
        .checked_mul(MAPPING_ELEMENT_SIZE)
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let strings_offset = MAPPING_OUT_HEADER_SIZE
        .checked_add(elems_bytes)
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let mut total_units = 0usize;
    for (_, name, group) in &encoded {
        total_units = total_units
            .checked_add(name.len())
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if let Some(g) = group {
            total_units = total_units
                .checked_add(g.len())
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        }
    }
    let string_bytes = total_units
        .checked_mul(2)
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let total_bytes = strings_offset
        .checked_add(string_bytes)
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;

    let raw = LocalAlloc(0, total_bytes);
    if raw.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let base = raw.cast::<u8>();
    // Header: TAG_INFO_NAME_TAG_MAPPING_OUT_PARAMS { DWORD cElements; PTAG_INFO_NAME_TAG_MAPPING_ELEMENT pNameTagMappingElements; }
    base.cast::<u32>().write_unaligned(count as u32);
    base.add(4).cast::<u32>().write_unaligned(0);
    let elems_base = base.add(MAPPING_OUT_HEADER_SIZE);
    base.add(8)
        .cast::<usize>()
        .write_unaligned(elems_base as usize);

    let mut str_cursor = base.add(strings_offset);
    for (i, (tag, name, group)) in encoded.iter().enumerate() {
        let name_ptr = str_cursor as usize;
        let name_dst = str_cursor.cast::<u16>();
        for (j, &u) in name.iter().enumerate() {
            name_dst.add(j).write_unaligned(u);
        }
        str_cursor = str_cursor.add(name.len() * 2);

        let group_ptr = if let Some(g) = group {
            let gp = str_cursor as usize;
            let group_dst = str_cursor.cast::<u16>();
            for (j, &u) in g.iter().enumerate() {
                group_dst.add(j).write_unaligned(u);
            }
            str_cursor = str_cursor.add(g.len() * 2);
            gp
        } else {
            0usize
        };

        let elem = elems_base.add(i * MAPPING_ELEMENT_SIZE);
        elem.cast::<u32>().write_unaligned(TAG_TYPE_SERVICE);
        elem.add(4).cast::<u32>().write_unaligned(*tag);
        elem.add(8).cast::<usize>().write_unaligned(name_ptr);
        elem.add(16).cast::<usize>().write_unaligned(group_ptr);
    }

    if let Err(code) = io::write(tag_info.add(8), &(base as usize).to_le_bytes()) {
        crate::kernel32::memory::LocalFree(raw);
        return Err(code);
    }
    Ok(())
}

/// Un-suffixed `sechost.dll!NotifyServiceStatusChange` export.
/// Shares the exact `SERVICE_NOTIFY_1`/`SERVICE_NOTIFY_2` ABI with `NotifyServiceStatusChangeW`.
pub unsafe extern "win64" fn NotifyServiceStatusChange(
    handle: HANDLE,
    mask: u32,
    buffer: *mut u8,
) -> u32 {
    super::NotifyServiceStatusChangeW(handle, mask, buffer)
}

/// `winsvc.h` / `sechost.dll!WaitServiceState` (Windows 8+):
/// Blocks until the target guest service enters one of the states in `dw_notify`
/// (`SERVICE_NOTIFY_*` bitmask), returning the reached `SERVICE_*` state value (`1..=7`),
/// or `0` with `LastError` set (`ERROR_TIMEOUT`, `ERROR_CANCELLED`,
/// `ERROR_SERVICE_MARKED_FOR_DELETE`, `ERROR_INVALID_HANDLE`, `ERROR_ACCESS_DENIED`,
/// `ERROR_INVALID_PARAMETER`).
pub unsafe extern "win64" fn WaitServiceState(
    h_service: HANDLE,
    dw_notify: u32,
    dw_timeout: u32,
    h_cancel_event: HANDLE,
) -> u32 {
    let Some(svc) = handles::get_as::<ServiceHandleObj>(h_service) else {
        return err(ERROR_INVALID_HANDLE, 0);
    };
    if !service_query::may_read(svc.access, SERVICE_QUERY_STATUS) {
        return err(ERROR_ACCESS_DENIED, 0);
    }
    if dw_notify == 0 || (dw_notify & !SERVICE_STATE_MASK) != 0 {
        return err(ERROR_INVALID_PARAMETER, 0);
    }
    let cancel = if h_cancel_event.is_null() {
        None
    } else {
        let Some(ev) = handles::get_as::<handles::Event>(h_cancel_event) else {
            return err(ERROR_INVALID_HANDLE, 0);
        };
        Some(ev)
    };
    if !is_live_service(&svc.entry) {
        return err(service_notify::ERROR_SERVICE_MARKED_FOR_DELETE, 0);
    }
    let cur_state = svc.entry.status.lock().unwrap().dwCurrentState;
    let bit = state_bit(cur_state);
    if bit != 0 && (dw_notify & bit) != 0 {
        return cur_state;
    }
    if let Some(ref ev) = cancel {
        if matches!(
            ev.wait_single_fast(Some(Duration::ZERO)),
            handles::WaitResult::Object(_)
        ) {
            return err(ERROR_CANCELLED, 0);
        }
    }
    if dw_timeout == 0 {
        return err(ERROR_TIMEOUT, 0);
    }
    let deadline = if dw_timeout == INFINITE {
        None
    } else {
        Some(Instant::now() + Duration::from_millis(dw_timeout as u64))
    };
    loop {
        if !is_live_service(&svc.entry) {
            return err(service_notify::ERROR_SERVICE_MARKED_FOR_DELETE, 0);
        }
        let state = svc.entry.status.lock().unwrap().dwCurrentState;
        let state_mask = state_bit(state);
        if state_mask != 0 && (dw_notify & state_mask) != 0 {
            return state;
        }
        let slice = match deadline {
            Some(end) => {
                let Some(rem) = end.checked_duration_since(Instant::now()) else {
                    return err(ERROR_TIMEOUT, 0);
                };
                if rem.is_zero() {
                    return err(ERROR_TIMEOUT, 0);
                }
                rem.min(WAIT_POLL_SLICE)
            }
            None => WAIT_POLL_SLICE,
        };
        if let Some(ref ev) = cancel {
            match ev.wait_single_fast(Some(slice)) {
                handles::WaitResult::Object(_) => return err(ERROR_CANCELLED, 0),
                handles::WaitResult::Timeout => {}
                handles::WaitResult::Failed(code) => return err(code, 0),
                _ => {}
            }
        } else {
            std::thread::sleep(slice);
        }
    }
}

/// `subprocesstag.h` / `sechost.dll!I_QueryTagInformation`:
/// Resolves active guest-service tags (`eTagInfoLevelNameFromTag`,
/// `eTagInfoLevelNamesReferencingModule`, `eTagInfoLevelNameTagMapping`)
/// against the runtime's local guest service table, returning `LocalAlloc`-owned
/// outputs freed with `LocalFree`.
pub unsafe extern "win64" fn I_QueryTagInformation(
    machine_name: LPCWSTR,
    info_level: u32,
    tag_info: *mut u8,
) -> u32 {
    if !machine_name.is_null() {
        let name = match io::name(machine_name.cast(), true, 257) {
            Ok(n) => n,
            Err(code) => return code,
        };
        if !is_local_machine(Some(&name)) {
            return RPC_S_SERVER_UNAVAILABLE;
        }
    }
    if tag_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let result = match info_level {
        TAG_INFO_LEVEL_NAME_FROM_TAG => query_name_from_tag(tag_info),
        TAG_INFO_LEVEL_NAMES_REFERENCING_MODULE => query_names_referencing_module(tag_info),
        TAG_INFO_LEVEL_NAME_TAG_MAPPING => query_name_tag_mapping(tag_info),
        _ => Err(ERROR_INVALID_PARAMETER),
    };
    io::status(result)
}

#[cfg(test)]
mod tests {
    use super::super::{
        CloseServiceHandle, CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW,
        RegisterServiceCtrlHandlerW, SetServiceStatus, ERROR_SUCCESS, SERVICE_STATUS, SERVICE_WIN32_OWN_PROCESS,
    };
    use super::*;
    use crate::kernel32::memory::LocalFree;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent};
    use crate::kernel32::time::SleepEx;
    use crate::strings::from_wide;
    use crate::teb::last_error;
    use crate::types::err::ERROR_NOT_SUPPORTED;
    use crate::types::{FALSE, TRUE, WAIT_IO_COMPLETION};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    const SERVICE_RUNNING: u32 = 4;
    const SERVICE_PAUSED: u32 = 7;
    const SERVICE_NOTIFY_STOPPED: u32 = 0x01;
    const SERVICE_NOTIFY_RUNNING: u32 = 0x08;
    const SERVICE_NOTIFY_PAUSED: u32 = 0x40;
    const SERVICE_NOTIFY_CREATED: u32 = 0x80;
    const SC_MANAGER_ALL_ACCESS: u32 = 0xF003F;
    const SERVICE_ALL_ACCESS: u32 = 0xF01FF;

    unsafe extern "win64" fn dummy_handler(_ctrl: u32) {}

    struct SvcGuard {
        scm: HANDLE,
        svc: HANDLE,
        status: HANDLE,
        name: String,
    }

    impl SvcGuard {
        unsafe fn new(binary_path: &str, load_group: &str, access: u32) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(1);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let name = format!("SvcMoreTest_{}_{}", std::process::id(), id);
            let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
            assert!(!scm.is_null());
            let wn = to_wide_z(&name);
            let wb = to_wide_z(binary_path);
            let wg = if load_group.is_empty() {
                None
            } else {
                Some(to_wide_z(load_group))
            };
            let created = CreateServiceW(
                scm,
                wn.as_ptr(),
                wn.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                3,
                1,
                wb.as_ptr(),
                wg.as_ref().map_or(null(), |v| v.as_ptr()),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!created.is_null());
            let svc = if access == SERVICE_ALL_ACCESS {
                created
            } else {
                let reopened = OpenServiceW(scm, wn.as_ptr(), access);
                assert!(!reopened.is_null());
                CloseServiceHandle(created);
                reopened
            };
            let status = RegisterServiceCtrlHandlerW(
                wn.as_ptr(),
                dummy_handler as *const () as *const c_void,
            );
            assert!(!status.is_null());
            Self {
                scm,
                svc,
                status,
                name,
            }
        }

        unsafe fn set_state(&self, state: u32) {
            let st = SERVICE_STATUS {
                dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                dwCurrentState: state,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(self.status, &st), TRUE);
        }
    }

    impl Drop for SvcGuard {
        fn drop(&mut self) {
            unsafe {
                let wn = to_wide_z(&self.name);
                let del_h = OpenServiceW(self.scm, wn.as_ptr(), SERVICE_ALL_ACCESS);
                if !del_h.is_null() {
                    let _ = DeleteService(del_h);
                    CloseServiceHandle(del_h);
                }
                CloseServiceHandle(self.svc);
                CloseServiceHandle(self.scm);
                handles::close(self.status);
            }
        }
    }

    #[test]
    fn wait_service_state_immediate_transition_timeout_cancel_and_delete() {
        unsafe {
            let g = SvcGuard::new(r"C:\Windows\System32\svcmore.exe", "", SERVICE_ALL_ACCESS);

            // Immediate match when already stopped.
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_STOPPED, 0, null_mut()),
                SERVICE_STOPPED
            );

            // Immediate timeout when not in requested state and timeout == 0.
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_RUNNING, 0, null_mut()),
                0
            );
            assert_eq!(last_error(), ERROR_TIMEOUT);

            // Finite timeout expires cleanly.
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_RUNNING, 15, null_mut()),
                0
            );
            assert_eq!(last_error(), ERROR_TIMEOUT);

            // Transition from another thread wakes WaitServiceState and returns reached state.
            let status_raw = g.status as usize;
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                let st = SERVICE_STATUS {
                    dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                    dwCurrentState: SERVICE_RUNNING,
                    ..Default::default()
                };
                assert_eq!(SetServiceStatus(status_raw as HANDLE, &st), TRUE);
            });
            assert_eq!(
                WaitServiceState(
                    g.svc,
                    SERVICE_NOTIFY_RUNNING | SERVICE_NOTIFY_PAUSED,
                    2000,
                    null_mut()
                ),
                SERVICE_RUNNING
            );
            t.join().unwrap();

            // Pre-signaled cancel event aborts immediately.
            let ev_signaled = CreateEventW(null_mut(), TRUE, TRUE, null());
            assert!(!ev_signaled.is_null());
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_PAUSED, 2000, ev_signaled),
                0
            );
            assert_eq!(last_error(), ERROR_CANCELLED);
            CloseHandle(ev_signaled);

            // Asynchronous cancel event from another thread aborts wait.
            let ev_async = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev_async.is_null());
            let ev_raw = ev_async as usize;
            let tc = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                assert_eq!(SetEvent(ev_raw as HANDLE), TRUE);
            });
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_PAUSED, 2000, ev_async),
                0
            );
            assert_eq!(last_error(), ERROR_CANCELLED);
            tc.join().unwrap();
            CloseHandle(ev_async);

            // Deletion from another thread wakes wait with ERROR_SERVICE_MARKED_FOR_DELETE.
            let svc_raw = g.svc as usize;
            let td = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                assert_eq!(DeleteService(svc_raw as HANDLE), TRUE);
            });
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_PAUSED, 2000, null_mut()),
                0
            );
            assert_eq!(last_error(), service_notify::ERROR_SERVICE_MARKED_FOR_DELETE);
            td.join().unwrap();

            // Already-deleted service fails immediately.
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_RUNNING, 0, null_mut()),
                0
            );
            assert_eq!(last_error(), service_notify::ERROR_SERVICE_MARKED_FOR_DELETE);
        }
    }

    #[test]
    fn wait_service_state_negative_validation() {
        unsafe {
            let g_ro = SvcGuard::new(r"C:\Windows\System32\svcmore.exe", "", 0x0001); // SERVICE_QUERY_CONFIG only
            assert_eq!(
                WaitServiceState(null_mut(), SERVICE_NOTIFY_RUNNING, 0, null_mut()),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // SCM handle is rejected.
            assert_eq!(
                WaitServiceState(g_ro.scm, SERVICE_NOTIFY_RUNNING, 0, null_mut()),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Missing SERVICE_QUERY_STATUS access is rejected.
            assert_eq!(
                WaitServiceState(g_ro.svc, SERVICE_NOTIFY_RUNNING, 0, null_mut()),
                0
            );
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);

            let g = SvcGuard::new(r"C:\Windows\System32\svcmore.exe", "", SERVICE_ALL_ACCESS);
            // Zero or non-state notify mask rejected.
            assert_eq!(WaitServiceState(g.svc, 0, 0, null_mut()), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_CREATED, 0, null_mut()),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Invalid cancel handle (bogus or non-event handle) rejected.
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_RUNNING, 0, 0xdead_beefusize as HANDLE),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                WaitServiceState(g.svc, SERVICE_NOTIFY_RUNNING, 0, g.scm),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn notify_service_status_change_unsuffixed_positive_and_negative() {
        unsafe extern "win64" fn on_notify(buf: *mut u8) {
            let counter_ptr = buf.add(16).cast::<*const AtomicU32>().read_unaligned();
            (*counter_ptr).fetch_add(1, Ordering::SeqCst);
        }

        unsafe {
            let g = SvcGuard::new(r"C:\Windows\System32\svcmore.exe", "", SERVICE_ALL_ACCESS);
            let hits = AtomicU32::new(0);
            // Unaligned SERVICE_NOTIFY_2 buffer (+1 byte offset).
            let mut raw = [0u8; 96];
            let buf = raw.as_mut_ptr().add(1);
            buf.cast::<u32>().write_unaligned(2); // SERVICE_NOTIFY_STATUS_CHANGE_2
            buf.add(8)
                .cast::<usize>()
                .write_unaligned(on_notify as *const () as usize);
            buf.add(16)
                .cast::<*const AtomicU32>()
                .write_unaligned(&hits as *const AtomicU32);

            assert_eq!(
                NotifyServiceStatusChange(g.svc, SERVICE_NOTIFY_STOPPED | SERVICE_NOTIFY_RUNNING, buf),
                ERROR_SUCCESS
            );
            assert_eq!(SleepEx(500, TRUE), WAIT_IO_COMPLETION);
            assert_eq!(hits.load(Ordering::SeqCst), 1);
            assert_eq!(buf.add(24).cast::<u32>().read_unaligned(), ERROR_SUCCESS);
            assert_eq!(
                buf.add(64).cast::<u32>().read_unaligned(),
                SERVICE_NOTIFY_STOPPED
            );

            // Negative paths: invalid handle, SCM unsupported, null buffer, bad mask.
            assert_eq!(
                NotifyServiceStatusChange(null_mut(), SERVICE_NOTIFY_STOPPED, buf),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                NotifyServiceStatusChange(g.scm, SERVICE_NOTIFY_CREATED, buf),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                NotifyServiceStatusChange(g.svc, SERVICE_NOTIFY_STOPPED, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NotifyServiceStatusChange(g.svc, 0, buf),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn query_tag_information_all_levels_positive_and_negative() {
        unsafe {
            let pid = std::process::id();
            let mod_path = r#""C:\Windows\System32\svcmore_shared_unit.dll" -k unit"#;
            let g1 = SvcGuard::new(mod_path, "UnitGroupA", SERVICE_ALL_ACCESS);
            let g2 = SvcGuard::new(r"C:\Windows\System32\svcmore_other_unit.dll", "", SERVICE_ALL_ACCESS);
            g1.set_state(SERVICE_RUNNING);
            g2.set_state(SERVICE_PAUSED);

            // Level 3: eTagInfoLevelNameTagMapping (unaligned input struct +1 byte).
            let mut map_buf = [0u8; NAME_TAG_MAPPING_SIZE + 4];
            let map_ptr = map_buf.as_mut_ptr().add(1);
            map_ptr.cast::<u32>().write_unaligned(pid);
            let local_name = to_wide_z("localhost");
            assert_eq!(
                I_QueryTagInformation(
                    local_name.as_ptr(),
                    TAG_INFO_LEVEL_NAME_TAG_MAPPING,
                    map_ptr
                ),
                ERROR_SUCCESS
            );
            let out_params = map_ptr.add(8).cast::<*mut u8>().read_unaligned();
            assert!(!out_params.is_null());
            let count = out_params.cast::<u32>().read_unaligned() as usize;
            let elems = out_params.add(8).cast::<*const u8>().read_unaligned();
            assert!(count >= 2 && !elems.is_null());
            let mut tag1 = 0u32;
            let mut tag2 = 0u32;
            let mut saw_group1 = false;
            let mut saw_null_group2 = false;
            for i in 0..count {
                let e = elems.add(i * MAPPING_ELEMENT_SIZE);
                let etype = e.cast::<u32>().read_unaligned();
                let tag = e.add(4).cast::<u32>().read_unaligned();
                let name_p = e.add(8).cast::<*const u16>().read_unaligned();
                let group_p = e.add(16).cast::<*const u16>().read_unaligned();
                assert_eq!(etype, TAG_TYPE_SERVICE);
                assert!(!name_p.is_null());
                let nm = from_wide(name_p);
                if nm == g1.name {
                    tag1 = tag;
                    assert!(!group_p.is_null());
                    assert_eq!(from_wide(group_p), "UnitGroupA");
                    saw_group1 = true;
                } else if nm == g2.name {
                    tag2 = tag;
                    assert!(group_p.is_null());
                    saw_null_group2 = true;
                }
            }
            assert!(tag1 != 0 && tag2 != 0 && tag1 != tag2 && saw_group1 && saw_null_group2);
            assert!(LocalFree(out_params.cast()).is_null());

            // Level 1: eTagInfoLevelNameFromTag (unaligned +1 byte).
            let mut by_tag = [0u8; NAME_FROM_TAG_SIZE + 4];
            let by_tag_ptr = by_tag.as_mut_ptr().add(1);
            by_tag_ptr.cast::<u32>().write_unaligned(pid);
            by_tag_ptr.add(4).cast::<u32>().write_unaligned(tag1);
            assert_eq!(
                I_QueryTagInformation(null(), TAG_INFO_LEVEL_NAME_FROM_TAG, by_tag_ptr),
                ERROR_SUCCESS
            );
            assert_eq!(by_tag_ptr.add(8).cast::<u32>().read_unaligned(), TAG_TYPE_SERVICE);
            let resolved_name = by_tag_ptr.add(16).cast::<*mut u16>().read_unaligned();
            assert!(!resolved_name.is_null());
            assert_eq!(from_wide(resolved_name), g1.name);
            assert!(LocalFree(resolved_name.cast()).is_null());

            // Level 2: eTagInfoLevelNamesReferencingModule by basename.
            let wmod = to_wide_z("svcmore_shared_unit.dll");
            let mut by_mod = [0u8; NAMES_REFERENCING_MODULE_SIZE + 4];
            let by_mod_ptr = by_mod.as_mut_ptr().add(1);
            by_mod_ptr.cast::<u32>().write_unaligned(pid);
            by_mod_ptr
                .add(8)
                .cast::<usize>()
                .write_unaligned(wmod.as_ptr() as usize);
            assert_eq!(
                I_QueryTagInformation(
                    null(),
                    TAG_INFO_LEVEL_NAMES_REFERENCING_MODULE,
                    by_mod_ptr
                ),
                ERROR_SUCCESS
            );
            assert_eq!(by_mod_ptr.add(16).cast::<u32>().read_unaligned(), TAG_TYPE_SERVICE);
            let multi_ptr = by_mod_ptr.add(24).cast::<*mut u16>().read_unaligned();
            assert!(!multi_ptr.is_null());
            assert_eq!(from_wide(multi_ptr), g1.name);
            let after_first = multi_ptr.add(g1.name.encode_utf16().count() + 1);
            assert_eq!(after_first.read_unaligned(), 0);
            assert!(LocalFree(multi_ptr.cast()).is_null());

            // Stopping g1 hides it from tag queries.
            g1.set_state(SERVICE_STOPPED);
            assert_eq!(
                I_QueryTagInformation(null(), TAG_INFO_LEVEL_NAME_FROM_TAG, by_tag_ptr),
                ERROR_NOT_FOUND
            );
            assert!(by_tag_ptr.add(16).cast::<*mut u16>().read_unaligned().is_null());

            // Negative tests: remote machine, null struct, bad level, zero pid/tag, unknown pid/module.
            let remote = to_wide_z(r"\\REMOTE-NO-RPC");
            assert_eq!(
                I_QueryTagInformation(remote.as_ptr(), TAG_INFO_LEVEL_NAME_FROM_TAG, by_tag_ptr),
                RPC_S_SERVER_UNAVAILABLE
            );
            assert_eq!(
                I_QueryTagInformation(null(), TAG_INFO_LEVEL_NAME_FROM_TAG, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_QueryTagInformation(null(), 0, by_tag_ptr),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_QueryTagInformation(null(), 4, by_tag_ptr),
                ERROR_INVALID_PARAMETER
            );
            by_tag_ptr.cast::<u32>().write_unaligned(0);
            assert_eq!(
                I_QueryTagInformation(null(), TAG_INFO_LEVEL_NAME_FROM_TAG, by_tag_ptr),
                ERROR_INVALID_PARAMETER
            );
            by_tag_ptr.cast::<u32>().write_unaligned(pid);
            by_tag_ptr.add(4).cast::<u32>().write_unaligned(0);
            assert_eq!(
                I_QueryTagInformation(null(), TAG_INFO_LEVEL_NAME_FROM_TAG, by_tag_ptr),
                ERROR_INVALID_PARAMETER
            );
            by_tag_ptr.cast::<u32>().write_unaligned(0x7fff_fff0);
            by_tag_ptr.add(4).cast::<u32>().write_unaligned(tag2);
            assert_eq!(
                I_QueryTagInformation(null(), TAG_INFO_LEVEL_NAME_FROM_TAG, by_tag_ptr),
                ERROR_NOT_FOUND
            );
            let missing_mod = to_wide_z("does_not_exist_unit.dll");
            by_mod_ptr
                .add(8)
                .cast::<usize>()
                .write_unaligned(missing_mod.as_ptr() as usize);
            assert_eq!(
                I_QueryTagInformation(
                    null(),
                    TAG_INFO_LEVEL_NAMES_REFERENCING_MODULE,
                    by_mod_ptr
                ),
                ERROR_NOT_FOUND
            );
            map_ptr.cast::<u32>().write_unaligned(0);
            assert_eq!(
                I_QueryTagInformation(null(), TAG_INFO_LEVEL_NAME_TAG_MAPPING, map_ptr),
                ERROR_INVALID_PARAMETER
            );
        }
    }
}
