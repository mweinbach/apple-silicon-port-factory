//! In-process IPSFactoryBuffer for explicit MIDL and fixed-layout Oi2 methods.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/{cpsf.c,cpsf.h,cproxy.c,cstub.c},
//! Copyright 2001 Ove Kåven, TransGaming Technologies, 2009 Alexandre
//! Julliard, and include/rpcproxy.h, Copyright 2001 Ove Kaaven.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::super::{
    self as rpc,
    ndr::stub::{refs, set},
};
use super::interpreter::stubless;
use super::typeinfo::Image;
use super::{
    access, biased, call_method, checked_iid, drop_reference, guest_code, query_server, read, release_ref,
    writable_slot, Format, Uuid, BAD, PROXY_CHANNEL, STUB_HEADER_SIZE, STUB_SERVER, STUB_SIZE,
};
use crate::thread::defer_lock;
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_OK};
use crate::Ptr;
use std::sync::atomic::AtomicUsize;
use std::{
    collections::HashMap,
    ptr,
    sync::{Arc, LazyLock, Mutex},
};

pub(super) const IID_UNKNOWN: Uuid = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const IID_FACTORY: Uuid = [
    0xd0, 0x69, 0xf5, 0xd5, 0x3b, 0x59, 0x1a, 0x10, 0xb5, 0x69, 8, 0, 0x2b, 0x2d, 0xbf, 0x7a,
];
const IID_PROXY: Uuid = [
    0x34, 0x6a, 0xf5, 0xd5, 0x3b, 0x59, 0x1a, 0x10, 0xb5, 0x69, 8, 0, 0x2b, 0x2d, 0xbf, 0x7a,
];
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;
const RPC_E_UNEXPECTED: i32 = 0x8001_ffffu32 as i32;
pub(super) const PROXY_SIZE: usize = 80;
const MAX_FILES: usize = 1024;
// Bound the total scan even if the same table appears many times.
const MAX_METHODS: usize = 65536;

static FACTORY: [Ptr; 5] = [
    Ptr(factory_query as *const ()),
    Ptr(factory_add_ref as *const ()),
    Ptr(factory_release as *const ()),
    Ptr(create_proxy as *const ()),
    Ptr(create_stub as *const ()),
];
static PROXY: [Ptr; 5] = [
    Ptr(control_query as *const ()),
    Ptr(control_add_ref as *const ()),
    Ptr(control_release as *const ()),
    Ptr(control_connect as *const ()),
    Ptr(control_disconnect as *const ()),
];
const UNKNOWN_NAMES: [&str; 3] = [
    "IUnknown_QueryInterface_Proxy",
    "IUnknown_AddRef_Proxy",
    "IUnknown_Release_Proxy",
];
static UNKNOWN: [Ptr; 3] = [
    Ptr(rpc::IUnknown_QueryInterface_Proxy as *const ()),
    Ptr(rpc::IUnknown_AddRef_Proxy as *const ()),
    Ptr(rpc::IUnknown_Release_Proxy as *const ()),
];
const STUB_NAMES: [&str; 10] = [
    "CStdStubBuffer_QueryInterface",
    "CStdStubBuffer_AddRef",
    "",
    "CStdStubBuffer_Connect",
    "CStdStubBuffer_Disconnect",
    "CStdStubBuffer_Invoke",
    "CStdStubBuffer_IsIIDSupported",
    "CStdStubBuffer_CountRefs",
    "CStdStubBuffer_DebugServerQueryInterface",
    "CStdStubBuffer_DebugServerRelease",
];
static DEFAULT_STUB: [Ptr; 10] = [
    Ptr(rpc::CStdStubBuffer_QueryInterface as *const ()),
    Ptr(rpc::CStdStubBuffer_AddRef as *const ()),
    // The generated DLL supplies its own one-argument wrapper capturing pPSFactory.
    Ptr(ptr::null()),
    Ptr(rpc::CStdStubBuffer_Connect as *const ()),
    Ptr(rpc::CStdStubBuffer_Disconnect as *const ()),
    Ptr(rpc::CStdStubBuffer_Invoke as *const ()),
    Ptr(rpc::CStdStubBuffer_IsIIDSupported as *const ()),
    Ptr(rpc::CStdStubBuffer_CountRefs as *const ()),
    Ptr(rpc::CStdStubBuffer_DebugServerQueryInterface as *const ()),
    Ptr(rpc::CStdStubBuffer_DebugServerRelease as *const ()),
];
const _: () = assert!(size_of::<Ptr>() == 8);

type Result<T> = std::result::Result<T, i32>;

pub(super) fn status(result: Result<()>) -> i32 {
    match result {
        Ok(()) => S_OK,
        Err(BAD) => E_INVALIDARG,
        Err(rpc::CANNOT_SUPPORT) => E_NOTIMPL,
        Err(code) if code > 0 => unsafe { rpc::NdrProxyErrorHandler(code as u32) },
        Err(code) => code,
    }
}

// Only our two complete native vtables have typed fast paths. An arbitrary
// address in a caller-authored vtable must still pass guest provenance.
pub(super) unsafe fn local_unknown(
    table: usize,
    object: usize,
    slot: usize,
    arg2: usize,
    arg3: usize,
) -> Option<u32> {
    let obj = object as *mut u8;
    let iid = arg2 as *const u8;
    let out = arg3 as *mut *mut u8;
    if table == FACTORY.as_ptr() as usize {
        match slot {
            0 => Some(factory_query(obj, iid, out) as u32),
            1 => Some(factory_add_ref(obj)),
            2 => Some(factory_release(obj)),
            _ => None,
        }
    } else if table == PROXY.as_ptr() as usize {
        match slot {
            0 => Some(control_query(obj, iid, out) as u32),
            1 => Some(control_add_ref(obj)),
            2 => Some(control_release(obj)),
            _ => None,
        }
    } else {
        None
    }
}

pub(super) fn is_proxy_method(slot: usize, target: usize) -> bool {
    UNKNOWN
        .get(slot)
        .is_some_and(|p| super::matches_export(target, UNKNOWN_NAMES[slot], p.0 as usize))
}

struct File {
    proxies: usize,
    stubs: usize,
    names: usize,
    delegated: usize,
    lookup: usize,
    size: usize,
    version: u16,
}

#[derive(PartialEq, Eq)]
struct Interface {
    proxy: usize,
    interpreted: Option<Arc<stubless::Table>>,
    stub: usize,
    iid: usize,
    name: usize,
}

