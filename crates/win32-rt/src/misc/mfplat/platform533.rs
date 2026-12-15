//! Restricted read-only Win7 `g_Platform` data projection for `mfplat!MFGetPlatform`.
//!
//! Verified against retail Windows 7 SP1 x64 `mfplat.dll` (`12.0.7601.24499`,
//! `ImageBase 0x7ff385d0000`, `g_Platform` at `0x7ff386202a0`):
//! - `MFGetPlatform` (RVA `0xd1ec`): returns `NULL` when `*(u32*)(p + 0x43c) == 0`,
//!   otherwise returns `p` (`&g_Platform`).
//! - `CPlatform::Startup` (RVA `0x29f9c`): `*(u32*)(p + 0x418)` starts at
//!   `0xffff_ffff` (`MFSTARTUP_NOSOCKET`) and clears bit 0 to `0xffff_fffe`
//!   once `MFSTARTUP_FULL` runs, persisting until final shutdown.
//! - `MFGetIoPortHandle` (RVA `0x28450`): reads the real platform IOCP handle via
//!   `*(HANDLE*)(*(u64*)(*(u64*)(p + 0x00) + 0x78) + 0x80)`.
//!
//! # Security and lifetime invariants
//! - Strictly data-only projection: no fabricated COM vtables, critical sections,
//!   host pointers, or guest callbacks.
//! - One committed read-only `GuestReservation` page per queried generation,
//!   updated exclusively through `GuestReservation::publish_readonly` and
//!   verified against private expected bytes via `GuestReservation::matches_readonly`.
//! - Monotonically bounded: generation IDs never move backward, a generation
//!   never rebinds after binding or tampering, and retired pages are zeroed and
//!   retained only in a bounded tombstone queue.
//! - Tamper rejection fails closed without writing to or rebinding tampered VAs.
//! - Leaf lock only (`MIRROR`): called under the `rtworkq` state lock; helpers
//!   never call back into `rtworkq`, `work94`, or guest code.

use crate::kernel32::memory::{self, GuestReservation};
use std::collections::VecDeque;
use std::sync::Mutex;

/// Restricted data-only projection record size (one 4 KiB Win32 page).
/// Fits strictly within both 4 KiB (`x86_64`) and 16 KiB (`aarch64`) host pages.
const RECORD_SIZE: usize = 0x1000;
/// Reservation/commit size matching the largest host page (`16 KiB` on arm64).
const PAGE_CHUNK: usize = 0x4000;
/// Bounded number of retired read-only zeroed generation tombstones retained
/// (`32 * 16 KiB = 512 KiB` maximum retired footprint).
const MAX_TOMBSTONES: usize = 32;

// Verified Win7 SP1 x64 `CPlatform` field offsets.
const OFF_PLATFORM_WORK_QUEUE0: usize = 0x000;
const OFF_PLATFORM_FLAGS: usize = 0x418;
const OFF_PLATFORM_STARTUP_REFS: usize = 0x43c;

// Nested data-only queue and completion-port sub-records in the same page,
// placed past `CPlatform`'s verified Win7 extent (`0x44c`) with zeroed headers.
const OFF_QUEUE_RECORD: usize = 0x500;
const OFF_QUEUE_COMPLETION_PORT: usize = 0x78;
const OFF_PORT_RECORD: usize = 0x600;
const OFF_PORT_HANDLE: usize = 0x80;

// Verified `CPlatform` `+0x418` socket-gating flags.
const FLAGS_NOSOCKET: u32 = 0xffff_ffff;
const FLAGS_FULL: u32 = 0xffff_fffe;

const _: () = assert!(RECORD_SIZE <= PAGE_CHUNK);
const _: () = assert!(PAGE_CHUNK % 0x4000 == 0);
const _: () = assert!(OFF_QUEUE_RECORD >= 0x450);
const _: () = assert!(OFF_PORT_RECORD >= OFF_QUEUE_RECORD + OFF_QUEUE_COMPLETION_PORT + 8);
const _: () = assert!(OFF_PORT_RECORD + OFF_PORT_HANDLE + 8 <= RECORD_SIZE);

static ZERO_RECORD: [u8; RECORD_SIZE] = [0u8; RECORD_SIZE];

struct ActiveMirror {
    generation: u64,
    owner: GuestReservation,
    sockets: bool,
    port: usize,
    poisoned: bool,
    mirror: Box<[u8; RECORD_SIZE]>,
}

