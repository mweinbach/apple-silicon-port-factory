//! Win64 synchronization object packets and CPU fence waits. See Wine
//! 12.0-rc2 dlls/win32u/{d3dkmt,tests/d3dkmt}.c and include/d3dukmdt.h
//! (Rémi Bernon, Zhiyi Zhang, Henri Verbeet, LGPL-2.1-or-later).
//!
//! CPU waits use the native test cases, including WaitAny, async events,
//! and explicit fence rewinds. Notification is decided under the registry
//! lock, so a rewind cannot consume a wake before a waiter sees it.

use super::*;
use crate::handles::{self, Event};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar};

const SHARED: u32 = 1;
const NT_ONLY: u32 = 2;
const NO_SIGNAL: u32 = 16;
const NO_WAIT: u32 = 32;
const NO_GPU_ACCESS: u32 = 128;
const REWIND: u32 = 4;

pub(in crate::misc::win32u) enum Kind {
    Mutex,
    Semaphore(u32),
    Fence,
    Notification(Arc<Event>),
    Monitored,
}

pub(in crate::misc::win32u) struct Object {
    pub(super) luid: u64,
    global: u32,
    flags: u32,
    pub(in crate::misc::win32u) kind: Kind,
    // A separately allocated, stable 64-bit cell. It is the guest CPU
    // fence address, never a GPU virtual address or a pointer to this object.
    pub(in crate::misc::win32u) value: Box<AtomicU64>,
}

impl Object {
    unsafe fn publish_fence(&self, p: *mut u8, offset: usize) {
        if matches!(self.kind, Kind::Monitored) {
            write(p, offset, self.value.as_ptr());
            write(p, offset + 8, 0u64);
        }
    }
}

pub(in crate::misc::win32u) struct Local {
    pub(super) device: Option<u32>,
    pub(in crate::misc::win32u) object: Arc<Object>,
    reshare: bool,
    flags: u32,
}

impl Local {
    pub(in crate::misc::win32u) fn gpu_usable(&self, device: u32, luid: u64, signal: bool) -> Result {
        if self.flags & NO_GPU_ACCESS != 0 {
            return Err(ACCESS_DENIED);
        }
        self.usable(device, luid, signal)
    }

    pub(super) fn share(&self) -> Result<Arc<Object>> {
        if !self.reshare || self.object.flags & NT_ONLY == 0 {
            return Err(INVALID);
        }
        Ok(Arc::clone(&self.object))
    }

