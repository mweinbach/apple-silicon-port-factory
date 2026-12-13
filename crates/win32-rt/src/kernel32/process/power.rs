//! Windows power requests scoped to guest execution-state queries.
//! Declarations from Wine 12.0-rc2 dlls/kernel32/powermgnt.c, Thomas
//! Sandford and Dimitrie O. Paun. Semantics from Microsoft Learn's
//! PowerCreateRequest, PowerSetRequest and PowerClearRequest.
//! No host power assertions are created and no host transition is run.

use crate::handles::{self, KObject};
use crate::kernel32::{file, guest};
use crate::thread::defer_lock;
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use std::sync::{Arc, Mutex};

struct Request {
    // Retain a private copy, never a guest string pointer.
    _reason: Vec<Vec<u16>>,
    counts: Mutex<[u32; 4]>,
}

// Count requests of each type independently. ExecutionRequired implies
// SystemRequired, so clearing one must not cancel the other.
static TOTAL: Mutex<[u64; 4]> = Mutex::new([0; 4]);

impl KObject for Request {
    fn type_name(&self) -> &'static str {
        "PowerRequest"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let counts = self.counts.get_mut().unwrap_or_else(|e| e.into_inner());
        let mut total = defer_lock(&TOTAL);
        for (v, &count) in total.iter_mut().zip(counts.iter()) {
            *v -= u64::from(count);
        }
    }
}

pub(super) fn execution_state() -> u32 {
    let counts = *defer_lock(&TOTAL);
    let mut state = 0;
    if counts[0] != 0 {
        state |= super::ES_DISPLAY_REQUIRED;
    }
    if counts[1] != 0 || counts[3] != 0 {
        state |= super::ES_SYSTEM_REQUIRED;
    }
    if counts[2] != 0 {
        state |= super::ES_AWAYMODE_REQUIRED;
    }
    state
}

unsafe fn reason(p: *const u8) -> Result<Vec<Vec<u16>>, u32> {
    if p.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let header = guest::read::<16>(p)?;
    let version = u32::from_le_bytes(header[0..4].try_into().unwrap());
    let flags = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let value = usize::from_le_bytes(header[8..].try_into().unwrap());
    if version != 0 || value == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    match flags {
        1 => Ok(vec![guest::wide(value as *const u16, 32768)?]),
        2 => {
            let tail = guest::read::<16>(p.wrapping_add(16))?;
            let id = u32::from_le_bytes(tail[..4].try_into().unwrap());
            let count = u32::from_le_bytes(tail[4..8].try_into().unwrap()) as usize;
            let strings = usize::from_le_bytes(tail[8..].try_into().unwrap()) as *const u8;
            if count > 99 || (count != 0 && strings.is_null()) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            if crate::try_loader()
                .and_then(|l| l.module_path(Some(value)))
                .is_none()
            {
                return Err(err::ERROR_MOD_NOT_FOUND);
            }
            let mut text = vec![0u16; 32768];
            let n = crate::user32::misc::LoadStringW(
                value as HANDLE,
                id,
                text.as_mut_ptr(),
                text.len() as i32,
            );
            if n <= 0 {
                return Err(1814);
            } // ERROR_RESOURCE_NAME_NOT_FOUND
            text.truncate(n as usize);
            let mut parts = vec![text];
            for i in 0..count {
                let item = guest::read::<8>(strings.wrapping_add(8 * i))?;
                parts.push(guest::wide(
                    usize::from_le_bytes(item) as *const u16,
                    32768,
                )?);
            }
            Ok(parts)
        }
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
}

pub unsafe extern "win64" fn PowerCreateRequest(context: *const u8) -> HANDLE {
    match reason(context) {
        Ok(_reason) => handles::insert(Arc::new(Request {
            _reason,
            counts: Mutex::new([0; 4]),
        })),
        Err(error) => {
            guest::fail(error);
            crate::types::INVALID_HANDLE_VALUE
        }
    }
}

fn change(h: HANDLE, kind: u32, set: bool) -> BOOL {
    let Some(request) = handles::get_as::<Request>(h) else {
        return guest::fail(err::ERROR_INVALID_HANDLE);
    };
    let mut counts = defer_lock(&request.counts);
    let Some(value) = counts.get_mut(kind as usize) else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };
    let mut total = defer_lock(&TOTAL);
    if set {
        let Some(next) = value.checked_add(1) else {
            return guest::fail(534);
        };
        *value = next;
        total[kind as usize] += 1;
    } else {
        if *value == 0 {
            return guest::fail(err::ERROR_INVALID_PARAMETER);
        }
        *value -= 1;
        total[kind as usize] -= 1;
    }
    TRUE
}

