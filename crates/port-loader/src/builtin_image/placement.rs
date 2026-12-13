//! Keep each builtin image below its real data exports. No aliases, copies,
//! executable data pages or changes to the protection of provider storage.
use super::ImageExport;
use anyhow::{Context, Result};

/// Windows image allocation granularity, also a multiple of both supported
/// host page sizes. Adjacent images must never share a host protection page.
const GRANULARITY: usize = 0x1_0000;

fn round_up(value: usize) -> Option<usize> {
    Some(value.checked_add(GRANULARITY - 1)? & !(GRANULARITY - 1))
}

/// A single image must reach *all* its provider addresses via unsigned RVAs.
/// Include ordinal-only symbols and aliases, but never constrain code targets:
/// their local thunks already carry a full-width binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DataRange {
    first: usize,
    last: usize,
}

impl DataRange {
    fn of(exports: &[ImageExport]) -> Option<Self> {
        let mut targets = exports.iter().filter(|e| !e.is_code).map(|e| e.target);
        let first = targets.next()?;
        let mut range = Self { first, last: first };
        for target in targets {
            range.first = range.first.min(target);
            range.last = range.last.max(target);
        }
        Some(range)
    }

    fn fits(self, base: usize, size: usize) -> bool {
        base != 0
            && size != 0
            && self.first <= self.last
            && base.checked_add(size).is_some_and(|end| end <= self.first)
            && self.last - base <= u32::MAX as usize
    }
}

fn anonymous(size: usize) -> Result<usize> {
    let p = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if p == libc::MAP_FAILED {
        return Err(std::io::Error::last_os_error()).context("mapping builtin PE image");
    }
    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    if !apple::restrict_to_rw(p as usize, size) {
        unsafe { libc::munmap(p, size) };
        anyhow::bail!("cannot set non-executable maximum protection on builtin PE image");
    }
    Ok(p as usize)
}

/// Reserve a fresh, writable, non-executable image. Like all other loaded
/// builtins, the allocation lives for the process lifetime (including through
/// FreeLibrary). Code-only DLLs never consume the finite near-data reserve.
pub(crate) fn map_image(size: usize, exports: &[ImageExport]) -> Result<usize> {
    anyhow::ensure!(size != 0, "empty builtin PE image");
    let Some(data) = DataRange::of(exports) else {
        return anonymous(size);
    };
    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    if let Some(base) = apple::from_arena(size, data) {
        return Ok(base);
    }
    // A provider registered by an embedding host may live in a different
    // image altogether. Search the actual common range, respecting reservations
    // already held by the loader for the executable or other guest modules.
    #[cfg(target_vendor = "apple")]
    if let Some(base) = apple::in_gap(size, data) {
        return Ok(base);
    }
    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    anyhow::bail!(
        "cannot place a {size:#x}-byte builtin PE below data {:#x}..={:#x} within unsigned RVA range",
        data.first, data.last
    );
    // Legacy directly executed x86-64 thunks require their own anonymous
    // mapping. Keep explicit diagnostics for any unrepresentable data there.
    #[cfg(not(all(target_vendor = "apple", target_arch = "aarch64")))]
    anonymous(size)
}

#[cfg(all(test, target_vendor = "apple", target_arch = "aarch64"))]
pub(super) use apple::host_protection;

#[cfg(target_vendor = "apple")]
mod apple {
    use super::{round_up, DataRange, GRANULARITY};
    use std::ops::Range;
    #[cfg(target_arch = "aarch64")]
    use std::sync::Mutex;