impl File {
    unsafe fn load(address: usize) -> Result<Self> {
        let [proxies, stubs, names, delegated, lookup] = read::<[usize; 5]>(address, 0)?;
        let [size, version] = read::<[u16; 2]>(address, 40)?;
        let asynchronous = read::<usize>(address, 48)? != 0;
        if !matches!(version, 1 | 2) || asynchronous {
            log::warn!(
                "rpcrt4 NdrDllGetClassObject unsupported proxy file version {version}, async {asynchronous}"
            );
            return Err(E_NOTIMPL);
        }
        if !guest_code(lookup) {
            return Err(BAD);
        }
        Ok(Self {
            proxies,
            stubs,
            names,
            delegated,
            lookup,
            size: size as usize,
            version,
        })
    }

    // Preflight every method before publishing any defaults. Revalidate the
    // selected interface at creation time, after the guest IID lookup.
    unsafe fn interface(
        &self,
        index: usize,
        budget: &mut usize,
        mut patches: Option<&mut Vec<(usize, usize)>>,
    ) -> Result<Interface> {
        if index >= self.size {
            return Err(BAD);
        }
        let offset = index * 8;
        if self.delegated != 0 && read::<usize>(self.delegated, offset)? != 0 {
            log::warn!("rpcrt4 NdrDllGetClassObject cannot construct a delegated interface at slot {index}");
            return Err(E_NOTIMPL);
        }
        let name = if self.names == 0 { 0 } else { read(self.names, offset)? };
        let proxy_header = read::<usize>(self.proxies, offset)?;
        let header = read::<usize>(self.stubs, offset)?;
        let iid_offset = if self.version == 2 { 8 } else { 0 };
        let iid = checked_iid(proxy_header, iid_offset)?;
        let stub_iid = checked_iid(header, 0)?;
        if read::<Uuid>(iid, 0)? != read::<Uuid>(stub_iid, 0)? {
            return Err(RPC_E_UNEXPECTED);
        }
        let count = read::<u32>(header, 16)? as usize;
        let dispatch = read::<usize>(header, 24)?;
        if count < 3 {
            return Err(BAD);
        }
        *budget = budget.checked_sub(count).ok_or(BAD)?;
        if dispatch == 0 && count > 3 && read::<usize>(header, 8)? == 0 {
            return Err(BAD);
        }
        let proxy = proxy_header.checked_add(iid_offset + 8).ok_or(BAD)?;
        let stub = header.checked_add(STUB_HEADER_SIZE).ok_or(BAD)?;
        let proxy_table = Format::new(proxy_header)?;
        let mut interpreted = false;
        for n in 0..count {
            let target = proxy_table.get::<usize>(iid_offset + 8 + n * 8)?;
            if target == usize::MAX {
                if self.version != 2 || n < 3 || count > stubless::MAX_SLOTS {
                    log::warn!(
                        "rpcrt4 NdrDllGetClassObject unsupported interpreted slot {n} of {count} in version {}",
                        self.version
                    );
                    return Err(E_NOTIMPL);
                }
                interpreted = true;
            } else if !is_proxy_method(n, target) && !guest_code(target) {
                return Err(BAD);
            }
            if n >= 3 {
                let entry = if dispatch == 0 {
                    None
                } else {
                    Some(biased(dispatch, n)?)
                };
                match entry {
                    None => super::interpreter::validate(header, n)?,
                    Some(target) if super::interpreter::builtin(target) => {
                        super::interpreter::validate(header, n)?
                    }
                    Some(target) if guest_code(target) => (),
                    _ => return Err(BAD),
                }
            }
        }
        let interpreted = if interpreted {
            Some(stubless::Table::load(proxy_header, header, count)?)
        } else {
            None
        };
        let methods = read::<[usize; 10]>(header, STUB_HEADER_SIZE)?;
        for (slot, value) in methods.into_iter().enumerate() {
            let default = DEFAULT_STUB[slot].0 as usize;
            if value == 0 {
                if default == 0 {
                    log::warn!("rpcrt4 NdrDllGetClassObject stub {index} has no DLL-owned Release callback");
                    return Err(E_NOTIMPL);
                }
                let updates = patches.as_mut().ok_or(BAD)?;
                let dest = stub + slot * 8;
                access(dest, 8, true)?;
                updates.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                updates.push((dest, super::export_address(STUB_NAMES[slot], default)));
            } else if !guest_code(value)
                && (default == 0 || !super::matches_export(value, STUB_NAMES[slot], default))
            {
                return Err(BAD);
            }
        }
        Ok(Interface {
            proxy,
            interpreted,
            stub,
            iid,
            name,
        })
    }
}

fn register_vtables() {
    for entry in FACTORY.iter().chain(&PROXY).chain(&UNKNOWN).chain(&DEFAULT_STUB) {
        if !entry.0.is_null() {
            crate::register_native_va(entry.0 as u64, entry.0 as usize);
        }
    }
}

// Generated type-library methods use the same registered defaults as
// caller-provided tables, except for their own one-argument Release.
pub(super) fn generated_methods(release: usize) -> ([usize; 3], [usize; 10]) {
    register_vtables();
    for entry in [
        release,
        rpc::NdrOleAllocate as *const () as usize,
        rpc::NdrOleFree as *const () as usize,
    ] {
        crate::register_native_va(entry as u64, entry);
    }
    let unknown = std::array::from_fn(|n| super::export_address(UNKNOWN_NAMES[n], UNKNOWN[n].0 as usize));
    let methods = std::array::from_fn(|n| {
        if n == 2 {
            release
        } else {
            super::export_address(STUB_NAMES[n], DEFAULT_STUB[n].0 as usize)
        }
    });
    (unknown, methods)
}

unsafe fn install(factory: usize, list: usize) -> Result<()> {
    static INIT: Mutex<()> = Mutex::new(());
    let _guard = crate::thread::defer_lock(&INIT);
    access(factory, 24, true)?;
    let previous = read::<usize>(factory, 0)?;
    if previous != 0 {
        return if previous == FACTORY.as_ptr() as usize && read::<usize>(factory, 16)? == list {
            Ok(())
        } else {
            Err(BAD)
        };
    }
    let mut budget = MAX_METHODS;
    let mut patches = Vec::new();
    for i in 0..=MAX_FILES {
        let address = read::<usize>(list, i * 8)?;
        if address == 0 {
            register_vtables();
            for (slot, target) in patches {
                (slot as *mut usize).write_unaligned(target);
            }
            set(factory, 16, list);
            set(factory, 8, 0u32);
            set(factory, 0, FACTORY.as_ptr() as usize);
            return Ok(());
        }
        let file = File::load(address)?;
        for index in 0..file.size {
            file.interface(index, &mut budget, Some(&mut patches))?;
        }
    }
    Err(BAD)
}

