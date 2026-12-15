//! The standard EXISTINGHEAP contract associates a guest-owned, page-sized
//! memory range with a local allocation. The caller must keep the mapping
//! alive. Opening an alias shares the same backing, and closing a resource
//! removes only its own local allocation. Derived from Wine 12.0-rc2
//! include/ddk/d3dkmthk.h and dlls/win32u/{d3dkmt,tests/d3dkmt}.c
//! (Henri Verbeet, Rémi Bernon, Zhiyi Zhang, LGPL-2.1-or-later).

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const CREATE_RESOURCE: u32 = 1;
const CREATE_SHARED: u32 = 2;
const EXISTING_SYS_MEM: u32 = 0x20;
const NT_SHARING: u32 = 0x40;
const READ_ONLY: u32 = 0x80;
const STANDARD: u32 = 0x10000;
const BUSY: NTSTATUS = 0xc01e_0102u32 as i32;
const CANT_LOCK: NTSTATUS = 0xc01e_0101u32 as i32;
const NORMAL_PRIORITY: u32 = 0x7800_0000;

pub(super) struct Backing {
    pub(super) address: usize,
    len: usize,
    read_only: bool,
    pub(super) primary: Option<display::Layout>,
    // Capture the generation when the guest registers its primary. Waiting
    // until bitmap import would allow a new occupant of a freed VA to qualify.
    pub(super) primary_vm: Option<crate::kernel32::memory::GuestReservation>,
    priority: std::sync::atomic::AtomicU32,
}

impl Backing {
    unsafe fn mapped(&self, write: bool) -> bool {
        if let Some(vm) = self.primary_vm {
            return vm.with_writable(self.address - vm.base(), self.len, || ()).is_some();
        }
        guest::valid(self.address, self.len, write)
    }
}

pub(crate) struct DxBacking {
    backing: Arc<Backing>,
    width: u32,
    height: u32,
}

impl DxBacking {
    pub(super) fn open(global: u32, width: u32, height: u32) -> Option<Self> {
        let resource = registry().global(global).ok()?;
        if resource.nt || !resource.driver.is_empty() || resource.luid != dxgi::adapter_luid()
            || !resource.backing.primary?.current_size(width, height)
        {
            return None;
        }
        let dx = Self { backing: resource.backing.clone(), width, height };
        dx.valid().then_some(dx)
    }

    pub(crate) fn address(&self) -> usize {
        self.backing.address
    }

    // Keep the resource, device and original VM mapping live for the entire
    // copy. Never call GDI or guest code from within the KMT/VM locks.
    fn access(&self, action: impl FnOnce()) -> bool {
        let Some(vm) = self.backing.primary_vm else { return false };
        let Some(offset) = self.address().checked_sub(vm.base()) else { return false };
        if !self.backing.primary.is_some_and(|p| p.current_size(self.width, self.height)) {
            return false;
        }
        let table = registry();
        let mut live = false;
        for a in table.allocations.values() {
            if a.locks != 0 && self.address() < a.backing.address.saturating_add(a.backing.len)
                && a.backing.address < self.address().saturating_add(self.backing.len) {
                return false;
            }
            live |= Arc::ptr_eq(&a.backing, &self.backing)
                && !a.offered && !a.discarded && table.device(a.device).is_ok();
        }
        live && vm.with_writable(offset, self.backing.len, action).is_some()
    }

    pub(crate) fn valid(&self) -> bool {
        self.access(|| ())
    }

    /// The private staging view must own at least `len` bytes and be held
    /// exclusively by the caller for the duration of the copy.
    pub(crate) unsafe fn transfer(&self, pixels: &crate::heap::ProcessView, len: usize, publish: bool) -> bool {
        if len > self.backing.len { return false; }
        self.access(|| unsafe {
            let guest = self.address() as *mut u8;
            let private = pixels.as_ptr().cast::<u8>();
            if publish {
                std::ptr::copy_nonoverlapping(private, guest, len);
            } else {
                std::ptr::copy_nonoverlapping(guest, private, len);
            }
        })
    }
}

