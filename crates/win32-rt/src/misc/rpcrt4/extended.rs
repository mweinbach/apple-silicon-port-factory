//! Local, application-supplied extended RPC error records.
//!
//! Layout and constants adapted from Wine 12.0-rc2 include/rpcasync.h,
//! Copyright 2007 Francois Gouget. LGPL-2.1-or-later.
//! The RpcError* entries in dlls/rpcrt4/rpcrt4_main.c (Copyright 2000
//! Huw D M Davies for CodeWeavers) are stubs. The local chain, snapshot
//! and ownership semantics follow Microsoft's RpcErrorAddRecord,
//! RpcErrorGetNextRecord and Understanding Extended Error Information.

pub(super) mod blob;

use super::ndr::stub::{access, set};
use super::{binding, ndr, readable_slot, writable_slot, INVALID_ARG, OK, OUT_OF_MEMORY};
use crate::thread::{self, ThreadObj};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

const ENTRY_NOT_FOUND: i32 = 1761;
const BUFFER_TOO_SMALL: i32 = 122;
const VERSION: u32 = 1;
const USE_FILE_TIME: u16 = 4;
const APPLICATION: u32 = 1;

// Win64 user-mode RPC_EXTENDED_ERROR_INFO. The final parameter array is
// variable length, including for callers which provide no parameter slots.
const COMPUTER_NAME: usize = 8;
const PROCESS_ID: usize = 16;
const TIME: usize = 20;
const COMPONENT: usize = 36;
const STATUS: usize = 40;
const LOCATION: usize = 44;
const FLAGS: usize = 46;
const COUNT: usize = 48;
const PARAMS: usize = 56;
const MAX_PARAMS: usize = 4;
const PARAM_SIZE: usize = 24;
const VALUE: usize = 8;

type Result<T> = std::result::Result<T, i32>;

enum Parameter {
    Ansi(Vec<u8>),
    Wide(Vec<u16>),
    Long(i32),
    Short(i16),
    Pointer(u64),
    None,
}

struct Record {
    status: u32,
    pid: u32,
    timestamp: u64,
    params: Vec<Parameter>,
}

// A Windows thread can move between cooperative host workers. Follow its
// ThreadObj across the handoff, including when a host thread is adopted.
struct Chain {
    owner: Weak<ThreadObj>,
    records: Vec<Arc<Record>>,
}

static CHAINS: OnceLock<Mutex<HashMap<u64, Chain>>> = OnceLock::new();

// Adopted native threads may not run the normal guest detach hook. Native
// TLS is only for final cleanup. The chain itself follows its guest owner.
struct OnExit(Cell<u64>);

thread_local! {
    static ON_EXIT: OnExit = const { OnExit(Cell::new(0)) };
}

impl Drop for OnExit {
    fn drop(&mut self) {
        // Late TLS teardown cannot use the thread's TEB or deferred locks.
        if let Some(chains) = CHAINS.get() {
            chains
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.0.get());
        }
    }
}

unsafe fn field<T: Copy>(base: usize, offset: usize) -> Result<T> {
    ndr::read(base, offset).map_err(|_| INVALID_ARG)
}

unsafe fn request(base: usize) -> Result<(usize, bool)> {
    if field::<u32>(base, 0)? != VERSION {
        return Err(INVALID_ARG);
    }
    let flags = field::<u16>(base, FLAGS)?;
    let count = field::<i32>(base, COUNT)? as usize;
    if count > MAX_PARAMS || !matches!(flags, 0 | USE_FILE_TIME) {
        return Err(INVALID_ARG);
    }
    Ok((count, flags == USE_FILE_TIME))
}

unsafe fn string<T: binding::Unit>(p: *const T) -> Result<Vec<T>> {
    if p.is_null() {
        return Err(INVALID_ARG);
    }
    let mut units = binding::component(p)?;
    units.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
    units.push(0.into());
    Ok(units)
}