    #[derive(Debug)]
    struct Region {
        range: Range<usize>,
        #[cfg(target_arch = "aarch64")]
        protection: (i32, i32),
    }

    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn vm_region_64(
            task: libc::mach_port_t,
            address: *mut usize,
            size: *mut usize,
            flavor: i32,
            info: *mut i32,
            count: *mut u32,
            object: *mut libc::mach_port_t,
        ) -> i32;
        fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> i32;
        #[cfg(target_arch = "aarch64")]
        fn vm_protect(
            task: libc::mach_port_t,
            address: usize,
            size: usize,
            set_maximum: libc::boolean_t,
            new_protection: i32,
        ) -> i32;
    }

    /// Fresh anonymous mappings start RW, but Darwin normally allows a
    /// later transition to executable. Limit only the range just acquired,
    /// matching the arena's RW maximum. Provider pages are never touched.
    #[cfg(target_arch = "aarch64")]
    pub(super) fn restrict_to_rw(base: usize, size: usize) -> bool {
        let rw = libc::VM_PROT_READ | libc::VM_PROT_WRITE;
        unsafe { vm_protect(mach_task_self_, base, size, 1, rw) == 0 }
    }

    /// The public <mach/vm_map.h> interface exists on both macOS and iOS.
    /// This is only a placement hint. Acquiring a gap still has to succeed
    /// atomically, without replacing an intervening mapping.
    fn next_region(mut address: usize) -> Option<Region> {
        const VM_REGION_BASIC_INFO_64: i32 = 9;
        const VM_REGION_BASIC_INFO_COUNT_64: usize = 9;
        let mut info = [0i32; VM_REGION_BASIC_INFO_COUNT_64];
        let mut count = info.len() as u32;
        let mut size = 0;
        let mut object = 0;
        let task = unsafe { mach_task_self_ };
        let result = unsafe {
            vm_region_64(
                task,
                &mut address,
                &mut size,
                VM_REGION_BASIC_INFO_64,
                info.as_mut_ptr(),
                &mut count,
                &mut object,
            )
        };
        if object != 0 {
            unsafe { mach_port_deallocate(task, object) };
        }
        if result != 0 || count < 2 || size == 0 {
            return None;
        }
        Some(Region {
            range: address..address.checked_add(size)?,
            #[cfg(target_arch = "aarch64")]
            protection: (info[0], info[1]),
        })
    }

    #[cfg(all(test, target_arch = "aarch64"))]
    pub(crate) fn host_protection(address: usize) -> (i32, i32) {
        let region = next_region(address).unwrap();
        assert!(region.range.contains(&address));
        region.protection
    }

    fn try_allocate(base: usize, span: usize) -> Option<usize> {
        let mut address = base;
        // <mach/vm_statistics.h>: VM_FLAGS_FIXED alone is a no-replace
        // request. VM_FLAGS_OVERWRITE is deliberately never supplied.
        const VM_FLAGS_FIXED: i32 = 0;
        let task = unsafe { mach_task_self_ };
        if unsafe { libc::vm_allocate(task, &mut address, span, VM_FLAGS_FIXED) } != 0 {
            return None;
        }
        if address != base {
            unsafe { libc::vm_deallocate(task, address, span) };
            return None;
        }
        #[cfg(target_arch = "aarch64")]
        if !restrict_to_rw(address, span) {
            unsafe { libc::vm_deallocate(task, address, span) };
            return None;
        }
        Some(address)
    }

    /// The gap came from a query, not an exclusive reservation. If another
    /// allocation has occupied its high end, try the remaining lower part.
    /// Stop on other errors instead of probing all possible addresses.
    fn try_gap(bottom: usize, mut top: usize, span: usize) -> Option<usize> {
        loop {
            let base = top.checked_sub(span)? & !(GRANULARITY - 1);
            if base < bottom || span == 0 {
                return None;
            }
            if let Some(addr) = try_allocate(base, span) {
                return Some(addr);
            }
            let occupied = next_region(base)?;
            if occupied.range.start >= base + span {
                return None;
            }
            top = occupied.range.start;
        }
    }

    pub(super) fn in_gap(size: usize, data: DataRange) -> Option<usize> {
        // The base must be 64 KiB aligned. A gap ending at a live provider
        // only needs to hold the host pages occupied by this image.
        let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        if !page.is_power_of_two() || page > GRANULARITY {
            return None;
        }
        let span = size.checked_next_multiple_of(page)?;
        let lower = data.last.saturating_sub(u32::MAX as usize);
        let mut cursor = round_up(lower.max(GRANULARITY))?;
        while data.fits(cursor, span) {
            let region = next_region(cursor)?;
            let top = data.first.min(region.range.start);
            if let Some(addr) = try_gap(cursor, top, span) {
                return Some(addr);
            }
            let next = round_up(region.range.end)?;
            if next <= cursor {
                break;
            }
            cursor = next;
        }
        None
    }

    #[cfg(target_arch = "aarch64")]
    pub(super) fn from_arena(size: usize, data: DataRange) -> Option<usize> {
        use std::cell::UnsafeCell;
        use std::sync::OnceLock;

        // Apple ld orders this *zero-fill* section before provider data (see
        // apple_link.rs). It costs virtual space, not 16 MiB of file contents.
        // The bounds are outside it. A guest can change a used image's page
        // protections without affecting the allocator or a neighboring image.
        const CAPACITY: usize = 16 * 1024 * 1024;
        #[repr(align(16384))]
        struct Storage(UnsafeCell<[u8; CAPACITY]>);
        // SAFETY: No references to the bytes are ever created here. Each
        // caller gets distinct pages removed from FREE under its lock.
        unsafe impl Sync for Storage {}
        #[link_section = "__PFIMAGES,__pfimages,zerofill"]
        static IMAGES: Storage = Storage(UnsafeCell::new([0; CAPACITY]));
        static FREE: OnceLock<Option<Mutex<Range<usize>>>> = OnceLock::new();
        let free = FREE.get_or_init(|| {
            let start = IMAGES.0.get() as usize;
            let end = start.checked_add(CAPACITY)?;
            let region = next_region(start)?;
            let rw = libc::VM_PROT_READ | libc::VM_PROT_WRITE;
            if region.range.start > start || region.range.end < end || region.protection != (rw, rw)
            {
                return None;
            }
            Some(Mutex::new(round_up(start)?..(end & !(GRANULARITY - 1))))
        });
        reserve(free.as_ref()?, round_up(size)?, data)
    }

    #[cfg(target_arch = "aarch64")]
    fn reserve(free: &Mutex<Range<usize>>, span: usize, data: DataRange) -> Option<usize> {
        let mut available = free.lock().ok()?;
        if (span | available.start | available.end) & (GRANULARITY - 1) != 0
            || span > available.len()
        {
            return None;
        }
        let low = available.start;
        let high = available.end - span;
        if data.fits(low, span) {
            available.start += span;
            Some(low)
        } else if data.fits(high, span) {
            // A provider outside the host may be slightly too far above the
            // low slot. Take the highest slot and preserve the free prefix.
            available.end = high;
            Some(high)
        } else {
            None
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn external_provider_uses_a_gap_between_live_mappings() {
            // Release only the middle of a mapping we own. The first
            // candidate is occupied and the second is the only vacancy.
            let mut mapping = 0;
            let length = 5 * GRANULARITY;
            let task = unsafe { mach_task_self_ };
            const VM_FLAGS_ANYWHERE: i32 = 1; // <mach/vm_statistics.h>
            assert_eq!(
                unsafe { libc::vm_allocate(task, &mut mapping, length, VM_FLAGS_ANYWHERE) },
                0
            );
            let gap = round_up(mapping + GRANULARITY).unwrap();
            let right = gap + GRANULARITY;
            let data = DataRange {
                first: right,
                last: gap - GRANULARITY + u32::MAX as usize,
            };
            unsafe {
                ((gap - 1) as *mut u8).write_volatile(0x12);
                (right as *mut u8).write_volatile(0x34);
                assert_eq!(libc::vm_deallocate(task, gap, GRANULARITY), 0);
                let selected = in_gap(GRANULARITY, data).expect("expected our vacant slot");
                assert_eq!(selected, gap);
                #[cfg(target_arch = "aarch64")]
                assert_eq!(next_region(selected).unwrap().protection, (3, 3));
                // Repeat with a stale gap observation, as if the rightmost
                // 64 KiB had become occupied just before vm_allocate.
                assert_eq!(libc::vm_deallocate(task, selected, GRANULARITY), 0);
                assert_eq!(try_gap(gap, right + GRANULARITY, GRANULARITY), Some(gap));
                (selected as *mut u8).write_volatile(0x56);
                assert_eq!(((gap - 1) as *const u8).read_volatile(), 0x12);
                assert_eq!((right as *const u8).read_volatile(), 0x34);
                assert_eq!((selected as *const u8).read_volatile(), 0x56);

                // A provider can occupy the very next host page. Only the
                // image base requires Windows allocation granularity.
                let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
                assert!(page < GRANULARITY);
                let neighbor = gap + page;
                (neighbor as *mut u8).write_volatile(0x78);
                assert_eq!(libc::vm_deallocate(task, gap, page), 0);
                let narrow = DataRange {
                    first: neighbor,
                    last: gap + u32::MAX as usize,
                };
                assert_eq!(in_gap(page + 1, narrow), None);
                assert_eq!(in_gap(4096, narrow), Some(gap));
                assert_eq!((neighbor as *const u8).read_volatile(), 0x78);
                assert_eq!(((gap - 1) as *const u8).read_volatile(), 0x12);
                assert_eq!(libc::vm_deallocate(task, mapping, length), 0);
            }
        }

        #[test]
        fn occupied_gap_cannot_be_overwritten() {
            let length = 3 * GRANULARITY;
            let mapping = super::super::anonymous(length).unwrap();
            #[cfg(target_arch = "aarch64")]
            assert_eq!(super::super::host_protection(mapping), (3, 3));
            let slot = round_up(mapping).unwrap();
            let data = DataRange {
                first: slot + GRANULARITY,
                last: slot + u32::MAX as usize,
            };
            // This is the only acceptable base for these two addresses.
            // Both the search and a simulated race after its final check
            // must leave our live mapping untouched.
            unsafe {
                let p = slot as *mut u8;
                p.write_volatile(0x63);
                p.add(GRANULARITY - 1).write_volatile(0xa5);
                assert!(in_gap(GRANULARITY, data).is_none());
                assert!(try_allocate(slot, GRANULARITY).is_none());
                assert_eq!(p.read_volatile(), 0x63);
                assert_eq!(p.add(GRANULARITY - 1).read_volatile(), 0xa5);
                assert_eq!(libc::munmap(mapping as *mut _, length), 0);
            }
        }
        #[cfg(target_arch = "aarch64")]
        #[test]
        fn reserve_is_exclusive_and_rejections_consume_no_space() {
            let bounds = GRANULARITY..17 * GRANULARITY;
            let free = Mutex::new(bounds.clone());
            let data = DataRange {
                first: bounds.end,
                last: bounds.end,
            };
            let below = DataRange {
                first: bounds.start,
                last: bounds.end,
            };
            for size in [0, 1, GRANULARITY - 1, 17 * GRANULARITY, usize::MAX] {
                assert_eq!(reserve(&free, size, data), None);
            }
            assert_eq!(reserve(&free, GRANULARITY, below), None);
            assert_eq!(*free.lock().unwrap(), bounds);

            let mut slots = std::thread::scope(|scope| {
                let workers: Vec<_> = (0..16)
                    .map(|_| scope.spawn(|| reserve(&free, GRANULARITY, data).unwrap()))
                    .collect();
                workers
                    .into_iter()
                    .map(|worker| worker.join().unwrap())
                    .collect::<Vec<_>>()
            });
            slots.sort_unstable();
            assert_eq!(
                slots,
                bounds.clone().step_by(GRANULARITY).collect::<Vec<_>>()
            );
            assert_eq!(reserve(&free, GRANULARITY, data), None);
            assert!(free.lock().unwrap().is_empty());
        }

        #[cfg(target_arch = "aarch64")]
        #[test]
        fn distant_object_can_reach_the_last_slot_without_wasting_the_prefix() {
            let end = 9 * GRANULARITY;
            let free = Mutex::new(GRANULARITY..end);
            let local = DataRange {
                first: end,
                last: end,
            };
            let mixed = DataRange {
                first: end,
                last: end - 2 * GRANULARITY + u32::MAX as usize,
            };
            assert_eq!(reserve(&free, 3 * GRANULARITY, mixed), None);
            assert_eq!(
                reserve(&free, 2 * GRANULARITY, mixed),
                Some(end - 2 * GRANULARITY)
            );
            assert_eq!(reserve(&free, GRANULARITY, mixed), None);
            assert_eq!(reserve(&free, 6 * GRANULARITY, local), Some(GRANULARITY));
            assert!(free.lock().unwrap().is_empty());
        }

        #[cfg(target_arch = "aarch64")]
        #[test]
        fn real_reservation_is_nx_and_does_not_change_provider_protections() {
            static FROZEN: u32 = 0x6eaa_afec;
            static MUTABLE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(11);
            let ro = std::ptr::addr_of!(FROZEN) as usize;
            let rw = MUTABLE.as_ptr() as usize;
            let data = DataRange {
                first: ro.min(rw),
                last: ro.max(rw),
            };
            let before = [ro, rw].map(|p| next_region(p).unwrap().protection);
            assert_eq!(before, [(1, 1), (3, 3)]);
            let base =
                from_arena(GRANULARITY, data).expect("linker did not reserve builtin image space");
            assert_eq!(base % GRANULARITY, 0);
            assert!(data.fits(base, GRANULARITY));
            assert_eq!(next_region(base).unwrap().protection, (3, 3));
            unsafe {
                let slot = base as *mut u8;
                slot.write_volatile(0x4d);
                slot.add(GRANULARITY - 1).write_volatile(0x5a);
                assert_eq!(slot.read_volatile(), 0x4d);
                assert_eq!(slot.add(GRANULARITY - 1).read_volatile(), 0x5a);
            }
            assert_eq!([ro, rw].map(|p| next_region(p).unwrap().protection), before);
            assert_eq!(unsafe { (ro as *const u32).read_unaligned() }, 0x6eaa_afec);
            assert_eq!(MUTABLE.load(std::sync::atomic::Ordering::Relaxed), 11);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_unsigned_rva_window_includes_hidden_data_but_not_code() {
        let base = 0x1_0000_0000;
        let named = ImageExport {
            name: Some("Data".into()),
            ordinals: vec![7],
            target: base + GRANULARITY,
            is_code: false,
        };
        let hidden = ImageExport {
            name: None,
            ordinals: vec![8, 9],
            target: base + u32::MAX as usize,
            is_code: false,
        };
        let code = ImageExport {
            name: Some("Code".into()),
            ordinals: vec![],
            target: 1,
            is_code: true,
        };
        assert_eq!(DataRange::of(std::slice::from_ref(&code)), None);
        let data = DataRange::of(&[code, hidden, named]).unwrap();
        assert!(data.fits(base, GRANULARITY));
        assert!(!data.fits(base, GRANULARITY + 1));
        assert!(!data.fits(base - 1, GRANULARITY));
        assert!(!data.fits(0, GRANULARITY));
        assert!(!data.fits(usize::MAX, GRANULARITY));
        assert_eq!(round_up(usize::MAX), None);
        assert_eq!(round_up(GRANULARITY + 1), Some(2 * GRANULARITY));
        assert!(map_image(0, &[]).is_err());
    }

    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    #[test]
    fn impossible_address_spread_returns_an_error() {
        let entries = [1usize << 32, 2usize << 32].map(|target| ImageExport {
            name: Some(format!("Data{target}")),
            ordinals: vec![],
            target,
            is_code: false,
        });
        assert!(map_image(GRANULARITY, &entries).is_err());
        assert!(map_image(usize::MAX, &entries).is_err());
    }
}