pub(in crate::misc::win32u) struct Allocation {
    pub(in crate::misc::win32u) device: u32,
    pub(super) parent: u32,
    pub(super) backing: Arc<Backing>,
    pub(super) locks: u32,
    pub(super) resident: u32,
    pub(in crate::misc::win32u) offered: bool,
    pub(in crate::misc::win32u) discarded: bool,
    pub(in crate::misc::win32u) preferred_segment: u32,
    pub(in crate::misc::win32u) unmoveable: bool,
    opened: bool,
}

impl Allocation {
    pub(in crate::misc::win32u) fn byte_len(&self) -> usize {
        self.backing.len
    }

    pub(in crate::misc::win32u) fn is_read_only(&self) -> bool {
        self.backing.read_only
    }

    pub(in crate::misc::win32u) fn is_mapped(&self) -> bool {
        unsafe { self.backing.mapped(false) }
    }

    pub(in crate::misc::win32u) fn can_page(&self) -> Result {
        if self.locks != 0 || self.backing.primary.is_some() {
            return Err(BUSY);
        }
        if !unsafe { self.backing.mapped(false) } {
            return Err(CANT_LOCK);
        }
        Ok(())
    }
}

pub(super) struct Resource {
    pub(super) luid: u64,
    owner: u32,
    allow_local_open: AtomicBool,
    backing: Arc<Backing>,
    global: u32,
    nt: bool,
    runtime: Mutex<Vec<u8>>,
    driver: Vec<u8>,
}

impl Resource {
    pub(super) fn check_open(&self) -> Result {
        if self.allow_local_open.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(ACCESS_DENIED)
        }
    }
}

pub(super) struct LocalResource {
    pub(super) device: u32,
    object: Arc<Resource>,
}

impl LocalResource {
    pub(super) fn share(&self) -> Result<Arc<Resource>> {
        if !self.object.nt {
            return Err(INVALID);
        }
        self.object.check_open()?;
        Ok(Arc::clone(&self.object))
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Count {
    count: u32,
    bytes: u64,
}

impl Count {
    fn add(&mut self, length: usize) {
        self.count = self.count.saturating_add(1);
        self.bytes = self.bytes.saturating_add(length as u64);
    }
    pub(super) unsafe fn publish(self, out: *mut u8) {
        write(out, 0, self.count);
        write(out, 8, self.bytes);
    }
}

unsafe fn capture(data: *const u8, size: u32) -> Result<Vec<u8>> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let size = size as usize;
    if size > 64 * 1024 * 1024 {
        return Err(NO_MEMORY);
    }
    packet(data, size, false)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|_| NO_MEMORY)?;
    std::ptr::copy_nonoverlapping(data, bytes.as_mut_ptr(), size);
    bytes.set_len(size);
    Ok(bytes)
}

impl Registry {
    fn reserve_allocation(&mut self, with_resource: bool) -> Result<(u32, u32)> {
        self.allocations.try_reserve(1).map_err(|_| NO_MEMORY)?;
        let resource = if with_resource {
            self.resources.try_reserve(1).map_err(|_| NO_MEMORY)?;
            self.token()?
        } else {
            0
        };
        Ok((resource, self.token()?))
    }

    fn remove_allocation(&mut self, token: u32) {
        if let Some(local) = self.allocations.remove(&token) {
            if local.offered {
                self.offer_uniqueness = self.offer_uniqueness.wrapping_add(1);
            }
            self.primaries.retain(|_, primary| primary.token != token);
            self.va.unmap_allocation(token);
            self.stats[if local.opened { 3 } else { 1 }].add(local.backing.len);
        }
    }

