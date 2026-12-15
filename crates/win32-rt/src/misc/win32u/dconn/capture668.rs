//! Local CInputManager ownership for CApplicationChannel::CapturePointer.
//! win32kbase 26100.863: be550, c03e4, 18e4f0, 18e400, c01c9 and c0968.
use super::{composition, SESSION};
use crate::ntdll::{STATUS_ACCESS_DENIED, STATUS_NO_MEMORY, STATUS_SUCCESS};
use crate::thread::defer_lock;
use crate::types::NTSTATUS;

const MAX_OWNERS: usize = 4096;

/// PIDs are opaque routing keys, never host process handles. Zero releases
/// ownership even if this pointer has already been removed.
pub unsafe extern "win64" fn NtDCompositionUpdatePointerCapture(pid: u32, pointer_id: u32) -> NTSTATUS {
    let mut session = defer_lock(&SESSION);
    if !session.connected() {
        return STATUS_ACCESS_DENIED;
    }
    let owners = &mut session.pointer_owners;
    if pid == 0 {
        owners.remove(&pointer_id);
    } else if let Some(owner) = owners.get_mut(&pointer_id) {
        *owner = pid;
    } else if owners.len() >= MAX_OWNERS || owners.try_reserve(1).is_err() {
        return STATUS_NO_MEMORY;
    } else {
        owners.insert(pointer_id, pid);
    }
    STATUS_SUCCESS
}

// The caller holds the resource transaction, so a shutdown cannot race
// capture list insertion. Never accept a channel from a retired peer.
pub(in crate::misc::win32u) fn owns(channel: u32, pointer_id: u32) -> bool {
    let session = defer_lock(&SESSION);
    session.connected()
        && session.pointer_owners.get(&pointer_id) == Some(&std::process::id())
        && session.connection.as_ref().is_some_and(|peer| {
            composition::belongs_to_connection(channel, peer.id)
        })
}

pub(in crate::misc::win32u) fn shutdown() {
    let pid = std::process::id();
    defer_lock(&SESSION).pointer_owners.retain(|_, owner| *owner != pid);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::{NtDCompositionCreateConnection, NtDCompositionDestroyConnection};
    use std::ptr::null_mut;

    #[test]
    fn exhausted_table_still_allows_transfer_revocation_and_peer_retirement() {
        unsafe {
            let update = NtDCompositionUpdatePointerCapture;
            let pid = std::process::id();
            let mut peer = null_mut();
            assert_eq!(update(pid, 1), STATUS_ACCESS_DENIED);
            assert_eq!(NtDCompositionCreateConnection(1, null_mut(), &mut peer), 0);
            let (mut channel, mut size, mut map) = (null_mut(), 4096, null_mut());
            assert_eq!(composition::NtDCompositionCreateChannel(&mut channel, &mut size, &mut map), 0);
            let id = channel as u32;
            for pointer in 1..=MAX_OWNERS as u32 {
                assert_eq!(update(pid, pointer), 0);
            }
            assert!(owns(id, 1));
            assert_eq!(update(pid, u32::MAX), STATUS_NO_MEMORY);
            assert_eq!(update(pid + 1, 1), 0);
            assert!(!owns(id, 1));
            assert_eq!(update(0, 2), 0);
            assert_eq!(update(pid, u32::MAX), 0);
            assert!(owns(id, u32::MAX));
            assert_eq!(NtDCompositionDestroyConnection(peer), 0);
            assert_eq!(NtDCompositionCreateConnection(1, null_mut(), &mut peer), 0);
            assert!(defer_lock(&SESSION).pointer_owners.is_empty());
            assert_eq!(update(pid, 1), 0);
            assert!(!owns(id, 1));
            assert_eq!(composition::NtDCompositionDestroyChannel(channel), 0);
            assert_eq!(NtDCompositionDestroyConnection(peer), 0);
        }
    }
}
