//! Guest-local FlipManager backchannel queue depth syscall for `win32u.dll`
//! (`win32u::flip152`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `NtFlipObjectSetMaximumBackchannelQueueDepth(flip_handle: HANDLE, max_depth: u32) -> NTSTATUS`
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! Verified against retail Windows 10 `10.0.19041.7940` x64 `dxgkrnl.sys`
//! (SHA-256 `30fc9579c12308cca6466344b52169a7103e0a9ab6be7f1200702f853d1b7c08`,
//! `ImageBase 0x1c0000000`, matching `dxgkrnl.pdb` CodeView key
//! `2ED7A69FFB2CA660A90BB89542F2ED361`), retail `win32u.dll` `10.0.19041.7940`
//! (SHA-256 `b8ef08a962b391d924d24e9410a723404886550f6b1f396603bd5358b2bc61d1`),
//! retail caller `dcomp.dll` `10.0.19041.7811`
//! (SHA-256 `acb104988ded4e29bd014c3589f9a0f7c29db9b8b94b5e7d75b836c32842b25a`,
//! matching `dcomp.pdb` CodeView key `C6BB6B6173B8F4B2ED27208A6F68C4C11`),
//! retail Windows 11 `10.0.26100.863` x64 `dxgkrnl.sys`
//! (SHA-256 `661f4cfe5faeb04db2332a7b72c6473f83d523866f9b6588d56f51453777ecfb`,
//! matching `dxgkrnl.pdb` CodeView key `5A51567343DA9DFE1538E9982F81A38A1`),
//! and `db/wine12_exports.tsv`:
//! - `win32u.dll` `10.0.19041.7940` exports
//!   `NtFlipObjectSetMaximumBackchannelQueueDepth` at ordinal 106, RVA `0x3f90`
//!   (syscall `0x117b`).
//! - `dcomp.dll` `10.0.19041.7811`
//!   `Flip::CFlipProducer::SetMaximumPresentationStatisticsQueueDepth(UINT)`
//!   (`0x180156a90..0x180156ac6`) loads `this->producer_flip_handle` (`[rcx+0x10]`)
//!   into `rcx`, preserves `edx = maxDepth`, and invokes
//!   `__imp_NtFlipObjectSetMaximumBackchannelQueueDepth(handle, max_depth)`.
//! - `dxgkrnl.sys` `10.0.19041.7940`
//!   `NtFlipObjectSetMaximumBackchannelQueueDepth` (`0x06a9a0..0x06aa4b`):
//!   - Rejects `flip_handle == NULL` (`test rbx, rbx`) with
//!     `STATUS_INVALID_PARAMETER` (`0xC000000D`).
//!   - Resolves `flip_handle` via `FlipManagerObject::ResolveHandle` (`0x06b0f8`)
//!     with `desired_access = 0x2` (`FLIP_PRODUCER_ACCESS`, `DxgkCompositionObject`
//!     subtype `4`), rejecting invalid/pseudo handles with `STATUS_INVALID_HANDLE`,
//!     foreign handle types with `STATUS_OBJECT_TYPE_MISMATCH`, and base/consumer
//!     handles with `STATUS_ACCESS_DENIED`.
//!   - Acquires `FlipManagerObject+0x28` push lock, stores `ebp` (`edx`, any
//!     `u32` including `0` and `u32::MAX`) into `backchannel_manager+0x1c`
//!     (`mov dword ptr [rax + 0x1c], ebp`) without truncating queued entries,
//!     and returns `STATUS_SUCCESS`.
//! - `CBackchannelManager::PostNewMessage` (`10.0.19041.7940` `0x06e2a0..0x06e325`,
//!   identical check in `10.0.26100.863` `0x04d620..0x04d699`) compares unsigned
//!   `current_count >= max_queue_depth` (`cmp [rcx+0x18], eax; jae`) and drops
//!   excess messages while still returning `STATUS_SUCCESS` without signaling
//!   `producer_event`.
//! - `CBackchannelManager::Clear` (`10.0.19041.7940` `0x06e1f4`,
//!   `10.0.26100.863` `0x0599b8`), called by `CFlipManager::ProcessProducerDisconnect`
//!   (`0x06c464`), drains queued messages and resets `producer_event` while
//!   preserving `max_queue_depth` (`+0x1c`).
//! - `flip110` retains the Win11 default depth (`0x400`) on `NtFlipObjectCreate`
//!   and enforces the 64 MiB total queued payload memory cap (`STATUS_NO_MEMORY`)
//!   without pre-allocating `max_depth`.
//!
//! # Intentionally omitted syscall (1)
//! - `NtFlipObjectConsumerAdjustUsageReference` (`dxgkrnl.sys` `10.0.26100.863`
//!   `0x098c70` -> `FlipManagerObject::ConsumerAdjustUsageReference` `0x027238`;
//!   `10.0.19041.7940` `0x069870` -> `0x068d48`; `dcomp.dll` `10.0.19041.7811`
//!   `CFlipConsumer::HoldPoolBuffer` `0x1572c0`, `CFlipConsumer::ReturnPoolBuffer`
//!   `0x157c00`):
//!   - Requires consumer access `0x1` and looks up `pool_buffer_id` exclusively
//!     in the consumer `CEndpointResourceStateManager` (`FlipManagerObject+0x88`
//!     in 26100 / `+0x78` in 19041), returning `STATUS_INVALID_PARAMETER` if
//!     absent.
//!   - Exhaustive call-graph inspection of `dxgkrnl.sys` `10.0.26100.863` proves
//!     that consumer pool buffer states are inserted only by
//!     `CEndpointResourceStateManager::ApplyIncrementalUpdate` (`0x24ac0`) <-
//!     `CFlipManager::ApplyUpdateToConsumer` (`0x249f4`) <-
//!     `ConsumerBeginProcessPresent` (`0x2c938`) / `ConsumerIFlipTokenCompleted` /
//!     `ConsumerDwmApplyUpdate` <- `CFlipPresentUpdate::Complete` (`0x2bdef`) ->
//!     `EnqueueConsumerUpdate` (`0x2bacc`) <- `CreatePresentUpdateForProducer`
//!     (`0x29d78`) <- `FlipManagerCreateProducerTokenInitInfo` (`0x99230`) <-
//!     `NtTokenManagerCreateFlipObjectTokenHandle` (`0x95a50`).
//!   - Without `NtTokenManagerCreateFlipObjectTokenHandle` and
//!     `NtFlipObjectConsumerBeginProcessPresent`, the consumer list is always
//!     empty, so an honest implementation would be strictly failure-only
//!     (`STATUS_INVALID_PARAMETER`). It is therefore left unresolved.
//!
//! # Documented limits
//! - Strictly process-local guest FlipManager backchannel state shared with
//!   `win32u::flip110`; no external DWM compositor process or synthetic present
//!   statistics are fabricated.

