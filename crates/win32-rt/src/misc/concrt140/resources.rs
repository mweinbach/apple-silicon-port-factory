//! Processor selection for ConcRT workers. MSVC 14.16 include/concrt.h
//! describes the two set_task_execution_resources overloads. See
//! crt/src/concrt/ResourceManager.cpp for the validation order, argument
//! names, and rejection while a resource manager is live. GROUP_AFFINITY
//! follows Wine 12.0-rc2 include/winnt.h. The guest has one processor group.
//!
//! Resource restrictions here affect only virtual processor selection and
//! guest affinity queries. In particular, a pooled worker must not retain
//! an earlier task's restriction or change Darwin scheduling policy.

use crate::kernel32::process;
use crate::thread::ThreadObj;
use crate::ucrt::cxx::{
    throw_concurrency_failure, throw_std_failure, ConcurrencyFailure, StdFailure,
};
use std::ffi::CStr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

#[repr(C)]
pub(super) struct GroupAffinity {
    mask: usize,
    group: u16,
    reserved: [u16; 3],
}

#[derive(Default)]
struct Domain {
    configured: usize,
    live: usize,
}

static DOMAIN: Mutex<Domain> = Mutex::new(Domain {
    configured: 0,
    live: 0,
});

#[derive(Debug, PartialEq, Eq)]
enum Error {
    Active,
    Invalid(&'static CStr),
}

enum Selection {
    Mask(usize),
    Groups(u16, *const GroupAffinity),
}

unsafe fn group_mask(count: u16, groups: *const GroupAffinity) -> Result<usize, Error> {
    if count == 0 {
        return Err(Error::Invalid(c"count"));
    }
    let span = count as usize * size_of::<GroupAffinity>();
    if groups.is_null()
        || crate::kernel32::memory::inaccessible(groups as usize, span, false).is_some()
    {
        return Err(Error::Invalid(c"pGroupAffinity"));
    }
    if count > 1 {
        // Duplicate group numbers are a malformed array, checked before
        // the number of groups exceeds the available topology.
        let mut seen = [0u64; 1024];
        for i in 0..count as usize {
            let group = std::ptr::addr_of!((*groups.add(i)).group).read_unaligned() as usize;
            let bits = &mut seen[group / 64];
            let bit = 1u64 << (group % 64);
            if *bits & bit != 0 {
                return Err(Error::Invalid(c"pGroupAffinity"));
            }
            *bits |= bit;
        }
        return Err(Error::Invalid(c"count"));
    }
    if std::ptr::addr_of!((*groups).group).read_unaligned() != 0 {
        return Err(Error::Invalid(c"pGroupAffinity"));
    }
    Ok(std::ptr::addr_of!((*groups).mask).read_unaligned())
}

impl Domain {
    unsafe fn configure(&mut self, selection: Selection) -> Result<(), Error> {
        if self.live != 0 {
            return Err(Error::Active);
        }
        let (requested, argument) = match selection {
            Selection::Mask(mask) => (mask, c"dwAffinityMask"),
            Selection::Groups(n, groups) => (group_mask(n, groups)?, c"pGroupAffinity"),
        };
        let mask = requested & crate::process::active_processor_mask();
        // The guest's process and job affinity constraints are serialized
        // inside expand_process_affinity. Failed requests leave the old
        // restriction intact and cannot expand beyond the enclosing job.
        if mask == 0 || !process::expand_process_affinity(mask) {
            return Err(Error::Invalid(argument));
        }
        self.configured = mask;
        Ok(())
    }
}

unsafe fn set(selection: Selection) {
    let result = {
        let mut domain = DOMAIN.lock().unwrap_or_else(|e| e.into_inner());
        domain.configure(selection)
    };
    match result {
        Ok(()) => (),
        Err(Error::Active) => throw_concurrency_failure(ConcurrencyFailure::InvalidOperation, None),
        Err(Error::Invalid(name)) => throw_std_failure(StdFailure::InvalidArgument, name.as_ptr()),
    }
}

pub(super) unsafe extern "win64" fn set_mask(mask: usize) {
    set(Selection::Mask(mask));
}

pub(super) unsafe extern "win64" fn set_groups(count: u16, groups: *const GroupAffinity) {
    set(Selection::Groups(count, groups));
}

fn effective(configured: usize) -> usize {
    let allowed = process::current_process_affinity_mask();
    let restricted = configured & allowed;
    if restricted == 0 {
        allowed
    } else {
        restricted
    }
}

pub(super) fn allowed_processors() -> usize {
    let configured = DOMAIN.lock().unwrap_or_else(|e| e.into_inner()).configured;
    effective(configured)
}

// Each scheduler holds one lease. The last release permits another valid
// resource selection until a new scheduler is built. The default scheduler
// holds a process-lifetime lease after its first use.
pub(super) struct Lease {
    mask: usize,
}

impl Lease {
    pub(super) fn acquire() -> Self {
        let mut state = DOMAIN.lock().unwrap_or_else(|e| e.into_inner());
        state.live += 1;
        Self {
            mask: state.configured,
        }
    }

    pub(super) fn capacity(&self) -> u32 {
        effective(self.mask).count_ones().max(1)
    }

    // Map the selected processor to its position within this scheduler's
    // potentially sparse guest mask. The scheduler owns the virtual IDs.
    pub(super) unsafe fn worker_index(&self) -> usize {
        let cpu = crate::kernel32::threads::GetCurrentProcessorNumber();
        let lower_bits = 1usize.checked_shl(cpu).unwrap_or(0).wrapping_sub(1);
        (effective(self.mask) & lower_bits).count_ones() as usize
    }

