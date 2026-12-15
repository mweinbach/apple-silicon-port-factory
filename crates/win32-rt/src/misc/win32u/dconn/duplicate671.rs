use super::PeerLease;
use crate::handles::CURRENT_PROCESS;
use crate::kernel32::threads::{duplicate_object_with, DuplicateError};
use crate::ntdll::{STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::types::{HANDLE, NTSTATUS};

/// win32kbase 26100.863 181a90, 19041.1526 1ced80. ObDuplicateObject
/// requests SAME_ACCESS | SAME_ATTRIBUTES without checking the source type.
/// The local DWM uses this guest's handle table. A fault copying the handle
/// back closes only the new handle and reports INVALID_PARAMETER (181bc0).
pub unsafe extern "win64" fn NtDCompositionDuplicateSwapchainHandleToDwm(
    source: HANDLE,
    destination: *mut HANDLE,
) -> NTSTATUS {
    if destination.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(peer) = PeerLease::capture() else {
        return STATUS_INVALID_PARAMETER;
    };
    match duplicate_object_with(
        CURRENT_PROCESS, source, CURRENT_PROCESS, destination, 0, 6, 0,
        |output, handle| {
            let Some(_session) = peer.lock() else { return false };
            output.publish([&(handle as usize).to_le_bytes()])
        },
    ) {
        Ok(()) => STATUS_SUCCESS,
        Err(DuplicateError::InvalidHandle) => STATUS_INVALID_HANDLE,
        Err(DuplicateError::AccessDenied) => STATUS_ACCESS_DENIED,
        Err(DuplicateError::InvalidParameter | DuplicateError::NoAccess) => STATUS_INVALID_PARAMETER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::{self, HANDLE_FLAG_INHERIT, HANDLE_FLAG_PROTECT_FROM_CLOSE};
    use crate::kernel32::threads::{CreateEventW, DuplicateHandle, SetEvent, WaitForSingleObject};
    use crate::misc::win32u::{NtDCompositionCreateConnection, NtDCompositionDestroyConnection};
    use crate::ntdll::NtCompareObjects;
    use std::ptr::{null, null_mut};

    #[test]
    fn duplication_preserves_event_rights_and_attributes_and_checks_destination_peer() {
        unsafe {
            let mut peer = null_mut();
            let mut out = null_mut();
            let event = CreateEventW(null_mut(), 1, 0, null());
            let dup = NtDCompositionDuplicateSwapchainHandleToDwm;
            assert_eq!(dup(event, &mut out), STATUS_INVALID_PARAMETER);
            assert!(out.is_null());
            assert_eq!(NtDCompositionCreateConnection(1, null_mut(), &mut peer), 0);
            assert_eq!(dup(null_mut(), &mut out), STATUS_INVALID_HANDLE);
            assert_eq!(dup(event, null_mut()), STATUS_INVALID_PARAMETER);
            let mut limited = null_mut();
            assert_ne!(DuplicateHandle(CURRENT_PROCESS, event, CURRENT_PROCESS, &mut limited,
                handles::EVENT_SYNCHRONIZE, 1, 0), 0);
            let flags = HANDLE_FLAG_INHERIT | HANDLE_FLAG_PROTECT_FROM_CLOSE;
            assert!(handles::set_flags(limited, flags, flags));
            let before = handles::live_count();
            assert_eq!(dup(limited, 1usize as *mut HANDLE), STATUS_INVALID_PARAMETER);
            assert_eq!(handles::live_count(), before);
            assert_eq!(dup(limited, &mut out), 0);
            assert_ne!(limited, out);
            assert_eq!(NtCompareObjects(limited, out), 0);
            assert_eq!(handles::get_flags(out), Some(flags));
            assert_eq!(SetEvent(out), 0);
            assert_ne!(SetEvent(event), 0);
            assert_eq!(WaitForSingleObject(out, 0), 0);
            for handle in [limited, out] {
                assert!(handles::set_flags(handle, flags, 0));
                assert!(handles::close(handle));
            }
            assert!(handles::close(event));
            assert_eq!(NtDCompositionDestroyConnection(peer), 0);
        }
    }
}
