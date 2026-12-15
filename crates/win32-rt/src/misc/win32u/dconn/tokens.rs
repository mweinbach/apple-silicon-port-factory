//! Session-scoped token section for the explicit local compositor.
//! dxgkrnl 26100.863 RVAs 58500, 5edc0, 5b6d0, 9679c; dwmcore
//! 26100.1000 20e458 maps the read grant and 235c50 signals start-now.
use super::SESSION;
use crate::handles::{self, Event};
use crate::kernel32::file::TokenSection;
use crate::kernel32::guest::{self, OutputBatch};
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS,
};
use crate::thread::defer_lock;
use crate::types::{HANDLE, NTSTATUS};
use std::sync::Arc;

pub(super) struct TokenManager {
    section: TokenSection,
    ready: Arc<Event>,
    start: Arc<Event>,
}

fn token_manager() -> Result<Arc<TokenManager>, NTSTATUS> {
    let peer = {
        let session = defer_lock(&SESSION);
        if !session.connected() {
            return Err(STATUS_ACCESS_DENIED);
        }
        if let Some(manager) = &session.tokens {
            return Ok(manager.clone());
        }
        session.connection.clone().unwrap()
    };
    // File creation can block. Recheck the original peer after opening
    // the section and use the winner if two callers initialized it.
    let candidate = Arc::new(TokenManager {
        section: TokenSection::new().map_err(|_| STATUS_NO_MEMORY)?,
        ready: Arc::new(Event::new(true, false, None)),
        start: Arc::new(Event::new(false, false, None)),
    });
    let mut session = defer_lock(&SESSION);
    if !session.connected() || !session.connection.as_ref().is_some_and(|c| Arc::ptr_eq(c, &peer)) {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(session.tokens.get_or_insert_with(|| candidate.clone()).clone())
}

pub unsafe extern "win64" fn NtTokenManagerOpenSectionAndEvents(
    section: *mut HANDLE,
    size: *mut usize,
    ready: *mut HANDLE,
    start: *mut HANDLE,
) -> NTSTATUS {
    if section.is_null() || size.is_null() || ready.is_null() || start.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(out) = OutputBatch::capture([
        (section as usize, 8), (size as usize, 8), (ready as usize, 8), (start as usize, 8),
    ]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let manager = match token_manager() {
        Ok(manager) => manager,
        Err(code) => {
            return if out.publish([&[255; 8], &[0; 8], &[255; 8], &[255; 8]]) {
                code
            } else {
                STATUS_ACCESS_VIOLATION
            };
        }
    };
    let (h, owner) = manager.section.open();
    let sync = handles::EVENT_SYNCHRONIZE;
    let a = handles::insert_with_flags(manager.ready.clone(), handles::event_flags(sync));
    let b = handles::insert_with_flags(
        manager.start.clone(), handles::event_flags(sync | handles::EVENT_MODIFY_STATE),
    );
    if out.publish([
        &(h as usize).to_le_bytes(), &0x1000usize.to_le_bytes(),
        &(a as usize).to_le_bytes(), &(b as usize).to_le_bytes(),
    ]) {
        return STATUS_SUCCESS;
    }
    handles::close_owned(b, &*manager.start);
    handles::close_owned(a, &*manager.ready);
    handles::close_owned(h, &*owner);
    STATUS_ACCESS_VIOLATION
}

// win32kbase 26100.863 8db80 and 8de30. The only admitted frames
// have no presentation tokens or surfaces. The separate FlipManager
// queues belong to non-DWM consumers; they never populate this section.
unsafe fn read_empty_list(id: *const u64, count: *mut u32, more: *mut i32) -> NTSTATUS {
    let Some(out) = OutputBatch::capture([(count as usize, 4), (more as usize, 4)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let result = (|| {
        if id.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let id = u64::from_le_bytes(guest::read(id.cast()).map_err(|_| STATUS_ACCESS_VIOLATION)?);
        if id == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let session = defer_lock(&SESSION);
        if !session.connected() {
            return Err(STATUS_ACCESS_DENIED);
        }
        if !session.transport.contains(id) {
            return Err(0xc000_0225u32 as i32);
        }
        let manager = session.tokens.clone().ok_or(crate::ntdll::STATUS_UNSUCCESSFUL)?;
        drop(session);
        if !manager.section.is_mapped() {
            return Err(crate::ntdll::STATUS_UNSUCCESSFUL);
        }
        let session = defer_lock(&SESSION);
        if !session.connected() {
            return Err(STATUS_ACCESS_DENIED);
        }
        if !session.transport.contains(id) {
            return Err(0xc000_0225u32 as i32);
        }
        Ok(STATUS_SUCCESS)
    })();
    if !out.publish([&[0; 4], &[0; 4]]) {
        return STATUS_ACCESS_VIOLATION;
    }
    result.unwrap_or_else(|code| code)
}

pub unsafe extern "win64" fn NtDCompositionGetFrameLegacyTokens(
    id: *const u64, count: *mut u32, more: *mut i32,
) -> NTSTATUS {
    read_empty_list(id, count, more)
}

pub unsafe extern "win64" fn NtDCompositionGetFrameSurfaceUpdates(
    id: *const u64, count: *mut u32, more: *mut i32,
) -> NTSTATUS {
    read_empty_list(id, count, more)
}