    pub(super) fn enter(&self) -> Option<WorkerMask> {
        WorkerMask::install(self.mask)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = DOMAIN.lock().unwrap_or_else(|e| e.into_inner());
        state.live -= 1;
    }
}

pub(super) struct WorkerMask {
    thread: Arc<ThreadObj>,
    saved: usize,
}

impl WorkerMask {
    fn install(mask: usize) -> Option<Self> {
        if mask == 0 {
            return None;
        }
        let thread = crate::thread::ensure_current_thread_object();
        let saved = process::with_affinity_lock(|| {
            thread.affinity_mask.swap(effective(mask), Ordering::AcqRel)
        });
        Some(Self { thread, saved })
    }
}

impl Drop for WorkerMask {
    fn drop(&mut self) {
        process::with_affinity_lock(|| {
            // A job or process affinity change while running the callback
            // can narrow the mask we are permitted to restore. Zero means
            // the thread inherits the process mask.
            let restored = self.saved & process::current_process_affinity_mask();
            self.thread.affinity_mask.store(restored, Ordering::Release);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{
        GetCurrentProcessorNumber, GetCurrentThread, GetThreadGroupAffinity,
    };

    #[test]
    fn resource_overloads_validate_group_layout_before_replacing_selection() {
        let _: unsafe extern "win64" fn(usize) = set_mask;
        let _: unsafe extern "win64" fn(u16, *const GroupAffinity) = set_groups;
        for (symbol, target) in [
            (
                "?set_task_execution_resources@Concurrency@@YAX_K@Z",
                set_mask as *const (),
            ),
            (
                "?set_task_execution_resources@Concurrency@@YAXGPEAU_GROUP_AFFINITY@@@Z",
                set_groups as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("concrt140.dll", symbol), Some(target));
        }
        assert_eq!(size_of::<GroupAffinity>(), 16);
        assert_eq!(std::mem::offset_of!(GroupAffinity, group), 8);
        let original = process::current_process_affinity_mask();
        let bit = original & original.wrapping_neg();
        let mut domain = Domain::default();
        unsafe {
            let mut bytes = [0u8; 34];
            let groups = bytes.as_mut_ptr().add(1).cast::<GroupAffinity>();
            let bad_array = Err(Error::Invalid(c"pGroupAffinity"));
            assert_eq!(
                domain.configure(Selection::Mask(0)),
                Err(Error::Invalid(c"dwAffinityMask"))
            );
            assert_eq!(domain.configure(Selection::Mask(bit)), Ok(()));
            assert_eq!(domain.configured, bit);
            assert_eq!(
                domain.configure(Selection::Groups(0, groups)),
                Err(Error::Invalid(c"count"))
            );
            assert_eq!(
                domain.configure(Selection::Groups(1, std::ptr::null())),
                bad_array
            );
            assert_eq!(domain.configure(Selection::Groups(1, groups)), bad_array);
            assert_eq!(domain.configure(Selection::Groups(2, groups)), bad_array);
            std::ptr::addr_of_mut!((*groups).group).write_unaligned(1);
            assert_eq!(domain.configure(Selection::Groups(1, groups)), bad_array);
            assert_eq!(
                domain.configure(Selection::Groups(2, groups)),
                Err(Error::Invalid(c"count"))
            );
            assert_eq!(domain.configured, bit);
            std::ptr::addr_of_mut!((*groups).group).write_unaligned(0);
            std::ptr::addr_of_mut!((*groups).mask).write_unaligned(original);
            let before = bytes;
            assert_eq!(domain.configure(Selection::Groups(1, groups)), Ok(()));
            assert_eq!(domain.configured, original);
            assert_eq!(bytes, before);
            domain.live = 1;
            assert_eq!(domain.configure(Selection::Mask(bit)), Err(Error::Active));
            assert_eq!(
                domain.configure(Selection::Groups(0, std::ptr::null())),
                Err(Error::Active)
            );
            assert_eq!(domain.configured, original);
        }
        assert_eq!(process::current_process_affinity_mask(), original);
    }

    #[test]
    fn pooled_worker_scopes_and_restores_guest_affinity_without_host_changes() {
        std::thread::spawn(|| unsafe {
            let mask = process::current_process_affinity_mask();
            let bit = 1usize << (usize::BITS - 1 - mask.leading_zeros());
            let thread = crate::thread::ensure_current_thread_object();
            let saved = thread.affinity_mask.load(Ordering::Acquire);
            assert!(WorkerMask::install(0).is_none());
            {
                let _outer = WorkerMask::install(bit).unwrap();
                let mut bytes = [0x38u8; 18];
                let out = bytes.as_mut_ptr().add(1);
                assert_ne!(GetThreadGroupAffinity(GetCurrentThread(), out), 0);
                assert_eq!(out.cast::<usize>().read_unaligned(), bit);
                assert_eq!(out.add(8).cast::<u16>().read_unaligned(), 0);
                assert_eq!((bytes[0], bytes[17]), (0x38, 0x38));
                assert_eq!(GetCurrentProcessorNumber(), bit.trailing_zeros());
                {
                    let _inner = WorkerMask::install(mask).unwrap();
                    assert_eq!(thread.affinity_mask.load(Ordering::Acquire), mask);
                }
                assert_eq!(thread.affinity_mask.load(Ordering::Acquire), bit);
            }
            assert_eq!(thread.affinity_mask.load(Ordering::Acquire), saved);
            assert_eq!(process::current_process_affinity_mask(), mask);
        })
        .join()
        .unwrap();
    }
}
