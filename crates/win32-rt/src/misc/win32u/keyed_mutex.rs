//! Process-local keyed mutexes. Based on Wine 12.0-rc2
//! include/ddk/d3dkmthk.h, dlls/win32u/{d3dkmt,tests/d3dkmt}.c and
//! server/d3dkmt.c. Copyright 2016 Henri Verbeet, 2019 Zhiyi Zhang,
//! 2024-2025 Rémi Bernon for CodeWeavers. LGPL-2.1-or-later, see
//! LICENSE-LGPL-2.1.
//!
//! The guest supplies the key, fence and optional private runtime data.
//! These calls synchronize threads in this guest. They do not submit GPU
//! commands, create driver objects or share objects between processes.

use super::STATUS_SUCCESS;
use crate::types::{now_filetime, NTSTATUS};
use crate::user32::guest;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

const INVALID: NTSTATUS = 0xc000_000du32 as i32;
const NO_MEMORY: NTSTATUS = 0xc000_0017u32 as i32;
const ABANDONED: NTSTATUS = 0x80;
const TIMEOUT: NTSTATUS = 0x102;

struct KeyedMutex {
    opens: u32,
    nt_only: bool,
    key: u64,
    fence: u64,
    private: Vec<u8>,
    owner: Option<(ThreadId, u32)>,
    abandoned: bool,
    change: Arc<Condvar>,
}

impl KeyedMutex {
    fn new(key: u64, nt_only: bool, private: Vec<u8>) -> Self {
        Self {
            opens: 1,
            nt_only,
            key,
            fence: 0,
            private,
            owner: None,
            abandoned: false,
            change: Arc::new(Condvar::new()),
        }
    }

    fn unlock(&mut self, key: u64, fence: u64) {
        self.key = key;
        self.fence = fence;
        self.owner = None;
        self.change.notify_all();
    }

    fn abandon(&mut self) {
        self.abandoned = true;
        self.owner = None;
        self.change.notify_all();
    }
}

#[derive(Default)]
struct Registry {
    next: u32,
    global: HashMap<u32, KeyedMutex>,
    local: HashMap<u32, u32>,
}

impl Registry {
    fn next_local(&mut self) -> Result<u32, NTSTATUS> {
        // Keep the six low bits clear and use a tag disjoint from adapter
        // handles. Never reuse a token while stale guest copies may exist.
        if self.next >= 1 << 24 || self.local.try_reserve(1).is_err() {
            return Err(NO_MEMORY);
        }
        let id = 0x8000_0000 | (self.next << 6);
        self.next += 1;
        Ok(id)
    }

    fn get(&mut self, local: u32) -> Option<&mut KeyedMutex> {
        self.global.get_mut(self.local.get(&local)?)
    }
}

fn registry() -> MutexGuard<'static, Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// A guest thread exiting with an acquired mutex leaves all future
// acquisitions abandoned. ThreadId cannot collide with a recycled guest TID.
struct OwnerThread(ThreadId);

impl Drop for OwnerThread {
    fn drop(&mut self) {
        for mutex in registry().global.values_mut() {
            if mutex.owner.is_some_and(|(owner, _)| owner == self.0) {
                mutex.abandon();
            }
        }
    }
}

thread_local! {
    static OWNER: OwnerThread = OwnerThread(thread::current().id());
}

unsafe fn packet(ptr: *const u8, len: usize, writes: bool) -> Result<(), NTSTATUS> {
    if !guest::valid(ptr as usize, len, false) || (writes && !guest::valid(ptr as usize, len, true))
    {
        Err(INVALID)
    } else {
        Ok(())
    }
}

struct Buffer {
    ptr: *mut u8,
    len: usize,
}

