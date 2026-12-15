//! Local compositor queries. Never consult Darwin's process list or the
//! caller-writable PEB session field to establish guest membership.
use super::PeerLease;
use crate::kernel32::{guest::OutputBatch, process};
use crate::teb;
use crate::types::{err, BOOL, FALSE};
use crate::user32::misc::station;

// Keep the process and desktop registries outside the session lock. Check
// the same compositor generation again before publishing the result.
fn query<P: FnOnce() -> BOOL>(f: impl FnOnce() -> Option<P>) -> BOOL {
    let denied = || {
        teb::set_last_error(err::ERROR_ACCESS_DENIED);
        FALSE
    };
    let Some(peer) = PeerLease::capture() else { return denied() };
    let result = f();
    let Some(_session) = peer.lock() else { return denied() };
    result.map_or(FALSE, |publish| publish())
}

/// win32kbase 26100.863 RVAs 11590 and 10f80. All guest process objects
/// belong to one session. STATUS_INVALID_CID maps to ERROR_INVALID_PARAMETER.
pub unsafe extern "win64" fn NtUserCheckProcessSession(pid: u32) -> BOOL {
    query(|| {
        let found = pid == process::GetCurrentProcessId()
            || process::find_child_process(pid).is_some()
            || crate::ntdll::passive582::contains_pid(pid);
        Some(move || {
            if !found {
                teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            }
            found as BOOL
        })
    })
}

/// win32kfull 26100.863 RVA ba4c0: selector 1 reads grpdeskRitInput
/// (session +4888), then copies the first QWORD of DESKTOPINFO. Selectors
/// 2/4 have no guest desktops. Absent objects and copy faults preserve error.
pub unsafe extern "win64" fn NtUserGetDesktopID(selector: u32, out: *mut u64) -> BOOL {
    query(|| {
        if selector != 1 {
            return None;
        }
        let output = OutputBatch::capture([(out as usize, 8)])?;
        let id = station::input_desktop_id()?;
        Some(move || output.publish([&id.to_le_bytes()]) as BOOL)
    })
}
