//! Explicit default-clock frames for the local compositor. Win11 26100.863
//! win32kbase RVAs 8c410, fa190, 89e50 and dwmcore 26100.1000 RVAs 2b9f0,
//! ca160, 182bc0. Standalone discard and retire are from 19041.1526.
//! The local peer can also drain historical DWM batch IDs. No external
//! DWM, monitor clocks or display presents.

use super::{composition, Session, SESSION};
use crate::kernel32::guest::{self, OutputBatch};
use crate::misc::dcomp::frames::{self, CompositionFrameStats};
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED,
    STATUS_NO_MEMORY, STATUS_SUCCESS,
};
use crate::thread::defer_lock;
use crate::types::{HANDLE, NTSTATUS};
use std::collections::VecDeque;

const IN_USE: NTSTATUS = 0xc000_0708u32 as i32;
const NOT_FOUND: NTSTATUS = 0xc000_0225u32 as i32;

#[derive(Default)]
pub(super) struct FrameTransport {
    ready: Option<u64>,
    drained: VecDeque<u64>,
    pub(super) dwm: super::dwm::DwmQueue,
}

impl FrameTransport {
    pub(super) fn contains(&self, id: u64) -> bool {
        self.ready == Some(id) || self.drained.contains(&id)
    }
}

impl Session {
    pub(super) fn connected(&self) -> bool {
        self.connection.as_ref().is_some_and(|conn| {
            conn.handles.load(std::sync::atomic::Ordering::Acquire) != 0
        })
    }

    fn check(&self, handle: HANDLE) -> Result<(), NTSTATUS> {
        let Some(conn) = crate::handles::get_as::<super::DCompConnectionObject>(handle) else {
            return Err(STATUS_ACCESS_DENIED);
        };
        if self.connection.as_ref().is_none_or(|active| !std::sync::Arc::ptr_eq(active, &conn)) {
            return Err(STATUS_ACCESS_DENIED);
        }
        Ok(())
    }
}

// The explicit transport never drains work belonging to the device commit
// path. In particular, a clock replay must not turn into an empty list.
fn idle(session: &Session) -> bool {
    let Some(conn) = &session.connection else {
        return false;
    };
    let responses = defer_lock(&conn.responses);
    responses.waiters == 0
        && responses.clock_ticket <= responses.completed
        && !composition::has_pending_batches(conn.id)
}