use crate::types::{HANDLE, NTSTATUS};

/// Sets the maximum number of consumer backchannel messages buffered for the
/// producer endpoint on a `FlipManagerObject` (`CDWMBackchannelManager+0x1c`).
pub unsafe extern "win64" fn NtFlipObjectSetMaximumBackchannelQueueDepth(
    flip_handle: HANDLE,
    max_depth: u32,
) -> NTSTATUS {
    super::flip110::set_max_backchannel_queue_depth(flip_handle, max_depth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles;
    use crate::kernel32::process::GetCurrentProcess;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, DuplicateHandle, WaitForSingleObject};
    use crate::misc::win32u::flip110::{
        NtFlipObjectConsumerPostMessage, NtFlipObjectCreate, NtFlipObjectDisconnectEndpoint,
        NtFlipObjectEnablePresentStatisticsType, NtFlipObjectOpen,
        NtFlipObjectQueryNextMessageToProducer, NtFlipObjectReadNextMessageToProducer,
    };
    use crate::ntdll::{
        STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
        STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
    };
    use crate::teb;
    use crate::types::{FALSE, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::ptr::{null, null_mut};

    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;

    const GUID_PRESENT_STATISTICS_TYPE: [u8; 16] = [
        0x6f, 0xb2, 0x1f, 0xc6, 0x68, 0xe9, 0x5e, 0x4c,
        0x9b, 0xaa, 0xe6, 0x4d, 0x8c, 0x43, 0x62, 0xa8,
    ];

    const GUID_TAG: [u8; 16] = [
        0x31, 0x41, 0x59, 0x26, 0x53, 0x58, 0x97, 0x93,
        0x23, 0x84, 0x62, 0x64, 0x33, 0x83, 0x27, 0x95,
    ];

    #[allow(dead_code)]
    #[repr(C)]
    struct FlipPropertyItem {
        guid: [u8; 16],
        size: u32,
        pad: u32,
        data: *const u8,
    }

    unsafe fn post_tagged_message(h_cons: HANDLE, tag: u32) -> NTSTATUS {
        let kind: u32 = 1;
        let tag_bytes = tag.to_le_bytes();
        let items = [
            FlipPropertyItem {
                guid: GUID_PRESENT_STATISTICS_TYPE,
                size: 4,
                pad: 0,
                data: (&kind as *const u32).cast(),
            },
            FlipPropertyItem {
                guid: GUID_TAG,
                size: 4,
                pad: 0,
                data: tag_bytes.as_ptr(),
            },
        ];
        NtFlipObjectConsumerPostMessage(h_cons, 2, items.as_ptr().cast())
    }

    unsafe fn read_tagged_message(h_prod: HANDLE) -> Result<u32, NTSTATUS> {
        let mut sz = 0u32;
        let q = NtFlipObjectQueryNextMessageToProducer(h_prod, &mut sz);
        if q != STATUS_SUCCESS {
            return Err(q);
        }
        assert_eq!(sz, 48);
        let mut buf = [0u8; 48];
        let r = NtFlipObjectReadNextMessageToProducer(h_prod, sz, buf.as_mut_ptr());
        if r != STATUS_SUCCESS {
            return Err(r);
        }
        assert_eq!(&buf[0..16], &GUID_PRESENT_STATISTICS_TYPE);
        assert_eq!(u32::from_le_bytes(buf[16..20].try_into().unwrap()), 4);
        assert_eq!(u32::from_le_bytes(buf[20..24].try_into().unwrap()), 1);
        assert_eq!(&buf[24..40], &GUID_TAG);
        assert_eq!(u32::from_le_bytes(buf[40..44].try_into().unwrap()), 4);
        Ok(u32::from_le_bytes(buf[44..48].try_into().unwrap()))
    }

    #[test]
    fn queue_depth_limits_refill_non_truncation_and_disconnect_persistence() {
        unsafe {
            teb::set_last_error(0x1520_cafe);

            let mut h_base: HANDLE = null_mut();
            assert_eq!(NtFlipObjectCreate(null_mut(), &mut h_base), STATUS_SUCCESS);

            let mut h_cons: HANDLE = null_mut();
            let mut h_cons_ev: HANDLE = null_mut();
            assert_eq!(NtFlipObjectOpen(h_base, 0, &mut h_cons, &mut h_cons_ev), STATUS_SUCCESS);

            let mut h_prod: HANDLE = null_mut();
            let mut h_prod_ev: HANDLE = null_mut();
            assert_eq!(NtFlipObjectOpen(h_base, 1, &mut h_prod, &mut h_prod_ev), STATUS_SUCCESS);

            assert_eq!(NtFlipObjectEnablePresentStatisticsType(h_prod, 1, 1), STATUS_SUCCESS);

            // Depth 0 drops all posted messages without signaling producer_event.
            assert_eq!(NtFlipObjectSetMaximumBackchannelQueueDepth(h_prod, 0), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 10), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_TIMEOUT);
            assert_eq!(read_tagged_message(h_prod), Err(STATUS_UNSUCCESSFUL));

            // Depth 2 accepts 2 FIFO messages, drops 3rd, and accepts another after 1 read.
            assert_eq!(NtFlipObjectSetMaximumBackchannelQueueDepth(h_prod, 2), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 101), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_OBJECT_0);
            assert_eq!(post_tagged_message(h_cons, 102), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 103), STATUS_SUCCESS); // dropped (2 >= 2)

            assert_eq!(read_tagged_message(h_prod), Ok(101));
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_OBJECT_0);
            // Queue now has 1 < 2, so 104 enqueues and 105 drops.
            assert_eq!(post_tagged_message(h_cons, 104), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 105), STATUS_SUCCESS);

            assert_eq!(read_tagged_message(h_prod), Ok(102));
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_OBJECT_0);
            assert_eq!(read_tagged_message(h_prod), Ok(104));
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_TIMEOUT);
            assert_eq!(read_tagged_message(h_prod), Err(STATUS_UNSUCCESSFUL));

            // Lowering max_depth below current queue length does NOT truncate existing messages.
            assert_eq!(NtFlipObjectSetMaximumBackchannelQueueDepth(h_prod, 3), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 201), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 202), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 203), STATUS_SUCCESS);
            assert_eq!(NtFlipObjectSetMaximumBackchannelQueueDepth(h_prod, 1), STATUS_SUCCESS);

            // Count 3 >= 1 -> new post dropped; existing 3 remain intact in FIFO order.
            assert_eq!(post_tagged_message(h_cons, 204), STATUS_SUCCESS);
            assert_eq!(read_tagged_message(h_prod), Ok(201));
            // Count 2 >= 1 -> still dropped.
            assert_eq!(post_tagged_message(h_cons, 205), STATUS_SUCCESS);
            assert_eq!(read_tagged_message(h_prod), Ok(202));
            // Count 1 >= 1 -> still dropped.
            assert_eq!(post_tagged_message(h_cons, 206), STATUS_SUCCESS);
            assert_eq!(read_tagged_message(h_prod), Ok(203));
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_TIMEOUT);

            // Now empty (0 < 1): accepts 1 message and drops 2nd.
            assert_eq!(post_tagged_message(h_cons, 207), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 208), STATUS_SUCCESS);
            assert_eq!(read_tagged_message(h_prod), Ok(207));
            assert_eq!(read_tagged_message(h_prod), Err(STATUS_UNSUCCESSFUL));

            // Producer disconnect clears queued messages while preserving max_depth = 1.
            assert_eq!(post_tagged_message(h_cons, 301), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_OBJECT_0);
            assert_eq!(NtFlipObjectDisconnectEndpoint(h_prod, 1), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_TIMEOUT);

            let mut h_prod2: HANDLE = null_mut();
            let mut h_prod2_ev: HANDLE = null_mut();
            assert_eq!(NtFlipObjectOpen(h_base, 1, &mut h_prod2, &mut h_prod2_ev), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 302), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 303), STATUS_SUCCESS); // dropped by persisted depth 1
            assert_eq!(read_tagged_message(h_prod2), Ok(302));
            assert_eq!(read_tagged_message(h_prod2), Err(STATUS_UNSUCCESSFUL));

            // Raising to u32::MAX does not pre-allocate and allows posting.
            assert_eq!(
                NtFlipObjectSetMaximumBackchannelQueueDepth(h_prod2, u32::MAX),
                STATUS_SUCCESS
            );
            assert_eq!(post_tagged_message(h_cons, 401), STATUS_SUCCESS);
            assert_eq!(post_tagged_message(h_cons, 402), STATUS_SUCCESS);
            assert_eq!(read_tagged_message(h_prod2), Ok(401));
            assert_eq!(read_tagged_message(h_prod2), Ok(402));

            // Duplicated producer handle retains producer access.
            let mut h_dup: HANDLE = null_mut();
            let cur = GetCurrentProcess();
            assert_eq!(
                DuplicateHandle(cur, h_prod2, cur, &mut h_dup, 0, FALSE, DUPLICATE_SAME_ACCESS),
                TRUE
            );
            teb::set_last_error(0x1520_cafe);
            assert_eq!(NtFlipObjectSetMaximumBackchannelQueueDepth(h_dup, 0), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x1520_cafe);
            assert_eq!(post_tagged_message(h_cons, 403), STATUS_SUCCESS);
            assert_eq!(read_tagged_message(h_dup), Err(STATUS_UNSUCCESSFUL));

            assert_eq!(CloseHandle(h_dup), TRUE);
            assert_eq!(CloseHandle(h_prod2_ev), TRUE);
            assert_eq!(CloseHandle(h_prod2), TRUE);
            assert_eq!(CloseHandle(h_prod_ev), TRUE);
            assert_eq!(CloseHandle(h_prod), TRUE);
            assert_eq!(CloseHandle(h_cons_ev), TRUE);
            assert_eq!(CloseHandle(h_cons), TRUE);
            assert_eq!(CloseHandle(h_base), TRUE);
        }
    }

    #[test]
    fn negative_handle_access_type_and_lifetime_checks() {
        unsafe {
            teb::set_last_error(0x1520_beef);

            // NULL handle -> STATUS_INVALID_PARAMETER.
            assert_eq!(
                NtFlipObjectSetMaximumBackchannelQueueDepth(null_mut(), 4),
                STATUS_INVALID_PARAMETER
            );

            // Pseudo-handles and bogus handle -> STATUS_INVALID_HANDLE.
            assert_eq!(
                NtFlipObjectSetMaximumBackchannelQueueDepth(handles::CURRENT_PROCESS, 4),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtFlipObjectSetMaximumBackchannelQueueDepth(handles::CURRENT_THREAD, 4),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtFlipObjectSetMaximumBackchannelQueueDepth(0xDEAD_BEEFusize as HANDLE, 4),
                STATUS_INVALID_HANDLE
            );

            // Foreign kernel object -> STATUS_OBJECT_TYPE_MISMATCH.
            assert_eq!(teb::last_error(), 0x1520_beef);
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(
                NtFlipObjectSetMaximumBackchannelQueueDepth(ev, 4),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(CloseHandle(ev), TRUE);

            // Base handle (0xF0000) and consumer handle (0x1) lack producer access (0x2).
            let mut h_base: HANDLE = null_mut();
            assert_eq!(NtFlipObjectCreate(null_mut(), &mut h_base), STATUS_SUCCESS);
            assert_eq!(
                NtFlipObjectSetMaximumBackchannelQueueDepth(h_base, 4),
                STATUS_ACCESS_DENIED
            );

            let mut h_cons: HANDLE = null_mut();
            let mut h_cons_ev: HANDLE = null_mut();
            assert_eq!(NtFlipObjectOpen(h_base, 0, &mut h_cons, &mut h_cons_ev), STATUS_SUCCESS);
            assert_eq!(
                NtFlipObjectSetMaximumBackchannelQueueDepth(h_cons, 4),
                STATUS_ACCESS_DENIED
            );

            // Closed producer handle -> STATUS_INVALID_HANDLE.
            let mut h_prod: HANDLE = null_mut();
            let mut h_prod_ev: HANDLE = null_mut();
            assert_eq!(NtFlipObjectOpen(h_base, 1, &mut h_prod, &mut h_prod_ev), STATUS_SUCCESS);
            assert_eq!(CloseHandle(h_prod), TRUE);
            teb::set_last_error(0x1520_beef);
            assert_eq!(
                NtFlipObjectSetMaximumBackchannelQueueDepth(h_prod, 4),
                STATUS_INVALID_HANDLE
            );

            assert_eq!(teb::last_error(), 0x1520_beef);

            assert_eq!(CloseHandle(h_prod_ev), TRUE);
            assert_eq!(CloseHandle(h_cons_ev), TRUE);
            assert_eq!(CloseHandle(h_cons), TRUE);
            assert_eq!(CloseHandle(h_base), TRUE);
        }
    }
}