    pub(super) fn primary_allocation(
        &self,
        device: u32,
        token: u32,
    ) -> Result<(display::Layout, u32)> {
        let a = self.allocations.get(&token).ok_or(INVALID)?;
        let primary = a.backing.primary.ok_or(INVALID)?;
        if a.device != device || !unsafe { a.backing.mapped(true) } {
            return Err(INVALID);
        }
        if a.locks != 0 {
            return Err(BUSY);
        }
        let global = self.resources.get(&a.parent).ok_or(INVALID)?.object.global;
        Ok((primary, global))
    }

    pub(in crate::misc::win32u) fn validate_primary(&self, device: u32, token: u32) -> Result {
        self.primary_allocation(device, token).map(|_| ())
    }

    fn global(&self, token: u32) -> Result<Arc<Resource>> {
        if token & 63 != 2 {
            return Err(INVALID);
        }
        let r = self
            .resources
            .values()
            .find(|r| r.object.global == token)
            .ok_or(INVALID)?;
        r.object.check_open()?;
        Ok(Arc::clone(&r.object))
    }

    pub(super) fn remove_allocations(&mut self, device: u32) {
        self.resources.retain(|_, r| r.device != device);
        let mut offered_removed = false;
        let mut removed_tokens = Vec::new();
        self.allocations.retain(|&token, a| {
            if a.device != device {
                return true;
            }
            if a.offered {
                offered_removed = true;
            }
            self.stats[if a.opened { 3 } else { 1 }].add(a.backing.len);
            removed_tokens.push(token);
            false
        });
        for token in removed_tokens {
            self.va.unmap_allocation(token);
        }
        if offered_removed {
            self.offer_uniqueness = self.offer_uniqueness.wrapping_add(1);
        }
    }
}