impl Buffer {
    // On Win64 the v2 descriptors append an eight-byte pointer and DWORD
    // byte count. In particular both Open and Create supply INPUT buffers.
    unsafe fn read(
        packet: *const u8,
        offset: usize,
        extended: bool,
        output: bool,
    ) -> Result<Self, NTSTATUS> {
        let mut buffer = Self {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        if extended {
            buffer.ptr = packet.add(offset).cast::<*mut u8>().read_unaligned();
            buffer.len = packet.add(offset + 8).cast::<u32>().read_unaligned() as usize;
            if buffer.len != 0 && !guest::valid(buffer.ptr as usize, buffer.len, output) {
                return Err(INVALID);
            }
        }
        Ok(buffer)
    }

    unsafe fn capture(&self) -> Result<Vec<u8>, NTSTATUS> {
        let mut data = Vec::new();
        if self.len != 0 {
            // Limit individual private metadata allocations before copying
            // a potentially hostile DWORD-sized guest buffer.
            if self.len > 64 * 1024 * 1024 || data.try_reserve_exact(self.len).is_err() {
                return Err(NO_MEMORY);
            }
            std::ptr::copy_nonoverlapping(self.ptr, data.as_mut_ptr(), self.len);
            data.set_len(self.len);
        }
        Ok(data)
    }

    fn matches(&self, mutex: &KeyedMutex) -> bool {
        self.len == 0 || self.len == mutex.private.len()
    }
}

unsafe fn create(ptr: *mut u8, extended: bool) -> Result<(), NTSTATUS> {
    packet(ptr, if extended { 32 } else { 16 }, true)?;
    let nt_only = if extended {
        let flags = ptr.add(28).cast::<u32>().read_unaligned();
        if flags & !1 != 0 {
            return Err(INVALID);
        }
        flags != 0
    } else {
        false
    };
    let key = ptr.cast::<u64>().read_unaligned();
    let private = Buffer::read(ptr, 16, extended, false)?.capture()?;
    let mut table = registry();
    table.global.try_reserve(1).map_err(|_| NO_MEMORY)?;
    let local = table.next_local()?;
    let shared = local | 2;
    table
        .global
        .insert(shared, KeyedMutex::new(key, nt_only, private));
    table.local.insert(local, shared);
    ptr.add(8)
        .cast::<[u32; 2]>()
        .write_unaligned([if nt_only { 0 } else { shared }, local]);
    Ok(())
}

unsafe fn open(ptr: *mut u8, extended: bool) -> Result<(), NTSTATUS> {
    packet(ptr, if extended { 24 } else { 8 }, true)?;
    let shared = ptr.cast::<u32>().read_unaligned();
    let data = Buffer::read(ptr, 8, extended, false)?;
    let mut table = registry();
    let mutex = table.global.get(&shared).ok_or(INVALID)?;
    if mutex.nt_only {
        return Err(INVALID);
    }
    let init = if mutex.private.is_empty() && data.len != 0 {
        Some(data.capture()?)
    } else if !data.matches(mutex) {
        return Err(INVALID);
    } else {
        None
    };
    let local = table.next_local()?;
    let mutex = table.global.get_mut(&shared).ok_or(INVALID)?;
    // D3DKMT_OPENKEYEDMUTEX2 in the Windows SDK only initializes private
    // storage if absent. It does not return existing data to the opener.
    if let Some(init) = init {
        mutex.private = init;
    }
    mutex.opens += 1;
    table.local.insert(local, shared);
    ptr.add(4).cast::<u32>().write_unaligned(local);
    Ok(())
}

/// A process-local NT share keeps the mutex alive after the last local
/// handle closes. Its internal key is never accepted by the legacy opener.
pub(crate) struct NtShare(u32);

/// One COM resource open. Never put its token in `Registry::local`: a
/// guessed guest D3DKMT handle must not unlock or destroy a DXGI open.
pub(crate) struct LocalKey {
    share: NtShare,
    token: u32,
    revoked: std::sync::atomic::AtomicBool,
}

impl LocalKey {
    /// A removed device can no longer wait on this open or finish its GPU
    /// writes. Other opens remain usable unless this one owned the mutex.
    pub(crate) fn revoke(&self) {
        let mut table = registry();
        self.revoked.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(mutex) = table.global.get_mut(&self.share.0) {
            if mutex.owner.is_some_and(|(_, token)| token == self.token) {
                mutex.abandon();
            } else {
                mutex.change.notify_all();
            }
        }
    }

    pub(crate) fn owned_by_caller(&self) -> bool {
        registry().global.get(&self.share.0).is_some_and(|mutex| {
            mutex.owner == Some((thread::current().id(), self.token))
        })
    }

