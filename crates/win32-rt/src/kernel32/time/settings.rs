//! Clock controls follow the existing read-only guest clock and effective
//! token. Validate Windows transition rules without modifying the host.
use crate::kernel32::guest;
use crate::ntdll;
use crate::types::{err, BOOL, NTSTATUS, SYSTEMTIME};

pub(crate) unsafe fn set_zone_info(p: *const u8) -> NTSTATUS {
    if p.is_null() {
        return ntdll::STATUS_INVALID_PARAMETER;
    }
    let Ok(data) = guest::read::<172>(p) else {
        return ntdll::STATUS_ACCESS_VIOLATION;
    };
    let standard = data.as_ptr().add(68).cast::<SYSTEMTIME>().read_unaligned();
    let daylight = data.as_ptr().add(152).cast::<SYSTEMTIME>().read_unaligned();
    let valid = |rule: SYSTEMTIME| {
        let year = if rule.wYear == 0 {
            2000
        } else {
            i64::from(rule.wYear)
        };
        rule.wSecond < 60
            && rule.wMilliseconds < 1000
            && super::transition_ticks(rule, year).is_some()
    };
    if (standard.wMonth == 0) != (daylight.wMonth == 0)
        || (standard.wMonth != 0 && (!valid(standard) || !valid(daylight)))
    {
        return ntdll::STATUS_INVALID_PARAMETER;
    }
    match guest::require_privilege(34) {
        Err(err::ERROR_PRIVILEGE_NOT_HELD) => ntdll::STATUS_PRIVILEGE_NOT_HELD,
        Err(_) => ntdll::STATUS_ACCESS_DENIED,
        Ok(()) => ntdll::STATUS_NOT_SUPPORTED,
    }
}

pub unsafe extern "win64" fn SetTimeZoneInformation(info: *const u8) -> BOOL {
    let status = super::set_zone_info(info);
    if status >= 0 {
        crate::types::TRUE
    } else {
        guest::fail(ntdll::RtlNtStatusToDosError(status))
    }
}

pub unsafe extern "win64" fn SetSystemTimeAdjustment(adjustment: u32, disabled: BOOL) -> BOOL {
    if disabled == 0 && adjustment == 0 {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    guest::fail(
        guest::require_privilege(12)
            .err()
            .unwrap_or(err::ERROR_NOT_SUPPORTED),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_transition_and_denied_clock_changes_preserve_input() {
        let mut buf = [0u8; 174];
        unsafe {
            let p = buf.as_ptr().add(1);
            assert_eq!(SetTimeZoneInformation(p), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
            buf[71] = 13;
            assert_eq!(SetTimeZoneInformation(p), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(buf[71], 13);
            assert_eq!(SetSystemTimeAdjustment(0, 0), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetSystemTimeAdjustment(0, 1), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
        }
    }
}