// Both QI on the server and AddRef on an aggregated outer can call back
// into guest code. Recheck the selected record before publishing pointers
// into caller-owned tables, without repeating the IID lookup callback.
struct Selection {
    list: usize,
    file: usize,
    index: usize,
    requested: Uuid,
    info: Interface,
}

impl Selection {
    unsafe fn validate(&self, factory: *mut u8, iid: *const u8) -> Result<()> {
        if factory_list(factory as usize)? != self.list || read::<Uuid>(iid as usize, 0)? != self.requested {
            return Err(BAD);
        }
        let file = File::load(read(self.list, self.file * 8)?)?;
        let mut budget = MAX_METHODS;
        if file.interface(self.index, &mut budget, None)? != self.info
            || read::<Uuid>(self.info.iid, 0)? != self.requested
        {
            return Err(BAD);
        }
        Ok(())
    }
}

unsafe fn find(list: usize, iid: usize) -> Result<Option<Selection>> {
    let requested = read::<Uuid>(iid, 0)?;
    for i in 0..=MAX_FILES {
        let address = read::<usize>(list, i * 8)?;
        if address == 0 {
            return Ok(None);
        }
        let file = File::load(address)?;
        let mut index = -1i32;
        let found = crate::call_guest8(
            file.lookup,
            iid as u64,
            ptr::addr_of_mut!(index) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as i32;
        if read::<Uuid>(iid, 0)? != requested || read::<usize>(list, i * 8)? != address {
            return Err(BAD);
        }
        if found != 0 {
            let index = usize::try_from(index).map_err(|_| BAD)?;
            let mut budget = MAX_METHODS;
            let info = File::load(address)?.interface(index, &mut budget, None)?;
            if read::<Uuid>(info.iid, 0)? != requested {
                return Err(RPC_E_UNEXPECTED);
            }
            return Ok(Some(Selection {
                list,
                file: i,
                index,
                requested,
                info,
            }));
        }
    }
    Err(BAD)
}

pub(super) unsafe fn clear_output(out: *mut *mut u8) -> Result<()> {
    if !writable_slot(out) {
        return Err(E_POINTER);
    }
    out.write_unaligned(ptr::null_mut());
    Ok(())
}

pub(in super::super) unsafe fn get_class_object(
    clsid: *const u8,
    iid: *const u8,
    out: *mut *mut u8,
    files: *const *const u8,
    proxy_clsid: *const u8,
    factory: *mut u8,
) -> i32 {
    let result = (|| {
        clear_output(out)?;
        let class = read::<Uuid>(clsid as usize, 0)?;
        let explicit = !proxy_clsid.is_null() && class == read::<Uuid>(proxy_clsid as usize, 0)?;
        install(factory as usize, files as usize)?;
        if !explicit && find(files as usize, clsid as usize)?.is_none() {
            return Err(CLASS_E_CLASSNOTAVAILABLE);
        }
        Ok(())
    })();
    if let Err(code) = result {
        return status(Err(code));
    }
    factory_query(factory, iid, out)
}

unsafe fn factory_list(factory: usize) -> Result<usize> {
    if read::<usize>(factory, 0)? != FACTORY.as_ptr() as usize {
        return Err(BAD);
    }
    read(factory, 16)
}

unsafe extern "win64" fn factory_query(factory: *mut u8, iid: *const u8, out: *mut *mut u8) -> i32 {
    status((|| {
        clear_output(out)?;
        if !matches!(read::<Uuid>(iid as usize, 0)?, IID_UNKNOWN | IID_FACTORY) {
            return Err(E_NOINTERFACE);
        }
        factory_list(factory as usize)?;
        refs(factory as usize, true)?;
        out.write_unaligned(factory);
        Ok(())
    })())
}

unsafe extern "win64" fn factory_add_ref(factory: *mut u8) -> u32 {
    factory_list(factory as usize)
        .and_then(|_| refs(factory as usize, true))
        .unwrap_or(0)
}

unsafe extern "win64" fn factory_release(factory: *mut u8) -> u32 {
    factory_list(factory as usize)
        .and_then(|_| release_ref(factory as usize))
        .unwrap_or(0)
}

unsafe fn lookup(factory: *mut u8, iid: *const u8) -> Result<Selection> {
    let list = factory_list(factory as usize)?;
    let matched = find(list, iid as usize)?.ok_or(E_NOINTERFACE)?;
    if factory_list(factory as usize)? != list {
        return Err(BAD);
    }
    Ok(matched)
}

unsafe extern "win64" fn create_stub(factory: *mut u8, iid: *const u8, server: *mut u8, out: *mut *mut u8) -> i32 {
    status((|| {
        clear_output(out)?;
        let matched = lookup(factory, iid)?;
        let (hr, object) = query_server(server as usize, iid as usize)?;
        if hr < 0 {
            return Err(hr);
        }
        if object == 0 {
            return Err(E_FAIL);
        }
        if let Err(code) = matched.validate(factory, iid) {
            drop_reference(object);
            return Err(code);
        }
        if !writable_slot(out) || factory_add_ref(factory) == 0 {
            drop_reference(object);
            return Err(E_POINTER);
        }
        // Leave room for the pRMBVtbl tail present in newer rpcproxy.h.
        let stub = crate::heap::alloc(STUB_SIZE + 8, true).cast::<u8>();
        if stub.is_null() {
            factory_release(factory);
            drop_reference(object);
            return Err(E_OUTOFMEMORY);
        }
        set(stub as usize, 0, matched.info.stub);
        set(stub as usize, 8, 1u32);
        set(stub as usize, STUB_SERVER, object);
        set(stub as usize, 40, factory as usize);
        out.write_unaligned(stub);
        Ok(())
    })())
}

unsafe extern "win64" fn create_proxy(
    factory: *mut u8,
    outer: *mut u8,
    iid: *const u8,
    buffer: *mut *mut u8,
    out: *mut *mut u8,
) -> i32 {
    status((|| {
        clear_proxy_outputs(buffer, out)?;
        let matched = lookup(factory, iid)?;
        publish_proxy(factory, outer, buffer, out, &matched.info, || {
            matched.validate(factory, iid)
        })
    })())
}

pub(super) unsafe fn clear_proxy_outputs(buffer: *mut *mut u8, out: *mut *mut u8) -> Result<()> {
    clear_output(buffer)?;
    clear_output(out)?;
    if (out as usize).abs_diff(buffer as usize) < 8 {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

pub(super) unsafe fn generated_proxy(
    image: Arc<Image>,
    outer: *mut u8,
    iid: *const u8,
    buffer: *mut *mut u8,
    out: *mut *mut u8,
) -> Result<()> {
    let table = stubless::Table::generated(Arc::clone(&image))?;
    let info = Interface {
        proxy: 0,
        interpreted: Some(table),
        stub: image.header() + STUB_HEADER_SIZE,
        iid: image.iid(),
        name: 0,
    };
    publish_proxy(ptr::null_mut(), outer, buffer, out, &info, || image.validate_iid(iid))
}

unsafe fn publish_proxy(
    factory: *mut u8,
    outer: *mut u8,
    buffer: *mut *mut u8,
    out: *mut *mut u8,
    info: &Interface,
    validate: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let identity = read::<Uuid>(info.iid, 0)?;
    if !factory.is_null() && factory_add_ref(factory) == 0 {
        return Err(E_POINTER);
    }
    let bytes = info.interpreted.as_ref().map_or(PROXY_SIZE, |table| table.bytes());
    let proxy = crate::heap::alloc(bytes, true).cast::<u8>();
    if proxy.is_null() {
        if !factory.is_null() {
            factory_release(factory);
        }
        return Err(E_OUTOFMEMORY);
    }
    let iface = proxy.add(8);
    let outer = if outer.is_null() { proxy } else { outer };
    let methods = if let Some(table) = &info.interpreted {
        table.publish(proxy as usize)
    } else {
        info.proxy
    };
    proxy.cast::<[usize; 10]>().write_unaligned([
        PROXY.as_ptr() as usize,
        methods,
        1,
        info.iid,
        outer as usize,
        0,
        0,
        info.name,
        factory as usize,
        0,
    ]);
    let owner = Arc::new(Proxy {
        address: proxy as usize,
        bytes,
        methods,
        outer: outer as usize,
        factory: factory as usize,
        iid: info.iid,
        identity,
        channel: AtomicUsize::new(0),
        table: info.interpreted.clone(),
    });
    if let Err(error) = owner.install() {
        if !factory.is_null() {
            factory_release(factory);
        }
        return Err(error);
    }
    if let Err(code) = call_method(iface as usize, 1, 0, 0) {
        control_release(proxy);
        return Err(code);
    }
    let valid = owner.validate().and_then(|_| validate()).and_then(|()| {
        if writable_slot(buffer) && writable_slot(out) {
            Ok(())
        } else {
            Err(E_POINTER)
        }
    });
    if let Err(code) = valid {
        let _ = call_method(iface as usize, 2, 0, 0);
        control_release(proxy);
        return Err(code);
    }
    buffer.write_unaligned(proxy);
    out.write_unaligned(iface);
    Ok(())
}

// Both explicit and interpreted interfaces have a non-delegating
// IRpcProxyBuffer at +0 and their public IUnknown at +8. The controller
// must belong to a live publication. A copied vtable and a same-sized
// allocation do not confer the right to release a channel or factory.
pub(super) struct Proxy {
    address: usize,
    bytes: usize,
    methods: usize,
    outer: usize,
    factory: usize,
    iid: usize,
    identity: Uuid,
    channel: AtomicUsize,
    pub(super) table: Option<Arc<stubless::Table>>,
}

static PROXIES: LazyLock<Mutex<HashMap<usize, Arc<Proxy>>>> = LazyLock::new(Default::default);

impl Proxy {
    fn install(self: &Arc<Self>) -> Result<()> {
        let mut live = defer_lock(&PROXIES);
        if live.contains_key(&self.address) {
            return Err(BAD);
        }
        live.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        live.insert(self.address, Arc::clone(self));
        Ok(())
    }

    unsafe fn validate(&self) -> Result<usize> {
        let proxy = self.address;
        if crate::heap::size(proxy as *mut _) != Some(self.bytes)
            || read::<usize>(proxy, 0)? != PROXY.as_ptr() as usize
            || read::<usize>(proxy, 8)? != self.methods
            || read::<usize>(proxy, 24)? != self.iid
            || read::<Uuid>(self.iid, 0)? != self.identity
            || read::<usize>(proxy, 32)? != self.outer
            || read::<usize>(proxy, 64)? != self.factory
            || refs(proxy + 8, false)? == 0
        {
            return Err(BAD);
        }
        Ok(proxy + 8)
    }

    unsafe fn replace_channel(&self, new: usize) -> Result<usize> {
        let live = defer_lock(&PROXIES);
        let current = live.get(&self.address).ok_or(BAD)?;
        if !ptr::eq(self, current.as_ref()) {
            return Err(BAD);
        }
        super::exchange_tracked(self.validate()?, PROXY_CHANNEL, new, Some(&self.channel))
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        // In-flight calls hold an Arc through all guest callbacks.
        unsafe {
            if crate::heap::size(self.address as *mut _) == Some(self.bytes) {
                crate::heap::free(self.address as *mut _);
            }
        }
    }
}

/// Snapshot the lifetime and connected state of an in-process proxy.
/// Accept either its IRpcProxyBuffer or its published interface. Never
/// inspect unrelated objects and never call guest code under either lock.
pub(crate) unsafe fn registered_proxy_connected(iface: usize) -> Option<bool> {
    let live = defer_lock(&PROXIES);
    let owner = live
        .get(&iface)
        .or_else(|| live.get(&iface.checked_sub(8)?))?;
    let Ok(published) = owner.validate() else {
        return Some(false);
    };
    let _pending = defer_lock(&super::PENDING);
    let channel = owner.channel.load(std::sync::atomic::Ordering::Acquire);
    Some(channel != 0 && read::<usize>(published, PROXY_CHANNEL) == Ok(channel))
}

pub(super) unsafe fn proxy_owner(address: usize) -> Result<Arc<Proxy>> {
    let owner = defer_lock(&PROXIES).get(&address).cloned().ok_or(BAD)?;
    owner.validate()?;
    Ok(owner)
}

fn interface_owner(iface: usize) -> Result<Option<Arc<Proxy>>> {
    let proxy = iface.checked_sub(8).ok_or(BAD)?;
    Ok(defer_lock(&PROXIES).get(&proxy).cloned())
}

pub(super) unsafe fn proxy_iid(iface: usize) -> Result<usize> {
    if let Some(owner) = interface_owner(iface)? {
        owner.validate()?;
        return Ok(owner.iid);
    }
    checked_iid(iface, super::PROXY_IID)
}

pub(super) unsafe fn retained_channel(iface: usize) -> Result<usize> {
    let owner = interface_owner(iface)?;
    if let Some(owner) = owner {
        owner.validate()?;
        super::acquire_tracked(iface, PROXY_CHANNEL, Some(&owner.channel))
    } else {
        super::acquire(iface, PROXY_CHANNEL)
    }
}

pub(super) unsafe fn outer(iface: usize, slot: usize) -> Result<usize> {
    let owner = interface_owner(iface)?;
    if let Some(owner) = owner {
        // Final Release must still balance the originally retained outer,
        // even if guest-visible metadata was damaged after publication.
        if slot != 2 {
            owner.validate()?;
        }
        return Ok(owner.outer);
    }
    // A generated DLL can also provide a caller-owned StdProxyImpl.
    read(iface, super::PROXY_OUTER)
}

unsafe extern "win64" fn control_query(proxy: *mut u8, iid: *const u8, out: *mut *mut u8) -> i32 {
    status((|| {
        clear_output(out)?;
        let owner = proxy_owner(proxy as usize)?;
        let requested = read::<Uuid>(iid as usize, 0)?;
        let result = if requested == IID_UNKNOWN || requested == owner.identity {
            proxy.add(8)
        } else if requested == IID_PROXY {
            proxy
        } else {
            return Err(E_NOINTERFACE);
        };
        if control_add_ref(proxy) == 0 {
            return Err(BAD);
        }
        out.write_unaligned(result);
        Ok(())
    })())
}

unsafe extern "win64" fn control_add_ref(proxy: *mut u8) -> u32 {
    // Serialize the zero-to-retired transition with AddRef. Neither
    // operation enters a guest method while PROXIES is held.
    let live = defer_lock(&PROXIES);
    let Some(owner) = live.get(&(proxy as usize)) else {
        return 0;
    };
    owner.validate().and_then(|iface| refs(iface, true)).unwrap_or(0)
}

unsafe extern "win64" fn control_release(proxy: *mut u8) -> u32 {
    let address = proxy as usize;
    let owner = {
        let mut live = defer_lock(&PROXIES);
        let Some(owner) = live.get(&address) else { return 0 };
        if crate::heap::size(proxy.cast()) != Some(owner.bytes) {
            return 0;
        }
        match release_ref(address + 8) {
            Ok(0) => live.remove(&address),
            Ok(count) => return count,
            Err(_) => return 0,
        }
    };
    if let Some(owner) = owner {
        if let Ok(old) = super::exchange_tracked(address + 8, PROXY_CHANNEL, 0, Some(&owner.channel)) {
            drop_reference(old);
        }
        if owner.factory != 0 {
            factory_release(owner.factory as *mut u8);
        }
    }
    0
}

unsafe extern "win64" fn control_connect(proxy: *mut u8, channel: *mut u8) -> i32 {
    status((|| {
        let owner = proxy_owner(proxy as usize)?;
        call_method(channel as usize, 1, 0, 0)?;
        match owner.replace_channel(channel as usize) {
            Ok(previous) => {
                drop_reference(previous);
                Ok(())
            }
            Err(code) => {
                drop_reference(channel as usize);
                Err(code)
            }
        }
    })())
}

unsafe extern "win64" fn control_disconnect(proxy: *mut u8) {
    if let Ok(old) = proxy_owner(proxy as usize).and_then(|owner| owner.replace_channel(0)) {
        drop_reference(old);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{method, tests::Guest};
    use super::*;

    #[derive(Default)]
    struct Tables {
        iid: Uuid,
        proxy: [usize; 5],
        dispatch: [usize; 4],
        stub: [usize; 14],
        proxies: [usize; 1],
        stubs: [usize; 1],
        file: [usize; 10],
        list: [usize; 2],
        factory: [usize; 5],
    }

    impl Tables {
        fn new(guest: &Guest) -> Box<Self> {
            let mut data = Box::<Self>::default();
            data.iid[0] = 0x42;
            data.proxy[0] = data.iid.as_ptr() as usize;
            data.proxy[1..4].copy_from_slice(&UNKNOWN.map(|p| p.0 as usize));
            data.proxy[4] = guest.code + 0x80;
            data.dispatch[3] = guest.code + 0x40;
            data.stub[0] = data.iid.as_ptr() as usize;
            data.stub[2] = 4;
            data.stub[3] = data.dispatch.as_ptr() as usize;
            data.stub[6] = guest.code + 0x70;
            data.proxies[0] = data.proxy.as_ptr() as usize;
            data.stubs[0] = data.stub.as_mut_ptr() as usize;
            data.file[0] = data.proxies.as_ptr() as usize;
            data.file[1] = data.stubs.as_ptr() as usize;
            data.file[4] = guest.code + 0x60;
            data.file[5] = 0x10001;
            data.list[0] = data.file.as_ptr() as usize;
            data
        }

        unsafe fn factory(&mut self) -> *mut u8 {
            self.factory.as_mut_ptr().cast::<u8>().add(1)
        }

        unsafe fn request(&mut self, class: *const u8, explicit: *const u8, out: *mut *mut u8) -> i32 {
            get_class_object(
                class,
                IID_FACTORY.as_ptr(),
                out,
                self.list.as_ptr().cast(),
                explicit,
                self.factory(),
            )
        }
    }

    #[test]
    fn explicit_factory_patches_defaults_and_keeps_factory_alive_for_stubs() {
        unsafe {
            let guest = Guest::new();
            let mut data = Tables::new(&guest);
            let class = [3u8; 16];
            let mut factory = 1usize as *mut u8;
            assert_eq!(
                data.request(class.as_ptr(), ptr::null(), &mut factory),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(factory.is_null());
            assert_eq!(rpc::NdrDllCanUnloadNow(data.factory()), S_OK);
            assert_eq!(data.request(class.as_ptr(), class.as_ptr(), &mut factory), S_OK);
            assert_eq!(factory, data.factory());
            for (n, expected) in DEFAULT_STUB.iter().enumerate() {
                assert_eq!(
                    data.stub[4 + n],
                    if n == 2 {
                        guest.code + 0x70
                    } else {
                        super::super::export_address(STUB_NAMES[n], expected.0 as usize)
                    }
                );
            }
            assert_eq!(method(factory as usize, 4), Ok(create_stub as *const () as usize));
            let iid = data.iid.as_ptr();
            let table = guest.unknown();
            let mut server = [table.as_ptr() as usize, 1, iid as usize, 0, 0];
            let mut stub = ptr::null_mut();
            assert_eq!(create_stub(factory, iid, server.as_mut_ptr().cast(), &mut stub), S_OK);
            assert_eq!(
                stub.cast::<usize>().read_unaligned(),
                data.stub.as_ptr().add(4) as usize
            );
            assert_eq!(factory_release(factory), 1);
            assert_eq!(rpc::NdrDllCanUnloadNow(factory), 1);
            assert_eq!(server[1], 2);
            assert_eq!(rpc::CStdStubBuffer_IsIIDSupported(stub, iid), stub);
            assert_eq!(rpc::CStdStubBuffer_AddRef(stub), 2);
            assert_eq!(call_method(stub as usize, 2, 0, 0), Ok(1));
            rpc::CStdStubBuffer_Disconnect(stub);
            assert_eq!(server[1], 1);
            assert_eq!(call_method(stub as usize, 2, 0, 0), Ok(0));
            assert_eq!(rpc::NdrDllCanUnloadNow(factory), S_OK);
        }
    }

    #[test]
    fn proxy_control_lifetime_and_aggregation_are_independent() {
        unsafe {
            let guest = Guest::new();
            let mut data = Tables::new(&guest);
            let iid = data.iid.as_ptr();
            let mut factory = ptr::null_mut();
            assert_eq!(data.request(iid, ptr::null(), &mut factory), S_OK);
            let table = guest.unknown();
            let mut outer = [table.as_ptr() as usize, 4, 0, 0, 0];
            let mut channel = [table.as_ptr() as usize, 1, 0, 0, 0];
            let mut buffer = ptr::null_mut();
            let mut iface = ptr::null_mut();
            for aggregated in [false, true] {
                let controlling = if aggregated {
                    outer.as_mut_ptr().cast()
                } else {
                    ptr::null_mut()
                };
                assert_eq!(create_proxy(factory, controlling, iid, &mut buffer, &mut iface), S_OK);
                assert_eq!(
                    iface.cast::<usize>().read_unaligned(),
                    data.proxy.as_ptr().add(1) as usize
                );
                assert_eq!(outer[1], if aggregated { 5 } else { 4 });
                let mut result = ptr::null_mut();
                assert_eq!(control_query(buffer, IID_PROXY.as_ptr(), &mut result), S_OK);
                assert_eq!(result, buffer);
                assert_eq!(control_release(buffer), if aggregated { 1 } else { 2 });
                if !aggregated {
                    assert_eq!(
                        rpc::IUnknown_QueryInterface_Proxy(iface, IID_UNKNOWN.as_ptr(), &mut result),
                        S_OK
                    );
                    assert_eq!(result, iface);
                    assert_eq!(rpc::IUnknown_Release_Proxy(result), 2);
                }
                assert_eq!(rpc::registered_proxy_connected(iface as usize), Some(false));
                assert_eq!(control_connect(buffer, channel.as_mut_ptr().cast()), S_OK);
                assert_eq!(rpc::registered_proxy_connected(iface as usize), Some(true));
                assert_eq!(rpc::registered_proxy_connected(buffer as usize), Some(true));
                assert_eq!(rpc::registered_proxy_connected(channel.as_ptr() as usize), None);
                assert_eq!(channel[1], 2);
                assert_eq!(
                    super::super::proxy_channel(iface as usize),
                    Ok(channel.as_ptr() as usize)
                );
                assert_eq!(channel[1], 3);
                drop_reference(channel.as_mut_ptr() as usize);
                assert_eq!(rpc::IUnknown_Release_Proxy(iface), if aggregated { 4 } else { 1 });
                assert_eq!(control_release(buffer), 0);
                assert_eq!(rpc::registered_proxy_connected(iface as usize), None);
                assert_eq!((outer[1], channel[1]), (4, 1));
            }
            assert_eq!(factory_release(factory), 0);
        }
    }

    #[test]
    fn reentrant_callbacks_cannot_publish_stale_methods_or_revive_a_proxy() {
        unsafe {
            let guest = Guest::new();
            let mut data = Tables::new(&guest);
            let iid = data.iid.as_ptr();
            let mut factory = ptr::null_mut();
            assert_eq!(data.request(iid, ptr::null(), &mut factory), S_OK);
            let table = [guest.code + 0x90, guest.code + 0x90, guest.code + 0x30];
            let mut server = [
                table.as_ptr() as usize,
                1,
                0,
                0,
                data.dispatch.as_mut_ptr().add(3) as usize,
            ];
            let mut buffer = ptr::null_mut();
            let mut iface = ptr::null_mut();
            let object = server.as_mut_ptr().cast();
            assert_eq!(create_stub(factory, iid, object, &mut buffer), E_INVALIDARG);
            assert!(buffer.is_null());
            assert_eq!((data.dispatch[3], server[1]), (0, 1));
            data.dispatch[3] = guest.code + 0x40;
            assert_eq!(
                create_proxy(factory, object, iid, &mut buffer, &mut iface),
                E_INVALIDARG
            );
            assert!(buffer.is_null() && iface.is_null());
            assert_eq!((data.dispatch[3], server[1]), (0, 1));
            assert_eq!(refs(factory as usize, false), Ok(1));

            data.dispatch[3] = guest.code + 0x40;
            assert_eq!(
                create_proxy(factory, ptr::null_mut(), iid, &mut buffer, &mut iface),
                S_OK
            );
            let table = [0, guest.code + 0x20, guest.code + 0xa0];
            let mut channel = [table.as_ptr() as usize, 1, buffer as usize, usize::MAX, 0];
            assert_eq!(control_connect(buffer, channel.as_mut_ptr().cast()), S_OK);
            assert_eq!(rpc::IUnknown_Release_Proxy(iface), 1);
            assert_eq!(control_release(buffer), 0);
            assert_eq!((channel[1], channel[3]), (1, 0));
            assert_eq!(factory_release(factory), 0);
        }
    }

    #[test]
    fn malformed_or_unsupported_tables_cannot_publish_partial_vtables() {
        unsafe {
            let guest = Guest::new();
            let mut data = Tables::new(&guest);
            let class = [1u8; 16];
            let mut factory = ptr::null_mut();
            let delegated = [data.iid.as_ptr() as usize];
            let original = data.stub;
            for (field, value, status) in [
                (3, delegated.as_ptr() as usize, E_NOTIMPL),
                (4, 1, E_INVALIDARG),
                (5, 0x60001, E_NOTIMPL),
                (6, 1, E_NOTIMPL),
            ] {
                let old = std::mem::replace(&mut data.file[field], value);
                assert_eq!(data.request(class.as_ptr(), class.as_ptr(), &mut factory), status);
                assert!(factory.is_null());
                assert_eq!(data.stub, original);
                assert_eq!(data.factory, [0; 5]);
                data.file[field] = old;
            }
            data.stub[6] = 0;
            assert_eq!(data.request(class.as_ptr(), class.as_ptr(), &mut factory), E_NOTIMPL);
            assert_eq!(data.stub[4], 0);
            data.stub[6] = guest.code + 0x70;
            data.proxy[4] = usize::MAX;
            assert_eq!(data.request(class.as_ptr(), class.as_ptr(), &mut factory), E_NOTIMPL);
            assert_eq!(data.factory, [0; 5]);
            data.proxy[4] = guest.code + 0x80;
            assert_eq!(data.request(class.as_ptr(), class.as_ptr(), &mut factory), S_OK);
            for malformed in [0x43u8, 0x44] {
                let mut stub = 1usize as *mut u8;
                assert_eq!(
                    create_stub(factory, [malformed; 16].as_ptr(), ptr::null_mut(), &mut stub),
                    E_INVALIDARG
                );
                assert!(stub.is_null());
            }
            data.dispatch[3] = 0;
            let mut out = ptr::null_mut();
            assert_eq!(
                create_stub(factory, data.iid.as_ptr(), ptr::null_mut(), &mut out),
                E_INVALIDARG
            );
            assert_eq!(factory_release(factory), 0);
        }
    }

    #[test]
    fn factory_rejects_short_heap_records_before_writing_any_defaults() {
        unsafe {
            let guest = Guest::new();
            let mut data = Tables::new(&guest);
            let iid = data.iid.as_ptr();
            let original = data.stub;
            let mut factory = ptr::null_mut();
            for (field, bytes) in [
                (ptr::addr_of_mut!(data.proxies[0]), 39),
                (ptr::addr_of_mut!(data.stubs[0]), 111),
                (ptr::addr_of_mut!(data.list[0]), 55),
                (ptr::addr_of_mut!(data.file[0]), 7),
                (ptr::addr_of_mut!(data.stub[3]), 31),
            ] {
                let source = field.read_unaligned();
                let short = crate::heap::alloc(bytes, true);
                assert!(!short.is_null());
                ptr::copy_nonoverlapping(source as *const u8, short.cast(), bytes);
                field.write_unaligned(short as usize);
                assert_eq!(data.request(iid, ptr::null(), &mut factory), E_INVALIDARG);
                assert!(factory.is_null());
                field.write_unaligned(source);
                assert!(crate::heap::free(short));
                assert_eq!(data.factory, [0; 5]);
                assert_eq!(data.stub, original);
            }
            let short = crate::heap::alloc(7, true);
            assert!(!short.is_null());
            set(short as usize, 0, [0x55u8; 7]);
            assert_eq!(data.request(iid, ptr::null(), short.cast()), E_POINTER);
            assert_eq!(read::<[u8; 7]>(short as usize, 0), Ok([0x55; 7]));
            assert_eq!(data.factory, [0; 5]);
            assert!(crate::heap::free(short));
        }
    }

    #[test]
    fn stubless_proxy_preserves_read_only_metadata_and_rechecks_the_method_owner() {
        use crate::kernel32::memory::{
            inaccessible, virtual_alloc, virtual_free, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_READONLY, PAGE_READWRITE,
        };

        struct Mapping(usize);
        impl Drop for Mapping {
            fn drop(&mut self) {
                unsafe { virtual_free(self.0, 0, MEM_RELEASE).unwrap() }
            }
        }

        type Entry = unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> isize;
        const ONE: [u8; 24] = [
            0x33, 0x64, 3, 0, 24, 0, 4, 0, 4, 0, 4, 2, 0x48, 0, 8, 0, 9, 0, 0x70, 0, 16, 0, 8, 0,
        ];
        unsafe {
            let guest = Guest::new();
            let mut data = Tables::new(&guest);
            let iid = data.iid.as_ptr();
            let mut desc = [0u64; 10];
            set(desc.as_mut_ptr() as usize, 76, 0x50002u32);
            let mut formats = [ONE, ONE];
            formats[1][2] = 4;
            let mut offsets = [0u16, 0, 0, 0, 24];
            let info = [
                desc.as_ptr() as usize,
                formats.as_ptr() as usize,
                offsets.as_ptr() as usize,
                0,
                0,
                0,
            ];
            let source = [
                info.as_ptr() as usize,
                iid as usize,
                data.proxy[1],
                data.proxy[2],
                data.proxy[3],
                usize::MAX,
                usize::MAX,
            ];
            let page = Mapping(virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE).unwrap());
            set(page.0, 0, source);
            let mut dispatch = [0, 0, 0, guest.code + 0x40, guest.code + 0x40];
            data.file[5] = 0x20001;
            data.proxies[0] = page.0;
            data.stub[2] = 5;
            data.stub[3] = dispatch.as_ptr() as usize;
            let original = data.stub;
            set(page.0, 128, original);
            let mut complete = original;
            for (slot, method) in complete[4..].iter_mut().zip(&DEFAULT_STUB) {
                if *slot == 0 {
                    *slot = method.0 as usize;
                }
            }
            set(page.0, 256, complete);
            let mut old = 0;
            assert_eq!(VirtualProtect(page.0 as *mut _, 4096, PAGE_READONLY, &mut old), 1);
            assert_eq!(old, PAGE_READWRITE);
            assert!(inaccessible(page.0, 1, true).is_some());

            // A read-only stub table requiring default patches must fail
            // without changing protection. A read-only proxy can be copied.
            let mut factory = ptr::null_mut();
            data.stubs[0] = page.0 + 128;
            assert_eq!(data.request(iid, ptr::null(), &mut factory), E_INVALIDARG);
            assert_eq!(read::<[usize; 14]>(page.0, 128), Ok(original));
            data.stubs[0] = data.stub.as_mut_ptr() as usize;
            offsets.swap(3, 4);
            assert_eq!(data.request(iid, ptr::null(), &mut factory), E_INVALIDARG);
            offsets.swap(3, 4);
            offsets[3] = u16::MAX;
            assert_eq!(data.request(iid, ptr::null(), &mut factory), E_NOTIMPL);
            offsets[3] = 0;
            formats[0][16] = 0x0a;
            assert_eq!(data.request(iid, ptr::null(), &mut factory), E_NOTIMPL);
            formats[0][16] = 9;
            data.stub[2] = stubless::MAX_SLOTS + 1;
            assert_eq!(data.request(iid, ptr::null(), &mut factory), E_NOTIMPL);
            data.stub[2] = 5;
            assert!(factory.is_null());
            assert_eq!(data.stub, original);
            assert_eq!(data.factory, [0; 5]);

            // A completely specified read-only stub needs no patching.
            data.stubs[0] = page.0 + 256;
            assert_eq!(data.request(iid, ptr::null(), &mut factory), S_OK);
            let mut buffer = ptr::null_mut();
            let mut iface = ptr::null_mut();
            assert_eq!(
                create_proxy(factory, ptr::null_mut(), iid, &mut buffer, &mut iface),
                S_OK
            );
            let table = read::<usize>(iface as usize, 0).unwrap();
            assert_ne!(table, page.0 + 16);
            assert_eq!(read::<[usize; 2]>(table - 16, 0), Ok([source[0], source[1]]));
            let get = |index| {
                let target = method(iface as usize, index).unwrap();
                assert_eq!(stubless::method(index), Some(target));
                std::mem::transmute::<usize, Entry>(target)
            };
            let third = get(3);
            let fourth = get(4);
            let channel_table = [0usize, 0x20, 0x30, 0xb0, 0xc0, 0xd0, 0xe0].map(|n| n + guest.code);
            let mut request = 0u32;
            let mut reply = 0u32;
            let mut channel = [
                channel_table.as_ptr() as usize,
                1,
                ptr::addr_of_mut!(request) as usize,
                ptr::addr_of_mut!(reply) as usize,
                0,
                0,
            ];
            assert_eq!(control_connect(buffer, channel.as_mut_ptr().cast()), S_OK);
            let call = |f: Entry, arg| f(iface as u64, arg, 0, 0, 0, 0, 0, 0);
            assert_eq!(call(third, 101), 205);
            assert_eq!(call(fourth, 202), 408);
            assert_eq!((channel[1], channel[5]), (2, 2));

            let bad = rpc::NdrProxyErrorHandler(BAD as u32) as isize;
            let args = [iface as u64, 101, 0, 0, 0, 0, 0, 0];
            assert_eq!(rpc::registered_stubless_call(32, args), bad);
            assert_eq!(rpc::registered_stubless_call(3, [0; 8]), bad);
            offsets.swap(3, 4);
            assert_eq!(rpc::registered_stubless_call(3, args), bad);
            assert_eq!(call(third, 101), bad);
            offsets.swap(3, 4);
            formats[0][16] = 8; // valid descriptor, changed type
            assert_eq!(call(third, 101), bad);
            formats[0][16] = 9;
            assert_eq!(formats[0], ONE);
            set(table, 24, fourth as *const () as usize);
            assert_eq!(call(third, 101), bad);
            set(table, 24, third as *const () as usize);
            set(table, 0, data.proxy[2]);
            assert_eq!(call(third, 101), bad);
            set(table, 0, data.proxy[1]);
            dispatch[3] = guest.code + 0x70;
            assert_eq!(call(third, 101), bad);
            dispatch[3] = guest.code + 0x40;
            assert_eq!(dispatch[3], dispatch[4]);
            set(buffer as usize, 32, 0usize);
            assert_eq!(call(third, 101), bad);
            set(buffer as usize, 32, buffer as usize);
            assert_eq!(third(buffer as u64, 101, 0, 0, 0, 0, 0, 0), bad);
            assert_eq!((channel[1], channel[5]), (2, 2));
            assert_eq!(call(third, 101), 205);
            assert_eq!(rpc::IUnknown_Release_Proxy(iface), 1);
            assert_eq!(control_release(buffer), 0);
            assert_eq!(call(third, 101), bad);
            assert_eq!((channel[1], channel[5]), (1, 3));
            assert_eq!(factory_release(factory), 0);
            assert_eq!(read::<[usize; 7]>(page.0, 0), Ok(source));
            assert_eq!(read::<[usize; 14]>(page.0, 256), Ok(complete));
            assert!(inaccessible(page.0, 1, true).is_some());
        }
    }

    #[test]
    fn copied_control_vtable_cannot_acquire_or_release_factory_ownership() {
        unsafe {
            let guest = Guest::new();
            let mut data = Tables::new(&guest);
            let iid = data.iid.as_ptr();
            let mut factory = ptr::null_mut();
            let mut proxy = ptr::null_mut();
            let mut iface = ptr::null_mut();
            assert_eq!(data.request(iid, ptr::null(), &mut factory), S_OK);
            assert_eq!(
                create_proxy(factory, ptr::null_mut(), iid, &mut proxy, &mut iface),
                S_OK
            );
            let table = guest.unknown();
            let mut channel = [table.as_ptr() as usize, 1, 0, 0, 0];
            assert_eq!(control_connect(proxy, channel.as_mut_ptr().cast()), S_OK);
            assert_eq!(channel[1], 2);

            let copy = crate::heap::alloc(PROXY_SIZE, false).cast::<u8>();
            assert!(!copy.is_null());
            ptr::copy_nonoverlapping(proxy, copy, PROXY_SIZE);
            set(copy as usize, 16, 1u32);
            let mut output = copy;
            assert_eq!(control_query(copy, iid, &mut output), E_INVALIDARG);
            assert!(output.is_null());
            assert_eq!(control_add_ref(copy), 0);
            assert_eq!(call_method(copy as usize, 1, 0, 0), Ok(0));
            assert_eq!(control_release(copy), 0);
            assert_eq!(crate::heap::size(copy.cast()), Some(PROXY_SIZE));
            assert_eq!((channel[1], refs(factory as usize, false)), (2, Ok(2)));
            assert!(crate::heap::free(copy.cast()));

            // The original references must be balanced even if a guest
            // changes the exposed pUnkOuter and pPSFactory pointers.
            data.iid[0] ^= 1;
            assert_eq!(proxy_iid(iface as usize), Err(BAD));
            assert_eq!(control_query(proxy, data.iid.as_ptr(), &mut output), E_INVALIDARG);
            assert!(output.is_null());
            data.iid[0] ^= 1;
            assert_eq!(proxy_iid(iface as usize), Ok(iid as usize));
            let mut replacement = [table.as_ptr() as usize, 1, 0, 0, 0];
            set(proxy as usize, 72, replacement.as_mut_ptr() as usize);
            assert_eq!(rpc::registered_proxy_connected(iface as usize), Some(false));
            assert_eq!(super::super::proxy_channel(iface as usize), Err(BAD));
            set(proxy as usize, 32, channel.as_mut_ptr() as usize);
            set(proxy as usize, 64, 0usize);
            assert_eq!(control_add_ref(proxy), 0);
            assert_eq!(rpc::IUnknown_Release_Proxy(iface), 1);
            assert_eq!(channel[1], 2);
            assert_eq!(control_release(proxy), 0);
            assert_eq!((channel[1], refs(factory as usize, false)), (1, Ok(1)));
            assert_eq!(replacement[1], 1);
            assert!(proxy_owner(proxy as usize).is_err());
            assert_eq!(factory_release(factory), 0);
        }
    }
}