    pub(super) fn usable(&self, device: u32, luid: u64, signal: bool) -> Result {
        if self.device.is_some_and(|h| h != device) || self.object.luid != luid {
            return Err(INVALID);
        }
        // Access restrictions apply to this device's open, not to
        // unrelated device handles for the same shared object.
        if self.flags & if signal { NO_SIGNAL } else { NO_WAIT } != 0 {
            return Err(ACCESS_DENIED);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(in crate::misc::win32u) struct Table {
    pub(in crate::misc::win32u) local: HashMap<u32, Local>,
    pending: Vec<Wait>,
    pub(super) redirected: redirect472::Queue,
}

impl Table {
    pub(super) fn close(&mut self, token: u32) -> Result {
        self.local.remove(&token).ok_or(INVALID)?;
        self.pending.retain(|wait| {
            if !wait.values.iter().any(|value| value.token == token) {
                return true;
            }
            wait.complete(INVALID);
            false
        });
        self.redirected.revoke_sync(token);
        Ok(())
    }

    pub(super) fn remove_device(&mut self, device: u32) {
        self.local.retain(|_, local| local.device != Some(device));
        self.pending.retain(|wait| {
            if wait.device != device {
                return true;
            }
            wait.complete(REMOVED);
            false
        });
        self.redirected.revoke_device(device);
    }

    pub(super) fn notify(&mut self) {
        self.pending.retain(|wait| {
            if !wait.ready() {
                return true;
            }
            wait.complete(STATUS_SUCCESS);
            false
        });
        self.redirected.notify_ready();
    }
}

struct Threshold {
    token: u32,
    object: Arc<Object>,
    value: u64,
}

#[derive(Default)]
struct Completion {
    status: Mutex<Option<NTSTATUS>>,
    changed: Condvar,
}

impl Completion {
    fn wait(&self) -> Result {
        let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(value) = *status {
                return if value == STATUS_SUCCESS {
                    Ok(())
                } else {
                    Err(value)
                };
            }
            status = self.changed.wait(status).unwrap_or_else(|e| e.into_inner());
        }
    }
}

enum Notification {
    Async(Arc<Event>),
    Sync(Arc<Completion>),
}

struct Wait {
    device: u32,
    values: Vec<Threshold>,
    any: bool,
    notification: Notification,
}

impl Wait {
    fn ready(&self) -> bool {
        let reached = |t: &Threshold| t.object.value.load(Ordering::Acquire) >= t.value;
        if self.any {
            self.values.iter().any(reached)
        } else {
            self.values.iter().all(reached)
        }
    }

    fn complete(&self, result: NTSTATUS) {
        match &self.notification {
            Notification::Async(event) if result == STATUS_SUCCESS => event.set(),
            Notification::Async(_) => (),
            Notification::Sync(done) => {
                *done.status.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                done.changed.notify_one();
            }
        }
    }
}

unsafe fn create(p: *mut u8, v2: bool) -> Result {
    packet(p, if v2 { 96 } else { 76 }, true)?;
    let device = read::<u32>(p, 0);
    let ty = read::<u32>(p, if v2 { 8 } else { 4 });
    let flags = if v2 { read::<u32>(p, 12) } else { 0 };
    let input = if v2 { 16 } else { 8 };
    if (!v2 && ty > 2)
        || flags & (SHARED | NT_ONLY) == NT_ONLY
        || flags & (NO_WAIT | NO_SIGNAL) == NO_WAIT | NO_SIGNAL
    {
        return Err(INVALID);
    }
    if flags & !(SHARED | NT_ONLY | NO_WAIT | NO_SIGNAL | NO_GPU_ACCESS) != 0 {
        return Err(unsupported("cross-adapter or pipeline-specific sync flags"));
    }
    let mut table = registry();
    let luid = table.device(device)?.luid;
    let (kind, initial) = match ty {
        1 => (Kind::Mutex, (read::<i32>(p, input) != 0) as u64),
        2 => {
            let [max, current] = read::<[u32; 2]>(p, input);
            if max == 0 || current > max {
                return Err(INVALID);
            }
            (Kind::Semaphore(max), current as u64)
        }
        3 => (Kind::Fence, read::<u64>(p, input)),
        4 => {
            let event = handles::get_as::<Event>(read(p, input)).ok_or(INVALID_HANDLE)?;
            (Kind::Notification(event), 0)
        }
        5 => (Kind::Monitored, read::<u64>(p, input)),
        _ => return Err(INVALID),
    };
    table.sync.local.try_reserve(1).map_err(|_| NO_MEMORY)?;
    let token = table.token()?;
    let global = if flags & (SHARED | NT_ONLY) == SHARED {
        token | 2
    } else {
        0
    };
    let object = Arc::new(Object {
        luid,
        global,
        flags,
        kind,
        value: Box::new(AtomicU64::new(initial)),
    });
    object.publish_fence(p, 24);
    if flags & SHARED != 0 {
        write(p, 80, global);
    }
    table.sync.local.insert(
        token,
        Local {
            device: Some(device),
            object,
            reshare: true,
            flags,
        },
    );
    write(p, if v2 { 88 } else { 72 }, token);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreateSynchronizationObject(p: *mut u8) -> NTSTATUS {
    status(create(p, false))
}
pub unsafe extern "win64" fn NtGdiDdDDICreateSynchronizationObject2(p: *mut u8) -> NTSTATUS {
    status(create(p, true))
}

pub unsafe extern "win64" fn NtGdiDdDDIDestroySynchronizationObject(p: *const u8) -> NTSTATUS {
    if packet(p, 4, false).is_err() {
        return INVALID;
    }
    let token = read::<u32>(p, 0);
    let mut table = registry();
    if table.paging.values().any(|q| q.fence == token)
        || table.hw_queues.values().any(|q| q.progress_fence == token)
    {
        return INVALID;
    }
    status(table.sync.close(token))
}

pub(super) fn create_paging_fence(table: &mut Registry, device: u32) -> Result<(u32, *mut u64)> {
    let sync = Arc::new(Object {
        luid: table.device(device)?.luid,
        global: 0,
        flags: NO_SIGNAL,
        kind: Kind::Monitored,
        value: Box::new(AtomicU64::new(0)),
    });
    let address = sync.value.as_ptr();
    let token = alias(table, Some(device), sync, false, NO_SIGNAL)?;
    Ok((token, address))
}

pub(super) fn alias(
    table: &mut Registry,
    device: Option<u32>,
    object: Arc<Object>,
    reshare: bool,
    flags: u32,
) -> Result<u32> {
    if let Some(dev) = device {
        if table.device(dev)?.luid != object.luid {
            return Err(INVALID);
        }
    }
    table.sync.local.try_reserve(1).map_err(|_| NO_MEMORY)?;
    let token = table.token()?;
    table.sync.local.insert(
        token,
        Local {
            device,
            object,
            reshare,
            flags,
        },
    );
    Ok(token)
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenSynchronizationObject(p: *mut u8) -> NTSTATUS {
    if packet(p, 72, true).is_err() {
        return INVALID;
    }
    let global = read::<u32>(p, 0);
    if global & 63 != 2 {
        return INVALID;
    }
    let mut table = registry();
    let Some(object) = table
        .sync
        .local
        .values()
        .find(|s| s.object.global == global)
        .map(|s| Arc::clone(&s.object))
    else {
        return INVALID;
    };
    match alias(&mut table, None, object, false, 0) {
        Ok(token) => {
            write(p, 4, token);
            STATUS_SUCCESS
        }
        Err(error) => error,
    }
}

unsafe fn open_nt(p: *mut u8, v2: bool) -> Result {
    packet(p, if v2 { 88 } else { 16 }, true)?;
    let device = if v2 { Some(read::<u32>(p, 8)) } else { None };
    let flags = if v2 { read::<u32>(p, 12) } else { 0 };
    if flags & !(SHARED | NT_ONLY | NO_WAIT | NO_SIGNAL | NO_GPU_ACCESS) != 0
        || flags & (NO_WAIT | NO_SIGNAL) == NO_WAIT | NO_SIGNAL
    {
        return Err(INVALID);
    }
    let mut table = registry();
    if let Some(device) = device {
        table.device(device)?;
    }
    let shared = share::lookup(read(p, 0))?;
    let object = shared.sync_only()?;
    let token = alias(&mut table, device, Arc::clone(object), v2, flags)?;
    if v2 {
        object.publish_fence(p, 24);
    }
    write(p, if v2 { 16 } else { 8 }, token);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenSyncObjectFromNtHandle(p: *mut u8) -> NTSTATUS {
    status(open_nt(p, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIOpenSyncObjectFromNtHandle2(p: *mut u8) -> NTSTATUS {
    status(open_nt(p, true))
}

unsafe fn thresholds(
    table: &Registry,
    p: *const u8,
    signal: bool,
) -> Result<(u32, Vec<Threshold>)> {
    let [device, count] = read::<[u32; 2]>(p, 0);
    let luid = table.device(device)?.luid;
    let count = count as usize;
    let tokens = read::<*const u32>(p, 8);
    let values = read::<*const u64>(p, 16);
    if count == 0 || count > table.sync.local.len() {
        return Err(INVALID);
    }
    packet(tokens.cast(), count * 4, false)?;
    packet(values.cast(), count * 8, false)?;
    let mut seen = std::collections::HashSet::new();
    seen.try_reserve(count).map_err(|_| NO_MEMORY)?;
    let mut targets = Vec::new();
    targets.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
    for index in 0..count {
        let token = tokens.add(index).read_unaligned();
        let local = table.sync.local.get(&token).ok_or(INVALID)?;
        local.usable(device, luid, signal)?;
        let object = &local.object;
        if !matches!(object.kind, Kind::Monitored) || !seen.insert(Arc::as_ptr(object)) {
            return Err(INVALID);
        }
        let value = values.add(index).read_unaligned();
        targets.push(Threshold {
            token,
            object: Arc::clone(object),
            value,
        });
    }
    Ok((device, targets))
}

unsafe fn signal_cpu(p: *const u8) -> Result {
    packet(p, 32, false)?;
    let flags = read::<u32>(p, 24);
    if flags & !REWIND != 0 {
        return Err(INVALID);
    }
    let mut table = registry();
    let (_, values) = thresholds(&table, p, true)?;
    if flags & REWIND == 0
        && values
            .iter()
            .any(|v| v.value < v.object.value.load(Ordering::Acquire))
    {
        return Err(INVALID);
    }
    for value in &values {
        value.object.value.store(value.value, Ordering::Release);
    }
    table.advance();
    Ok(())
}

unsafe fn wait_cpu(p: *const u8) -> Result {
    packet(p, 40, false)?;
    let flags = read::<u32>(p, 32);
    if flags > 1 {
        return Err(INVALID);
    }
    let mut table = registry();
    let (device, values) = thresholds(&table, p, false)?;
    let event = read::<HANDLE>(p, 24);
    let notification = if event.is_null() {
        Notification::Sync(Arc::new(Completion::default()))
    } else {
        Notification::Async(handles::get_as::<Event>(event).ok_or(INVALID_HANDLE)?)
    };
    let wait = Wait {
        device,
        values,
        any: flags != 0,
        notification,
    };
    if wait.ready() {
        drop(table);
        wait.complete(STATUS_SUCCESS);
        return Ok(());
    }
    let blocking = match &wait.notification {
        Notification::Sync(done) => Some(Arc::clone(done)),
        Notification::Async(_) => None,
    };
    table.sync.pending.try_reserve(1).map_err(|_| NO_MEMORY)?;
    table.sync.pending.push(wait);
    drop(table);
    if let Some(done) = blocking {
        done.wait()?;
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDISignalSynchronizationObjectFromCpu(
    p: *const u8,
) -> NTSTATUS {
    status(signal_cpu(p))
}
pub unsafe extern "win64" fn NtGdiDdDDIWaitForSynchronizationObjectFromCpu(
    p: *const u8,
) -> NTSTATUS {
    status(wait_cpu(p))
}
