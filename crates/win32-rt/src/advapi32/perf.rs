//! Process-local Perflib V2 providers and consumers.
//!
//! Provider layout, validation and tests adapted from Wine 12.0-rc2
//! dlls/kernelbase/main.c (Copyright 2016 Michael Müller, 2017 Andrey Gusev),
//! dlls/advapi32/advapi.c (Copyright 1995 Sven Verdoolaege),
//! include/perflib.h (Copyright 2017 Austin English),
//! include/winperf.h (Copyright 2007 Hans Leidekker) and
//! dlls/advapi32/tests/perf.c (Copyright 2021 Paul Gofman for CodeWeavers).
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Wine has no live query implementation. The consumer and callback blocks
//! below follow the Windows SDK perflib.h and Microsoft Learn:
//! <https://learn.microsoft.com/windows/win32/api/perflib/nf-perflib-perfaddcounters>
//! <https://learn.microsoft.com/windows/win32/api/perflib/ns-perflib-perf_counter_header>
//! <https://learn.microsoft.com/windows/win32/api/perflib/nc-perflib-perflibrequest>
//! <https://learn.microsoft.com/openspecs/windows_protocols/ms-pcq/894ec446-089e-4efb-a9cc-69c97083bd1d>
//! <https://learn.microsoft.com/windows/win32/perfctrs/about-performance-counters>

use crate::kernel32::{memory::inaccessible, time};
use crate::strings::wupper;
use crate::thread::defer_lock;
use crate::types::{err::*, now_filetime, GUID, HANDLE, LPCWSTR};
use crate::{call_guest8, heap, teb};
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{self, null_mut};
use std::sync::{Arc, Mutex, Weak};

const ERROR_NO_DATA: u32 = 232;
const ERROR_WMI_GUID_NOT_FOUND: u32 = 4200;
const ERROR_WMI_INSTANCE_NOT_FOUND: u32 = 4201;
const ERROR_WMI_ITEMID_NOT_FOUND: u32 = 4202;

const PERF_MAX_INSTANCE_NAME: usize = 1024;
const PERF_COUNTERSET_MULTI_INSTANCES: u32 = 2;
const PERF_SIZE_LARGE: u32 = 0x100;
const PERF_SIZE_MASK: u32 = 0x300;
// winperf.h: PERF_SIZE_ZERO | PERF_DISPLAY_NOSHOW.
const PERF_COUNTER_NODATA: u32 = 0x4000_0200;
const PERF_ATTRIB_BY_REFERENCE: u64 = 1;
const WILDCARD: u32 = u32::MAX;
const PERF_ADD_COUNTER: u32 = 1;
const PERF_REMOVE_COUNTER: u32 = 2;
const PERF_COLLECT_START: u32 = 5;
const PERF_COLLECT_END: u32 = 6;