impl Record {
    unsafe fn capture(base: usize) -> Result<Self> {
        let (count, _) = request(base)?;
        if field::<usize>(base, COMPUTER_NAME)? != 0
            || field::<u32>(base, PROCESS_ID)? != 0
            || field::<u32>(base, COMPONENT)? != 0
            || field::<u16>(base, LOCATION)? != 0
        {
            return Err(INVALID_ARG);
        }
        let status = field(base, STATUS)?;
        let mut params = Vec::new();
        params.try_reserve_exact(count).map_err(|_| OUT_OF_MEMORY)?;
        for i in 0..count {
            let offset = PARAMS + i * PARAM_SIZE;
            let value = offset + VALUE;
            params.push(match field::<u32>(base, offset)? {
                1 => Parameter::Ansi(string(field(base, value)?)?),
                2 => Parameter::Wide(string(field(base, value)?)?),
                3 => Parameter::Long(field(base, value)?),
                4 => Parameter::Short(field(base, value)?),
                5 => Parameter::Pointer(field(base, value)?),
                6 => Parameter::None,
                // eeptBinary is reserved for the RPC runtime.
                _ => return Err(INVALID_ARG),
            });
        }
        Ok(Self {
            status,
            pid: std::process::id(),
            timestamp: crate::types::now_filetime(),
            params,
        })
    }

    unsafe fn emit(&self, out: usize, copy: bool, file_time: bool) -> Result<()> {
        // Prepare every caller-owned string before publishing any pointer.
        // A failed copy must leave both the output and cursor unchanged.
        let mut values = [(0u32, 0u64); MAX_PARAMS];
        for (i, parameter) in self.params.iter().enumerate() {
            let value = match parameter {
                Parameter::Ansi(units) => export_string(units, copy).map(|p| (1, p)),
                Parameter::Wide(units) => export_string(units, copy).map(|p| (2, p)),
                Parameter::Long(v) => Ok((3, *v as u32 as u64)),
                Parameter::Short(v) => Ok((4, *v as u16 as u64)),
                Parameter::Pointer(v) => Ok((5, *v)),
                Parameter::None => Ok((6, 0)),
            };
            match value {
                Ok(pair) => values[i] = pair,
                Err(error) => {
                    if copy {
                        for &(kind, address) in &values[..i] {
                            if matches!(kind, 1 | 2) {
                                crate::heap::free(address as _);
                            }
                        }
                    }
                    return Err(error);
                }
            }
        }
        // Only machine boundaries carry ComputerName. Local application
        // records have no runtime detection location or missing records.
        set(out, COMPUTER_NAME, 0usize);
        set(out, PROCESS_ID, self.pid);
        if file_time {
            set(out, TIME, self.timestamp);
        } else {
            set(
                out,
                TIME,
                crate::kernel32::time::filetime_to_systemtime(self.timestamp),
            );
        }
        set(out, COMPONENT, APPLICATION);
        set(out, STATUS, self.status);
        set(out, LOCATION, 0u16);
        set(out, FLAGS, 0u16);
        set(out, COUNT, self.params.len() as i32);
        for (i, &(kind, value)) in values[..self.params.len()].iter().enumerate() {
            let offset = PARAMS + i * PARAM_SIZE;
            set(out, offset, kind);
            set(out, offset + VALUE, value);
        }
        Ok(())
    }
}

// CopyStrings=FALSE borrows immutable, NUL-terminated data pinned by the
// snapshot. TRUE gives the caller individual process-heap allocations.
unsafe fn export_string<T: Copy>(units: &[T], copy: bool) -> Result<u64> {
    if !copy {
        return Ok(units.as_ptr() as u64);
    }
    let dst = crate::heap::alloc(size_of_val(units), false).cast::<T>();
    if dst.is_null() {
        return Err(OUT_OF_MEMORY);
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len());
    Ok(dst as u64)
}

pub(super) unsafe fn add(info: *const u8) -> i32 {
    let record = match Record::capture(info as usize) {
        Ok(record) => record,
        Err(status) => return status,
    };
    let owner = thread::ensure_current_thread_object();
    if owner.pthread.load(Ordering::Acquire) == libc::pthread_self() as usize {
        ON_EXIT.with(|guard| guard.0.set(owner.obj_id));
    }
    let mut chains = thread::defer_lock(CHAINS.get_or_init(Default::default));
    if !chains.contains_key(&owner.obj_id) {
        // A forcibly terminated thread can bypass normal DLL teardown.
        chains.retain(|_, chain| {
            chain.owner.upgrade().is_some_and(|t| {
                // A live external thread handle can outlast the host
                // pthread, even if that guest's TEB has not yet cleared.
                t.pthread.load(Ordering::Acquire) != 0 && t.teb.load(Ordering::Acquire) != 0
            })
        });
        if chains.try_reserve(1).is_err() {
            return OUT_OF_MEMORY;
        }
    }
    let chain = chains.entry(owner.obj_id).or_insert_with(|| Chain {
        owner: Arc::downgrade(&owner),
        records: Vec::new(),
    });
    if chain.records.len() >= i32::MAX as usize || chain.records.try_reserve(1).is_err() {
        return OUT_OF_MEMORY;
    }
    chain.records.push(Arc::new(record));
    OK
}