unsafe fn get_runtime(p: *const u8) -> Result {
    packet(p, 24, false)?;
    let [adapter, global] = read::<[u32; 2]>(p, 0);
    let luid = adapter::current_luid(adapter)?;
    let resource = registry().global(global)?;
    if resource.luid != luid {
        return Err(INVALID);
    }
    let runtime = resource.runtime.lock().unwrap_or_else(|e| e.into_inner());
    let output = read::<*mut u8>(p, 8);
    if read::<u32>(p, 16) as usize != runtime.len() {
        return Err(INVALID);
    }
    if !runtime.is_empty() {
        if !guest::valid(output as usize, runtime.len(), true) {
            return Err(INVALID);
        }
        std::ptr::copy_nonoverlapping(runtime.as_ptr(), output, runtime.len());
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetRuntimeData(p: *const u8) -> NTSTATUS {
    status(get_runtime(p))
}

unsafe fn shared_adapter(p: *mut u8) -> Result {
    packet(p, 24, true)?;
    let global = read::<u32>(p, 0);
    let nt = read::<HANDLE>(p, 8);
    let luid = match (global, nt.is_null()) {
        (0, false) => share::lookup(nt)?.resource()?.luid,
        (0, true) | (_, false) => return Err(INVALID),
        (_, true) => registry().global(global)?.luid,
    };
    if luid != dxgi::adapter_luid() {
        return Err(REMOVED);
    }
    write(p, 16, luid);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetSharedResourceAdapterLuid(p: *mut u8) -> NTSTATUS {
    status(shared_adapter(p))
}

pub unsafe extern "win64" fn NtGdiDdDDICheckSharedResourceAccess(p: *const u8) -> NTSTATUS {
    if packet(p, 8, false).is_err() {
        return INVALID;
    }
    let [token, pid] = read::<[u32; 2]>(p, 0);
    let table = registry();
    let Some(resource) = table.resources.get(&token) else {
        return INVALID;
    };
    if resource.object.global == 0 && !resource.object.nt {
        return INVALID;
    }
    // These shares belong to the local guest namespace only.
    if pid != std::process::id() {
        return ACCESS_DENIED;
    }
    status(
        table
            .device(resource.device)
            .and_then(|_| resource.object.check_open()),
    )
}

unsafe fn configure_shared(p: *const u8) -> Result {
    packet(p, 32, false)?;
    let [device, token] = read::<[u32; 2]>(p, 0);
    let process = read::<HANDLE>(p, 16);
    if read::<u8>(p, 8) != 0 {
        return Err(ACCESS_DENIED); // no guest compositor process
    }
    if process.is_null() {
        return Err(INVALID);
    }
    current_process(process)?;
    let table = registry();
    table.device(device)?;
    let r = table.resources.get(&token).ok_or(INVALID)?;
    if r.device != device || r.object.owner != device || (r.object.global == 0 && !r.object.nt) {
        return Err(INVALID);
    }
    // Existing opens retain their backing. Configure the policy for future
    // shared opens, including aliases of a named NT resource.
    r.object
        .allow_local_open
        .store(read::<u8>(p, 24) != 0, Ordering::Release);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIConfigureSharedResource(p: *const u8) -> NTSTATUS {
    status(configure_shared(p))
}

unsafe fn create(p: *mut u8, v2: bool) -> Result {
    packet(p, 72, true)?;
    let [device, previous] = read::<[u32; 2]>(p, 0);
    let flags = read::<u32>(p, 56);
    let create_resource = flags & CREATE_RESOURCE != 0;
    let shared = flags & CREATE_SHARED != 0;
    let nt = flags & NT_SHARING != 0;
    if flags & (STANDARD | EXISTING_SYS_MEM) != (STANDARD | EXISTING_SYS_MEM)
        || (shared && !create_resource)
        || (nt && !shared)
        || read::<u32>(p, 40) != 0
        || read::<u32>(p, 44) != 1
    {
        return Err(INVALID);
    }
    if flags
        & !(CREATE_RESOURCE | CREATE_SHARED | EXISTING_SYS_MEM | NT_SHARING | READ_ONLY | STANDARD)
        != 0
    {
        return Err(unsupported("nonstandard heap flags"));
    }
    let standard = read::<*const u8>(p, 32);
    let info = read::<*mut u8>(p, 48);
    let info_size = if v2 { 96 } else { 40 };
    packet(standard, 24, false)?;
    packet(info, info_size, true)?;
    if overlaps(p, 72, info, info_size)
        || read::<u32>(standard, 0) != 1
        || read::<u32>(standard, 16) != 0
    {
        return Err(INVALID);
    }
    let len = read::<usize>(standard, 8);
    let address = read::<usize>(info, 8);
    let read_only = flags & READ_ONLY != 0;
    if len == 0
        || len & 4095 != 0
        || !guest::valid(address, len, false)
        || (!read_only && !guest::valid(address, len, true))
    {
        return Err(INVALID);
    }
    let options = read::<u32>(info, 32);
    let primary = if options & 1 != 0 {
        if !shared || nt || read_only || read::<u32>(info, 24) != 0 {
            return Err(unsupported("private or non-shared primary allocation"));
        }
        Some(display::Layout::new(read(info, 28), len)?)
    } else {
        None
    };
    let priority = match (options & !1, v2) {
        (0, _) => NORMAL_PRIORITY,
        (4, true) => read::<u32>(info, 48),
        _ => return Err(unsupported("stereo or private heap flags")),
    };
    let mut table = registry();
    let luid = table.device(device)?.luid;
    if previous != 0 {
        return Err(if table.resources.contains_key(&previous) {
            INVALID
        } else {
            INVALID_HANDLE
        });
    }
    let runtime = capture(read(p, 16), read(p, 24))?;
    let driver = capture(read(info, 16), read(info, 24))?;
    let (resource, token) = table.reserve_allocation(create_resource)?;
    let backing = Arc::new(Backing {
        address,
        len,
        read_only,
        primary,
        primary_vm: primary.and_then(|_| crate::kernel32::memory::borrow_heap_range(address, len)),
        priority: std::sync::atomic::AtomicU32::new(priority),
    });
    let global = if shared && !nt { resource | 2 } else { 0 };
    if create_resource {
        let object = Arc::new(Resource {
            luid,
            owner: device,
            allow_local_open: AtomicBool::new(true),
            backing: Arc::clone(&backing),
            global,
            nt,
            runtime: Mutex::new(runtime),
            driver,
        });
        table
            .resources
            .insert(resource, LocalResource { device, object });
    }
    table.allocations.insert(
        token,
        Allocation {
            device,
            parent: resource,
            backing,
            locks: 0,
            resident: 1,
            offered: false,
            discarded: false,
            preferred_segment: 0,
            unmoveable: false,
            opened: false,
        },
    );
    table.stats[0].add(len);
    write(p, 4, [resource, global]);
    write(info, 0, token);
    if v2 {
        write(info, 40, 0u64);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreateAllocation(p: *mut u8) -> NTSTATUS {
    status(create(p, false))
}
pub unsafe extern "win64" fn NtGdiDdDDICreateAllocation2(p: *mut u8) -> NTSTATUS {
    status(create(p, true))
}

// Validate an entire request before touching the first allocation. In
// particular a stale handle at the end cannot partially destroy a list.
pub(super) unsafe fn select(
    table: &Registry,
    device: u32,
    resource: u32,
    list: *const u32,
    count: usize,
) -> Result<Vec<u32>> {
    if resource != 0 {
        let parent = table.resources.get(&resource).ok_or(INVALID)?;
        if parent.device != device || count != 0 {
            return Err(INVALID);
        }
        return Ok(table
            .allocations
            .iter()
            .filter_map(|(&token, a)| (a.parent == resource).then_some(token))
            .collect());
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > table.allocations.len() {
        return Err(INVALID);
    }
    packet(list.cast(), count * 4, false)?;
    let mut seen = std::collections::HashSet::new();
    seen.try_reserve(count).map_err(|_| NO_MEMORY)?;
    let mut tokens = Vec::new();
    tokens.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
    for i in 0..count {
        let token = list.add(i).read_unaligned();
        if !seen.insert(token)
            || table
                .allocations
                .get(&token)
                .is_none_or(|a| a.device != device)
        {
            return Err(INVALID);
        }
        tokens.push(token);
    }
    Ok(tokens)
}

unsafe fn destroy(p: *const u8, v2: bool) -> Result {
    packet(p, 24, false)?;
    let [device, resource] = read::<[u32; 2]>(p, 0);
    if v2 && read::<u32>(p, 20) & !3 != 0 {
        return Err(INVALID);
    }
    let mut table = registry();
    if !table.devices.contains_key(&device) {
        return Err(INVALID);
    }
    let tokens = select(
        &table,
        device,
        resource,
        read(p, 8),
        read::<u32>(p, 16) as usize,
    )?;
    if tokens
        .iter()
        .any(|token| table.allocations[token].locks > 0)
    {
        return Err(BUSY);
    }
    for token in tokens {
        table.remove_allocation(token);
    }
    if resource != 0 {
        table.resources.remove(&resource);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIDestroyAllocation(p: *const u8) -> NTSTATUS {
    status(destroy(p, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIDestroyAllocation2(p: *const u8) -> NTSTATUS {
    status(destroy(p, true))
}

unsafe fn query(p: *mut u8, nt: bool) -> Result {
    packet(p, if nt { 40 } else { 32 }, true)?;
    let table = registry();
    let luid = table.device(read(p, 0))?.luid;
    let object = if nt {
        Arc::clone(share::lookup(read(p, 8))?.resource()?)
    } else {
        table.global(read(p, 4))?
    };
    if object.luid != luid {
        return Err(INVALID);
    }
    let len = object
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len();
    write(
        p,
        if nt { 24 } else { 16 },
        [len as u32, object.driver.len() as u32, 0, 1],
    );
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIQueryResourceInfo(p: *mut u8) -> NTSTATUS {
    status(query(p, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIQueryResourceInfoFromNtHandle(p: *mut u8) -> NTSTATUS {
    status(query(p, true))
}

unsafe fn open(p: *mut u8, v2: bool, nt: bool) -> Result {
    let packet_len = if nt { 104 } else { 72 };
    packet(p, packet_len, true)?;
    let device = read::<u32>(p, 0);
    let mut table = registry();
    let luid = table.device(device)?.luid;
    let shared = if nt {
        Some(share::lookup(read(p, 8))?)
    } else {
        None
    };
    let object = match shared.as_ref() {
        Some(share) => Arc::clone(share.resource()?),
        None => table.global(read(p, 4))?,
    };
    if object.luid != luid
        || read::<u32>(p, if nt { 16 } else { 8 }) != 1
        || read::<u32>(p, 48) != 0
        || !object.backing.mapped(false)
    {
        return Err(INVALID);
    }
    let info = read::<*mut u8>(p, if nt { 24 } else { 16 });
    let info_len = if v2 { 80 } else { 24 };
    let runtime = object.runtime.lock().unwrap_or_else(|e| e.into_inner());
    let runtime_out = read::<*mut u8>(p, if nt { 40 } else { 24 });
    let driver_out = read::<*mut u8>(p, if nt { 72 } else { 56 });
    let mutex_out = if nt {
        read::<*mut u8>(p, 88)
    } else {
        std::ptr::null_mut()
    };
    let mutex_len = if nt { read::<u32>(p, 96) as usize } else { 0 };
    if read::<u32>(p, 32) as usize != runtime.len()
        || (read::<u32>(p, 64) as usize) < object.driver.len()
        || (mutex_len != 0 && shared.as_ref().is_none_or(|s| s.mutex.is_none()))
    {
        return Err(INVALID);
    }
    let outputs = [
        (info, info_len),
        (runtime_out, runtime.len()),
        (driver_out, object.driver.len()),
        (mutex_out, mutex_len),
    ];
    for (index, &(out, len)) in outputs.iter().enumerate() {
        if len != 0
            && (!guest::valid(out as usize, len, true)
                || overlaps(p, packet_len, out, len)
                || outputs[..index]
                    .iter()
                    .any(|&(a, n)| overlaps(a, n, out, len)))
        {
            return Err(INVALID);
        }
    }
    let (resource, token) = table.reserve_allocation(true)?;
    // Reserve the sync alias before committing the new keyed-mutex token.
    // An invalid private-data size must leave all three tables unchanged.
    let sync_token = if let Some(sync) = shared.as_ref().and_then(|s| s.sync.as_ref()) {
        sync::alias(&mut table, Some(device), Arc::clone(sync), true, 0)?
    } else {
        0
    };
    let mutex_token = if let Some(mutex) = shared.as_ref().and_then(|s| s.mutex.as_ref()) {
        match mutex.open(mutex_out, mutex_len) {
            Ok(token) => token,
            Err(error) => {
                table.sync.local.remove(&sync_token);
                return Err(error);
            }
        }
    } else {
        0
    };
    table.resources.insert(
        resource,
        LocalResource {
            device,
            object: Arc::clone(&object),
        },
    );
    table.allocations.insert(
        token,
        Allocation {
            device,
            parent: resource,
            backing: Arc::clone(&object.backing),
            locks: 0,
            resident: 1,
            offered: false,
            discarded: false,
            preferred_segment: 0,
            unmoveable: false,
            opened: true,
        },
    );
    table.stats[2].add(object.backing.len);
    if !runtime.is_empty() {
        std::ptr::copy_nonoverlapping(runtime.as_ptr(), runtime_out, runtime.len());
    }
    if !object.driver.is_empty() {
        std::ptr::copy_nonoverlapping(object.driver.as_ptr(), driver_out, object.driver.len());
    }
    write(info, 0, token);
    write(
        info,
        8,
        if object.driver.is_empty() {
            std::ptr::null_mut()
        } else {
            driver_out
        },
    );
    write(info, 16, object.driver.len() as u32);
    if v2 {
        write(info, 24, 0u64);
    }
    write(p, 64, object.driver.len() as u32);
    if nt {
        write(p, 80, [resource, mutex_token]);
        write(p, 100, sync_token);
    } else {
        write(p, 68, resource);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenResource(p: *mut u8) -> NTSTATUS {
    status(open(p, false, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIOpenResource2(p: *mut u8) -> NTSTATUS {
    status(open(p, true, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIOpenResourceFromNtHandle(p: *mut u8) -> NTSTATUS {
    status(open(p, true, true))
}

unsafe fn escape(p: *const u8) -> Result {
    packet(p, 32, false)?;
    let [adapter, device, kind, flags] = read::<[u32; 4]>(p, 0);
    let data = read::<*mut u8>(p, 16);
    let [size, token] = read::<[u32; 2]>(p, 24);
    let table = registry();
    match kind {
        // Wine's private resource-update escape replaces captured runtime
        // data. All aliases observe the replacement on the next query.
        0x8000_0000 => {
            let r = table.resources.get(&token).ok_or(INVALID)?;
            if device != 0 && r.device != device {
                return Err(INVALID);
            }
            let replacement = capture(data, size)?;
            *r.object.runtime.lock().unwrap_or_else(|e| e.into_inner()) = replacement;
        }
        // All guest-local KMT objects here have D3DKMT_FD_NONE_WINE.
        0x8000_0002 => {
            if !table.resources.contains_key(&token)
                && !table.allocations.contains_key(&token)
                && !table.sync.local.contains_key(&token)
                && !table.devices.contains_key(&token)
            {
                return Err(INVALID);
            }
            let len = (size as usize).min(32);
            if len == 0 || !guest::valid(data as usize, len, true) {
                return Err(INVALID);
            }
            std::ptr::write_bytes(data, 0, len);
        }
        // No descriptor or Mach port is attached to guest-owned memory.
        0x8000_0003 | 0x8000_0004 => return Err(INVALID),
        _ => {
            if adapter == 0 || flags & !1 != 0 || size == 0 {
                return Err(INVALID);
            }
            adapter::current_luid(adapter)?;
            if device != 0 {
                table.device(device)?;
            }
            packet(data, size as usize, false)?;
            return Err(unsupported("private driver escape"));
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIEscape(p: *const u8) -> NTSTATUS {
    status(escape(p))
}

unsafe fn lock(p: *mut u8, v2: bool) -> Result {
    packet(p, if v2 { 24 } else { 48 }, true)?;
    let [device, token] = read::<[u32; 2]>(p, 0);
    let flags = read::<u32>(p, if v2 { 8 } else { 32 });
    if v2 {
        if flags != 0 {
            return Err(INVALID);
        }
    } else {
        if flags & 3 == 3 || flags & !0x1f != 0 || read::<u32>(p, 8) != 0 {
            return Err(INVALID);
        }
        if read::<u32>(p, 12) != 0 {
            return Err(unsupported("partial page list lock"));
        }
    }
    let mut table = registry();
    table.device(device)?;
    let local = table
        .allocations
        .get_mut(&token)
        .filter(|a| a.device == device)
        .ok_or(INVALID)?;
    let write_access = flags & 1 == 0;
    if local.offered {
        return Err(BUSY);
    }
    if write_access && local.backing.read_only {
        return Err(ACCESS_DENIED);
    }
    if !local.backing.mapped(write_access) {
        return Err(CANT_LOCK);
    }
    local.locks = local.locks.checked_add(1).ok_or(BUSY)?;
    write(p, if v2 { 16 } else { 24 }, local.backing.address);
    if !v2 {
        write(p, 40, 0u64);
    }
    Ok(())
}

unsafe fn unlock(p: *const u8, v2: bool) -> Result {
    packet(p, if v2 { 8 } else { 16 }, false)?;
    let device = read::<u32>(p, 0);
    let mut table = registry();
    if !table.devices.contains_key(&device) {
        return Err(INVALID);
    }
    let tokens = if v2 {
        select(&table, device, 0, p.add(4).cast(), 1)?
    } else {
        select(&table, device, 0, read(p, 8), read::<u32>(p, 4) as usize)?
    };
    if tokens.is_empty()
        || tokens
            .iter()
            .any(|token| table.allocations[token].locks == 0)
    {
        return Err(INVALID);
    }
    for token in tokens {
        if let Some(local) = table.allocations.get_mut(&token) {
            local.locks -= 1;
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDILock(p: *mut u8) -> NTSTATUS {
    status(lock(p, false))
}
pub unsafe extern "win64" fn NtGdiDdDDILock2(p: *mut u8) -> NTSTATUS {
    status(lock(p, true))
}
pub unsafe extern "win64" fn NtGdiDdDDIUnlock(p: *const u8) -> NTSTATUS {
    status(unlock(p, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIUnlock2(p: *const u8) -> NTSTATUS {
    status(unlock(p, true))
}

#[derive(Clone, Copy)]
enum Property {
    Residency,
    GetPriority,
    SetPriority,
}

unsafe fn property(p: *const u8, operation: Property) -> Result {
    packet(p, 32, false)?;
    let [device, resource] = read::<[u32; 2]>(p, 0);
    let table = registry();
    table.device(device)?;
    let tokens = select(
        &table,
        device,
        resource,
        read(p, 8),
        read::<u32>(p, 16) as usize,
    )?;
    let values = read::<*mut u32>(p, 24);
    if tokens.is_empty()
        || !guest::valid(
            values as usize,
            tokens.len() * 4,
            !matches!(operation, Property::SetPriority),
        )
    {
        return Err(INVALID);
    }
    for (index, token) in tokens.iter().enumerate() {
        let allocation = &table.allocations[token];
        let backing = &allocation.backing;
        let value = values.add(index);
        match operation {
            // Existing user memory is shared system storage. This is not a
            // statement about physical residency in a Metal command buffer.
            Property::Residency => {
                value.write_unaligned(if allocation.resident != 0 && backing.mapped(false) {
                    2
                } else {
                    3
                })
            }
            Property::GetPriority => {
                value.write_unaligned(backing.priority.load(Ordering::Relaxed))
            }
            Property::SetPriority => backing
                .priority
                .store(value.read_unaligned(), Ordering::Relaxed),
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIQueryAllocationResidency(p: *const u8) -> NTSTATUS {
    status(property(p, Property::Residency))
}
pub unsafe extern "win64" fn NtGdiDdDDIGetAllocationPriority(p: *const u8) -> NTSTATUS {
    status(property(p, Property::GetPriority))
}
pub unsafe extern "win64" fn NtGdiDdDDISetAllocationPriority(p: *const u8) -> NTSTATUS {
    status(property(p, Property::SetPriority))
}

unsafe fn invalidate_cache(p: *const u8) -> Result {
    // D3DKMT_INVALIDATECACHE (x64): hDevice(0), hAllocation(4), Offset(8), Length(16).
    packet(p, 24, false)?;
    let [device, token] = read::<[u32; 2]>(p, 0);
    let offset = read::<usize>(p, 8);
    let length = read::<usize>(p, 16);
    let table = registry();
    table.device(device)?;
    let local = table
        .allocations
        .get(&token)
        .filter(|a| a.device == device)
        .ok_or(INVALID)?;
    if local.offered {
        return Err(BUSY);
    }
    if !local.backing.mapped(false) {
        return Err(CANT_LOCK);
    }
    let end = offset.checked_add(length).ok_or(INVALID)?;
    if end > local.backing.len {
        return Err(INVALID);
    }
    // Apple Silicon uses unified CPU/GPU memory; enforce full sequential
    // visibility for the validated guest-mapped range.
    std::sync::atomic::fence(Ordering::SeqCst);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIInvalidateCache(p: *const u8) -> NTSTATUS {
    status(invalidate_cache(p))
}