    pub(crate) fn acquire(&self, key: u64, timeout_ms: u32) -> NTSTATUS {
        let limit = (timeout_ms != u32::MAX).then(|| Duration::from_millis(timeout_ms.into()));
        status(acquire_key(
            self.token,
            Some(self.share.0),
            key,
            limit,
            |_, _| {
                if self.revoked.load(std::sync::atomic::Ordering::Relaxed) {
                    Err(INVALID)
                } else {
                    Ok(())
                }
            },
        ))
    }

    pub(crate) fn release(&self, key: u64) -> NTSTATUS {
        let mut table = registry();
        let Some(mutex) = table.global.get_mut(&self.share.0) else {
            return INVALID;
        };
        if mutex.abandoned {
            return ABANDONED;
        }
        if mutex.owner != Some((thread::current().id(), self.token)) {
            return INVALID;
        }
        mutex.unlock(key, 0);
        STATUS_SUCCESS
    }
}

impl Drop for LocalKey {
    fn drop(&mut self) {
        if let Some(mutex) = registry().global.get_mut(&self.share.0) {
            if mutex.owner.is_some_and(|(_, token)| token == self.token) {
                mutex.abandon();
            }
        }
        // The retained NtShare drops after the registry lock is released.
    }
}

impl NtShare {
    pub(super) fn abandon(&self) {
        if let Some(mutex) = registry().global.get_mut(&self.0) {
            mutex.abandon();
        }
    }

    pub(crate) fn create() -> Result<Self, NTSTATUS> {
        let mut table = registry();
        table.global.try_reserve(1).map_err(|_| NO_MEMORY)?;
        let shared = table.next_local()? | 2;
        table
            .global
            .insert(shared, KeyedMutex::new(0, true, Vec::new()));
        Ok(Self(shared))
    }