// The local transport executes the manager on the caller's physical
// thread. Give it an independent extended-error chain just as a separate
// server worker would have. A successful call restores the caller's chain.
static PROPAGATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn turn_on() -> i32 {
    PROPAGATE.store(true, Ordering::Release);
    OK
}

pub(super) fn propagation_enabled() -> bool {
    PROPAGATE.load(Ordering::Acquire)
}

pub(super) fn latest() -> i32 {
    let (Some(chains), Some(owner)) = (CHAINS.get(), thread::current_thread_object()) else {
        return OK;
    };
    thread::defer_lock(chains)
        .get(&owner.obj_id)
        .and_then(|chain| chain.records.last())
        .map_or(OK, |record| record.status as i32)
}

pub(super) struct Dispatch {
    thread: u64,
    caller: Option<Chain>,
    propagate: bool,
}

impl Dispatch {
    pub(super) fn enter() -> Self {
        let thread = thread::ensure_current_thread_object().obj_id;
        let caller = CHAINS
            .get()
            .and_then(|chains| thread::defer_lock(chains).remove(&thread));
        Self {
            thread,
            caller,
            propagate: PROPAGATE.load(Ordering::Acquire),
        }
    }
    pub(super) fn succeeded(&mut self) {
        self.propagate = false;
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        let Some(chains) = CHAINS.get() else { return };
        let mut chains = thread::defer_lock(chains);
        if self.propagate
            && chains
                .get(&self.thread)
                .is_some_and(|chain| !chain.records.is_empty())
        {
            // Only application-supplied records can cross this boundary.
            // Snapshots previously leased by a caller keep their own Arcs.
            return;
        }
        if let Some(previous) = self.caller.take() {
            chains.insert(self.thread, previous);
        } else {
            chains.remove(&self.thread);
        }
    }
}

pub(super) fn clear() {
    let Some(chains) = CHAINS.get() else { return };
    if let Some(owner) = thread::current_thread_object() {
        thread::defer_lock(chains).remove(&owner.obj_id);
    }
}

// Win64 RPC_ERROR_ENUM_HANDLE is opaque to callers. Publish a private tag,
// caller slot and generation, never pointers to native ownership metadata.
type Token = [usize; 3];
const _: () = assert!(size_of::<Token>() == 24);

struct Snapshot {
    token: Token,
    records: Vec<Arc<Record>>,
    position: Cell<usize>,
}

#[derive(Default)]
struct Enumerations {
    last: usize,
    active: HashMap<usize, Snapshot>,
}

static ENUMS: LazyLock<Mutex<Enumerations>> = LazyLock::new(Default::default);

impl Enumerations {
    // An enumeration owns its complete caller slot until End. A restart
    // can replace that exact slot. Reject partial overlap with any live
    // slot, which would otherwise destroy its token and leak its snapshot.
    fn output(&self, base: usize, bytes: usize, restart: bool) -> bool {
        if access(base, bytes, true).is_err() {
            return false;
        }
        let first = base.saturating_sub(size_of::<Token>() - 1);
        let end = base + bytes;
        // At most 175 unaligned starts can overlap a Win64 record. Cap
        // the scan even when many other enumerations are still live.
        if self.active.capacity() > end - first {
            return (first..end)
                .all(|slot| (restart && slot == base) || !self.active.contains_key(&slot));
        }
        self.active
            .keys()
            .all(|&slot| slot < first || slot >= end || (restart && slot == base))
    }

    unsafe fn current(&self, handle: *mut u8) -> Result<&Snapshot> {
        let snapshot = self.active.get(&(handle as usize)).ok_or(INVALID_ARG)?;
        let slot = handle.cast::<Token>();
        if !readable_slot(slot) || slot.read_unaligned() != snapshot.token {
            return Err(INVALID_ARG);
        }
        Ok(snapshot)
    }
}

