//! Shlwapi.h's Windows 7+ SHGLOBALCOUNTER values are integer indices,
//! distinct from the older SHLWAPI semaphore handles. A runner hosts one
//! guest process, so all its threads and modules share this counter table.

use crate::{kernel32::sysinfo, teb, types::err};
use std::sync::atomic::{AtomicI32, Ordering};

const MAXIMUM_VALUE: usize = 59;
static COUNTERS: [AtomicI32; MAXIMUM_VALUE] = [const { AtomicI32::new(0) }; MAXIMUM_VALUE];

fn limit(major: u32, minor: u32, build: u32) -> usize {
    // Version gates from the SDK SHGLOBALCOUNTER enumeration.
    match (major, minor) {
        (0..=5, _) | (6, 0) => 0,
        (6, 1) => 53,
        (6, 2) => 57,
        (6..=9, _) => 58,
        (10, _) if build < 14393 => 58,
        _ => MAXIMUM_VALUE,
    }
}

unsafe fn counter(id: u32) -> Option<&'static AtomicI32> {
    let version = sysinfo::GetVersion();
    let max = limit(version & 255, version >> 8 & 255, version >> 16);
    if id as usize >= max {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return None;
    }
    Some(&COUNTERS[id as usize])
}

pub(in crate::misc) unsafe extern "win64" fn SHGlobalCounterGetValue(id: u32) -> i32 {
    counter(id).map_or(0, |c| c.load(Ordering::SeqCst))
}

pub(super) unsafe extern "win64" fn SHGlobalCounterIncrement(id: u32) -> i32 {
    counter(id).map_or(0, |c| c.fetch_add(1, Ordering::SeqCst).wrapping_add(1))
}

pub(super) unsafe extern "win64" fn SHGlobalCounterDecrement(id: u32) -> i32 {
    counter(id).map_or(0, |c| c.fetch_sub(1, Ordering::SeqCst).wrapping_sub(1))
}

// SHCore x64 10.0.26100.863 #133 exchanges a LONG and has no return value.
pub(super) unsafe extern "win64" fn SHGlobalCounterSetValue(id: u32, value: i32) {
    if let Some(slot) = counter(id) {
        slot.store(value, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_results_are_atomic_post_operation_values() {
        unsafe {
            let id = 4;
            let before = SHGlobalCounterGetValue(id);
            let other = SHGlobalCounterGetValue(id + 1);
            let mut values: Vec<_> = std::thread::scope(|scope| {
                (0..4)
                    .map(|_| scope.spawn(|| SHGlobalCounterIncrement(id)))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|worker| worker.join().unwrap().wrapping_sub(before))
                    .collect()
            });
            values.sort_unstable();
            assert_eq!(values, [1, 2, 3, 4]);
            assert_eq!(SHGlobalCounterGetValue(id + 1), other);
            for n in (0..4).rev() {
                assert_eq!(SHGlobalCounterDecrement(id), before.wrapping_add(n));
            }
            assert_eq!(SHGlobalCounterGetValue(u32::MAX), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SHGlobalCounterGetValue(id), before);
            SHGlobalCounterSetValue(id, i32::MAX);
            assert_eq!(SHGlobalCounterIncrement(id), i32::MIN);
            SHGlobalCounterSetValue(id, before);
        }
    }

    #[test]
    fn new_counter_ids_follow_the_target_os() {
        assert_eq!(limit(6, 0, 6000), 0);
        assert_eq!(limit(6, 1, 7601), 53);
        assert_eq!(limit(6, 2, 9200), 57);
        assert_eq!(limit(6, 3, 9600), 58);
        assert_eq!(limit(10, 0, 14392), 58);
        assert_eq!(limit(10, 0, 14393), MAXIMUM_VALUE);
    }
}
