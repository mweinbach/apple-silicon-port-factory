//! Working-set limits and change monitoring for the current guest only.
//! The VM can report page residency, but Darwin mincore does not identify
//! the faulting PC or thread. The documented lost-record count is the only
//! honest representation of those samples. Never invent an instruction PC.
//! https://learn.microsoft.com/windows/win32/api/psapi/nf-psapi-getwschangesex
//! https://learn.microsoft.com/windows/win32/api/memoryapi/nf-memoryapi-setprocessworkingsetsizeex

use super::{fail, memory, ntdll, process};
use crate::kernel32::guest;
use crate::types::{err, BOOL, FALSE, HANDLE, LPVOID, TRUE};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const PAGE: usize = 4096;
const SOFT: u32 = 2 | 8; // HARDWS_MIN_DISABLE and HARDWS_MAX_DISABLE
static TARGETS: Mutex<(usize, usize)> = Mutex::new((50 * PAGE, 345 * PAGE));

pub(crate) unsafe fn get_limits(
    handle: HANDLE,
    min: *mut usize,
    max: *mut usize,
    flags: *mut u32,
) -> BOOL {
    if !process::local_process_query(handle) {
        return FALSE;
    }
    if min.is_null() || max.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::writable(min, 8)
        || !guest::writable(max, 8)
        || (!flags.is_null() && !guest::writable(flags, 4))
    {
        return fail(err::ERROR_NOACCESS);
    }
    let (lo, hi) = *crate::thread::defer_lock(&TARGETS);
    if guest::write(min, &lo.to_le_bytes()).is_err()
        || guest::write(max, &hi.to_le_bytes()).is_err()
        || (!flags.is_null() && guest::write(flags, &SOFT.to_le_bytes()).is_err())
    {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

pub(crate) fn set_limits(handle: HANDLE, min: usize, max: usize, flags: u32) -> BOOL {
    if !process::local_process_query(handle) {
        return FALSE;
    }
    if flags & !15 != 0 || flags & 3 == 3 || flags & 12 == 12 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if flags & !SOFT != 0 {
        log::warn!("SetProcessWorkingSetSizeEx cannot enforce hard residency limits");
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    if min == usize::MAX && max == usize::MAX {
        return memory::trim_guest_private_pages(0).map_or_else(fail, |_| TRUE);
    }
    let limit = (crate::process::physical_memory() as usize).saturating_sub(512 * PAGE);
    if min == 0 || min > max || max < 13 * PAGE || max >= limit {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let lower = min.max(20 * PAGE).next_multiple_of(PAGE);
    let upper = max.next_multiple_of(PAGE);
    if lower > upper {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Apply a best-effort one-time trim above the new soft ceiling.
    // Darwin controls subsequent page-in and reclamation decisions.
    if let Err(e) = memory::trim_guest_private_pages(upper) {
        return fail(e);
    }
    *crate::thread::defer_lock(&TARGETS) = (lower, upper);
    TRUE
}

pub unsafe extern "win64" fn K32EmptyWorkingSet(handle: HANDLE) -> BOOL {
    set_limits(handle, usize::MAX, usize::MAX, 0)
}

// Keep intervals instead of a per-page hash table for large dense images.
type Resident = Vec<(usize, usize)>;

fn sample() -> Result<Resident, u32> {
    let mut current = Resident::new();
    let mut failed = false;
    memory::visit_working_set(|page, _| {
        if failed {
            return;
        }
        if let Some((_, end)) = current.last_mut() {
            if *end == page {
                *end += PAGE;
                return;
            }
        }
        if current.try_reserve(1).is_err() {
            failed = true;
        } else {
            current.push((page, page + PAGE));
        }
    })
    .map_err(|e| unsafe { ntdll::RtlNtStatusToDosError(e) })?;
    if failed {
        Err(err::ERROR_NOT_ENOUGH_MEMORY)
    } else {
        Ok(current)
    }
}

fn added(now: &Resident, before: &Resident) -> usize {
    let mut index = 0;
    let mut fresh = 0;
    for &(left, right) in now {
        fresh += right - left;
        while index < before.len() && before[index].1 <= left {
            index += 1;
        }
        for &(lo, hi) in &before[index..] {
            if lo >= right {
                break;
            }
            fresh -= right.min(hi) - left.max(lo);
        }
    }
    fresh / PAGE
}

static BASELINE: Mutex<Option<Resident>> = Mutex::new(None);
static QUERYING: AtomicBool = AtomicBool::new(false);

struct Query;
impl Query {
    fn begin() -> Option<Self> {
        QUERYING
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Self)
    }
}
impl Drop for Query {
    fn drop(&mut self) {
        QUERYING.store(false, Ordering::Release);
    }
}

pub unsafe extern "win64" fn K32InitializeProcessForWsWatch(handle: HANDLE) -> BOOL {
    if !process::local_process_query(handle) {
        return FALSE;
    }
    let Some(_query) = Query::begin() else {
        return fail(err::ERROR_NO_MORE_ITEMS);
    };
    match sample() {
        Ok(current) => {
            log::warn!("Working-set monitoring reports sampled additions as lost records. Faulting instruction addresses are unavailable");
            *crate::thread::defer_lock(&BASELINE) = Some(current);
            TRUE
        }
        Err(e) => fail(e),
    }
}

unsafe fn changes(handle: HANDLE, info: LPVOID, size: u32, size_ptr: *mut u32) -> BOOL {
    if !process::local_process_query(handle) {
        return FALSE;
    }
    let Some(_query) = Query::begin() else {
        return fail(err::ERROR_NO_MORE_ITEMS);
    };
    if crate::thread::defer_lock(&BASELINE).is_none() {
        return fail(err::ERROR_INVALID_FUNCTION);
    }
    let required = if size_ptr.is_null() { 16u32 } else { 32 };
    if size < required {
        if !size_ptr.is_null() && guest::write(size_ptr, &required.to_le_bytes()).is_err() {
            return fail(err::ERROR_NOACCESS);
        }
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !guest::writable(info, required as usize)
        || (!size_ptr.is_null() && !guest::writable(size_ptr, 4))
    {
        return fail(err::ERROR_NOACCESS);
    }
    let now = match sample() {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let count = added(&now, crate::thread::defer_lock(&BASELINE).as_ref().unwrap());
    let mut record = [0u8; 32];
    record[8..16].copy_from_slice(&count.to_le_bytes());
    if guest::write(info, &record[..required as usize]).is_err()
        || (!size_ptr.is_null() && guest::write(size_ptr, &required.to_le_bytes()).is_err())
    {
        return fail(err::ERROR_NOACCESS);
    }
    *crate::thread::defer_lock(&BASELINE) = Some(now);
    TRUE
}

pub unsafe extern "win64" fn K32GetWsChanges(handle: HANDLE, info: LPVOID, size: u32) -> BOOL {
    changes(handle, info, size, std::ptr::null_mut())
}

pub unsafe extern "win64" fn K32GetWsChangesEx(
    handle: HANDLE,
    info: LPVOID,
    size: *mut u32,
) -> BOOL {
    match guest::read::<4>(size.cast()) {
        Ok(raw) => changes(handle, info, u32::from_le_bytes(raw), size),
        Err(e) => fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use std::ptr::null_mut;

    #[test]
    fn resident_interval_subtraction_handles_split_and_merged_ranges() {
        let old = vec![(PAGE, 3 * PAGE), (5 * PAGE, 9 * PAGE)];
        let new = vec![(0, 2 * PAGE), (3 * PAGE, 6 * PAGE), (8 * PAGE, 10 * PAGE)];
        assert_eq!(added(&new, &old), 4);
        assert_eq!(added(&old, &new), 3);
        assert_eq!(added(&new, &new), 0);
    }

    #[test]
    fn watch_checks_handles_and_small_buffers_without_consuming_the_sample() {
        unsafe {
            let mut output = [0xabu8; 34];
            let p = output.as_mut_ptr().add(1).cast();
            assert_eq!(K32InitializeProcessForWsWatch(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(K32InitializeProcessForWsWatch(CURRENT_PROCESS), TRUE);
            let mut len = 31;
            assert_eq!(K32GetWsChangesEx(CURRENT_PROCESS, p, &mut len), FALSE);
            assert_eq!(len, 32);
            assert_eq!(output, [0xab; 34]);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(K32GetWsChangesEx(CURRENT_PROCESS, p, &mut len), TRUE);
            assert_eq!(&output[1..9], &[0; 8]);
            assert_eq!(&output[17..33], &[0; 16]);
            assert_eq!((output[0], output[33]), (0xab, 0xab));
            assert_eq!(K32GetWsChanges(CURRENT_PROCESS, null_mut(), 16), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(K32GetWsChanges(CURRENT_PROCESS, p, 16), TRUE);
            *crate::thread::defer_lock(&BASELINE) = None;
        }
    }

    #[test]
    fn soft_limits_are_atomic_and_trim_preserves_private_data() {
        unsafe {
            let old = *crate::thread::defer_lock(&TARGETS);
            let mut values = [0xddu8; 22];
            let p = values.as_mut_ptr().add(1);
            assert_eq!(set_limits(CURRENT_PROCESS, PAGE, 100 * PAGE, 3), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(set_limits(CURRENT_PROCESS, PAGE, 100 * PAGE, 1), FALSE);
            assert_eq!(*crate::thread::defer_lock(&TARGETS), old);
            assert_eq!(set_limits(CURRENT_PROCESS, PAGE, 100 * PAGE, SOFT), TRUE);
            assert_eq!(
                get_limits(CURRENT_PROCESS, p.cast(), p.add(8).cast(), p.add(16).cast()),
                TRUE
            );
            assert_eq!(p.cast::<usize>().read_unaligned(), 20 * PAGE);
            assert_eq!(p.add(8).cast::<usize>().read_unaligned(), 100 * PAGE);
            assert_eq!(p.add(16).cast::<u32>().read_unaligned(), SOFT);
            assert_eq!((values[0], values[21]), (0xdd, 0xdd));
            let block = memory::VirtualAlloc(
                null_mut(),
                65536,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            );
            assert!(!block.is_null());
            let q = block.cast::<u8>();
            for i in 0..16 {
                q.add(PAGE * i).write_volatile(i as u8 + 1);
            }
            assert_eq!(K32EmptyWorkingSet(null_mut()), FALSE);
            assert_eq!(K32EmptyWorkingSet(CURRENT_PROCESS), TRUE);
            for i in 0..16 {
                assert_eq!(q.add(PAGE * i).read_volatile(), i as u8 + 1);
            }
            assert_eq!(memory::VirtualFree(block, 0, memory::MEM_RELEASE), TRUE);
            *crate::thread::defer_lock(&TARGETS) = old;
        }
    }
}
