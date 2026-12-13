//! One process-local opt-in for automatic changes to the virtual processor
//! set. The runtime topology is fixed during a session. Changing the policy
//! neither resizes that set nor alters the host scheduler.
//!
//! Microsoft Learn, SetProcessAffinityUpdateMode and QueryProcessAffinityUpdateMode
//! (processthreadsapi.h). Class 45 in Wine 12.0-rc2 include/winternl.h uses
//! PROCESS_AFFINITY_UPDATE_MODE (ntpsapi.h, EnableAutoUpdate and Permanent).

use crate::handles::CURRENT_PROCESS;
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use std::sync::atomic::{AtomicU32, Ordering};

const ENABLED: u32 = 1;
const PERMANENT: u32 = 2;

pub(super) struct Mode(AtomicU32);
pub(super) static MODE: Mode = Mode(AtomicU32::new(0));

impl Mode {
    pub(super) fn raw(&self) -> u32 {
        self.0.load(Ordering::Acquire)
    }

    pub(super) fn set(&self, process: HANDLE, flags: u32) -> BOOL {
        // Set requires the current-process pseudo handle, unlike Query.
        if process != CURRENT_PROCESS || flags > ENABLED {
            super::set_err(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let result = self
            .0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                if flags == 0 {
                    // An explicit opt-out is irreversible for this guest. The
                    // initial disabled state, in contrast, permits the first opt-in.
                    Some(PERMANENT)
                } else if old & PERMANENT != 0 {
                    None
                } else {
                    Some(ENABLED)
                }
            });
        if result.is_err() {
            super::set_err(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        TRUE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_THREAD;
    use crate::kernel32::process::SetProcessAffinityUpdateMode;
    use crate::misc::kernelbase::QueryProcessAffinityUpdateMode;
    use crate::teb;

    #[test]
    fn explicit_opt_out_cannot_be_reenabled_or_inherited() {
        let mode = Mode(AtomicU32::new(0));
        let child = Mode(AtomicU32::new(0));
        assert_eq!(mode.raw(), 0);
        assert_eq!(mode.set(CURRENT_PROCESS, 1), TRUE);
        assert_eq!(mode.set(CURRENT_PROCESS, 1), TRUE);
        assert_eq!(mode.raw(), ENABLED);
        assert_eq!(child.raw(), 0);
        assert_eq!(mode.set(CURRENT_PROCESS, 0), TRUE);
        assert_eq!(mode.raw(), PERMANENT);
        assert_eq!(mode.set(CURRENT_PROCESS, 1), FALSE);
        assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
        assert_eq!(mode.raw(), PERMANENT);
        assert_eq!(child.set(CURRENT_PROCESS, 1), TRUE);
        assert_eq!(child.raw(), ENABLED);
    }

    #[test]
    fn public_mode_query_validates_odd_outputs_and_preserves_last_error() {
        let set: unsafe extern "win64" fn(HANDLE, u32) -> BOOL = SetProcessAffinityUpdateMode;
        let get: unsafe extern "win64" fn(HANDLE, *mut u32) -> BOOL =
            QueryProcessAffinityUpdateMode;
        assert!(crate::lookup("kernel32.dll", "SetProcessAffinityUpdateMode").is_some());
        assert!(crate::lookup("kernelbase.dll", "QueryProcessAffinityUpdateMode").is_some());
        let before = MODE.raw();
        unsafe {
            let mut bytes = [0x64u8; 6];
            let output = bytes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(set(CURRENT_THREAD, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(set(CURRENT_PROCESS, 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(get(CURRENT_THREAD, output), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(bytes, [0x64; 6]);
            assert_eq!(get(CURRENT_PROCESS, usize::MAX as *mut u32), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            teb::set_last_error(0xabcd);
            assert_eq!(get(CURRENT_PROCESS, std::ptr::null_mut()), TRUE);
            assert_eq!(get(CURRENT_PROCESS, output), TRUE);
            assert_eq!(teb::last_error(), 0xabcd);
            assert_eq!(output.read_unaligned(), before & 1);
            assert_eq!((bytes[0], bytes[5]), (0x64, 0x64));
        }
        assert_eq!(MODE.raw(), before);
    }
}