fn qword(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

pub unsafe extern "win64" fn NtDCompositionBeginFrame(
    connection: HANDLE,
    info: *const u8,
    frame_id: *mut u64,
) -> NTSTATUS {
    if frame_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(output) = OutputBatch::capture([(frame_id as usize, 8)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let fail = |status| {
        if output.publish([&[0; 8]]) {
            status
        } else {
            STATUS_ACCESS_VIOLATION
        }
    };
    if info.is_null() {
        return fail(STATUS_INVALID_PARAMETER);
    }
    let Ok(input) = guest::read::<0x88>(info) else {
        return fail(STATUS_ACCESS_VIOLATION);
    };
    let target = qword(&input, 8);
    let period = qword(&input, 16);
    let caps = std::array::from_fn(|i| {
        let off = 0x70 + i * 4;
        u32::from_le_bytes(input[off..off + 4].try_into().unwrap())
    });
    let mut session = defer_lock(&SESSION);
    if let Err(status) = session.check(connection) {
        return fail(status);
    }
    if session.transport.ready.is_some() {
        return fail(IN_USE);
    }
    // CDefaultClock has no monitor target. Do not advertise guest-supplied
    // dynamic refresh or capabilities outside the supported local profiles.
    if period == 0 || period > u32::MAX as u64 || target > i64::MAX as u64 {
        return fail(STATUS_INVALID_PARAMETER);
    }
    if qword(&input, 0) != 0
        || input[0x20..0x3c] != [0; 28]
        || !matches!(caps, frames::INITIAL_CAPS | frames::LOCAL_CAPS)
        || !idle(&session)
    {
        return fail(STATUS_NOT_SUPPORTED);
    }
    if session.transport.drained.len() >= 64 {
        return fail(STATUS_NO_MEMORY);
    }
    let Some(id) = frames::begin_empty_frame(target as i64, period as i64, caps, |id| {
        output.publish([&id.to_le_bytes()])
    }) else {
        return STATUS_ACCESS_VIOLATION;
    };
    session.transport.ready = Some(id);
    let deferred = session.transport.dwm.begin();
    if let Some(conn) = &session.connection {
        if deferred || composition::has_deferred_work(conn.id) {
            conn.signal();
        }
    }
    STATUS_SUCCESS
}

/// 0xfa341..0xfa552: lookup precedes the ready -> retrieving -> idle
/// transition. A zero ID requests the system-only path, without a frame.
pub unsafe extern "win64" fn NtDCompositionGetConnectionBatch(
    connection: HANDLE,
    frame_id: *const u64,
    batches: *mut *const u8,
) -> NTSTATUS {
    if frame_id.is_null() || batches.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(bytes) = guest::read(frame_id.cast()) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let id = u64::from_le_bytes(bytes);
    let output = OutputBatch::capture([(batches as usize, 8)]);
    let mut session = defer_lock(&SESSION);
    if let Err(status) = session.check(connection) {
        return status;
    }
    if id != 0 && session.transport.ready != Some(id) {
        return if session.transport.drained.contains(&id) {
            IN_USE
        } else {
            NOT_FOUND
        };
    }
    // Work may have arrived after BeginFrame. Leave the frame retriable
    // until the local device path has consumed those channel batches.
    if (id == 0 && session.transport.ready.is_some()) || !idle(&session) {
        return STATUS_NOT_SUPPORTED;
    }
    // Mapping failure leaves the queue intact. After retrieval the kernel
    // has consumed the frame even if the final pointer write faults.
    let Some(head) = session.transport.dwm.retrieve(id) else {
        return STATUS_NO_MEMORY;
    };
    if let Some(id) = session.transport.ready.take() {
        session.transport.drained.push_back(id);
    }
    if output.is_some_and(|out| out.publish([&head.to_le_bytes()])) {
        STATUS_SUCCESS
    } else {
        STATUS_ACCESS_VIOLATION
    }
}

/// The 26100 confirmation record includes timing and a target vector. With
/// zero targets, 8a615..8a68c completes the frame without a later present.
pub unsafe extern "win64" fn NtDCompositionConfirmFrame(
    connection: HANDLE,
    info: *const u8,
) -> NTSTATUS {
    if info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(input) = guest::read::<0x30>(info) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let id = qword(&input, 0);
    if id == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let count = u32::from_le_bytes(input[32..36].try_into().unwrap()).min(256);
    if count != 0 {
        let address = qword(&input, 40) as usize;
        return if crate::kernel32::memory::guest_io_accessible(address, count as usize * 120, false) {
            STATUS_NOT_SUPPORTED
        } else {
            STATUS_ACCESS_VIOLATION
        };
    }
    let mut session = defer_lock(&SESSION);
    if let Err(status) = session.check(connection) {
        return status;
    }
    let transport = &mut session.transport;
    if transport.drained.front() != Some(&id) {
        return if transport.contains(id) {
            IN_USE
        } else {
            NOT_FOUND
        };
    }
    frames::confirm_empty_frame(
        id,
        CompositionFrameStats {
            start_time: qword(&input, 8),
            target_time: qword(&input, 16),
            frame_period: qword(&input, 24),
        },
    );
    transport.dwm.confirm(id);
    transport.drained.pop_front();
    STATUS_SUCCESS
}

/// 19041.1526 7bc20: discard removes a frame from the collection without
/// reporting a completion or installing confirmation statistics.
pub unsafe extern "win64" fn NtDCompositionDiscardFrame(
    connection: HANDLE,
    frame_id: *const u64,
) -> NTSTATUS {
    if frame_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(bytes) = guest::read(frame_id.cast()) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let id = u64::from_le_bytes(bytes);
    if id == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let mut session = defer_lock(&SESSION);
    if let Err(status) = session.check(connection) {
        return status;
    }
    let transport = &mut session.transport;
    if transport.ready == Some(id) {
        transport.ready = None;
        transport.dwm.discard_ready();
        return STATUS_SUCCESS;
    }
    let Some(index) = transport.drained.iter().position(|&item| item == id) else {
        return NOT_FOUND;
    };
    transport.drained.remove(index);
    STATUS_SUCCESS
}

/// 19041.1526 7bd70..7bf1f: DiscardPreviousFrames precedes Find, even
/// on a miss. The DXGI statistics go to the frame's presentation tokens.
/// There are no such recipients in a drained zero-target frame.
pub unsafe extern "win64" fn NtDCompositionRetireFrame(
    connection: HANDLE,
    frame_id: *const u64,
    stats: *const u8,
) -> NTSTATUS {
    if frame_id.is_null() || stats.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(bytes) = guest::read(frame_id.cast()) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if guest::read::<32>(stats).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let id = u64::from_le_bytes(bytes);
    if id == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let mut session = defer_lock(&SESSION);
    if let Err(status) = session.check(connection) {
        return status;
    }
    let transport = &mut session.transport;
    while transport.drained.front().is_some_and(|earlier| *earlier < id) {
        transport.drained.pop_front();
    }
    if let Some(ready) = transport.ready.take_if(|ready| *ready <= id) {
        transport.dwm.discard_ready();
        return if ready == id { STATUS_SUCCESS } else { NOT_FOUND };
    }
    if transport.drained.front() != Some(&id) {
        return NOT_FOUND;
    }
    transport.drained.pop_front();
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::NtDCompositionCreateConnection;
    use std::ptr::{null, null_mut};

    #[test]
    fn only_drained_frames_can_be_confirmed_and_disconnect_revokes_them() {
        unsafe {
            let mut h = null_mut();
            assert_eq!(NtDCompositionCreateConnection(0, null_mut(), &mut h), 0);
            let mut data = [0u8; 136];
            data[16..24].copy_from_slice(&120_000u64.to_le_bytes());
            for (dst, value) in data[112..132].chunks_mut(4).zip(frames::INITIAL_CAPS) {
                dst.copy_from_slice(&value.to_le_bytes());
            }
            let mut first = 0;
            assert_eq!(NtDCompositionBeginFrame(h, data.as_ptr(), &mut first), 0);
            let alias = crate::handles::duplicate(h).unwrap();
            assert!(crate::handles::close(h));
            let mut head = null();
            assert_eq!(NtDCompositionGetConnectionBatch(h, &first, &mut head), STATUS_ACCESS_DENIED);
            h = alias;
            let info = [first, 1, 2, 3, 0, 0];
            assert_eq!(NtDCompositionConfirmFrame(h, info.as_ptr().cast()), IN_USE);
            let (mut channel, mut size, mut base) = (null_mut(), 0x4000, null_mut());
            assert_eq!(composition::NtDCompositionCreateChannel(&mut channel, &mut size, &mut base), 0);
            composition::commit_channel(channel as u32, None, |_| true).unwrap();
            assert_eq!(NtDCompositionGetConnectionBatch(h, &first, &mut head), STATUS_NOT_SUPPORTED);
            assert_eq!(composition::NtDCompositionDestroyChannel(channel), 0);
            assert_eq!(NtDCompositionGetConnectionBatch(h, &first, &mut head), 0);
            let mut second = 0;
            assert_eq!(NtDCompositionBeginFrame(h, data.as_ptr(), &mut second), 0);
            assert_eq!(NtDCompositionGetConnectionBatch(h, &second, &mut head), 0);
            assert_eq!(NtDCompositionConfirmFrame(h, info.as_ptr().cast()), 0);
            assert_eq!(frames::latest_frame_id(0), Some(second));
            assert_eq!(frames::latest_frame_id(1), Some(first));
            assert_eq!(frames::latest_frame_id(2), Some(first));
            assert!(crate::handles::close(h));
            assert_eq!(NtDCompositionCreateConnection(0, null_mut(), &mut h), 0);
            assert_eq!(NtDCompositionDiscardFrame(h, &second), NOT_FOUND);
            assert!(crate::handles::close(h));
        }
    }
}