    pub(crate) fn open_local(&self) -> Result<LocalKey, NTSTATUS> {
        let mut table = registry();
        let token = table.next_local()?;
        let mutex = table.global.get_mut(&self.0).ok_or(INVALID)?;
        mutex.opens = mutex.opens.checked_add(1).ok_or(NO_MEMORY)?;
        Ok(LocalKey {
            share: Self(self.0),
            token,
            revoked: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(super) fn retain(local: u32) -> Result<Self, NTSTATUS> {
        let mut table = registry();
        let key = *table.local.get(&local).ok_or(INVALID)?;
        let mutex = table
            .global
            .get_mut(&key)
            .filter(|m| m.nt_only)
            .ok_or(INVALID)?;
        mutex.opens = mutex.opens.checked_add(1).ok_or(NO_MEMORY)?;
        Ok(Self(key))
    }

    pub(super) unsafe fn open(&self, output: *mut u8, size: usize) -> Result<u32, NTSTATUS> {
        if size != 0 && !guest::valid(output as usize, size, true) {
            return Err(INVALID);
        }
        let mut table = registry();
        let local = table.next_local()?;
        let mutex = table.global.get_mut(&self.0).ok_or(INVALID)?;
        if size != 0 && size != mutex.private.len() {
            return Err(INVALID);
        }
        mutex.opens = mutex.opens.checked_add(1).ok_or(NO_MEMORY)?;
        if size != 0 {
            std::ptr::copy_nonoverlapping(mutex.private.as_ptr(), output, size);
        }
        table.local.insert(local, self.0);
        Ok(local)
    }
}

impl Drop for NtShare {
    fn drop(&mut self) {
        let mut table = registry();
        if let Some(mutex) = table.global.get_mut(&self.0) {
            mutex.opens -= 1;
            if mutex.opens == 0 {
                table.global.remove(&self.0);
            }
        }
    }
}

unsafe fn destroy(ptr: *const u8) -> Result<(), NTSTATUS> {
    packet(ptr, 4, false)?;
    let local = ptr.cast::<u32>().read_unaligned();
    let mut table = registry();
    let shared = table.local.remove(&local).ok_or(INVALID)?;
    let mutex = table.global.get_mut(&shared).ok_or(INVALID)?;
    mutex.opens -= 1;
    if mutex
        .owner
        .is_some_and(|(_, owning_handle)| owning_handle == local)
    {
        mutex.abandon();
    } else {
        // A waiter using this local token must observe its destruction
        // even if another token still holds the object alive.
        mutex.change.notify_all();
    }
    if mutex.opens == 0 {
        table.global.remove(&shared);
    }
    Ok(())
}

unsafe fn timeout(ptr: *const i64) -> Result<Option<Duration>, NTSTATUS> {
    if ptr.is_null() {
        return Ok(None);
    }
    packet(ptr.cast(), 8, false)?;
    let t = ptr.read_unaligned();
    let ticks = if t < 0 {
        t.unsigned_abs()
    } else {
        (t as u64).saturating_sub(now_filetime())
    };
    Ok(Some(Duration::new(
        ticks / 10_000_000,
        (ticks % 10_000_000) as u32 * 100,
    )))
}

unsafe fn acquire(ptr: *mut u8, extended: bool) -> Result<(), NTSTATUS> {
    let len = if extended { 48 } else { 32 };
    packet(ptr, len, true)?;
    let local = ptr.cast::<u32>().read_unaligned();
    let key = ptr.add(8).cast::<u64>().read_unaligned();
    let limit = timeout(ptr.add(16).cast::<*const i64>().read_unaligned())?;
    let data = Buffer::read(ptr, 32, extended, true)?;
    let fence = ptr.add(24).cast::<u64>();
    let result = acquire_key(local, None, key, limit, |mutex, waited| {
        if !data.matches(mutex)
            || (waited
                && (!guest::valid(ptr as usize, len, true)
                    || (data.len != 0 && !guest::valid(data.ptr as usize, data.len, true))))
        {
            return Err(INVALID);
        }
        if !mutex.abandoned && mutex.owner.is_none() && mutex.key == key {
            if data.len != 0 {
                std::ptr::copy_nonoverlapping(mutex.private.as_ptr(), data.ptr, data.len);
            }
            fence.write_unaligned(mutex.fence);
        }
        Ok(())
    });
    if matches!(result, Err(ABANDONED | TIMEOUT)) {
        fence.write_unaligned(0);
    }
    result
}

fn acquire_key(
    local: u32,
    private_share: Option<u32>,
    key: u64,
    limit: Option<Duration>,
    mut validate_and_copy: impl FnMut(&KeyedMutex, bool) -> Result<(), NTSTATUS>,
) -> Result<(), NTSTATUS> {
    let start = Instant::now();
    let owner = OWNER.try_with(|owner| owner.0).map_err(|_| INVALID)?;
    let mut table = registry();
    let mut waited = false;
    loop {
        let mutex = match private_share {
            Some(id) => table.global.get_mut(&id),
            None => table.get(local),
        }
        .ok_or(INVALID)?;
        validate_and_copy(mutex, waited)?;
        if mutex.abandoned {
            return Err(ABANDONED);
        }
        if mutex.owner.is_none() && mutex.key == key {
            mutex.owner = Some((owner, local));
            return Ok(());
        }

        // Wait for the same absolute deadline across unrelated releases,
        // destroyed aliases and spurious wakeups. The Arc keeps the
        // condition variable alive even after the last close.
        let change = Arc::clone(&mutex.change);
        waited = true;
        table = if let Some(limit) = limit {
            let left = limit.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(TIMEOUT);
            }
            change
                .wait_timeout(table, left.min(Duration::from_secs(86400)))
                .unwrap_or_else(|e| e.into_inner())
                .0
        } else {
            change.wait(table).unwrap_or_else(|e| e.into_inner())
        };
    }
}

unsafe fn release(ptr: *mut u8, extended: bool) -> Result<(), NTSTATUS> {
    packet(ptr, if extended { 40 } else { 24 }, false)?;
    let local = ptr.cast::<u32>().read_unaligned();
    let key = ptr.add(8).cast::<u64>().read_unaligned();
    let fence = ptr.add(16).cast::<u64>().read_unaligned();
    let data = Buffer::read(ptr, 24, extended, false)?;
    let mut table = registry();
    let mutex = table.get(local).ok_or(INVALID)?;
    if mutex.abandoned {
        return Err(ABANDONED);
    }
    if !mutex
        .owner
        .is_some_and(|(owner, _)| owner == thread::current().id())
        || !data.matches(mutex)
    {
        return Err(INVALID);
    }
    if data.len != 0 {
        std::ptr::copy_nonoverlapping(data.ptr, mutex.private.as_mut_ptr(), data.len);
    }
    mutex.unlock(key, fence);
    Ok(())
}

fn status(result: Result<(), NTSTATUS>) -> NTSTATUS {
    result.err().unwrap_or(STATUS_SUCCESS)
}

pub unsafe extern "win64" fn NtGdiDdDDICreateKeyedMutex(ptr: *mut u8) -> NTSTATUS {
    status(create(ptr, false))
}
pub unsafe extern "win64" fn NtGdiDdDDICreateKeyedMutex2(ptr: *mut u8) -> NTSTATUS {
    status(create(ptr, true))
}
pub unsafe extern "win64" fn NtGdiDdDDIOpenKeyedMutex(ptr: *mut u8) -> NTSTATUS {
    status(open(ptr, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIOpenKeyedMutex2(ptr: *mut u8) -> NTSTATUS {
    status(open(ptr, true))
}
pub unsafe extern "win64" fn NtGdiDdDDIDestroyKeyedMutex(ptr: *const u8) -> NTSTATUS {
    status(destroy(ptr))
}
pub unsafe extern "win64" fn NtGdiDdDDIAcquireKeyedMutex(ptr: *mut u8) -> NTSTATUS {
    status(acquire(ptr, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIAcquireKeyedMutex2(ptr: *mut u8) -> NTSTATUS {
    status(acquire(ptr, true))
}
pub unsafe extern "win64" fn NtGdiDdDDIReleaseKeyedMutex(ptr: *mut u8) -> NTSTATUS {
    status(release(ptr, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIReleaseKeyedMutex2(ptr: *mut u8) -> NTSTATUS {
    status(release(ptr, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;

    #[test]
    fn local_keys_are_private_per_open_and_abandon_only_on_owner_loss() {
        let share = NtShare::create().unwrap();
        let a = share.open_local().unwrap();
        let b = share.open_local().unwrap();
        assert_eq!(a.acquire(1, 0), TIMEOUT);
        assert_eq!(a.acquire(0, 0), STATUS_SUCCESS);
        assert_eq!(b.release(1), INVALID);
        assert_eq!(b.acquire(0, 1), TIMEOUT);
        assert!(NtShare::retain(a.token).is_err());
        assert_eq!(
            unsafe { destroy((&a.token as *const u32).cast()) },
            Err(INVALID)
        );
        drop(share.open_local().unwrap());
        assert_eq!(a.release(1), STATUS_SUCCESS);
        assert_eq!(b.acquire(1, 0), STATUS_SUCCESS);
        drop(share);
        drop(b);
        assert_eq!(a.acquire(1, 0), ABANDONED);
        let id = a.share.0;
        drop(a);
        assert!(!registry().global.contains_key(&id));
    }

    #[test]
    fn revoked_waiter_cannot_take_a_later_handoff() {
        let share = NtShare::create().unwrap();
        let owner = share.open_local().unwrap();
        let waiter = Arc::new(share.open_local().unwrap());
        assert_eq!(owner.acquire(0, 0), STATUS_SUCCESS);
        let other = waiter.clone();
        let task = thread::spawn(move || other.acquire(1, 5000));
        waiter.revoke();
        assert_eq!(task.join().unwrap(), INVALID);
        assert_eq!(owner.release(1), STATUS_SUCCESS);
        assert_eq!(waiter.acquire(1, 0), INVALID);
        assert_eq!(owner.acquire(1, 0), STATUS_SUCCESS);
    }

    #[test]
    fn local_key_exit_abandons_even_when_the_open_survives() {
        let share = NtShare::create().unwrap();
        let a = share.open_local().unwrap();
        let b = share.open_local().unwrap();
        let a = thread::spawn(move || {
            assert_eq!(a.acquire(0, u32::MAX), STATUS_SUCCESS);
            a
        })
        .join()
        .unwrap();
        assert_eq!(b.acquire(0, 0), ABANDONED);
        assert_eq!(a.release(1), ABANDONED);
    }

    unsafe fn make(key: u64) -> (u32, u32) {
        let mut storage = [0xadu8; 18];
        let p = storage.as_mut_ptr().add(1);
        p.cast::<u64>().write_unaligned(key);
        assert_eq!(NtGdiDdDDICreateKeyedMutex(p), STATUS_SUCCESS);
        assert_eq!((storage[0], storage[17]), (0xad, 0xad));
        assert_eq!(p.cast::<u64>().read_unaligned(), key);
        let [shared, local] = p.add(8).cast::<[u32; 2]>().read_unaligned();
        assert_eq!(shared & 63, 2);
        assert_eq!(local & 63, 0);
        assert_ne!(local & 0xc000_0000, 0);
        (shared, local)
    }

    unsafe fn alias(shared: u32) -> u32 {
        let mut p = [shared, 0xaaaa_aaaa];
        assert_eq!(
            NtGdiDdDDIOpenKeyedMutex(p.as_mut_ptr().cast()),
            STATUS_SUCCESS
        );
        assert_eq!(p[0], shared);
        p[1]
    }

    unsafe fn close(local: u32) -> NTSTATUS {
        NtGdiDdDDIDestroyKeyedMutex((&local as *const u32).cast())
    }

    unsafe fn take(local: u32, key: u64, timeout: i64) -> (NTSTATUS, u64) {
        let mut when = [0u8; 9];
        let ticks = when.as_mut_ptr().add(1).cast::<i64>();
        ticks.write_unaligned(timeout);
        let mut raw = [0xbfu8; 34];
        let p = raw.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(local);
        p.add(8).cast::<u64>().write_unaligned(key);
        p.add(16).cast::<*const i64>().write_unaligned(ticks);
        let status = NtGdiDdDDIAcquireKeyedMutex(p);
        assert_eq!(p.add(8).cast::<u64>().read_unaligned(), key);
        assert_eq!(ticks.read_unaligned(), timeout);
        assert_eq!((raw[0], raw[33]), (0xbf, 0xbf));
        (status, p.add(24).cast::<u64>().read_unaligned())
    }

    unsafe fn give(local: u32, key: u64, fence: u64) -> NTSTATUS {
        let mut p = [local as u64, key, fence];
        let status = NtGdiDdDDIReleaseKeyedMutex(p.as_mut_ptr().cast());
        assert_eq!(p, [local as u64, key, fence]);
        status
    }

    #[test]
    fn lifetime_timeout_and_abandonment_are_shared_between_handles() {
        unsafe {
            assert_eq!(NtGdiDdDDICreateKeyedMutex(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIDestroyKeyedMutex(null()), INVALID);
            assert_eq!(NtGdiDdDDIAcquireKeyedMutex(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIReleaseKeyedMutex(null_mut()), INVALID);
            let key = 0xabcd_1234_0000_0004;
            let (shared, local) = make(key);
            let second = alias(shared);
            assert_ne!(local, second);
            assert_eq!(close(shared), INVALID);
            assert_eq!(take(shared, key, 0), (INVALID, 0xbfbf_bfbf_bfbf_bfbf));
            assert_eq!(take(local, 4, 0), (TIMEOUT, 0));
            assert_eq!(take(local, key, 0), (STATUS_SUCCESS, 0));
            assert_eq!(take(local, key, -10_000), (TIMEOUT, 0));
            assert_eq!(take(second, key, 1), (TIMEOUT, 0));
            assert_eq!(give(local, 2, u64::MAX), STATUS_SUCCESS);
            assert_eq!(give(local, 3, 4), INVALID);
            assert_eq!(take(second, 2, 0), (STATUS_SUCCESS, u64::MAX));
            assert_eq!(close(second), STATUS_SUCCESS);
            assert_eq!(close(second), INVALID);
            assert_eq!(take(local, 2, 0), (ABANDONED, 0));
            assert_eq!(take(local, 3, 0), (ABANDONED, 0));
            assert_eq!(give(local, 4, 5), ABANDONED);
            assert_eq!(close(local), STATUS_SUCCESS);
            let mut stale = [shared, 0xffff_ffff];
            assert_eq!(NtGdiDdDDIOpenKeyedMutex(stale.as_mut_ptr().cast()), INVALID);
            assert_eq!(stale, [shared, 0xffff_ffff]);
        }
    }

    #[test]
    fn handoff_checks_thread_ownership_and_exit_wakes_waiters() {
        unsafe {
            let (shared, local) = make(55);
            let peer = alias(shared);
            assert_eq!(take(local, 55, 0), (STATUS_SUCCESS, 0));
            let (tx, rx) = mpsc::channel();
            let thread = thread::spawn(move || {
                assert_eq!(give(local, 66, 77), INVALID);
                tx.send(()).unwrap();
                let got = take(peer, 66, -50_000_000);
                tx.send(()).unwrap();
                // Returning while owned must leave the mutex abandoned.
                got
            });
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(matches!(
                rx.recv_timeout(Duration::from_millis(10)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ));
            assert_eq!(give(local, 66, 77), STATUS_SUCCESS);
            assert_eq!(take(local, 55, -50_000_000), (ABANDONED, 0));
            assert_eq!(thread.join().unwrap(), (STATUS_SUCCESS, 77));
            assert_eq!(close(peer), STATUS_SUCCESS);
            assert_eq!(close(local), STATUS_SUCCESS);
        }
    }

    #[test]
    fn closing_the_waiting_handle_cancels_only_its_wait() {
        unsafe {
            let (shared, local) = make(9);
            let peer = alias(shared);
            let blocked = thread::spawn(move || take(peer, 10, -50_000_000));
            // Observe the extra Arc held across the condvar wait. Taking
            // the registry lock also guarantees that the waiter released it.
            let deadline = Instant::now() + Duration::from_secs(3);
            while Arc::strong_count(&registry().global[&shared].change) == 1 {
                assert!(Instant::now() < deadline, "waiter failed to park");
                thread::yield_now();
            }
            assert_eq!(close(peer), STATUS_SUCCESS);
            assert_eq!(blocked.join().unwrap(), (INVALID, 0xbfbf_bfbf_bfbf_bfbf));
            assert_eq!(take(local, 9, 0), (STATUS_SUCCESS, 0));
            assert_eq!(give(local, 10, 88), STATUS_SUCCESS);
            let next = alias(shared);
            assert_eq!(take(next, 10, 0), (STATUS_SUCCESS, 88));
            assert_eq!(give(next, 11, 89), STATUS_SUCCESS);
            assert_eq!(close(next), STATUS_SUCCESS);
            assert_eq!(close(local), STATUS_SUCCESS);
        }
    }

    #[test]
    fn private_metadata_flows_from_create_or_first_open_and_release_to_acquire() {
        unsafe {
            let mut raw = [0xabu8; 50];
            let p = raw.as_mut_ptr().add(1);
            let initial = [6u8, 41, 57, 85];
            let mut other = [0xdau8; 4];
            let mut output = [0xadu8; 6];
            p.cast::<u64>().write_unaligned(99);
            p.add(16)
                .cast::<*const u8>()
                .write_unaligned(initial.as_ptr());
            p.add(24).cast::<u32>().write_unaligned(4);
            p.add(28).cast::<u32>().write_unaligned(2);
            assert_eq!(NtGdiDdDDICreateKeyedMutex2(p), INVALID);
            assert_eq!(
                p.add(8).cast::<u64>().read_unaligned(),
                0xabab_abab_abab_abab
            );
            p.add(28).cast::<u32>().write_unaligned(1);
            assert_eq!(NtGdiDdDDICreateKeyedMutex2(p), STATUS_SUCCESS);
            let [shared, local] = p.add(8).cast::<[u32; 2]>().read_unaligned();
            assert_eq!(shared, 0);
            let mut guessed = [local | 2, 0xaaaa_aaaa];
            assert_eq!(
                NtGdiDdDDIOpenKeyedMutex(guessed.as_mut_ptr().cast()),
                INVALID
            );
            assert_eq!(guessed[1], 0xaaaa_aaaa);
            let keep = NtShare::retain(local).unwrap();
            assert_eq!(close(local), STATUS_SUCCESS);
            let peer = keep
                .open(output.as_mut_ptr().add(1), initial.len())
                .unwrap();
            drop(keep);
            assert_eq!(&output[1..5], &initial);
            assert_eq!(take(peer, 99, 0), (STATUS_SUCCESS, 0));
            assert_eq!(close(peer), STATUS_SUCCESS);
            output.fill(0xad);
            p.add(28).cast::<u32>().write_unaligned(0);
            assert_eq!(NtGdiDdDDICreateKeyedMutex2(p), STATUS_SUCCESS);
            let [shared, local] = p.add(8).cast::<[u32; 2]>().read_unaligned();
            p.cast::<u32>().write_unaligned(shared);
            p.add(8).cast::<*const u8>().write_unaligned(null());
            p.add(16).cast::<u32>().write_unaligned(4);
            assert_eq!(NtGdiDdDDIOpenKeyedMutex2(p), INVALID);
            p.add(8)
                .cast::<*mut u8>()
                .write_unaligned(other.as_mut_ptr());
            p.add(16).cast::<u32>().write_unaligned(3);
            assert_eq!(NtGdiDdDDIOpenKeyedMutex2(p), INVALID);
            p.add(16).cast::<u32>().write_unaligned(4);
            assert_eq!(NtGdiDdDDIOpenKeyedMutex2(p), STATUS_SUCCESS);
            assert_eq!(other, [0xda; 4]);
            let peer = p.add(4).cast::<u32>().read_unaligned();

            let poll = 0i64;
            let acquire_packet = |handle, key| {
                p.cast::<u32>().write_unaligned(handle);
                p.add(8).cast::<u64>().write_unaligned(key);
                p.add(16).cast::<*const i64>().write_unaligned(&poll);
                p.add(40).cast::<u32>().write_unaligned(4);
            };
            acquire_packet(peer, 99);
            p.add(32)
                .cast::<*mut u8>()
                .write_unaligned(output.as_mut_ptr().add(1));
            assert_eq!(NtGdiDdDDIAcquireKeyedMutex2(p), STATUS_SUCCESS);
            assert_eq!(&output[1..5], &initial);
            assert_eq!(p.add(24).cast::<u64>().read_unaligned(), 0);
            p.add(8).cast::<u64>().write_unaligned(112);
            p.add(16).cast::<u64>().write_unaligned(113);
            p.add(24)
                .cast::<*mut u8>()
                .write_unaligned(other.as_mut_ptr());
            p.add(32).cast::<u32>().write_unaligned(3);
            assert_eq!(NtGdiDdDDIReleaseKeyedMutex2(p), INVALID);
            p.add(32).cast::<u32>().write_unaligned(4);
            assert_eq!(NtGdiDdDDIReleaseKeyedMutex2(p), STATUS_SUCCESS);
            acquire_packet(local, 112);
            p.add(32)
                .cast::<*mut u8>()
                .write_unaligned(output.as_mut_ptr().add(1));
            assert_eq!(NtGdiDdDDIAcquireKeyedMutex2(p), STATUS_SUCCESS);
            assert_eq!(&output[1..5], &other);
            assert_eq!(p.add(24).cast::<u64>().read_unaligned(), 113);
            assert_eq!(give(local, 35, 44), STATUS_SUCCESS);
            assert_eq!(close(local), STATUS_SUCCESS);
            assert_eq!(close(peer), STATUS_SUCCESS);

            let (shared, local) = make(14);
            p.cast::<u32>().write_unaligned(shared);
            p.add(8)
                .cast::<*const u8>()
                .write_unaligned(initial.as_ptr());
            p.add(16).cast::<u32>().write_unaligned(4);
            assert_eq!(NtGdiDdDDIOpenKeyedMutex2(p), STATUS_SUCCESS);
            let peer = p.add(4).cast::<u32>().read_unaligned();
            acquire_packet(local, 14);
            p.add(32)
                .cast::<*mut u8>()
                .write_unaligned(output.as_mut_ptr().add(1));
            assert_eq!(NtGdiDdDDIAcquireKeyedMutex2(p), STATUS_SUCCESS);
            assert_eq!(&output[1..5], &initial);
            assert_eq!((output[0], output[5]), (0xad, 0xad));
            assert_eq!((raw[0], raw[49]), (0xab, 0xab));
            assert_eq!(give(local, 0, 0), STATUS_SUCCESS);
            assert_eq!(close(local), STATUS_SUCCESS);
            assert_eq!(close(peer), STATUS_SUCCESS);
        }
    }
}