pub(super) unsafe fn start(handle: *mut u8) -> i32 {
    let slot = handle.cast::<Token>();
    if !writable_slot(slot) {
        return INVALID_ARG;
    }
    // New records go at the head. A later Add/Clear, even on a thread
    // which exits, cannot invalidate an enumeration already in progress.
    let (Some(chains), Some(owner)) = (CHAINS.get(), thread::current_thread_object()) else {
        return ENTRY_NOT_FOUND;
    };
    let mut records = Vec::new();
    {
        let chains = thread::defer_lock(chains);
        let Some(chain) = chains.get(&owner.obj_id).filter(|c| !c.records.is_empty()) else {
            return ENTRY_NOT_FOUND;
        };
        if records.try_reserve_exact(chain.records.len()).is_err() {
            return OUT_OF_MEMORY;
        }
        records.extend(chain.records.iter().rev().cloned());
    }
    publish(handle, records)
}

unsafe fn publish(handle: *mut u8, records: Vec<Arc<Record>>) -> i32 {
    let slot = handle.cast::<Token>();
    let mut enums = thread::defer_lock(&ENUMS);
    if !enums.output(handle as usize, size_of::<Token>(), true) {
        return INVALID_ARG;
    }
    let Some(generation) = enums.last.checked_add(1) else {
        return OUT_OF_MEMORY;
    };
    if enums.active.try_reserve(1).is_err() {
        return OUT_OF_MEMORY;
    }
    let token = [
        u32::from_le_bytes(*b"EEI1") as usize,
        handle as usize,
        generation,
    ];
    enums.last = generation;
    enums.active.insert(
        handle as usize,
        Snapshot {
            token,
            records,
            position: Cell::new(0),
        },
    );
    slot.write_unaligned(token);
    OK
}

pub(super) unsafe fn reset(handle: *mut u8) -> i32 {
    let enums = thread::defer_lock(&ENUMS);
    match enums.current(handle) {
        Ok(snapshot) => {
            snapshot.position.set(0);
            OK
        }
        Err(status) => status,
    }
}

pub(super) unsafe fn end(handle: *mut u8) -> i32 {
    if !writable_slot(handle.cast::<Token>()) {
        return INVALID_ARG;
    }
    let mut enums = thread::defer_lock(&ENUMS);
    if let Err(status) = enums.current(handle) {
        return status;
    }
    enums.active.remove(&(handle as usize));
    handle.cast::<Token>().write_unaligned([0; 3]);
    OK
}

pub(super) unsafe fn next(handle: *mut u8, copy_strings: i32, info: *mut u8) -> i32 {
    let enums = thread::defer_lock(&ENUMS);
    let snapshot = match enums.current(handle) {
        Ok(snapshot) => snapshot,
        Err(status) => return status,
    };
    let position = snapshot.position.get();
    let Some(record) = snapshot.records.get(position) else {
        return ENTRY_NOT_FOUND;
    };
    let base = info as usize;
    let (capacity, file_time) = match request(base) {
        Ok(request) => request,
        Err(status) => return status,
    };
    if capacity < record.params.len() {
        return BUFFER_TOO_SMALL;
    }
    let bytes = if record.params.is_empty() {
        COUNT + size_of::<i32>()
    } else {
        PARAMS + record.params.len() * PARAM_SIZE
    };
    if !enums.output(base, bytes, false) {
        return INVALID_ARG;
    }
    if let Err(status) = record.emit(base, copy_strings != 0, file_time) {
        return status;
    }
    snapshot.position.set(position + 1);
    OK
}

// Windows exports RpcErrorGetNumberOfRecords (the SDK and MinGW
// rpcrt4.def spelling). Count the whole snapshot, even at end of iteration.
pub(super) unsafe fn count(handle: *mut u8, out: *mut i32) -> i32 {
    let enums = thread::defer_lock(&ENUMS);
    let snapshot = match enums.current(handle) {
        Ok(snapshot) => snapshot,
        Err(status) => return status,
    };
    if !enums.output(out as usize, size_of::<i32>(), false) {
        return INVALID_ARG;
    }
    out.write_unaligned(snapshot.records.len() as i32);
    OK
}

#[cfg(test)]
pub(super) fn swap_propagation_for_test(enabled: bool) -> bool {
    PROPAGATE.swap(enabled, Ordering::AcqRel)
}

#[cfg(test)]
mod tests;