struct MirrorState {
    active: Option<ActiveMirror>,
    retired_generation: u64,
    tombstones: VecDeque<GuestReservation>,
}

static MIRROR: Mutex<MirrorState> = Mutex::new(MirrorState {
    active: None,
    retired_generation: 0,
    tombstones: VecDeque::new(),
});

fn put_u32(buf: &mut [u8; RECORD_SIZE], off: usize, value: u32) {
    buf[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(buf: &mut [u8; RECORD_SIZE], off: usize, value: u64) {
    buf[off..off + 8].copy_from_slice(&value.to_le_bytes());
}

fn encode_live(base: usize, count: u32, sockets: bool, port: usize) -> [u8; RECORD_SIZE] {
    let mut buf = [0u8; RECORD_SIZE];
    let queue_ptr = (base + OFF_QUEUE_RECORD) as u64;
    let port_rec_ptr = (base + OFF_PORT_RECORD) as u64;
    let flags = if sockets { FLAGS_FULL } else { FLAGS_NOSOCKET };

    put_u64(&mut buf, OFF_PLATFORM_WORK_QUEUE0, queue_ptr);
    put_u32(&mut buf, OFF_PLATFORM_FLAGS, flags);
    put_u32(&mut buf, OFF_PLATFORM_STARTUP_REFS, count);
    put_u64(&mut buf, OFF_QUEUE_RECORD + OFF_QUEUE_COMPLETION_PORT, port_rec_ptr);
    put_u64(&mut buf, OFF_PORT_RECORD + OFF_PORT_HANDLE, port as u64);
    buf
}

fn allocate_generation_page(
    generation: u64,
    count: u32,
    sockets: bool,
    port: usize,
) -> Option<ActiveMirror> {
    let owner = unsafe { memory::reserve_guest_owned(PAGE_CHUNK).ok()? };
    if owner.size() < PAGE_CHUNK {
        let _ = unsafe { memory::release_guest_owned(owner) };
        return None;
    }
    if unsafe { owner.commit(0, PAGE_CHUNK) }.is_err() {
        let _ = unsafe { memory::release_guest_owned(owner) };
        return None;
    }
    let base = owner.base();
    if !unsafe { memory::protect_heap_ranges(&[(owner, base, PAGE_CHUNK)], true) } {
        let _ = unsafe { memory::release_guest_owned(owner) };
        return None;
    }
    let image = encode_live(base, count, sockets, port);
    if !owner.publish_readonly(0, &image) || !owner.matches_readonly(0, &image) {
        let _ = unsafe { memory::release_guest_owned(owner) };
        return None;
    }
    Some(ActiveMirror {
        generation,
        owner,
        sockets,
        port,
        poisoned: false,
        mirror: Box::new(image),
    })
}

impl ActiveMirror {
    fn update(&mut self, count: u32, sockets: bool, port: usize) -> usize {
        if self.poisoned || !self.owner.matches_readonly(0, &*self.mirror) {
            self.poisoned = true;
            return 0;
        }
        self.sockets |= sockets;
        self.port = port;
        let base = self.owner.base();
        let image = encode_live(base, count, self.sockets, port);
        if image != *self.mirror {
            if !self.owner.publish_readonly(0, &image) {
                self.poisoned = true;
                return 0;
            }
            *self.mirror = image;
        }
        base
    }
}

impl MirrorState {
    fn retain_tombstone(&mut self, owner: GuestReservation) {
        if self.tombstones.len() >= MAX_TOMBSTONES {
            if let Some(oldest) = self.tombstones.pop_front() {
                let _ = unsafe { memory::release_guest_owned(oldest) };
            }
        }
        if self.tombstones.try_reserve(1).is_err() {
            let _ = unsafe { memory::release_guest_owned(owner) };
            return;
        }
        self.tombstones.push_back(owner);
    }

    fn retire_active(&mut self, generation: u64) {
        if generation != 0 {
            if let Some(active) = self.active.as_ref() {
                if generation < active.generation {
                    return;
                }
            }
            self.retired_generation = self.retired_generation.max(generation);
        }
        if let Some(active) = self.active.take() {
            self.retired_generation = self.retired_generation.max(active.generation);
            if !active.poisoned && active.owner.matches_readonly(0, &*active.mirror) {
                let _ = active.owner.publish_readonly(0, &ZERO_RECORD);
            }
            // Even a tampered page can still belong to us. Keep its token
            // bounded; eviction validates ownership before releasing it.
            self.retain_tombstone(active.owner);
        }
    }
}

/// Lazily allocate or synchronize the read-only `g_Platform` projection for
/// `generation` and return its guest pointer, or `0` when retired, invalid, or
/// tampered. Called under the `rtworkq` state lock.
pub(in crate::misc) fn query(generation: u64, count: u32, sockets: bool, port: usize) -> usize {
    let mut state = crate::thread::defer_lock(&MIRROR);
    if count == 0 {
        state.retire_active(generation);
        return 0;
    }
    if generation == 0 || generation <= state.retired_generation {
        return 0;
    }
    if let Some(active) = state.active.as_ref() {
        if generation < active.generation {
            return 0;
        }
        if generation > active.generation {
            let old_gen = active.generation;
            state.retire_active(old_gen);
        }
    }
    if port == 0 || port == usize::MAX {
        return 0;
    }
    if let Some(active) = state.active.as_mut() {
        return active.update(count, sockets, port);
    }
    let Some(active) = allocate_generation_page(generation, count, sockets, port) else {
        return 0;
    };
    let base = active.owner.base();
    state.active = Some(active);
    base
}

/// Synchronize an already-projected generation during nested startup/shutdown,
/// or retire and clear the mirror when `count == 0`. Never allocates a page or
/// creates an IOCP on its own. Called under the `rtworkq` state lock.
pub(in crate::misc) fn refresh(generation: u64, count: u32, sockets: bool) {
    let mut state = crate::thread::defer_lock(&MIRROR);
    if count == 0 {
        state.retire_active(generation);
        return;
    }
    let Some(active) = state.active.as_mut() else {
        return;
    };
    if generation == active.generation {
        active.update(count, sockets, active.port);
    } else if generation > active.generation {
        let old = active.generation;
        state.retire_active(old);
    }
}

// ============================================================================
// Native Unit Tests (kept strictly at the bottom for win32-rt/build.rs)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{
        CreateIoCompletionPort, GetQueuedCompletionStatus, PostQueuedCompletionStatus,
        INVALID_HANDLE_VALUE, OVERLAPPED,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::types::{HANDLE, TRUE};
    use std::ffi::c_void;
    use std::ptr::null_mut;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    struct MirrorReset;

    impl MirrorReset {
        fn reset_now() {
            let mut state = crate::thread::defer_lock(&MIRROR);
            if let Some(active) = state.active.take() {
                let _ = unsafe { memory::release_guest_owned(active.owner) };
            }
            while let Some(tombstone) = state.tombstones.pop_front() {
                let _ = unsafe { memory::release_guest_owned(tombstone) };
            }
            state.retired_generation = 0;
        }

        fn new() -> Self {
            Self::reset_now();
            Self
        }
    }

    impl Drop for MirrorReset {
        fn drop(&mut self) {
            Self::reset_now();
        }
    }

    struct PortGuard(HANDLE);

    impl PortGuard {
        unsafe fn create() -> Self {
            let handle = CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 0);
            assert!(!handle.is_null(), "CreateIoCompletionPort failed");
            Self(handle)
        }

        fn raw(&self) -> usize {
            self.0 as usize
        }
    }

    impl Drop for PortGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    unsafe fn rd_u32(base: usize, off: usize) -> u32 {
        (base as *const u8).add(off).cast::<u32>().read_unaligned()
    }

    unsafe fn rd_u64(base: usize, off: usize) -> u64 {
        (base as *const u8).add(off).cast::<u64>().read_unaligned()
    }

    #[test]
    fn record_layout_live_refresh_socket_gating_and_retirement() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = MirrorReset::new();
        unsafe {
            let port1 = PortGuard::create();
            let port2 = PortGuard::create();

            // `refresh` before first `query` stays lazy and allocates nothing.
            refresh(1, 1, false);
            assert!(crate::thread::defer_lock(&MIRROR).active.is_none());

            // Invalid/unstarted inputs fail closed.
            assert_eq!(query(0, 1, false, port1.raw()), 0);
            assert_eq!(query(1, 0, false, port1.raw()), 0);
            assert_eq!(query(2, 1, false, 0), 0);
            assert_eq!(query(2, 1, false, usize::MAX), 0);
            // Generation 1 was retired by `count == 0` above; monotonic guard rejects reuse.
            assert_eq!(query(1, 1, false, port1.raw()), 0);

            // First query in generation 2 publishes a read-only private page.
            let p = query(2, 1, false, port1.raw());
            assert_ne!(p, 0);
            let mbi = memory::query(p).unwrap();
            assert_eq!(mbi.state, memory::MEM_COMMIT);
            assert_eq!(mbi.ty, memory::MEM_PRIVATE);
            assert_eq!(mbi.protect, memory::PAGE_READONLY);

            // Verified Win7 CPlatform fields and MFGetIoPortHandle indirection chain.
            assert_eq!(rd_u32(p, OFF_PLATFORM_STARTUP_REFS), 1);
            assert_eq!(rd_u32(p, OFF_PLATFORM_FLAGS), FLAGS_NOSOCKET);
            let q = rd_u64(p, OFF_PLATFORM_WORK_QUEUE0) as usize;
            assert_eq!(q, p + OFF_QUEUE_RECORD);
            let c = rd_u64(q, OFF_QUEUE_COMPLETION_PORT) as usize;
            assert_eq!(c, p + OFF_PORT_RECORD);
            let h = rd_u64(c, OFF_PORT_HANDLE) as usize;
            assert_eq!(h, port1.raw());

            // No fabricated COM vtables or critical sections.
            assert_eq!(rd_u64(q, 0), 0);
            assert_eq!(rd_u64(c, 0), 0);
            assert_eq!(rd_u64(p, 0x400), 0);
            assert_eq!(rd_u64(p, 0x408), 0);
            assert_eq!(rd_u64(p, 0x41c), 0);
            assert_eq!(rd_u64(p, 0x430), 0);

            // Dereferenced handle is a live guest IOCP.
            let iocp = h as HANDLE;
            let mut ov = OVERLAPPED {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: null_mut(),
            };
            assert_eq!(PostQueuedCompletionStatus(iocp, 42, 0x533, &mut ov), TRUE);
            let mut got_bytes = 0u32;
            let mut got_key = 0usize;
            let mut got_ov: *mut OVERLAPPED = null_mut();
            assert_eq!(
                GetQueuedCompletionStatus(iocp, &mut got_bytes, &mut got_key, &mut got_ov, 100),
                TRUE
            );
            assert_eq!(got_bytes, 42);
            assert_eq!(got_key, 0x533);
            assert_eq!(got_ov, &mut ov as *mut OVERLAPPED);

            // Re-query within the same generation never rebinds the page.
            assert_eq!(query(2, 1, false, port1.raw()), p);

            // Nested startup enables FULL sockets; subsequent NOSOCKET/nested shutdown keeps FULL.
            refresh(2, 2, true);
            assert_eq!(rd_u32(p, OFF_PLATFORM_STARTUP_REFS), 2);
            assert_eq!(rd_u32(p, OFF_PLATFORM_FLAGS), FLAGS_FULL);
            refresh(2, 3, false);
            assert_eq!(rd_u32(p, OFF_PLATFORM_STARTUP_REFS), 3);
            assert_eq!(rd_u32(p, OFF_PLATFORM_FLAGS), FLAGS_FULL);
            refresh(2, 1, false);
            assert_eq!(rd_u32(p, OFF_PLATFORM_STARTUP_REFS), 1);
            assert_eq!(rd_u32(p, OFF_PLATFORM_FLAGS), FLAGS_FULL);
            assert_eq!(rd_u64(c, OFF_PORT_HANDLE) as usize, port1.raw());

            // Final shutdown (`count == 0`) retires the mirror and clears all stale fields.
            refresh(2, 0, false);
            assert_eq!(rd_u64(p, OFF_PLATFORM_WORK_QUEUE0), 0);
            assert_eq!(rd_u32(p, OFF_PLATFORM_FLAGS), 0);
            assert_eq!(rd_u32(p, OFF_PLATFORM_STARTUP_REFS), 0);
            assert_eq!(rd_u64(q, OFF_QUEUE_COMPLETION_PORT), 0);
            assert_eq!(rd_u64(c, OFF_PORT_HANDLE), 0);
            assert_eq!(memory::query(p).unwrap().protect, memory::PAGE_READONLY);

            // Retired generation cannot be rebound; next generation gets a fresh page.
            assert_eq!(query(2, 1, false, port1.raw()), 0);
            let p2 = query(3, 1, false, port2.raw());
            assert_ne!(p2, 0);
            assert_ne!(p2, p);
            assert_eq!(rd_u32(p2, OFF_PLATFORM_FLAGS), FLAGS_NOSOCKET);
            assert_eq!(rd_u32(p2, OFF_PLATFORM_STARTUP_REFS), 1);
            let q2 = rd_u64(p2, OFF_PLATFORM_WORK_QUEUE0) as usize;
            let c2 = rd_u64(q2, OFF_QUEUE_COMPLETION_PORT) as usize;
            assert_eq!(rd_u64(c2, OFF_PORT_HANDLE) as usize, port2.raw());
            assert_eq!(rd_u32(p, OFF_PLATFORM_STARTUP_REFS), 0);
        }
    }

    #[test]
    fn tamper_rejection_and_fail_closed_within_generation() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = MirrorReset::new();
        unsafe {
            let port = PortGuard::create();

            // Case A: VirtualProtect to RW poisons generation 1 without rebinding.
            let p1 = query(1, 1, false, port.raw());
            assert_ne!(p1, 0);
            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(
                    p1 as *mut c_void,
                    RECORD_SIZE,
                    memory::PAGE_READWRITE,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(old_prot, memory::PAGE_READONLY);
            assert_eq!(query(1, 1, false, port.raw()), 0);
            refresh(1, 2, true);
            assert_eq!(rd_u32(p1, OFF_PLATFORM_STARTUP_REFS), 1);
            assert_eq!(
                memory::VirtualProtect(
                    p1 as *mut c_void,
                    RECORD_SIZE,
                    memory::PAGE_READONLY,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(query(1, 1, false, port.raw()), 0);
            refresh(1, 0, false);
            assert_eq!(
                memory::VirtualFree(p1 as *mut c_void, 0, memory::MEM_RELEASE),
                TRUE
            );

            // Case B: Silent byte mutation (RW -> mutate -> RO) is caught by private mirror.
            // A direct native write requires all four guest subpages of
            // the Apple Silicon host page to be writable.
            let p2 = query(2, 1, false, port.raw());
            assert_ne!(p2, 0);
            assert_eq!(
                memory::VirtualProtect(
                    p2 as *mut c_void,
                    PAGE_CHUNK,
                    memory::PAGE_READWRITE,
                    &mut old_prot,
                ),
                TRUE
            );
            (p2 as *mut u8).add(0x100).write_unaligned(0x5a);
            assert_eq!(
                memory::VirtualProtect(
                    p2 as *mut c_void,
                    PAGE_CHUNK,
                    memory::PAGE_READONLY,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(query(2, 1, false, port.raw()), 0);
            refresh(2, 2, true);
            assert_eq!(rd_u32(p2, OFF_PLATFORM_STARTUP_REFS), 1);
            refresh(2, 0, false);
            assert_eq!(
                memory::VirtualFree(p2 as *mut c_void, 0, memory::MEM_RELEASE),
                TRUE
            );

            // Case C: External VirtualFree invalidates generation 3 cleanly without faulting.
            let p3 = query(3, 1, false, port.raw());
            assert_ne!(p3, 0);
            assert_eq!(
                memory::VirtualFree(p3 as *mut c_void, 0, memory::MEM_RELEASE),
                TRUE
            );
            assert_eq!(query(3, 1, false, port.raw()), 0);
            refresh(3, 2, true);
            refresh(3, 0, false);

            // Subsequent generation recovers cleanly on a fresh reservation.
            let p4 = query(4, 1, true, port.raw());
            assert_ne!(p4, 0);
            assert_eq!(rd_u32(p4, OFF_PLATFORM_FLAGS), FLAGS_FULL);
        }
    }

    #[test]
    fn bounded_tombstone_retention_across_generations() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = MirrorReset::new();
        unsafe {
            let port = PortGuard::create();
            let total = (MAX_TOMBSTONES as u64) + 4;
            for generation in 1..=total {
                let p = query(generation, 1, false, port.raw());
                assert_ne!(p, 0);
                assert_eq!(rd_u32(p, OFF_PLATFORM_STARTUP_REFS), 1);
                refresh(generation, 0, false);
                assert_eq!(rd_u32(p, OFF_PLATFORM_STARTUP_REFS), 0);
                assert_eq!(rd_u64(p, OFF_PLATFORM_WORK_QUEUE0), 0);
                let retained = crate::thread::defer_lock(&MIRROR).tombstones.len();
                assert!(retained <= MAX_TOMBSTONES);
            }
            assert_eq!(
                crate::thread::defer_lock(&MIRROR).tombstones.len(),
                MAX_TOMBSTONES
            );
        }
    }
}