pub unsafe extern "win64" fn PowerSetRequest(h: HANDLE, kind: u32) -> BOOL {
    change(h, kind, true)
}
pub unsafe extern "win64" fn PowerClearRequest(h: HANDLE, kind: u32) -> BOOL {
    change(h, kind, false)
}

fn device(h: HANDLE) -> Result<(), u32> {
    match file::get_file(h) {
        Some(f) if matches!(f.kind, file::FileKind::Device | file::FileKind::Console) => Ok(()),
        Some(_) => Err(err::ERROR_INVALID_FUNCTION),
        None => Err(err::ERROR_INVALID_HANDLE),
    }
}

pub unsafe extern "win64" fn GetDevicePowerState(h: HANDLE, on: *mut BOOL) -> BOOL {
    if let Err(code) = device(h) {
        return guest::fail(code);
    }
    // These are always-on virtual devices. Their backing handles only
    // exist while the guest volume or terminal is open.
    match guest::write(on, &TRUE.to_le_bytes()) {
        Ok(()) => TRUE,
        Err(e) => guest::fail(e),
    }
}

pub unsafe extern "win64" fn RequestDeviceWakeup(h: HANDLE) -> BOOL {
    // No virtual wake controller can arm wake-on-device.
    guest::fail(device(h).err().unwrap_or(err::ERROR_NOT_SUPPORTED))
}
pub unsafe extern "win64" fn CancelDeviceWakeupRequest(h: HANDLE) -> BOOL {
    guest::fail(device(h).err().unwrap_or(err::ERROR_NOT_SUPPORTED))
}
pub unsafe extern "win64" fn RequestWakeupLatency(latency: u32) -> BOOL {
    guest::fail(if latency > 1 {
        err::ERROR_INVALID_PARAMETER
    } else {
        err::ERROR_NOT_SUPPORTED
    })
}
pub unsafe extern "win64" fn IsSystemResumeAutomatic() -> BOOL {
    // This guest never enters ACPI S1-S4.
    FALSE
}
pub unsafe extern "win64" fn SetSystemPowerState(suspend: BOOL, force: BOOL) -> BOOL {
    crate::misc::powrprof::SetSuspendState((suspend == FALSE) as u8, (force != FALSE) as u8, 0)
        as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_follow_object_lifetime_and_execution_state() {
        unsafe {
            let reason = [b'X' as u16, 0];
            let context = [1usize << 32, reason.as_ptr() as usize];
            let before = execution_state();
            let h = PowerCreateRequest(context.as_ptr().cast());
            assert_ne!(h, crate::types::INVALID_HANDLE_VALUE);
            let duplicate = handles::duplicate(h).unwrap();
            assert_eq!(PowerClearRequest(h, 0), FALSE);
            assert_eq!(PowerSetRequest(h, 4), FALSE);
            assert_eq!(PowerSetRequest(h, 0), TRUE);
            assert_eq!(PowerSetRequest(h, 0), TRUE);
            assert_eq!(PowerClearRequest(duplicate, 0), TRUE);
            assert_eq!(PowerSetRequest(duplicate, 3), TRUE);
            assert_eq!(PowerSetRequest(h, 1), TRUE);
            assert!(handles::close(h));
            assert_eq!(PowerClearRequest(duplicate, 1), TRUE);
            assert_eq!(execution_state(), before | 3);
            assert_eq!(super::super::current_system_execution_state() & 3, 3);
            assert!(handles::close(duplicate));
            assert_eq!(execution_state(), before);
        }
    }

    #[test]
    fn bad_context_and_unavailable_transitions() {
        unsafe {
            let invalid = [1usize, 0];
            assert_eq!(
                PowerCreateRequest(invalid.as_ptr().cast()),
                crate::types::INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(RequestDeviceWakeup(std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(RequestWakeupLatency(2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetSystemPowerState(FALSE, FALSE), FALSE);
            assert!(matches!(crate::teb::last_error(), 1314 | 50));
        }
    }
}