type Guid = [u8; 16];
type WinResult<T> = Result<T, u32>;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ProviderContext {
    size: u32,
    reserved: u32,
    control: usize,
    alloc: usize,
    free: usize,
    context: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SetInfo {
    guid: Guid,
    provider: Guid,
    count: u32,
    kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CounterInfo {
    id: u32,
    kind: u32,
    attributes: u64,
    size: u32,
    detail_level: u32,
    scale: i32,
    offset: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InstanceHeader {
    guid: Guid,
    size: u32,
    id: u32,
    name_offset: u32,
    name_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Identifier {
    guid: Guid,
    status: u32,
    size: u32,
    counter: u32,
    instance: u32,
    index: u32,
    reserved: u32,
}

const _: () = {
    assert!(size_of::<ProviderContext>() == 40);
    assert!(size_of::<SetInfo>() == 40);
    assert!(size_of::<CounterInfo>() == 32);
    assert!(size_of::<InstanceHeader>() == 32);
    assert!(size_of::<Identifier>() == 40);
    assert!(size_of::<crate::types::SYSTEMTIME>() == 16);
};

fn accessible<T>(p: *const T, bytes: usize, write: bool) -> bool {
    !p.is_null() && inaccessible(p as usize, bytes, write).is_none()
}

unsafe fn input<T: Copy>(p: *const T) -> WinResult<T> {
    if !accessible(p, size_of::<T>(), false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(p.read_unaligned())
}

// Preserve UTF-16 code units, including unpaired surrogates. Never probe an
// unrelated page past the terminator. A misaligned WCHAR may straddle pages.
unsafe fn read_name(name: LPCWSTR, units: usize) -> WinResult<Vec<u16>> {
    let limit = units.min(PERF_MAX_INSTANCE_NAME + 1);
    let mut result = Vec::new();
    let mut checked = 0;
    for i in 0..limit {
        let p = name.wrapping_add(i);
        if i == checked {
            let chunk = ((4096 - (p as usize & 4095)) / 2).max(1).min(limit - i);
            if !accessible(p, chunk * 2, false) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            checked += chunk;
        }
        let c = p.read_unaligned();
        if c == 0 {
            return Ok(result);
        }
        result.push(c);
    }
    Err(ERROR_INVALID_PARAMETER)
}

// Only the raw instance layout and an opaque writable provider handle are
// guest-visible. Keep all ownership and bounds outside guest-writable memory.
// Allocators, destructors and notifications can re-enter any of the exports.
// Never invoke them while holding LIBRARY.
struct Block {
    addr: usize,
    context: ProviderContext,
}

impl Block {
    unsafe fn new(size: usize, context: ProviderContext) -> WinResult<Self> {
        let addr = if context.alloc == 0 {
            heap::alloc(size, true) as usize
        } else {
            call_guest8(context.alloc, size as u64, context.context as u64, 0, 0, 0, 0, 0, 0) as usize
        };
        if addr == 0 {
            return Err(ERROR_OUTOFMEMORY);
        }
        let block = Self { addr, context };
        if context.alloc != 0 {
            if !accessible(addr as *mut u8, size, true) {
                return Err(ERROR_NOACCESS);
            }
            ptr::write_bytes(addr as *mut u8, 0, size);
        }
        Ok(block)
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        unsafe {
            if self.context.free == 0 {
                heap::free(self.addr as *mut c_void);
            } else {
                call_guest8(
                    self.context.free,
                    self.addr as u64,
                    self.context.context as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
        }
    }
}

struct Instance {
    id: u32,
    name: Vec<u16>,
    block: Block,
}

struct CounterSet {
    guid: Guid,
    multi: bool,
    counters: Vec<CounterInfo>,
    instances: Vec<Instance>,
}

struct Provider {
    // Release instance blocks before the provider handle.
    sets: Vec<CounterSet>,
    handle: Arc<Block>,
}

impl Provider {
    fn set(&self, guid: &Guid) -> WinResult<&CounterSet> {
        self.sets.iter().find(|s| s.guid == *guid).ok_or(ERROR_NOT_FOUND)
    }
}

struct Selector {
    guid: Guid,
    counter: u32,
    instance: u32,
    name: Option<Vec<u16>>,
}

// Perflib compares instance names without regard to case. Keep the original
// spelling in callback and result blocks, including any lone surrogates.
fn equal_name(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| x == y || wupper(x) == wupper(y))
}

impl PartialEq for Selector {
    fn eq(&self, other: &Self) -> bool {
        self.guid == other.guid
            && self.counter == other.counter
            && self.instance == other.instance
            && match (&self.name, &other.name) {
                (Some(a), Some(b)) => equal_name(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Selector {
    fn wildcard_name(&self) -> bool {
        self.name.as_deref() == Some(&[b'*' as u16])
    }

    fn matches(&self, inst: &Instance) -> bool {
        (self.instance == WILDCARD || self.instance == inst.id)
            && (self.wildcard_name() || self.name.as_deref().is_none_or(|name| equal_name(name, &inst.name)))
    }
}

struct Subscription {
    // A query must not keep a stopped provider alive or follow a recycled
    // pointer into a new provider with different counters and callbacks.
    owner: Weak<Block>,
    selector: Selector,
}

struct Query {
    handle: Arc<Block>,
    subscriptions: Vec<Arc<Subscription>>,
}

struct Library {
    providers: Vec<Provider>,
    queries: Vec<Query>,
}

static LIBRARY: Mutex<Library> = Mutex::new(Library {
    providers: Vec::new(),
    queries: Vec::new(),
});

impl Library {
    fn provider(&self, handle: HANDLE) -> WinResult<&Provider> {
        self.providers
            .iter()
            .find(|p| p.handle.addr == handle as usize)
            .ok_or(ERROR_INVALID_HANDLE)
    }

    fn owner(&self, handle: &Weak<Block>) -> WinResult<&Provider> {
        self.providers
            .iter()
            .find(|p| Arc::as_ptr(&p.handle) == handle.as_ptr())
            .ok_or(ERROR_WMI_GUID_NOT_FOUND)
    }

    // A counter-set GUID may be registered by multiple local providers.
    // Resolve the selector against live, matching instances before deciding
    // that a result would need to merge data from more than one provider.
    fn select(&self, selector: &Selector) -> WinResult<&Provider> {
        let mut owner = None;
        let mut matching_set = false;
        let mut matching_kind = false;
        let mut matching_counter = false;
        for provider in &self.providers {
            let Ok(set) = provider.set(&selector.guid) else {
                continue;
            };
            matching_set = true;
            if set.multi != selector.name.is_some() {
                continue;
            }
            matching_kind = true;
            if selector.counter != WILDCARD && !set.counters.iter().any(|c| c.id == selector.counter) {
                continue;
            }
            matching_counter = true;
            if selector.name.is_some()
                && !selector.wildcard_name()
                && !set.instances.iter().any(|inst| selector.matches(inst))
            {
                continue;
            }
            if owner.is_some() {
                return Err(ERROR_NOT_SUPPORTED);
            }
            owner = Some(provider);
        }
        if !matching_set {
            return Err(ERROR_WMI_GUID_NOT_FOUND);
        }
        if !matching_kind {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if !matching_counter {
            return Err(ERROR_WMI_ITEMID_NOT_FOUND);
        }
        owner.ok_or(ERROR_PATH_NOT_FOUND)
    }

    fn query(&self, handle: HANDLE) -> WinResult<&Query> {
        self.queries
            .iter()
            .find(|q| q.handle.addr == handle as usize)
            .ok_or(ERROR_INVALID_HANDLE)
    }
}

unsafe fn start(guid: *const GUID, context: ProviderContext, out: *mut HANDLE) -> WinResult<()> {
    let guid = input(guid.cast::<Guid>())?;
    if !accessible(out, size_of::<HANDLE>(), true)
        || context.reserved != 0
        || (context.alloc == 0) != (context.free == 0)
        || [context.control, context.alloc, context.free]
            .into_iter()
            .any(|cb| cb != 0 && !crate::kernel32::threadpool::valid_callback(cb))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let handle = Arc::new(Block::new(16, context)?);
    // The custom allocator may have changed guest mappings while running.
    if context.alloc != 0 && !accessible(out, size_of::<HANDLE>(), true) {
        return Err(ERROR_NOACCESS);
    }
    let addr = handle.addr;
    (addr as *mut Guid).write_unaligned(guid);
    let mut library = defer_lock(&LIBRARY);
    library.providers.try_reserve(1).map_err(|_| ERROR_OUTOFMEMORY)?;
    library.providers.push(Provider {
        sets: Vec::new(),
        handle,
    });
    out.write_unaligned(addr as HANDLE);
    Ok(())
}

pub unsafe extern "win64" fn PerfStartProvider(guid: *const GUID, callback: *const c_void, out: *mut HANDLE) -> u32 {
    let context = ProviderContext {
        control: callback as usize,
        ..ProviderContext::default()
    };
    start(guid, context, out).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn PerfStartProviderEx(guid: *const GUID, context: *const u8, out: *mut HANDLE) -> u32 {
    let ctx = if context.is_null() {
        ProviderContext::default()
    } else {
        if !matches!(input(context.cast::<u32>()), Ok(size) if size as usize >= size_of::<ProviderContext>()) {
            return ERROR_INVALID_PARAMETER;
        }
        let Ok(ctx) = input(context.cast::<ProviderContext>()) else {
            return ERROR_INVALID_PARAMETER;
        };
        ctx
    };
    start(guid, ctx, out).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn PerfStopProvider(provider: HANDLE) -> u32 {
    let removed = {
        let mut library = defer_lock(&LIBRARY);
        let Some(i) = library
            .providers
            .iter()
            .position(|p| p.handle.addr == provider as usize)
        else {
            return ERROR_INVALID_HANDLE;
        };
        library.providers.remove(i)
    };
    drop(removed);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PerfSetCounterSetInfo(provider: HANDLE, template: *const u8, size: u32) -> u32 {
    let size = size as usize;
    let header = size_of::<SetInfo>();
    if provider.is_null() || size < header {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(info) = input(template.cast::<SetInfo>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let count = info.count as usize;
    if count == 0
        || count > 65536
        || count > (size - header) / size_of::<CounterInfo>()
        || !accessible(template, header + count * size_of::<CounterInfo>(), false)
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut library = defer_lock(&LIBRARY);
    let Some(p) = library
        .providers
        .iter_mut()
        .find(|p| p.handle.addr == provider as usize)
    else {
        return ERROR_INVALID_HANDLE;
    };
    if p.set(&info.guid).is_ok() {
        return ERROR_ALREADY_EXISTS;
    }
    match info.kind {
        0 | PERF_COUNTERSET_MULTI_INSTANCES => {}
        4 | 6 | 12 | 22 => {
            drop(library);
            // PERF_COUNTER_REG_INFO.AggregateFunc comes from the installed
            // manifest, not the PERF_COUNTER_INFO array supplied here. A
            // total, average, minimum or maximum cannot be inferred.
            log::warn!(
                "advapi32!PerfSetCounterSetInfo cannot derive aggregate functions for instance type {:#x} without a registered manifest",
                info.kind
            );
            return ERROR_NOT_SUPPORTED;
        }
        _ => return ERROR_INVALID_PARAMETER,
    }
    let records = template.add(header).cast::<CounterInfo>();
    let mut counters = Vec::new();
    let mut ids = HashSet::new();
    if counters.try_reserve_exact(count).is_err() || ids.try_reserve(count).is_err() || p.sets.try_reserve(1).is_err() {
        return ERROR_OUTOFMEMORY;
    }
    for i in 0..count {
        let mut counter = records.add(i).read_unaligned();
        if counter.id == WILDCARD || !ids.insert(counter.id) {
            return ERROR_INVALID_PARAMETER;
        }
        if counter.kind == PERF_COUNTER_NODATA {
            if counter.attributes & PERF_ATTRIB_BY_REFERENCE != 0 {
                return ERROR_INVALID_PARAMETER;
            }
        } else if !matches!(counter.kind & PERF_SIZE_MASK, 0 | PERF_SIZE_LARGE) {
            drop(library);
            log::warn!(
                "advapi32!PerfSetCounterSetInfo cannot determine a fixed payload size for counter {} of type {:#x}",
                counter.id,
                counter.kind
            );
            return ERROR_NOT_SUPPORTED;
        }
        // Perflib owns the raw slots. Neither the template's Offset nor a
        // subsequent edit to a guest instance header can move these slots.
        counter.offset = (size_of::<InstanceHeader>() + 8 * i) as u32;
        counters.push(counter);
    }
    p.sets.push(CounterSet {
        guid: info.guid,
        multi: info.kind == PERF_COUNTERSET_MULTI_INSTANCES,
        counters,
        instances: Vec::new(),
    });
    ERROR_SUCCESS
}

impl CounterSet {
    fn check_instance(&self, id: u32) -> WinResult<()> {
        if self.instances.iter().any(|inst| !self.multi || inst.id == id) {
            return Err(ERROR_ALREADY_EXISTS);
        }
        Ok(())
    }
}

unsafe fn create_instance(provider: HANDLE, guid: *const GUID, name: LPCWSTR, id: u32) -> WinResult<*mut u8> {
    if provider.is_null() || name.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let guid = input(guid.cast::<Guid>())?;
    let (owner, count) = {
        let library = defer_lock(&LIBRARY);
        let p = library.provider(provider)?;
        let set = p.set(&guid)?;
        set.check_instance(id)?;
        (p.handle.clone(), set.counters.len())
    };
    let name = read_name(name, PERF_MAX_INSTANCE_NAME + 1)?;
    // Count and name length have SDK bounds of 64K and 1K respectively.
    let name_offset = size_of::<InstanceHeader>() + count * 8;
    let name_size = (name.len() + 1) * 2;
    let size = (name_offset + name_size + 7) & !7;
    let block = Block::new(size, owner.context)?;
    let addr = block.addr as *mut u8;
    addr.cast::<InstanceHeader>().write_unaligned(InstanceHeader {
        guid,
        size: size as u32,
        id,
        name_offset: name_offset as u32,
        name_size: name_size as u32,
    });
    ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), addr.add(name_offset), name_size - 2);

    // The guest allocator may have stopped this provider or created another
    // instance while the lock was released. Revalidate before publishing.
    let mut library = defer_lock(&LIBRARY);
    let p = library
        .providers
        .iter_mut()
        .find(|p| Arc::ptr_eq(&p.handle, &owner))
        .ok_or(ERROR_INVALID_HANDLE)?;
    let set = p.sets.iter_mut().find(|s| s.guid == guid).ok_or(ERROR_NOT_FOUND)?;
    set.check_instance(id)?;
    set.instances.try_reserve(1).map_err(|_| ERROR_OUTOFMEMORY)?;
    set.instances.push(Instance { id, name, block });
    Ok(addr)
}

pub unsafe extern "win64" fn PerfCreateInstance(
    provider: HANDLE,
    guid: *const GUID,
    name: LPCWSTR,
    id: u32,
) -> *mut u8 {
    create_instance(provider, guid, name, id).unwrap_or_else(|err| {
        teb::set_last_error(err);
        null_mut()
    })
}

pub unsafe extern "win64" fn PerfDeleteInstance(provider: HANDLE, instance: *mut u8) -> u32 {
    if provider.is_null() || instance.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let removed = {
        let mut library = defer_lock(&LIBRARY);
        let Some(p) = library
            .providers
            .iter_mut()
            .find(|p| p.handle.addr == provider as usize)
        else {
            return ERROR_INVALID_HANDLE;
        };
        let Some(block) = p.sets.iter_mut().find_map(|s| {
            let i = s
                .instances
                .iter()
                .position(|inst| inst.block.addr == instance as usize)?;
            Some(s.instances.remove(i))
        }) else {
            return ERROR_INVALID_PARAMETER;
        };
        block
    };
    drop(removed);
    ERROR_SUCCESS
}

enum Update {
    Dword(u32),
    Large(u64),
    Reference(*mut c_void),
}

unsafe fn update(provider: HANDLE, instance: *mut u8, id: u32, value: Update) -> u32 {
    if provider.is_null() || instance.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let library = defer_lock(&LIBRARY);
    let Ok(p) = library.provider(provider) else {
        return ERROR_INVALID_HANDLE;
    };
    let Some(set) = p
        .sets
        .iter()
        .find(|s| s.instances.iter().any(|inst| inst.block.addr == instance as usize))
    else {
        return ERROR_INVALID_PARAMETER;
    };
    let Some(counter) = set.counters.iter().find(|c| c.id == id) else {
        return ERROR_NOT_FOUND;
    };
    if counter.kind == PERF_COUNTER_NODATA {
        return ERROR_INVALID_PARAMETER;
    }
    let slot = instance.add(counter.offset as usize);
    let by_ref = counter.attributes & PERF_ATTRIB_BY_REFERENCE != 0;
    let large = counter.kind & PERF_SIZE_LARGE != 0;
    match value {
        Update::Dword(v) if !by_ref && !large => slot.cast::<u32>().write_unaligned(v),
        Update::Large(v) if !by_ref && large => slot.cast::<u64>().write_unaligned(v),
        // A null reference leaves the consumer with ERROR_NO_DATA.
        Update::Reference(p) if by_ref => slot.cast::<*mut c_void>().write_unaligned(p),
        _ => return ERROR_INVALID_PARAMETER,
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PerfSetCounterRefValue(
    provider: HANDLE,
    instance: *mut u8,
    counter: u32,
    address: *mut c_void,
) -> u32 {
    update(provider, instance, counter, Update::Reference(address))
}

pub unsafe extern "win64" fn PerfSetULongCounterValue(
    provider: HANDLE,
    instance: *mut u8,
    counter: u32,
    value: u32,
) -> u32 {
    update(provider, instance, counter, Update::Dword(value))
}

pub unsafe extern "win64" fn PerfSetULongLongCounterValue(
    provider: HANDLE,
    instance: *mut u8,
    counter: u32,
    value: u64,
) -> u32 {
    update(provider, instance, counter, Update::Large(value))
}

pub unsafe extern "win64" fn PerfOpenQueryHandle(machine: LPCWSTR, out: *mut HANDLE) -> u32 {
    if !accessible(out, size_of::<HANDLE>(), true) {
        return ERROR_INVALID_PARAMETER;
    }
    if !machine.is_null() {
        let Ok(name) = read_name(machine, PERF_MAX_INSTANCE_NAME + 1) else {
            return ERROR_INVALID_PARAMETER;
        };
        let name = String::from_utf16_lossy(&name);
        let name = name.strip_prefix(r"\\").unwrap_or(&name);
        if !name.is_empty()
            && name != "."
            && !name.eq_ignore_ascii_case("localhost")
            && !name.eq_ignore_ascii_case(&crate::config::app_config().computer_name)
        {
            // Only the current guest owns a provider library. Refuse the
            // query before allocating or publishing any local query handle.
            log::warn!("advapi32!PerfOpenQueryHandle cannot connect to a remote provider library");
            return ERROR_NOT_SUPPORTED;
        }
    }
    let Ok(block) = Block::new(size_of::<usize>(), ProviderContext::default()) else {
        return ERROR_OUTOFMEMORY;
    };
    let addr = block.addr;
    let mut library = defer_lock(&LIBRARY);
    if library.queries.try_reserve(1).is_err() {
        return ERROR_OUTOFMEMORY;
    }
    library.queries.push(Query {
        handle: Arc::new(block),
        subscriptions: Vec::new(),
    });
    out.write_unaligned(addr as HANDLE);
    ERROR_SUCCESS
}

// PERF_COUNTER_IDENTITY (callback) and PERF_COUNTER_IDENTIFIER (query) have
// different layouts. Only the former contains computer and name offsets.
unsafe fn notify(handle: &Weak<Block>, code: u32, selector: Option<&Selector>) -> u32 {
    // A callback on one provider can stop another provider participating in
    // this collection. Never retain a callback address across those calls.
    let owner = defer_lock(&LIBRARY).owner(handle).map(|p| p.handle.clone());
    let Ok(owner) = owner else {
        // Collection reports the individual subscription error in its header.
        return if code == PERF_ADD_COUNTER {
            ERROR_WMI_GUID_NOT_FOUND
        } else {
            ERROR_SUCCESS
        };
    };
    let callback = owner.context.control;
    if callback == 0 {
        return ERROR_SUCCESS;
    }
    let mut machine: Vec<u16> = crate::config::app_config()
        .computer_name
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let machine_bytes = machine.len() * 2;
    if let Some(sel) = selector {
        let name = sel.name.as_deref().unwrap_or_default();
        let name_offset = 40 + machine_bytes;
        let size = name_offset + 2 * (name.len() + 1);
        let mut identity = vec![0u32; size.div_ceil(4)];
        identity[4..10].copy_from_slice(&[size as u32, sel.counter, sel.instance, 40, name_offset as u32, 0]);
        let p = identity.as_mut_ptr().cast::<u8>();
        p.cast::<Guid>().write_unaligned(sel.guid);
        ptr::copy_nonoverlapping(machine.as_ptr().cast::<u8>(), p.add(40), machine_bytes);
        ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), p.add(name_offset), name.len() * 2);
        call_guest8(callback, code as u64, p as u64, size as u64, 0, 0, 0, 0, 0) as u32
    } else {
        call_guest8(
            callback,
            code as u64,
            machine.as_mut_ptr() as u64,
            machine_bytes as u64,
            0,
            0,
            0,
            0,
            0,
        ) as u32
    }
}

pub unsafe extern "win64" fn PerfCloseQueryHandle(query: HANDLE) -> u32 {
    let removed = {
        let mut library = defer_lock(&LIBRARY);
        let Some(i) = library.queries.iter().position(|q| q.handle.addr == query as usize) else {
            return ERROR_INVALID_HANDLE;
        };
        library.queries.remove(i)
    };
    for sub in &removed.subscriptions {
        notify(&sub.owner, PERF_REMOVE_COUNTER, Some(&sub.selector));
    }
    ERROR_SUCCESS
}

// Validate the complete sequence before an add can have observable effects.
unsafe fn parse_identifiers(ids: *mut u8, size: usize) -> WinResult<Vec<(usize, WinResult<Selector>)>> {
    let header = size_of::<Identifier>();
    if size < header || size % 8 != 0 || !accessible(ids, size, false) || !accessible(ids, size, true) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut parsed = Vec::new();
    let mut at = 0;
    while at < size {
        if size - at < header {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let id = ids.add(at).cast::<Identifier>().read_unaligned();
        let len = id.size as usize;
        if len < header || len % 8 != 0 || len > size - at {
            return Err(ERROR_INVALID_PARAMETER);
        }
        // A corrupt block with valid framing receives its own Status and
        // must not discard later, valid counter specifications.
        let name = if id.reserved != 0 || id.index != 0 {
            Err(ERROR_INVALID_PARAMETER)
        } else if len > header {
            read_name(ids.add(at + header).cast(), (len - header) / 2).map(Some)
        } else {
            Ok(None)
        };
        parsed.try_reserve(1).map_err(|_| ERROR_OUTOFMEMORY)?;
        parsed.push((
            at,
            name.map(|name| Selector {
                guid: id.guid,
                counter: id.counter,
                instance: id.instance,
                name,
            }),
        ));
        at += len;
    }
    Ok(parsed)
}

unsafe fn subscribe(query: &Arc<Block>, selector: Selector) -> WinResult<()> {
    let owner = {
        let library = defer_lock(&LIBRARY);
        let q = library.query(query.addr as HANDLE)?;
        let p = match library.select(&selector) {
            Ok(provider) => provider,
            Err(ERROR_NOT_SUPPORTED) => {
                drop(library);
                log::warn!(
                    "advapi32!PerfAddCounters cannot merge multiple matching providers for counter {}",
                    selector.counter
                );
                return Err(ERROR_NOT_SUPPORTED);
            }
            Err(code) => return Err(code),
        };
        if q.subscriptions
            .iter()
            .any(|s| s.selector == selector && s.owner.as_ptr() == Arc::as_ptr(&p.handle))
        {
            return Err(ERROR_ALREADY_EXISTS);
        }
        Arc::downgrade(&p.handle)
    };
    let status = notify(&owner, PERF_ADD_COUNTER, Some(&selector));
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    let sub = Arc::new(Subscription { owner, selector });
    let result = {
        let mut library = defer_lock(&LIBRARY);
        library.owner(&sub.owner)?;
        match library.queries.iter_mut().find(|q| Arc::ptr_eq(&q.handle, query)) {
            None => Err(ERROR_INVALID_HANDLE),
            Some(q)
                if q.subscriptions
                    .iter()
                    .any(|s| s.selector == sub.selector && s.owner.ptr_eq(&sub.owner)) =>
            {
                Err(ERROR_ALREADY_EXISTS)
            }
            Some(q) => q
                .subscriptions
                .try_reserve(1)
                .map_err(|_| ERROR_OUTOFMEMORY)
                .map(|_| q.subscriptions.push(sub.clone())),
        }
    };
    if result.is_err() {
        notify(&sub.owner, PERF_REMOVE_COUNTER, Some(&sub.selector));
    }
    result
}

pub unsafe extern "win64" fn PerfAddCounters(query: HANDLE, ids: *mut u8, size: u32) -> u32 {
    let Ok(query) = defer_lock(&LIBRARY).query(query).map(|q| q.handle.clone()) else {
        return ERROR_INVALID_HANDLE;
    };
    let pending = match parse_identifiers(ids, size as usize) {
        Ok(pending) => pending,
        Err(err) => return err,
    };
    for (at, selector) in pending {
        let status = selector
            .and_then(|s| subscribe(&query, s))
            .err()
            .unwrap_or(ERROR_SUCCESS);
        let out = ids.wrapping_add(at + 16).cast::<u32>();
        if !accessible(out, size_of::<u32>(), true) {
            return ERROR_NOACCESS;
        }
        out.write_unaligned(status);
    }
    ERROR_SUCCESS
}

const PERF_DATA_HEADER: usize = 48;
const PERF_COUNTER_HEADER: usize = 16;
const PERF_SINGLE_COUNTER: u32 = 1;
const PERF_MULTIPLE_COUNTERS: u32 = 2;
const PERF_MULTIPLE_INSTANCES: u32 = 4;
const PERF_COUNTERSET: u32 = 6;

// Count the complete reply even when the caller is probing for size. Keep
// partial results off the guest buffer and allocate only as much as fits.
struct Reply {
    data: Vec<u8>,
    len: usize,
    limit: usize,
}

impl Reply {
    fn reserve(&mut self, bytes: usize) -> WinResult<usize> {
        let at = self.len;
        let end = at
            .checked_add(bytes)
            .filter(|&n| n <= u32::MAX as usize)
            .ok_or(ERROR_OUTOFMEMORY)?;
        if end <= self.limit {
            self.data.try_reserve(bytes).map_err(|_| ERROR_OUTOFMEMORY)?;
            self.data.resize(end, 0);
        }
        self.len = end;
        Ok(at)
    }

    fn word(&mut self, at: usize, value: u32) {
        if let Some(bytes) = self.data.get_mut(at..at + 4) {
            bytes.copy_from_slice(&value.to_le_bytes());
        }
    }

    fn name(&mut self, inst: &Instance) -> WinResult<()> {
        let size = (8 + (inst.name.len() + 1) * 2 + 7) & !7;
        let at = self.reserve(size)?;
        self.word(at, size as u32);
        self.word(at + 4, inst.id);
        if let Some(bytes) = self.data.get_mut(at + 8..at + size) {
            for (unit, dst) in inst.name.iter().zip(bytes.chunks_exact_mut(2)) {
                dst.copy_from_slice(&unit.to_le_bytes());
            }
        }
        Ok(())
    }

    unsafe fn counter(&mut self, inst: &Instance, info: &CounterInfo) -> WinResult<()> {
        if info.kind == PERF_COUNTER_NODATA {
            // A zero-width entry still contributes its PERF_COUNTER_DATA
            // header. No instance storage or by-reference address is read.
            let at = self.reserve(8)?;
            self.word(at + 4, 8);
            return Ok(());
        }
        let width = if info.kind & PERF_SIZE_LARGE != 0 { 8 } else { 4 };
        let mut p = (inst.block.addr as *const u8).add(info.offset as usize);
        if info.attributes & PERF_ATTRIB_BY_REFERENCE != 0 {
            p = p.cast::<*const u8>().read_unaligned();
            if p.is_null() {
                return Err(ERROR_NO_DATA);
            }
            if !accessible(p, width, false) {
                return Err(ERROR_NOACCESS);
            }
        }
        // Both possible PERF_COUNTER_DATA payloads round to 16 bytes.
        let at = self.reserve(16)?;
        self.word(at, width as u32);
        self.word(at + 4, 16);
        if let Some(bytes) = self.data.get_mut(at + 8..at + 8 + width) {
            ptr::copy_nonoverlapping(p, bytes.as_mut_ptr(), width);
        }
        Ok(())
    }

    unsafe fn payload(&mut self, library: &Library, sub: &Subscription) -> WinResult<u32> {
        let sel = &sub.selector;
        let set = library.owner(&sub.owner)?.set(&sel.guid)?;
        let all_counters = sel.counter == WILDCARD;
        let all_instances = sel.wildcard_name();
        let counters = if all_counters {
            let size = 8 + set.counters.len() * 4;
            let at = self.reserve(size)?;
            self.word(at, size as u32);
            self.word(at + 4, set.counters.len() as u32);
            for (i, c) in set.counters.iter().enumerate() {
                self.word(at + 8 + i * 4, c.id);
            }
            set.counters.as_slice()
        } else {
            let c = set
                .counters
                .iter()
                .find(|c| c.id == sel.counter)
                .ok_or(ERROR_WMI_ITEMID_NOT_FOUND)?;
            std::slice::from_ref(c)
        };
        let start = self.len;
        if all_instances {
            self.reserve(8)?;
        }
        let mut matched = 0;
        for inst in &set.instances {
            if !sel.matches(inst) {
                continue;
            }
            if all_instances {
                self.name(inst)?;
            }
            for info in counters {
                self.counter(inst, info)?;
            }
            matched += 1;
            if !all_instances {
                break;
            }
        }
        if matched == 0 {
            return Err(ERROR_WMI_INSTANCE_NOT_FOUND);
        }
        if all_instances {
            self.word(start, (self.len - start) as u32);
            self.word(start + 4, matched);
        }
        // PERF_MULTI_COUNTERS contains DWORD ids. An odd count can leave a
        // 4-byte tail before the next 8-byte aligned PERF_COUNTER_HEADER.
        self.reserve((8 - self.len % 8) % 8)?;
        Ok(match (all_counters, all_instances) {
            (false, false) => PERF_SINGLE_COUNTER,
            (true, false) => PERF_MULTIPLE_COUNTERS,
            (false, true) => PERF_MULTIPLE_INSTANCES,
            (true, true) => PERF_COUNTERSET,
        })
    }

    unsafe fn collect(&mut self, subscriptions: &[Arc<Subscription>]) -> WinResult<()> {
        self.reserve(PERF_DATA_HEADER)?;
        let library = defer_lock(&LIBRARY);
        for sub in subscriptions {
            let at = self.reserve(PERF_COUNTER_HEADER)?;
            match self.payload(&library, sub) {
                Ok(kind) => self.word(at + 4, kind),
                Err(ERROR_OUTOFMEMORY) => return Err(ERROR_OUTOFMEMORY),
                Err(status) => {
                    // PERF_ERROR_RETURN has no trailing payload.
                    self.len = at + PERF_COUNTER_HEADER;
                    self.data.truncate(self.len);
                    self.word(at, status);
                }
            }
            self.word(at + 8, (self.len - at) as u32);
        }
        drop(library);
        if self.len <= self.limit {
            self.word(0, self.len as u32);
            self.word(4, subscriptions.len() as u32);
            let ticks = now_filetime();
            self.data[8..16].copy_from_slice(&time::interrupt_time_100ns().to_le_bytes());
            self.data[16..24].copy_from_slice(&ticks.to_le_bytes());
            self.data[24..32].copy_from_slice(&time::QPC_FREQUENCY.to_le_bytes());
            self.data
                .as_mut_ptr()
                .add(32)
                .cast::<crate::types::SYSTEMTIME>()
                .write_unaligned(time::filetime_to_systemtime(ticks));
        }
        Ok(())
    }
}

unsafe fn collect(query: HANDLE, limit: usize) -> WinResult<Reply> {
    let (subscriptions, owners) = {
        let library = defer_lock(&LIBRARY);
        let q = library.query(query)?;
        let mut owners = Vec::new();
        for p in &library.providers {
            if p.handle.context.control != 0
                && q.subscriptions
                    .iter()
                    .any(|s| s.owner.as_ptr() == Arc::as_ptr(&p.handle))
            {
                owners.push(Arc::downgrade(&p.handle));
            }
        }
        (q.subscriptions.clone(), owners)
    };
    let mut reply = Reply {
        data: Vec::new(),
        len: 0,
        limit,
    };
    let mut started = 0;
    let result = (|| {
        for owner in &owners {
            let status = notify(owner, PERF_COLLECT_START, None);
            if status != ERROR_SUCCESS {
                return Err(status);
            }
            started += 1;
        }
        reply.collect(&subscriptions)
    })();
    for owner in owners[..started].iter().rev() {
        notify(owner, PERF_COLLECT_END, None);
    }
    result.map(|_| reply)
}

pub unsafe extern "win64" fn PerfQueryCounterData(
    query: HANDLE,
    data: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> u32 {
    if !accessible(needed, size_of::<u32>(), true) {
        return ERROR_INVALID_PARAMETER;
    }
    let limit = if data.is_null() { 0 } else { capacity as usize };
    let reply = match collect(query, limit) {
        Ok(reply) => reply,
        Err(err) => return err,
    };
    if !accessible(needed, size_of::<u32>(), true) {
        return ERROR_NOACCESS;
    }
    needed.write_unaligned(reply.len as u32);
    if reply.len > limit {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    if !accessible(data, reply.len, true) {
        return ERROR_NOACCESS;
    }
    ptr::copy_nonoverlapping(reply.data.as_ptr(), data, reply.len);
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn registrations_have_win64_perflib_signatures() {
        macro_rules! check {
            ($f:ident($($arg:ty),*) -> $ret:ty) => {{
                let typed: unsafe extern "win64" fn($($arg),*) -> $ret = $f;
                assert_eq!(crate::lookup("advapi32.dll", stringify!($f)), Some(typed as *const ()));
            }};
        }
        check!(PerfStartProvider(*const GUID, *const c_void, *mut HANDLE) -> u32);
        check!(PerfStartProviderEx(*const GUID, *const u8, *mut HANDLE) -> u32);
        check!(PerfStopProvider(HANDLE) -> u32);
        check!(PerfSetCounterSetInfo(HANDLE, *const u8, u32) -> u32);
        check!(PerfCreateInstance(HANDLE, *const GUID, LPCWSTR, u32) -> *mut u8);
        check!(PerfDeleteInstance(HANDLE, *mut u8) -> u32);
        check!(PerfSetCounterRefValue(HANDLE, *mut u8, u32, *mut c_void) -> u32);
        check!(PerfSetULongCounterValue(HANDLE, *mut u8, u32, u32) -> u32);
        check!(PerfSetULongLongCounterValue(HANDLE, *mut u8, u32, u64) -> u32);
        check!(PerfOpenQueryHandle(LPCWSTR, *mut HANDLE) -> u32);
        check!(PerfCloseQueryHandle(HANDLE) -> u32);
        check!(PerfAddCounters(HANDLE, *mut u8, u32) -> u32);
        check!(PerfQueryCounterData(HANDLE, *mut u8, u32, *mut u32) -> u32);
        for name in [
            "PerfCreateInstance",
            "PerfDeleteInstance",
            "PerfSetCounterRefValue",
            "PerfSetCounterSetInfo",
            "PerfSetULongCounterValue",
            "PerfSetULongLongCounterValue",
            "PerfStartProvider",
            "PerfStartProviderEx",
            "PerfStopProvider",
        ] {
            assert_eq!(
                crate::lookup("kernelbase.dll", name),
                crate::lookup("advapi32.dll", name),
                "{name}"
            );
        }
    }

    unsafe fn get<T: Copy>(base: *const u8, offset: usize) -> T {
        base.add(offset).cast::<T>().read_unaligned()
    }

    unsafe fn put<T>(base: *mut u8, offset: usize, value: T) {
        base.add(offset).cast::<T>().write_unaligned(value);
    }

    unsafe fn provider(guid: &Guid) -> HANDLE {
        let mut buf = [0xee; 10];
        let out = buf.as_mut_ptr().add(1).cast::<HANDLE>();
        assert_eq!(PerfStartProvider(guid.as_ptr().cast(), null(), out), 0);
        assert_eq!((buf[0], buf[9]), (0xee, 0xee));
        let handle = out.read_unaligned();
        assert!(accessible(handle, 8, true));
        handle
    }

    // Each item is (counter ID, type, attributes). Deliberately nonsensical
    // offsets must not affect the layout or cause any out-of-bounds writes.
    unsafe fn register(p: HANDLE, guid: Guid, kind: u32, items: &[(u32, u32, u64)]) -> u32 {
        let mut bytes = vec![0u8; 1 + 40 + items.len() * 32];
        let ptr = bytes.as_mut_ptr().add(1);
        put(ptr, 0, guid);
        put(ptr, 16, [0x7bu8; 16]); // Wine permits a nonmatching provider GUID.
        put(ptr, 32, items.len() as u32);
        put(ptr, 36, kind);
        for (i, (id, ty, attr)) in items.iter().copied().enumerate() {
            let rec = ptr.add(40 + 32 * i);
            put(rec, 0, id);
            put(rec, 4, ty);
            put(rec, 8, attr);
            put(rec, 16, 32u32);
            put(rec, 28, 0xdead_beefu32);
        }
        PerfSetCounterSetInfo(p, ptr, (bytes.len() - 1) as u32)
    }

    unsafe fn query() -> HANDLE {
        let mut out = [0u8; 9];
        assert_eq!(PerfOpenQueryHandle(null(), out.as_mut_ptr().add(1).cast()), 0);
        get(out.as_ptr(), 1)
    }

    unsafe fn identifier(ptr: *mut u8, guid: Guid, counter: u32, instance: u32, name: Option<u16>) -> usize {
        let len = if name.is_some() { 48 } else { 40 };
        ptr.write_bytes(0, len);
        put(ptr, 0, guid);
        put(ptr, 20, len as u32);
        put(ptr, 24, counter);
        put(ptr, 28, instance);
        if let Some(c) = name {
            put(ptr, 40, c);
        }
        len
    }

    #[test]
    fn providers_own_instances_and_validate_templates_and_contexts() {
        unsafe {
            let guid = [0x11u8; 17];
            let g = guid.as_ptr().add(1).cast::<GUID>();
            let mut p = 0xdeadbeefusize as HANDLE;
            assert_eq!(PerfStartProvider(null(), null(), &mut p), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfStartProvider(g, null(), null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfStartProvider(g, ptr::dangling(), &mut p), ERROR_INVALID_PARAMETER);
            let mut ctx = [0u8; 41];
            let context = ctx.as_mut_ptr().add(1);
            put(context, 0, 39u32);
            assert_eq!(PerfStartProviderEx(g, context, &mut p), ERROR_INVALID_PARAMETER);
            put(context, 0, 41u32);
            put(context, 16, 1usize);
            assert_eq!(PerfStartProviderEx(g, context, &mut p), ERROR_INVALID_PARAMETER);
            put(context, 24, 1usize);
            assert_eq!(PerfStartProviderEx(g, context, &mut p), ERROR_INVALID_PARAMETER);
            put(context, 24, 0usize);
            assert_eq!(p as usize, 0xdeadbeef);
            put(context, 16, 0usize);
            assert_eq!(PerfStartProviderEx(g, context, &mut p), 0);
            let other = provider(&[0x11; 16]);
            assert_ne!(other, p);
            let mut optional = null_mut();
            assert_eq!(PerfStartProviderEx(g, null(), &mut optional), 0);
            assert_eq!(PerfStopProvider(optional), 0);
            let set = [0x11u8; 16];
            assert_eq!(register(p, set, 0, &[]), ERROR_INVALID_PARAMETER);
            assert_eq!(register(p, set, 0, &[(1, 0, 0), (1, 0, 0)]), ERROR_INVALID_PARAMETER);
            let mut bad = [0; 40];
            put(bad.as_mut_ptr(), 32, u32::MAX);
            assert_eq!(PerfSetCounterSetInfo(p, bad.as_ptr(), 40), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfSetCounterSetInfo(p, bad.as_ptr(), 39), ERROR_INVALID_PARAMETER);
            assert_eq!(register(p, set, 0, &[(1, 0, 0), (2, PERF_SIZE_LARGE, 0)]), 0);
            assert_eq!(register(p, set, 0, &[(1, 0, 0)]), ERROR_ALREADY_EXISTS);
            let name = [0u8, 49, 0, 49, 0, 0, 0];
            let n = name.as_ptr().add(1).cast::<u16>();
            assert!(PerfCreateInstance(other, g, n, 1).is_null());
            assert_eq!(teb::last_error(), ERROR_NOT_FOUND);
            assert!(PerfCreateInstance(p, null(), n, 1).is_null());
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert!(PerfCreateInstance(p, g, null(), 1).is_null());
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            teb::set_last_error(0xdead_beef);
            let inst = PerfCreateInstance(p, g, n, 1);
            assert!(!inst.is_null());
            assert_eq!(teb::last_error(), 0xdead_beef);
            assert_eq!(get::<Guid>(inst, 0), set);
            assert_eq!(get::<[u32; 4]>(inst, 16), [56, 1, 48, 6]);
            assert_eq!(get::<[u16; 3]>(inst, 48), [49, 49, 0]);
            assert!(PerfCreateInstance(p, g, n, 1).is_null());
            assert_eq!(teb::last_error(), ERROR_ALREADY_EXISTS);
            assert_eq!(PerfSetULongCounterValue(p, inst, 1, 42), 0);
            assert_eq!(PerfSetULongLongCounterValue(p, inst, 2, 0xfeed_0123_4567_89ab), 0);
            assert_eq!(PerfSetULongCounterValue(p, inst, 9, 1), ERROR_NOT_FOUND);
            assert_eq!(PerfSetULongLongCounterValue(p, inst, 1, 7), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfSetULongCounterValue(p, inst, 2, 13), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfSetCounterRefValue(p, inst, 1, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfSetULongCounterValue(other, inst, 1, 5), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfDeleteInstance(other, inst), ERROR_INVALID_PARAMETER);
            assert_eq!(get::<[u64; 2]>(inst, 32), [42, 0xfeed_0123_4567_89ab]);
            assert_eq!(PerfDeleteInstance(p, inst), 0);
            assert_eq!(PerfDeleteInstance(p, inst), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfStopProvider(p), 0);
            assert_eq!(PerfStopProvider(p), ERROR_INVALID_HANDLE);
            assert_eq!(PerfStopProvider(other), 0);
        }
    }

    #[test]
    fn unavailable_templates_do_not_register_or_leak_partial_counters() {
        unsafe {
            let set = [0x51; 16];
            let p = provider(&set);
            for kind in [4, 6, 12, 22] {
                assert_eq!(register(p, set, kind, &[(1, 0, 0)]), ERROR_NOT_SUPPORTED);
            }
            assert_eq!(register(p, set, 3, &[(1, 0, 0)]), ERROR_INVALID_PARAMETER);
            // PERF_COUNTER_TEXT requires variable-length data, not a fixed
            // DWORD slot. Its failed registration must roll back counter 1 too.
            assert_eq!(register(p, set, 0, &[(1, 0, 0), (2, 0xb00, 1)]), ERROR_NOT_SUPPORTED);
            assert_eq!(
                register(p, set, 0, &[(1, PERF_COUNTER_NODATA, PERF_ATTRIB_BY_REFERENCE)]),
                ERROR_INVALID_PARAMETER
            );
            assert!(PerfCreateInstance(p, set.as_ptr().cast(), [0u16].as_ptr(), 0).is_null());
            assert_eq!(teb::last_error(), ERROR_NOT_FOUND);
            assert_eq!(register(p, set, 0, &[(1, PERF_COUNTER_NODATA, 0), (2, 0, 0)]), 0);
            let inst = PerfCreateInstance(p, set.as_ptr().cast(), [0u16].as_ptr(), 0);
            assert!(!inst.is_null());
            assert_eq!(PerfSetULongCounterValue(p, inst, 1, 42), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfSetULongLongCounterValue(p, inst, 1, 42), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfSetCounterRefValue(p, inst, 1, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfSetULongCounterValue(p, inst, 2, 101), 0);
            let q = query();
            let mut ids = [0u8; 80];
            identifier(ids.as_mut_ptr(), set, 1, WILDCARD, None);
            identifier(ids.as_mut_ptr().add(40), set, 2, WILDCARD, None);
            assert_eq!(PerfAddCounters(q, ids.as_mut_ptr(), 80), 0);
            assert_eq!(get::<u32>(ids.as_ptr(), 16), 0);
            assert_eq!(get::<u32>(ids.as_ptr(), 56), 0);
            let mut output = [0xeeu8; 106];
            let data = output.as_mut_ptr().add(1);
            let mut size = 0;
            assert_eq!(PerfQueryCounterData(q, data, 104, &mut size), 0);
            assert_eq!(size, 104);
            assert_eq!(get::<[u32; 2]>(data, 64), [0, 8]);
            assert_eq!(get::<[u32; 3]>(data, 88), [4, 16, 101]);
            assert_eq!((output[0], output[105]), (0xee, 0xee));
            assert_eq!(PerfCloseQueryHandle(q), 0);
            assert_eq!(PerfDeleteInstance(p, inst), 0);
            assert_eq!(PerfStopProvider(p), 0);
        }
    }

    #[test]
    fn shared_guid_uses_the_unique_matching_provider_and_refuses_ambiguous_queries() {
        unsafe {
            let set = [0x52; 16];
            let p = provider(&[0x53; 16]);
            let other = provider(&[0x54; 16]);
            let q = query();
            for handle in [p, other] {
                assert_eq!(register(handle, set, PERF_COUNTERSET_MULTI_INSTANCES, &[(7, 0, 0)]), 0);
            }
            let a = PerfCreateInstance(p, set.as_ptr().cast(), [65, 0].as_ptr(), 10);
            let b = PerfCreateInstance(other, set.as_ptr().cast(), [66, 0].as_ptr(), 11);
            assert!(!a.is_null() && !b.is_null());
            assert_eq!(PerfSetULongCounterValue(p, a, 7, 101), 0);
            assert_eq!(PerfSetULongCounterValue(other, b, 7, 202), 0);
            let mut bytes = [0u8; 145];
            let ids = bytes.as_mut_ptr().add(1);
            for (i, ch) in [b'*', b'b', b'a'].into_iter().enumerate() {
                identifier(ids.add(48 * i), set, 7, WILDCARD, Some(ch as u16));
            }
            assert_eq!(PerfAddCounters(q, ids, 144), 0);
            assert_eq!(get::<u32>(ids, 16), ERROR_NOT_SUPPORTED);
            assert_eq!(get::<u32>(ids, 64), 0);
            assert_eq!(get::<u32>(ids, 112), 0);
            let mut needed = 0;
            assert_eq!(PerfQueryCounterData(q, ids, 144, &mut needed), 0);
            assert_eq!(get::<[u32; 2]>(ids, 0), [112, 2]);
            assert_eq!(get::<u32>(ids, 72), 202);
            assert_eq!(get::<u32>(ids, 104), 101);
            assert_eq!(PerfCloseQueryHandle(q), 0);
            assert_eq!(PerfStopProvider(other), 0);
            assert_eq!(PerfStopProvider(p), 0);
        }
    }

    #[test]
    fn malformed_and_unknown_identifiers_leave_an_empty_timed_query() {
        unsafe {
            assert_eq!(PerfOpenQueryHandle(null(), null_mut()), ERROR_INVALID_PARAMETER);
            let mut out = 0xdeadbeefusize as HANDLE;
            let remote = [b'X' as u16, b'Y' as u16, 0];
            assert_eq!(PerfOpenQueryHandle(remote.as_ptr(), &mut out), ERROR_NOT_SUPPORTED);
            assert_eq!(out as usize, 0xdeadbeef);
            let q = query();
            let mut bytes = [0u8; 82];
            let ids = bytes.as_mut_ptr().add(1);
            assert_eq!(PerfAddCounters(q, ids, 40), ERROR_INVALID_PARAMETER);
            identifier(ids, [0x21; 16], WILDCARD, WILDCARD, None);
            put(ids, 16, 0xdead_beefu32);
            assert_eq!(PerfAddCounters(q, ids, 8), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfAddCounters(q, ids, 80), ERROR_INVALID_PARAMETER);
            assert_eq!(get::<u32>(ids, 16), 0xdead_beef);
            put(ids, 16, 0u32);
            assert_eq!(PerfAddCounters(q, ids, 40), 0);
            assert_eq!(get::<u32>(ids, 16), ERROR_WMI_GUID_NOT_FOUND);
            assert_eq!(PerfQueryCounterData(q, ids, 48, null_mut()), ERROR_INVALID_PARAMETER);
            let mut needed = [0u8; 5];
            let n = needed.as_mut_ptr().add(1).cast();
            assert_eq!(PerfQueryCounterData(q, null_mut(), 0, n), ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(n.read_unaligned(), 48);
            bytes.fill(0xee);
            assert_eq!(PerfQueryCounterData(q, ids, 47, n), ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(bytes, [0xee; 82]);
            let before = (time::interrupt_time_100ns(), now_filetime());
            assert_eq!(PerfQueryCounterData(q, ids, 48, n), 0);
            let after = (time::interrupt_time_100ns(), now_filetime());
            assert_eq!(n.read_unaligned(), 48);
            assert_eq!(get::<[u32; 2]>(ids, 0), [48, 0]);
            assert!((before.0..=after.0).contains(&get::<u64>(ids, 8)));
            let filetime = get::<u64>(ids, 16);
            assert!((before.1..=after.1).contains(&filetime));
            assert_eq!(get::<i64>(ids, 24), time::QPC_FREQUENCY);
            assert_eq!(
                time::systemtime_to_filetime(&get(ids, 32)),
                Some(filetime / 10000 * 10000)
            );
            assert_eq!((bytes[0], bytes[49]), (0xee, 0xee));
            assert_eq!(PerfCloseQueryHandle(q), 0);
            assert_eq!(PerfQueryCounterData(q, ids, 48, n), ERROR_INVALID_HANDLE);
            assert_eq!(PerfCloseQueryHandle(q), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn live_references_and_stopped_providers_produce_per_counter_results() {
        unsafe {
            let set = [0x31; 16];
            let p = provider(&set);
            let q = query();
            assert_eq!(register(p, set, 0, &[(7, 0, 0), (8, PERF_SIZE_LARGE, 1)]), 0);
            let inst = PerfCreateInstance(p, set.as_ptr().cast(), [0u16].as_ptr(), 5);
            assert!(!inst.is_null());
            assert_eq!(PerfSetULongCounterValue(p, inst, 7, 123), 0);
            assert_eq!(PerfSetULongLongCounterValue(p, inst, 8, 1), ERROR_INVALID_PARAMETER);
            let mut source = [0u8; 9];
            let reference = source.as_mut_ptr().add(1).cast::<u64>();
            reference.write_unaligned(0x1234_5678_90ab_cdef);
            assert_eq!(PerfSetCounterRefValue(p, inst, 8, reference.cast()), 0);
            assert_eq!(get::<usize>(inst, 40), reference as usize);
            let mut bytes = [0xeeu8; 163];
            let buf = bytes.as_mut_ptr().add(1);
            identifier(buf, set, 7, WILDCARD, None);
            identifier(buf.add(40), set, 8, 5, None);
            identifier(buf.add(80), set, 9, 5, None);
            identifier(buf.add(120), set, 7, WILDCARD, None);
            assert_eq!(PerfAddCounters(q, buf, 160), 0);
            assert_eq!(get::<u32>(buf, 16), 0);
            assert_eq!(get::<u32>(buf, 56), 0);
            assert_eq!(get::<u32>(buf, 96), ERROR_WMI_ITEMID_NOT_FOUND);
            assert_eq!(get::<u32>(buf, 136), ERROR_ALREADY_EXISTS);
            let mut size = 0;
            bytes.fill(0xee);
            assert_eq!(PerfQueryCounterData(q, buf, 111, &mut size), ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(size, 112);
            assert_eq!(bytes, [0xee; 163]);
            assert_eq!(PerfQueryCounterData(q, buf, 112, &mut size), 0);
            assert_eq!(get::<[u32; 2]>(buf, 0), [112, 2]);
            assert_eq!(get::<[u32; 8]>(buf, 48), [0, 1, 32, 0, 4, 16, 123, 0]);
            assert_eq!(get::<[u32; 6]>(buf, 80), [0, 1, 32, 0, 8, 16]);
            assert_eq!(get::<u64>(buf, 104), 0x1234_5678_90ab_cdef);
            assert_eq!((bytes[0], bytes[113]), (0xee, 0xee));
            reference.write_unaligned(0x9876_5432_10fe_dcba);
            assert_eq!(PerfQueryCounterData(q, buf, 112, &mut size), 0);
            assert_eq!(get::<u64>(buf, 104), 0x9876_5432_10fe_dcba);
            assert_eq!(PerfSetCounterRefValue(p, inst, 8, null_mut()), 0);
            assert_eq!(PerfQueryCounterData(q, buf, 112, &mut size), 0);
            assert_eq!(size, 96);
            assert_eq!(get::<[u32; 4]>(buf, 80), [ERROR_NO_DATA, 0, 16, 0]);
            assert_eq!(PerfSetCounterRefValue(p, inst, 8, usize::MAX as *mut c_void), 0);
            assert_eq!(PerfQueryCounterData(q, buf, 112, &mut size), 0);
            assert_eq!(get::<[u32; 4]>(buf, 80), [ERROR_NOACCESS, 0, 16, 0]);
            assert_eq!(PerfStopProvider(p), 0);
            let replacement = provider(&set);
            assert_eq!(register(replacement, set, 0, &[(7, 0, 0)]), 0);
            assert_eq!(PerfQueryCounterData(q, buf, 112, &mut size), 0);
            assert_eq!(size, 80);
            for offset in [48, 64] {
                assert_eq!(get::<[u32; 4]>(buf, offset), [ERROR_WMI_GUID_NOT_FOUND, 0, 16, 0]);
            }
            assert_eq!(PerfCloseQueryHandle(q), 0);
            assert_eq!(PerfStopProvider(replacement), 0);
        }
    }

    #[test]
    fn wildcard_and_name_filters_encode_nested_counter_and_instance_blocks() {
        unsafe {
            let set = [0x41; 16];
            let p = provider(&set);
            let q = query();
            assert_eq!(register(p, set, 2, &[(12, 0, 0), (20, PERF_SIZE_LARGE, 0)]), 0);
            let mut bytes = [0xeeu8; 322];
            let buf = bytes.as_mut_ptr().add(1);
            identifier(buf, set, WILDCARD, WILDCARD, Some(42));
            identifier(buf.add(48), set, WILDCARD, 20, Some(66));
            identifier(buf.add(96), set, 12, 10, Some(42));
            // Unterminated name followed by a missing multi-instance name.
            buf.add(136).write_bytes(0xff, 8);
            identifier(buf.add(144), set, 12, WILDCARD, None);
            assert_eq!(PerfAddCounters(q, buf, 184), 0);
            assert_eq!(get::<u32>(buf, 16), 0);
            assert_eq!(get::<u32>(buf, 64), ERROR_PATH_NOT_FOUND);
            assert_eq!(get::<u32>(buf, 112), ERROR_INVALID_PARAMETER);
            assert_eq!(get::<u32>(buf, 160), ERROR_INVALID_PARAMETER);
            let mut size = 0;
            assert_eq!(PerfQueryCounterData(q, buf, 320, &mut size), 0);
            assert_eq!(size, 64);
            assert_eq!(get::<[u32; 4]>(buf, 48), [ERROR_WMI_INSTANCE_NOT_FOUND, 0, 16, 0]);
            let mut instances = [null_mut(); 2];
            for (i, id) in [10u32, 20].into_iter().enumerate() {
                let inst = PerfCreateInstance(p, set.as_ptr().cast(), [65u16 + i as u16, 0].as_ptr(), id);
                assert!(!inst.is_null());
                instances[i] = inst;
                assert_eq!(PerfSetULongCounterValue(p, inst, 12, id + 1), 0);
                assert_eq!(PerfSetULongLongCounterValue(p, inst, 20, (id as u64) << 32), 0);
            }
            identifier(buf, set, WILDCARD, 20, Some(b'b' as u16));
            identifier(buf.add(48), set, 12, 10, Some(42));
            identifier(buf.add(96), set, WILDCARD, 20, Some(b'B' as u16));
            identifier(buf.add(144), set, 20, WILDCARD, Some(42));
            put(buf, 180, 1u32); // reserved
            assert_eq!(PerfAddCounters(q, buf, 192), 0);
            assert_eq!(get::<u32>(buf, 16), 0);
            assert_eq!(get::<u32>(buf, 64), 0);
            assert_eq!(get::<u32>(buf, 112), ERROR_ALREADY_EXISTS);
            assert_eq!(get::<u32>(buf, 160), ERROR_INVALID_PARAMETER);
            assert_eq!(PerfQueryCounterData(q, buf, 320, &mut size), 0);
            assert_eq!(size, 304);
            assert_eq!(get::<[u32; 2]>(buf, 0), [304, 3]);
            assert_eq!(get::<[u32; 4]>(buf, 48), [0, 6, 136, 0]);
            assert_eq!(get::<[u32; 4]>(buf, 64), [16, 2, 12, 20]);
            assert_eq!(get::<[u32; 2]>(buf, 80), [104, 2]);
            assert_eq!(get::<[u32; 4]>(buf, 88), [16, 10, 65, 0]);
            assert_eq!(get::<[u32; 4]>(buf, 104), [4, 16, 11, 0]);
            assert_eq!(get::<[u32; 4]>(buf, 120), [8, 16, 0, 10]);
            assert_eq!(get::<[u32; 4]>(buf, 136), [16, 20, 66, 0]);
            assert_eq!(get::<[u32; 4]>(buf, 184), [0, 2, 64, 0]);
            assert_eq!(get::<u64>(buf, 240), 20u64 << 32);
            assert_eq!(get::<[u32; 6]>(buf, 248), [0, 4, 56, 0, 40, 1]);
            assert_eq!(get::<[u32; 4]>(buf, 288), [4, 16, 11, 0]);
            assert_eq!(PerfDeleteInstance(p, instances[0]), 0);
            assert_eq!(PerfQueryCounterData(q, buf, 320, &mut size), 0);
            assert_eq!(size, 216);
            assert_eq!(get::<[u32; 4]>(buf, 200), [ERROR_WMI_INSTANCE_NOT_FOUND, 0, 16, 0]);
            assert_eq!(PerfCloseQueryHandle(q), 0);
            assert_eq!(PerfStopProvider(p), 0);
        }
    }

    thread_local! {
        static SOURCE: std::cell::Cell<(HANDLE, *mut u8)> = const { std::cell::Cell::new((null_mut(), null_mut())) };
        static EVENTS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    unsafe extern "win64" fn allocate(bytes: u64, ctx: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
        if ctx != 0x1234 || LIBRARY.try_lock().is_err() {
            return 0;
        }
        EVENTS.with_borrow_mut(|events| events.push(100));
        let p = heap::alloc(bytes as usize + 1, false).cast::<u8>();
        if p.is_null() {
            return 0;
        }
        // Deliberately supply nonzero, misaligned memory.
        p.write_bytes(0xee, bytes as usize + 1);
        p.add(1) as u64
    }

    unsafe extern "win64" fn release(addr: u64, ctx: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
        let p = (addr as *mut u8).sub(1);
        let valid = ctx == 0x1234 && LIBRARY.try_lock().is_ok() && p.read() == 0xee;
        EVENTS.with_borrow_mut(|events| events.push(if valid { 101 } else { 999 }));
        heap::free(p.cast());
        0
    }

    unsafe extern "win64" fn control(code: u64, addr: u64, size: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
        let code = code as u32;
        EVENTS.with_borrow_mut(|events| events.push(code));
        let buf = addr as *const u8;
        if LIBRARY.try_lock().is_err() || size < 2 || get::<u16>(buf, size as usize - 2) != 0 {
            return ERROR_INVALID_DATA.into();
        }
        if code == PERF_ADD_COUNTER || code == PERF_REMOVE_COUNTER {
            if size < 44
                || get::<Guid>(buf, 0) != [0x51; 16]
                || get::<u32>(buf, 16) != size as u32
                || get::<u32>(buf, 28) != 40
                || get::<u32>(buf, 32) != size as u32 - 2
            {
                return ERROR_INVALID_DATA.into();
            }
            if get::<u32>(buf, 20) == 9 {
                return ERROR_ACCESS_DENIED.into();
            }
        }
        if code == PERF_COLLECT_START {
            let (p, instance) = SOURCE.get();
            return PerfSetULongCounterValue(p, instance, 7, 1234).into();
        }
        0
    }

    #[test]
    fn custom_allocations_and_reentrant_control_callbacks_are_balanced() {
        unsafe {
            EVENTS.with_borrow_mut(Vec::clear);
            let guid = [0x51; 16];
            let mut ctx = [0u8; 41];
            let c = ctx.as_mut_ptr().add(1);
            put(c, 0, 40u32);
            put(c, 8, control as *const () as usize);
            put(c, 16, allocate as *const () as usize);
            put(c, 24, release as *const () as usize);
            let mut p = null_mut();
            assert_eq!(PerfStartProviderEx(guid.as_ptr().cast(), c, &mut p), ERROR_OUTOFMEMORY);
            assert!(p.is_null());
            put(c, 32, 0x1234usize);
            assert_eq!(PerfStartProviderEx(guid.as_ptr().cast(), c, &mut p), 0);
            assert_eq!(register(p, guid, 0, &[(7, 0, 0), (9, 0, 0)]), 0);
            let instance = PerfCreateInstance(p, guid.as_ptr().cast(), [0u16].as_ptr(), 1);
            assert!(!instance.is_null());
            assert_eq!(instance as usize % 2, 1);
            assert_eq!(get::<u64>(instance, 32), 0);
            SOURCE.set((p, instance));
            let q = query();
            let mut bytes = [0u8; 81];
            let ptr = bytes.as_mut_ptr().add(1);
            identifier(ptr, guid, 7, WILDCARD, None);
            identifier(ptr.add(40), guid, 9, WILDCARD, None);
            assert_eq!(PerfAddCounters(q, ptr, 80), 0);
            assert_eq!(get::<u32>(ptr, 16), 0);
            assert_eq!(get::<u32>(ptr, 56), ERROR_ACCESS_DENIED);
            let mut n = 0;
            assert_eq!(PerfQueryCounterData(q, ptr, 80, &mut n), 0);
            assert_eq!(n, 80);
            assert_eq!(get::<u64>(ptr, 72), 1234);
            assert_eq!(PerfCloseQueryHandle(q), 0);
            assert_eq!(PerfStopProvider(p), 0);
            SOURCE.set((null_mut(), null_mut()));
            assert_eq!(EVENTS.take(), [100, 100, 1, 1, 5, 6, 2, 101, 101]);
        }
    }

    #[test]
    fn odd_counter_count_and_byref_dword_respect_padding_and_slot_bounds() {
        unsafe {
            let set = [0x61; 16];
            let p = provider(&set);
            let q = query();
            assert_eq!(register(p, set, 0, &[(3, 0, 1)]), 0);
            let inst = PerfCreateInstance(p, set.as_ptr().cast(), [65, 0].as_ptr(), 1);
            assert!(!inst.is_null());
            // Caller edits to public instance metadata must never move a slot.
            put(inst, 16, 0u32);
            put(inst, 24, u32::MAX);
            let mut raw = [0xeeu8, 0x76, 0x54, 0x32, 0x10, 0xee];
            assert_eq!(PerfSetCounterRefValue(p, inst, 3, raw.as_mut_ptr().add(1).cast()), 0);
            let mut buf = [0u8; 130];
            let out = buf.as_mut_ptr().add(1);
            identifier(out, set, WILDCARD, WILDCARD, None);
            identifier(out.add(40), set, 3, WILDCARD, None);
            assert_eq!(PerfAddCounters(q, out, 80), 0);
            buf.fill(0xee);
            let mut n = 0;
            assert_eq!(PerfQueryCounterData(q, out, 128, &mut n), 0);
            assert_eq!(n, 128);
            assert_eq!(get::<[u32; 4]>(out, 48), [0, 2, 48, 0]);
            assert_eq!(get::<[u32; 3]>(out, 64), [12, 1, 3]);
            assert_eq!(get::<[u32; 5]>(out, 76), [4, 16, 0x10325476, 0, 0]);
            assert_eq!(get::<[u32; 4]>(out, 96), [0, 1, 32, 0]);
            assert_eq!(get::<u64>(out, 120), 0x10325476);
            assert_eq!((buf[0], buf[129]), (0xee, 0xee));
            assert_eq!(PerfSetCounterRefValue(p, inst, 3, null_mut()), 0);
            assert_eq!(PerfQueryCounterData(q, out, 80, &mut n), 0);
            assert_eq!(n, 80);
            for at in [48, 64] {
                assert_eq!(get::<[u32; 4]>(out, at), [ERROR_NO_DATA, 0, 16, 0]);
            }
            assert_eq!(PerfCloseQueryHandle(q), 0);
            assert_eq!(PerfStopProvider(p), 0);
        }
    }

    unsafe extern "win64" fn stop_during_collection(
        code: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        EVENTS.with_borrow_mut(|events| events.push(code as u32));
        if code == PERF_COLLECT_START as u64 {
            let (other, _) = SOURCE.replace((null_mut(), null_mut()));
            if other.is_null() {
                return ERROR_ACCESS_DENIED.into();
            }
            return PerfStopProvider(other).into();
        }
        0
    }

    #[test]
    fn collecting_revalidates_providers_after_a_reentrant_stop() {
        unsafe {
            EVENTS.with_borrow_mut(Vec::clear);
            let mut handles = [null_mut(); 2];
            let mut bytes = [0u8; 98];
            let buf = bytes.as_mut_ptr().add(1);
            for (index, handle) in handles.iter_mut().enumerate() {
                let set = [0x71 + index as u8; 16];
                assert_eq!(
                    PerfStartProvider(set.as_ptr().cast(), stop_during_collection as *const c_void, handle),
                    0
                );
                assert_eq!(register(*handle, set, 0, &[(1, 0, 0)]), 0);
                let inst = PerfCreateInstance(*handle, set.as_ptr().cast(), [0].as_ptr(), 0);
                assert!(!inst.is_null());
                identifier(buf.add(index * 40), set, 1, WILDCARD, None);
            }
            SOURCE.set((handles[1], null_mut()));
            let q = query();
            assert_eq!(PerfAddCounters(q, buf, 80), 0);
            let mut n = 0;
            assert_eq!(PerfQueryCounterData(q, buf, 96, &mut n), 0);
            assert_eq!(n, 96);
            assert_eq!(get::<[u32; 4]>(buf, 48), [0, 1, 32, 0]);
            assert_eq!(get::<[u32; 4]>(buf, 80), [ERROR_WMI_GUID_NOT_FOUND, 0, 16, 0]);
            bytes.fill(0xee);
            assert_eq!(PerfQueryCounterData(q, buf, 96, &mut n), ERROR_ACCESS_DENIED);
            assert_eq!(bytes, [0xee; 98]);
            assert_eq!(PerfCloseQueryHandle(q), 0);
            assert_eq!(PerfStopProvider(handles[0]), 0);
            assert_eq!(EVENTS.take(), [1, 1, 5, 6, 5, 2]);
        }
    }
}
