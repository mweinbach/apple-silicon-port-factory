//! Process-local COM marshaling. Adapted from Wine 12.0-rc2
//! dlls/combase/{marshal,combase,usrmarshal}.c, dlls/ole32/tests/{marshal,
//! usrmarshal,moniker}.c, dlls/ole32/pointermoniker.c (Copyright 1999
//! Noomen Hamza, 2008 Robert Shearman for CodeWeavers), include/wine/orpc.idl
//! and libs/uuid/uuid.c.
//! Copyright 2002 Juergen Schmied and Marcus Meissner, 2004 Mike Hearn,
//! 2004-2006 Robert Shearman, 2005 Juan Lang, 2009 Huw Davies.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A standard OBJREF identifies a held interface in the originating process.
//! The IPID is a fresh random GUID for each transfer. Its full record must
//! match before a reference is used. No received byte sequence can supply an
//! address, activate a class, or create a proxy. Cross-apartment transfers
//! require agility. Remote contexts, arbitrary custom marshalers and weak
//! tables require other infrastructure and are rejected. Automatic OLE
//! streams support checked custom OBJREFs for pointer and OBJREF monikers
//! and the free-threaded marshaler. The FTM uses Wine's 28-byte layout with
//! an opaque local token, with separate issuers for wrapped and direct data.

use super::{
    current_apartment_id, ApartmentId, IID_INoMarshal, CO_E_NOTINITIALIZED, CO_E_NOT_SUPPORTED,
};
use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, guid, qi_helper,
    register_vtable_once, ComObj, ComPtr, Guid, IID_IAgileObject, IID_IMarshal, IID_IUnknown,
};
use crate::kernel32::memory;
use crate::misc::ole32::moniker;
use crate::misc::oleaut32::marshal::{
    buffer_limit, check, WireResult, BAD_STUB, CANNOT_SUPPORT, INVALID_BOUND, OUT_OF_MEMORY,
};
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};

const CLSID_STD_MARSHAL: Guid = guid("00000017-0000-0000-c000-000000000046");
const CLSID_INPROC_FREE_MARSHALER: Guid = guid("0000033a-0000-0000-c000-000000000046");
const RPC_E_INVALID_OBJREF: HRESULT = 0x8001_011du32 as i32;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010eu32 as i32;
const CO_E_OBJNOTCONNECTED: HRESULT = 0x8004_01fdu32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;
const MSHCTX_INPROC: u32 = 3;
const MSHCTX_CROSSCTX: u32 = 4;
const MSHLFLAGS_TABLESTRONG: u32 = 1;
const MSHLFLAGS_TABLEWEAK: u32 = 2;
const MSHLFLAGS_NOPING: u32 = 4;
const OBJREF_SIGNATURE: u32 = 0x574f_454d;
const OBJREF_STANDARD: u32 = 1;
const SORF_NOPING: u32 = 0x1000;
const NORMAL_EXT_REFS: u32 = 5;

pub(in crate::misc) type ComResult<T> = Result<T, HRESULT>;

fn status(result: ComResult<()>) -> HRESULT {
    result.err().unwrap_or(S_OK)
}

fn validate<T>(p: *const T, write: bool) -> ComResult<()> {
    check(p.cast(), size_of::<T>(), write).map_err(|_| E_POINTER)
}

unsafe fn iid_at(p: *const Guid) -> ComResult<Guid> {
    validate(p, false)?;
    Ok(p.read_unaligned())
}

unsafe fn out_slot(out: *mut *mut c_void) -> ComResult<()> {
    validate(out, true)?;
    out.write_unaligned(null_mut());
    Ok(())
}

// Direct COM arguments can be guest objects or native COM wrappers. Check
// the exact slot before dispatch. User-supplied wire bytes never reach this
// routine as an object or method address.
pub(in crate::misc) unsafe fn method(object: *mut c_void, slot: usize) -> ComResult<usize> {
    let p = object.cast::<*const usize>();
    validate(p, false)?;
    let vtable = p.read_unaligned();
    let len = slot
        .checked_add(1)
        .and_then(|n| n.checked_mul(8))
        .ok_or(E_POINTER)?;
    check(vtable.cast(), len, false).map_err(|_| E_POINTER)?;
    validate_function(vtable.add(slot).read_unaligned())
}

/// A borrowed input that must still belong to the original mapping after a
/// guest call. Static PE data cannot be pinned as a private heap reservation.
pub(in crate::misc) struct InputWatch {
    addr: usize,
    len: usize,
    image: Option<u64>,
    reservation: Option<memory::GuestReservation>,
    watch: crate::heap::OutputWatch,
}

impl InputWatch {
    pub(in crate::misc) unsafe fn capture(addr: usize, len: usize) -> ComResult<Self> {
        let watch = crate::heap::OutputWatch::new(addr, len).ok_or(E_POINTER)?;
        check(addr as *const u8, len, false).map_err(|_| E_POINTER)?;
        let image = memory::image_generation(addr, len);
        let reservation = if image.is_none() {
            crate::heap::private_output_reservation(addr, len).map_err(|_| E_POINTER)?
        } else {
            None
        };
        Ok(Self { addr, len, image, reservation, watch })
    }

    pub(in crate::misc) fn live(&self) -> bool {
        self.watch.with_live(|| {
            if let Some(token) = self.reservation {
                return memory::with_heap_spans(&[(token, self.addr, self.len, false)], || ()).is_some();
            }
            memory::image_generation(self.addr, self.len) == self.image
                && memory::inaccessible(self.addr, self.len, false).is_none()
        }).unwrap_or(false)
    }
}

/// Pin the identity of the object, its vtable and the exact callback targets
/// before entering guest code. Only the requested slots need to be callable.
pub(in crate::misc) struct MethodWatch<const N: usize> {
    object: InputWatch,
    table: InputWatch,
    slots: [(usize, usize, Option<u64>); N],
}

impl<const N: usize> MethodWatch<N> {
    pub(in crate::misc) fn overlaps(&self, range: std::ops::Range<usize>) -> bool {
        [&self.object, &self.table].iter().any(|input| {
            input.addr < range.end && range.start < input.addr.saturating_add(input.len)
        })
    }

    pub(in crate::misc) unsafe fn capture(object: *mut c_void, slots: [usize; N]) -> ComResult<Self> {
        let object = InputWatch::capture(object as usize, size_of::<usize>())?;
        let table = (object.addr as *const usize).read_unaligned();
        let len = slots.iter().max().and_then(|s| s.checked_add(1))
            .and_then(|n| n.checked_mul(size_of::<usize>())).ok_or(E_POINTER)?;
        let table = InputWatch::capture(table, len)?;
        let mut targets = [(0, 0, None); N];
        for (entry, slot) in targets.iter_mut().zip(slots) {
            let target = method(object.addr as *mut c_void, slot)?;
            *entry = (slot, target, memory::callback_generation(target));
        }
        Ok(Self { object, table, slots: targets })
    }

    pub(in crate::misc) unsafe fn target(&self, slot: usize) -> ComResult<usize> {
        if !self.object.live() || !self.table.live()
            || (self.object.addr as *const usize).read_unaligned() != self.table.addr
        {
            return Err(E_POINTER);
        }
        let &(_, target, generation) = self.slots.iter().find(|s| s.0 == slot).ok_or(E_POINTER)?;
        if method(self.object.addr as *mut c_void, slot)? != target
            || memory::callback_generation(target) != generation
        {
            return Err(E_POINTER);
        }
        Ok(target)
    }
}

// Shared by direct IDispatch callbacks, which have no enclosing vtable.
pub(in crate::misc) fn validate_function(target: usize) -> ComResult<usize> {
    if target == 0 {
        return Err(E_NOTIMPL);
    }
    if crate::unwind::is_validated_guest_callback_target(target) {
        return if cfg!(target_arch = "x86_64") || crate::has_guest_dispatcher() {
            Ok(target)
        } else {
            Err(E_POINTER)
        };
    }
    if !crate::is_unregistered_host_text(target)
        && memory::query(target).is_some_and(|region| {
            region.state == memory::MEM_COMMIT
                && matches!(
                    region.protect,
                    memory::PAGE_EXECUTE | memory::PAGE_EXECUTE_READ
                )
        })
    {
        return Ok(target);
    }
    Err(E_POINTER)
}

pub(in crate::misc) unsafe fn query(object: *mut c_void, iid: &Guid) -> ComResult<ComPtr> {
    let owner = Owner::current();
    method(object, 0)?;
    let mut result = null_mut();
    let hr = com_call_qi(object, iid, &mut result);
    if hr != S_OK || result.is_null() {
        // An optional QI returning E_NOINTERFACE must not lead to a second
        // call on an object whose originating apartment has just retired.
        owner.ensure_current()?;
        return Err(if hr < 0 { hr } else { E_NOINTERFACE });
    }
    method(result, 2)?;
    let result = ComPtr::from_raw(result).ok_or(E_NOINTERFACE)?;
    owner.ensure_current()?;
    Ok(result)
}

unsafe fn optional(object: *mut c_void, iid: &Guid) -> ComResult<Option<ComPtr>> {
    match query(object, iid) {
        Ok(iface) => Ok(Some(iface)),
        Err(E_NOINTERFACE) => Ok(None),
        Err(hr) => Err(hr),
    }
}

fn options(context: u32, data: *mut c_void, flags: u32) -> ComResult<()> {
    if !data.is_null()
        || context > MSHCTX_CROSSCTX
        || flags & !(MSHLFLAGS_TABLESTRONG | MSHLFLAGS_TABLEWEAK | MSHLFLAGS_NOPING) != 0
        || flags & (MSHLFLAGS_TABLESTRONG | MSHLFLAGS_TABLEWEAK) == 3
    {
        return Err(E_INVALIDARG);
    }
    if !matches!(context, MSHCTX_INPROC | MSHCTX_CROSSCTX) || flags & MSHLFLAGS_TABLEWEAK != 0 {
        log::warn!("CoMarshalInterface and IMarshal require a local strong transfer, context={context} flags={flags:#x}");
        return Err(CO_E_NOT_SUPPORTED);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarshalClass {
    Apartment,
    Agile,
    Buffer,
    FreeThreaded,
}

impl MarshalClass {
    fn size_bound(self) -> usize {
        if self == Self::FreeThreaded {
            FTM_MAX
        } else {
            OBJREF_BYTES
        }
    }
}

// Check INoMarshal even when the caller explicitly requested the standard
// marshaler. IAgileObject permits local access across apartments, but only
// the free-threaded marshaler declaration selects the FTM envelope.
unsafe fn check_marshaler(
    object: *mut c_void,
    iid: &Guid,
    context: u32,
    flags: u32,
    standard: bool,
) -> ComResult<MarshalClass> {
    let owner = Owner::current();
    if optional(object, &IID_INoMarshal)?.is_some() {
        return Err(CO_E_NOT_SUPPORTED);
    }
    if !standard {
        if let Some(marshal) = optional(object, &IID_IMarshal)? {
            let mut class = Guid::ZERO;
            let target = method(marshal.as_ptr(), 3)?;
            let hr = crate::call_guest8(
                target,
                marshal.as_usize() as u64,
                iid as *const Guid as u64,
                object as u64,
                context as u64,
                0,
                flags as u64,
                std::ptr::addr_of_mut!(class) as u64,
                0,
            ) as HRESULT;
            if hr != S_OK {
                return Err(if hr < 0 { hr } else { E_FAIL });
            }
            let copy_buffer = buffer::recognized(marshal.as_ptr());
            drop(marshal);
            owner.ensure_current()?;
            if copy_buffer {
                return Ok(MarshalClass::Buffer);
            }
            if class == CLSID_INPROC_FREE_MARSHALER {
                return Ok(MarshalClass::FreeThreaded);
            }
            if class != CLSID_STD_MARSHAL {
                log::warn!(
                    "CoMarshalInterface cannot activate custom marshaler {class:?} for {iid:?}"
                );
                return Err(CO_E_NOT_SUPPORTED);
            }
        }
    }
    let agile = optional(object, &IID_IAgileObject)?.is_some();
    owner.ensure_current()?;
    Ok(if agile {
        MarshalClass::Agile
    } else {
        MarshalClass::Apartment
    })
}

// The wire ends immediately after the empty DUALSTRINGARRAY header. Use
// byte-aligned OXID/OID arrays to avoid any trailing 64-bit struct padding.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct ObjRef {
    signature: u32,
    kind: u32,
    iid: Guid,
    flags: u32,
    public_refs: u32,
    oxid: [u8; 8],
    oid: [u8; 8],
    ipid: Guid,
    bindings: [u16; 2],
}

const OBJREF_BYTES: usize = size_of::<ObjRef>();
const _: () = assert!(OBJREF_BYTES == 68);
const _: () = assert!(std::mem::offset_of!(ObjRef, ipid) == 48);

unsafe fn read_exact(stream: *mut c_void, out: *mut u8, length: usize) -> ComResult<()> {
    if stream.is_null() {
        return Err(E_INVALIDARG);
    }
    let owner = Owner::current();
    method(stream, 3)?;
    let mut count = 0u32;
    let hr = com_call_slot(
        stream,
        3,
        out as u64,
        length as u64,
        std::ptr::addr_of_mut!(count) as u64,
    );
    if hr != S_OK || count as usize != length {
        return Err(STG_E_READFAULT);
    }
    owner.ensure_current()
}

unsafe fn write_exact(stream: *mut c_void, data: *const u8, length: usize) -> ComResult<()> {
    if stream.is_null() {
        return Err(E_INVALIDARG);
    }
    let owner = Owner::current();
    method(stream, 4)?;
    let mut count = 0u32;
    let hr = com_call_slot(
        stream,
        4,
        data as u64,
        length as u64,
        std::ptr::addr_of_mut!(count) as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    if hr != S_OK || count as usize != length {
        return Err(STG_E_MEDIUMFULL);
    }
    owner.ensure_current()
}

impl ObjRef {
    unsafe fn read_header(stream: *mut c_void) -> ComResult<Self> {
        let mut wire = Self::default();
        read_exact(stream, std::ptr::addr_of_mut!(wire).cast(), 24)?;
        if wire.signature != OBJREF_SIGNATURE {
            return Err(RPC_E_INVALID_OBJREF);
        }
        Ok(wire)
    }

    unsafe fn read_standard(mut self, stream: *mut c_void) -> ComResult<Self> {
        if self.kind != OBJREF_STANDARD {
            return Err(RPC_E_INVALID_OBJREF);
        }
        read_exact(
            stream,
            std::ptr::addr_of_mut!(self).cast::<u8>().add(24),
            OBJREF_BYTES - 24,
        )?;
        Ok(self)
    }

    unsafe fn read(stream: *mut c_void) -> ComResult<Self> {
        Self::read_header(stream)?.read_standard(stream)
    }

    unsafe fn write(&self, stream: *mut c_void) -> ComResult<()> {
        write_exact(stream, std::ptr::from_ref(self).cast(), OBJREF_BYTES)
    }

    fn take(self, release: bool) -> ComResult<Arc<ComPtr>> {
        if self.signature != OBJREF_SIGNATURE
            || self.kind != OBJREF_STANDARD
            || self.bindings != [0, 0]
        {
            return Err(RPC_E_INVALID_OBJREF);
        }
        let owner = Owner::Apartment(current_apartment_id().ok_or(CO_E_NOTINITIALIZED)?);
        take_packet(self.ipid, release, owner, |packet| {
            packet.marshaler.standard_record() && packet.wire == self
        })
    }

    unsafe fn unmarshal(self, iid: Guid) -> ComResult<ComPtr> {
        let owner = Owner::current();
        let identity = self.take(false)?;
        let requested = if iid == Guid::ZERO { self.iid } else { iid };
        let result = query(identity.as_ptr(), &requested)?;
        drop(identity);
        owner.ensure_current()?;
        Ok(result)
    }
}

// Direct FTM methods are usable before COM initialization. In that case
// use a non-recycled Rust thread identity, never a process-wide apartment.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Owner {
    Apartment(ApartmentId),
    Thread(std::thread::ThreadId),
}

impl Owner {
    fn current() -> Self {
        match current_apartment_id() {
            Some(id) => Self::Apartment(id),
            None => Self::Thread(std::thread::current().id()),
        }
    }

    // Every guest callback can tear down COM and initialize it again on
    // the same thread. Apartment IDs include the lifetime generation.
    fn ensure_current(self) -> ComResult<()> {
        if self == Self::current() {
            Ok(())
        } else {
            Err(CO_E_OBJNOTCONNECTED)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Marshaler {
    Automatic,
    Standard(u64),
    DirectFtm,
    Display,
    Moniker(CustomHeader),
    // Bind any enclosing moniker header as well as the FTM header.
    CustomFtm(Option<CustomHeader>),
    // Fixed-size embedded NDR cells use a local standard packet even
    // for agile identities. They cannot redeem wrapped FTM tokens.
    Embedded,
}

impl Marshaler {
    fn standard_record(self) -> bool {
        matches!(self, Self::Automatic | Self::Standard(_) | Self::Embedded)
    }
}

struct Packet {
    owner: Owner,
    agile: bool,
    ready: bool,
    marshaler: Marshaler,
    // Standard marshaling holds IUnknown. Both FTM paths hold the
    // requested interface, including any independent tear-off lifetime.
    canonical: usize,
    identity: Arc<ComPtr>,
    wire: ObjRef,
}

fn take_packet(
    ipid: Guid,
    release: bool,
    current: Owner,
    matches: impl FnOnce(&Packet) -> bool,
) -> ComResult<Arc<ComPtr>> {
    let mut table = packets();
    let Some(packet) = table.by_ipid.get(&ipid) else {
        return Err(if release {
            RPC_E_INVALID_OBJREF
        } else {
            CO_E_OBJNOTCONNECTED
        });
    };
    if !packet.ready || !matches(packet) {
        return Err(RPC_E_INVALID_OBJREF);
    }
    if packet.owner != current && !packet.agile {
        return Err(RPC_E_WRONG_THREAD);
    }
    // A Rust Arc keeps the queried interface alive while the COM call
    // runs outside the lock, including during a reentrant disconnect.
    if release || packet.wire.public_refs != 0 {
        Ok(table.remove(&ipid).unwrap().identity)
    } else {
        Ok(Arc::clone(&packet.identity))
    }
}

// Every live transfer of a given canonical IUnknown in an apartment
// shares its OID. Keep the index separate from the IPID map so an array
// of distinct interfaces does not scan all preceding packets per element.
struct ObjectId {
    value: [u8; 8],
    packets: usize,
}

#[derive(Default)]
struct PacketTable {
    by_ipid: HashMap<Guid, Packet>,
    objects: HashMap<(Owner, usize), ObjectId>,
}

impl PacketTable {
    fn reserve(&mut self, owner: Owner, identity: usize) -> ComResult<[u8; 8]> {
        static NEXT_OID: AtomicU64 = AtomicU64::new(1);
        self.by_ipid.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.objects.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let object = self
            .objects
            .entry((owner, identity))
            .or_insert_with(|| ObjectId {
                value: NEXT_OID.fetch_add(1, Ordering::Relaxed).to_le_bytes(),
                packets: 0,
            });
        object.packets += 1;
        Ok(object.value)
    }

    fn retire(&mut self, packet: &Packet) {
        let key = (packet.owner, packet.canonical);
        let entry = self
            .objects
            .get_mut(&key)
            .expect("packet has an originating object");
        entry.packets -= 1;
        if entry.packets == 0 {
            self.objects.remove(&key);
        }
    }

    fn remove(&mut self, ipid: &Guid) -> Option<Packet> {
        let packet = self.by_ipid.remove(ipid)?;
        self.retire(&packet);
        Some(packet)
    }
}

static PACKETS: LazyLock<Mutex<PacketTable>> = LazyLock::new(Default::default);

fn packets() -> MutexGuard<'static, PacketTable> {
    PACKETS.lock().unwrap_or_else(|e| e.into_inner())
}

fn revoke(predicate: impl Fn(&Packet) -> bool) {
    let mut table = packets();
    let retired: Vec<_> = table
        .by_ipid
        .extract_if(|_, packet| predicate(packet))
        .collect();
    for (_, packet) in &retired {
        table.retire(packet);
    }
    drop(table);
    // IUnknown::Release may re-enter COM or disconnect another object.
    drop(retired);
}

pub(super) fn uninitialize(id: ApartmentId) {
    revoke(|packet| packet.owner == Owner::Apartment(id));
}

// Called during orderly thread teardown before the guest dispatcher and TEB
// are detached. Do not invoke COM from a late native TLS destructor.
pub(in crate::misc) fn uninitialize_thread() {
    let owner = Owner::Thread(std::thread::current().id());
    revoke(|packet| packet.owner == owner);
}

// An IStream is a COM callback and can fail, write only part of a record
// or synchronously disconnect the object. Reserve the IPID before calling it
// and publish only after a complete write in the same apartment.
struct Pending {
    wire: ObjRef,
    owner: Owner,
    published: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.published {
            let removed = packets().remove(&self.wire.ipid);
            drop(removed);
        }
    }
}

impl Pending {
    unsafe fn new(
        iid: Guid,
        object: *mut c_void,
        context: u32,
        data: *mut c_void,
        flags: u32,
        marshaler: Marshaler,
    ) -> ComResult<Self> {
        Self::create(iid, object, context, data, flags, marshaler).map(|(packet, _)| packet)
    }

    unsafe fn create(
        iid: Guid,
        object: *mut c_void,
        context: u32,
        data: *mut c_void,
        flags: u32,
        marshaler: Marshaler,
    ) -> ComResult<(Self, Marshaler)> {
        if object.is_null() {
            return Err(E_INVALIDARG);
        }
        options(context, data, flags)?;
        if crate::misc::ole32::thread_state_closing() {
            return Err(CO_E_NOTINITIALIZED);
        }
        let owner = Owner::current();
        if matches!(owner, Owner::Thread(_)) && marshaler != Marshaler::DirectFtm {
            return Err(CO_E_NOTINITIALIZED);
        }
        let class = check_marshaler(
            object,
            &iid,
            context,
            flags,
            matches!(marshaler, Marshaler::Standard(_)),
        )?;
        let mut agile = class != MarshalClass::Apartment;
        let marshaler = match (class, marshaler) {
            (MarshalClass::FreeThreaded, Marshaler::Automatic) => Marshaler::CustomFtm(None),
            (MarshalClass::FreeThreaded, Marshaler::Moniker(header)) => {
                Marshaler::CustomFtm(Some(CustomHeader {
                    size: FTM_MAX as u32,
                    ..header
                }))
            }
            _ => marshaler,
        };
        let identity = query(object, &IID_IUnknown)?;
        let canonical = identity.as_usize();
        let identity = if class == MarshalClass::Buffer {
            // A custom WinRT IBuffer marshaler publishes a snapshot, while
            // disconnect still targets the original controlling IUnknown.
            let copy = buffer::replica(object, iid)?;
            agile = optional(copy.as_ptr(), &IID_IAgileObject)?.is_some();
            drop(identity);
            copy
        } else if iid == IID_IUnknown {
            identity
        } else if matches!(marshaler, Marshaler::DirectFtm | Marshaler::CustomFtm(_)) {
            let target = query(object, &iid)?;
            drop(identity);
            target
        } else {
            drop(query(identity.as_ptr(), &iid)?);
            identity
        };
        let identity = Arc::new(identity);
        let mut table = packets();
        owner.ensure_current()?;
        let oid = table.reserve(owner, canonical)?;
        let oxid = match owner {
            Owner::Apartment(ApartmentId::Sta(id) | ApartmentId::Mta(id)) => id.to_le_bytes(),
            // No OXID is serialized for direct FTM data.
            Owner::Thread(_) => [0; 8],
        };
        let ipid = loop {
            let candidate = Guid::from_bytes(crate::misc::new_guid());
            if !table.by_ipid.contains_key(&candidate) {
                break candidate;
            }
        };
        let wire = ObjRef {
            signature: OBJREF_SIGNATURE,
            kind: OBJREF_STANDARD,
            iid,
            flags: if flags & MSHLFLAGS_NOPING != 0 {
                SORF_NOPING
            } else {
                0
            },
            public_refs: if flags & MSHLFLAGS_TABLESTRONG != 0 {
                0
            } else {
                NORMAL_EXT_REFS
            },
            oxid,
            oid,
            ipid,
            bindings: [0, 0],
        };
        table.by_ipid.insert(
            ipid,
            Packet {
                owner,
                canonical,
                agile,
                ready: false,
                marshaler,
                identity,
                wire,
            },
        );
        Ok((
            Self {
                wire,
                owner,
                published: false,
            },
            marshaler,
        ))
    }

    fn publish(mut self) -> ComResult<()> {
        Self::publish_all(std::slice::from_mut(&mut self))
    }

    fn publish_all(batch: &mut [Self]) -> ComResult<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let mut table = packets();
        let current = Owner::current();
        if batch
            .iter()
            .any(|p| current != p.owner || !table.by_ipid.contains_key(&p.wire.ipid))
        {
            return Err(CO_E_OBJNOTCONNECTED);
        }
        for pending in batch {
            table.by_ipid.get_mut(&pending.wire.ipid).unwrap().ready = true;
            pending.published = true;
        }
        Ok(())
    }
}

// Wine's pointer and OBJREF monikers both carry a single marshaled
// IUnknown. Only local object identities known to ole32 may issue these
// envelopes. Their complete headers are bound to the nested live packet.
const OBJREF_CUSTOM: u32 = 4;
const CLSID_POINTER_MONIKER: Guid = guid("00000306-0000-0000-c000-000000000046");
const CLSID_OBJREF_MONIKER: Guid = guid("00000327-0000-0000-c000-000000000046");
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct CustomHeader {
    signature: u32,
    kind: u32,
    iid: Guid,
    class: Guid,
    extension: u32,
    size: u32,
}
const CUSTOM_HEADER: usize = size_of::<CustomHeader>();
const MONIKER_BYTES: usize = CUSTOM_HEADER + OBJREF_BYTES;
// CoGetMarshalSizeMax reserves sizeof(OBJREF) for a custom marshaler,
// although CoMarshalInterface only writes the 48-byte header. On Win64
// OR_HANDLER is the largest union arm, adding one CLSID and rounding
// the full record to the alignment of its OXID and OID.
const WIN64_OBJREF_SIZE: usize = (OBJREF_BYTES + size_of::<Guid>()).next_multiple_of(8);
const _: () = assert!(WIN64_OBJREF_SIZE == 88);
const _: () = assert!(CUSTOM_HEADER == 48);
const FTM_BYTES: usize = CUSTOM_HEADER + size_of::<FreeThreadedData>();
const FTM_MAX: usize = WIN64_OBJREF_SIZE + size_of::<FreeThreadedData>();
const MAX_RECORD_BYTES: usize = CUSTOM_HEADER + FTM_BYTES;

fn moniker_target(object: *mut c_void) -> Option<(Guid, Option<Arc<ComPtr>>)> {
    moniker::objref_target(object)
        .map(|target| (CLSID_OBJREF_MONIKER, target))
        .or_else(|| moniker::pointer_target(object).map(|target| (CLSID_POINTER_MONIKER, target)))
}

impl CustomHeader {
    unsafe fn for_object(object: *mut c_void, iid: Guid) -> ComResult<Option<(Self, Arc<ComPtr>)>> {
        let Some((class, target)) = moniker_target(object) else {
            return Ok(None);
        };
        let target = target.ok_or(E_POINTER)?;
        if moniker_target(target.as_ptr()).is_some() {
            log::warn!("CoMarshalInterface does not support nested custom moniker packets");
            return Err(CO_E_NOT_SUPPORTED);
        }
        drop(query(object, &iid)?);
        Ok(Some((
            Self {
                signature: OBJREF_SIGNATURE,
                kind: OBJREF_CUSTOM,
                iid,
                class,
                extension: 0,
                size: OBJREF_BYTES as u32,
            },
            target,
        )))
    }

    fn free_threaded(iid: Guid) -> Self {
        Self {
            signature: OBJREF_SIGNATURE,
            kind: OBJREF_CUSTOM,
            iid,
            class: CLSID_INPROC_FREE_MARSHALER,
            extension: 0,
            size: size_of::<FreeThreadedData>() as u32,
        }
    }

    // OR_CUSTOM.size reports the bound returned by GetMarshalSizeMax.
    // A nested custom packet can consequently be shorter than that field.
    fn encoded_len(self) -> ComResult<usize> {
        if self.signature != OBJREF_SIGNATURE || self.kind != OBJREF_CUSTOM || self.extension != 0 {
            return Err(RPC_E_INVALID_OBJREF);
        }
        match self.class {
            CLSID_INPROC_FREE_MARSHALER if self.size as usize == size_of::<FreeThreadedData>() => {
                Ok(FTM_BYTES)
            }
            CLSID_OBJREF_MONIKER | CLSID_POINTER_MONIKER => match self.size as usize {
                OBJREF_BYTES => Ok(MONIKER_BYTES),
                FTM_MAX => Ok(MAX_RECORD_BYTES),
                _ => Err(RPC_E_INVALID_OBJREF),
            },
            _ => Err(RPC_E_INVALID_OBJREF),
        }
    }
}

#[derive(Clone, Copy)]
enum Body {
    Standard(ObjRef),
    FreeThreaded(CustomHeader, FreeThreadedData),
}

impl Body {
    fn iid(self) -> Guid {
        match self {
            Self::Standard(wire) => wire.iid,
            Self::FreeThreaded(header, _) => header.iid,
        }
    }
}

#[derive(Clone, Copy)]
struct Record {
    // Only a locally created pointer or OBJREF moniker may supply a
    // wrapper. The nested identity is either standard or free-threaded.
    header: Option<CustomHeader>,
    body: Body,
}

impl Record {
    unsafe fn prepare(
        iid: Guid,
        object: *mut c_void,
        context: u32,
        data: *mut c_void,
        flags: u32,
        marshaler: Marshaler,
    ) -> ComResult<(Self, Pending)> {
        let moniker = if marshaler == Marshaler::Automatic {
            options(context, data, flags)?;
            CustomHeader::for_object(object, iid)?
        } else {
            None
        };
        let (packet, selected) = if let Some((header, target)) = moniker {
            Pending::create(
                IID_IUnknown,
                target.as_ptr(),
                context,
                data,
                flags,
                Marshaler::Moniker(header),
            )?
        } else {
            Pending::create(iid, object, context, data, flags, marshaler)?
        };
        let (header, body) = match selected {
            Marshaler::Moniker(header) => (Some(header), Body::Standard(packet.wire)),
            Marshaler::CustomFtm(header) => (
                header,
                Body::FreeThreaded(
                    CustomHeader::free_threaded(packet.wire.iid),
                    FreeThreadedData::from_record(packet.wire),
                ),
            ),
            _ => (None, Body::Standard(packet.wire)),
        };
        Ok((Self { header, body }, packet))
    }

    unsafe fn read(stream: *mut c_void) -> ComResult<Self> {
        let mut bytes = [0u8; MAX_RECORD_BYTES];
        let p = bytes.as_mut_ptr();
        read_exact(stream, p, 24)?;
        let common = p.cast::<CustomHeader>().read_unaligned();
        if common.signature != OBJREF_SIGNATURE {
            return Err(RPC_E_INVALID_OBJREF);
        }
        let (head, len) = match common.kind {
            OBJREF_STANDARD => (24, OBJREF_BYTES),
            OBJREF_CUSTOM => {
                read_exact(stream, p.add(24), CUSTOM_HEADER - 24)?;
                let header = p.cast::<CustomHeader>().read_unaligned();
                (CUSTOM_HEADER, header.encoded_len()?)
            }
            _ => return Err(RPC_E_INVALID_OBJREF),
        };
        read_exact(stream, p.add(head), len - head)?;
        Self::decode(&bytes[..len])
    }

    unsafe fn write(&self, stream: *mut c_void) -> ComResult<()> {
        if let Some(header) = &self.header {
            write_exact(stream, std::ptr::from_ref(header).cast(), CUSTOM_HEADER)?;
        }
        match &self.body {
            Body::Standard(wire) => wire.write(stream),
            Body::FreeThreaded(header, data) => {
                write_exact(stream, std::ptr::from_ref(header).cast(), CUSTOM_HEADER)?;
                data.write(stream)
            }
        }
    }

    fn encode(&self, bytes: &mut [u8; MAX_RECORD_BYTES]) -> usize {
        let p = bytes.as_mut_ptr();
        let offset = if let Some(header) = self.header {
            unsafe {
                p.cast::<CustomHeader>().write_unaligned(header);
            }
            CUSTOM_HEADER
        } else {
            0
        };
        unsafe {
            match self.body {
                Body::Standard(wire) => {
                    p.add(offset).cast::<ObjRef>().write_unaligned(wire);
                    offset + OBJREF_BYTES
                }
                Body::FreeThreaded(header, data) => {
                    p.add(offset).cast::<CustomHeader>().write_unaligned(header);
                    p.add(offset + CUSTOM_HEADER)
                        .cast::<FreeThreadedData>()
                        .write_unaligned(data);
                    offset + FTM_BYTES
                }
            }
        }
    }

    fn decode(bytes: &[u8]) -> ComResult<Self> {
        let (header, payload) = match bytes.len() {
            OBJREF_BYTES | FTM_BYTES => (None, bytes),
            MONIKER_BYTES | MAX_RECORD_BYTES => {
                let h = unsafe { bytes.as_ptr().cast::<CustomHeader>().read_unaligned() };
                if h.encoded_len()? != bytes.len() {
                    return Err(RPC_E_INVALID_OBJREF);
                }
                (Some(h), &bytes[CUSTOM_HEADER..])
            }
            _ => return Err(RPC_E_INVALID_OBJREF),
        };
        let body = unsafe {
            match payload.len() {
                OBJREF_BYTES => {
                    let wire = payload.as_ptr().cast::<ObjRef>().read_unaligned();
                    if wire.signature != OBJREF_SIGNATURE
                        || wire.kind != OBJREF_STANDARD
                        || wire.bindings != [0, 0]
                    {
                        return Err(RPC_E_INVALID_OBJREF);
                    }
                    Body::Standard(wire)
                }
                FTM_BYTES => {
                    let p = payload.as_ptr();
                    let inner = p.cast::<CustomHeader>().read_unaligned();
                    if inner.encoded_len()? != FTM_BYTES {
                        return Err(RPC_E_INVALID_OBJREF);
                    }
                    Body::FreeThreaded(
                        inner,
                        p.add(CUSTOM_HEADER)
                            .cast::<FreeThreadedData>()
                            .read_unaligned(),
                    )
                }
                _ => return Err(RPC_E_INVALID_OBJREF),
            }
        };
        if header.is_some() && body.iid() != IID_IUnknown {
            return Err(RPC_E_INVALID_OBJREF);
        }
        Ok(Self { header, body })
    }

    fn take(self, release: bool) -> ComResult<Arc<ComPtr>> {
        let owner = Owner::Apartment(current_apartment_id().ok_or(CO_E_NOTINITIALIZED)?);
        match self.body {
            Body::Standard(wire) => {
                let Some(header) = self.header else {
                    return wire.take(release);
                };
                take_packet(wire.ipid, release, owner, |packet| {
                    packet.marshaler == Marshaler::Moniker(header) && packet.wire == wire
                })
            }
            Body::FreeThreaded(header, data) => take_packet(data.token, release, owner, |packet| {
                packet.marshaler == Marshaler::CustomFtm(self.header)
                    && header == CustomHeader::free_threaded(packet.wire.iid)
                    && FreeThreadedData::from_record(packet.wire) == data
            }),
        }
    }

    unsafe fn unmarshal(self, iid: Guid) -> ComResult<ComPtr> {
        let owner = Owner::current();
        let identity = self.take(false)?;
        let wire_iid = self.header.map_or_else(|| self.body.iid(), |h| h.iid);
        let requested = if iid == Guid::ZERO { wire_iid } else { iid };
        let object = if let Some(header) = self.header {
            let target = query(identity.as_ptr(), &IID_IUnknown)?;
            drop(identity);
            owner.ensure_current()?;
            // No activation or dynamic class lookup. Build exactly one
            // native moniker and query its local interface implementation.
            let moniker = match header.class {
                CLSID_OBJREF_MONIKER => moniker::objref_from_target(target),
                CLSID_POINTER_MONIKER => moniker::pointer_from_target(target),
                _ => return Err(RPC_E_INVALID_OBJREF),
            };
            query(moniker.as_ptr(), &requested)?
        } else {
            let object = query(identity.as_ptr(), &requested)?;
            drop(identity);
            object
        };
        owner.ensure_current()?;
        Ok(object)
    }
}

// The display name carries an ordinary short standard OBJREF. Its single
// use is scoped to the local display-name parser, so encoding an unrelated
// marshal packet as text cannot consume somebody else's stream or GIT entry.
pub(in crate::misc) unsafe fn marshal_display_target(
    target: *mut c_void,
) -> ComResult<[u8; OBJREF_BYTES]> {
    let packet = Pending::new(
        IID_IUnknown,
        target,
        MSHCTX_INPROC,
        null_mut(),
        0,
        Marshaler::Display,
    )?;
    let bytes = std::ptr::from_ref(&packet.wire)
        .cast::<[u8; OBJREF_BYTES]>()
        .read_unaligned();
    packet.publish()?;
    Ok(bytes)
}

fn display_packet(bytes: &[u8], release: bool) -> ComResult<Arc<ComPtr>> {
    if bytes.len() != OBJREF_BYTES {
        return Err(RPC_E_INVALID_OBJREF);
    }
    let wire = unsafe { bytes.as_ptr().cast::<ObjRef>().read_unaligned() };
    let owner = Owner::Apartment(current_apartment_id().ok_or(CO_E_NOTINITIALIZED)?);
    // Equality covers the header, IID_IUnknown, one-shot reference count,
    // empty bindings and every identity field. Never activate a wire CLSID.
    take_packet(wire.ipid, release, owner, |packet| {
        packet.marshaler == Marshaler::Display && packet.wire == wire
    })
}

pub(in crate::misc) unsafe fn unmarshal_display_target(bytes: &[u8]) -> ComResult<ComPtr> {
    let owner = Owner::current();
    let packet = display_packet(bytes, false)?;
    let object = query(packet.as_ptr(), &IID_IUnknown)?;
    drop(packet);
    owner.ensure_current()?;
    Ok(object)
}

pub(in crate::misc) fn release_display_target(bytes: &[u8]) -> ComResult<()> {
    display_packet(bytes, true).map(drop)
}

unsafe fn marshal(
    stream: *mut c_void,
    iid: *const Guid,
    object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
    marshaler: Marshaler,
) -> ComResult<()> {
    if stream.is_null() || object.is_null() {
        return Err(E_INVALIDARG);
    }
    let (record, packet) = Record::prepare(iid_at(iid)?, object, context, data, flags, marshaler)?;
    record.write(stream)?;
    packet.publish()
}

unsafe fn unmarshal(
    stream: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
    standard_only: bool,
) -> ComResult<()> {
    if stream.is_null() || out.is_null() {
        return Err(E_INVALIDARG);
    }
    out_slot(out)?;
    let iid = iid_at(iid)?;
    let object = if standard_only {
        ObjRef::read(stream)?.unmarshal(iid)?
    } else {
        Record::read(stream)?.unmarshal(iid)?
    };
    validate(out, true)?;
    out.write_unaligned(object.into_raw());
    Ok(())
}

pub unsafe extern "win64" fn CoGetMarshalSizeMax(
    size: *mut u32,
    iid: *const Guid,
    object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
) -> HRESULT {
    status((|| {
        validate(size, true)?;
        if object.is_null() {
            return Err(E_POINTER);
        }
        options(context, data, flags)?;
        let iid = iid_at(iid)?;
        let bytes = if let Some((_, target)) = CustomHeader::for_object(object, iid)? {
            let class = check_marshaler(target.as_ptr(), &IID_IUnknown, context, flags, false)?;
            WIN64_OBJREF_SIZE + class.size_bound()
        } else {
            check_marshaler(object, &iid, context, flags, false)?.size_bound()
        };
        validate(size, true)?;
        size.write_unaligned(bytes as u32);
        Ok(())
    })())
}

pub unsafe extern "win64" fn CoMarshalInterface(
    stream: *mut c_void,
    iid: *const Guid,
    object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
) -> HRESULT {
    status(marshal(
        stream,
        iid,
        object,
        context,
        data,
        flags,
        Marshaler::Automatic,
    ))
}

pub unsafe extern "win64" fn CoUnmarshalInterface(
    stream: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    status(unmarshal(stream, iid, out, false))
}

pub unsafe extern "win64" fn CoReleaseMarshalData(stream: *mut c_void) -> HRESULT {
    status(
        Record::read(stream)
            .and_then(|wire| wire.take(true))
            .map(drop),
    )
}

pub unsafe extern "win64" fn CoMarshalInterThreadInterfaceInStream(
    iid: *const Guid,
    object: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    status((|| {
        out_slot(out)?;
        let (record, packet) = Record::prepare(
            iid_at(iid)?,
            object,
            MSHCTX_INPROC,
            null_mut(),
            0,
            Marshaler::Automatic,
        )?;
        // The HGLOBAL stream helper copies these bytes and rewinds the cursor.
        let mut bytes = [0u8; MAX_RECORD_BYTES];
        let len = record.encode(&mut bytes);
        let stream = ComPtr::from_raw(crate::misc::ole32::memory_stream(&bytes[..len]))
            .ok_or(E_OUTOFMEMORY)?;
        validate(out, true)?;
        packet.publish()?;
        out.write_unaligned(stream.into_raw());
        Ok(())
    })())
}

pub unsafe extern "win64" fn CoGetInterfaceAndReleaseStream(
    stream: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = method(stream, 2) {
        return hr;
    }
    let result = unmarshal(stream, iid, out, false);
    com_call_release(stream);
    status(result)
}

unsafe fn disconnect(object: *mut c_void, reserved: u32) -> ComResult<()> {
    if object.is_null() || reserved != 0 {
        return Err(E_INVALIDARG);
    }
    let owner = Owner::current();
    let identity = query(object, &IID_IUnknown)?;
    if let Some(marshal) = optional(object, &IID_IMarshal)? {
        method(marshal.as_ptr(), 8)?;
        let hr = com_call_slot(marshal.as_ptr(), 8, 0, 0, 0);
        if hr < 0 {
            return Err(hr);
        }
    } else if matches!(owner, Owner::Thread(_)) {
        return Err(CO_E_NOTINITIALIZED);
    }
    owner.ensure_current()?;
    revoke(|packet| {
        packet.canonical == identity.as_usize() && (packet.owner == owner || packet.agile)
    });
    if let Owner::Apartment(apartment) = owner {
        super::cleanup58::notify_disconnect(apartment, identity.as_usize());
        super::objref124::notify_disconnect(apartment, identity.as_usize());
    }
    Ok(())
}

pub unsafe extern "win64" fn CoDisconnectObject(object: *mut c_void, reserved: u32) -> HRESULT {
    status(disconnect(object, reserved))
}

// Standard IMarshal. Its token groups only transfers made through this
// particular object for DisconnectObject. Releasing the marshaler does not
// consume packets already delivered to a stream.
mod aggregate;
pub use aggregate::CoGetStdMarshalEx;
pub(in crate::misc) mod buffer;

struct Standard(u64);
impl Standard {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}
type Marshal = ComObj<Standard>;

unsafe extern "win64" fn standard_qi(
    this: *mut Marshal,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if validate(iid, false).is_err() || validate(out, true).is_err() {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_IMarshal])
}

unsafe extern "win64" fn standard_class(
    _this: *mut Marshal,
    _iid: *const Guid,
    _object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
    out: *mut Guid,
) -> HRESULT {
    status(options(context, data, flags).and_then(|_| {
        validate(out, true)?;
        out.write_unaligned(CLSID_STD_MARSHAL);
        Ok(())
    }))
}

unsafe extern "win64" fn standard_size(
    _this: *mut Marshal,
    _iid: *const Guid,
    _object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
    out: *mut u32,
) -> HRESULT {
    status(options(context, data, flags).and_then(|_| {
        validate(out, true)?;
        out.write_unaligned(OBJREF_BYTES as u32);
        Ok(())
    }))
}

unsafe extern "win64" fn standard_marshal(
    this: *mut Marshal,
    stream: *mut c_void,
    iid: *const Guid,
    object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    status(marshal(
        stream,
        iid,
        object,
        context,
        data,
        flags,
        Marshaler::Standard(Marshal::inner(this).0),
    ))
}

unsafe extern "win64" fn standard_unmarshal(
    _this: *mut Marshal,
    stream: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    status(unmarshal(stream, iid, out, true))
}

unsafe extern "win64" fn standard_release_data(
    _this: *mut Marshal,
    stream: *mut c_void,
) -> HRESULT {
    status(
        ObjRef::read(stream)
            .and_then(|wire| wire.take(true))
            .map(drop),
    )
}

unsafe extern "win64" fn standard_disconnect(this: *mut Marshal, reserved: u32) -> HRESULT {
    if this.is_null() || reserved != 0 {
        return E_INVALIDARG;
    }
    let Some(apartment) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    let id = Marshal::inner(this).0;
    revoke(|packet| {
        packet.marshaler == Marshaler::Standard(id) && packet.owner == Owner::Apartment(apartment)
    });
    S_OK
}

unsafe fn standard_object(
    iid: Guid,
    context: u32,
    data: *mut c_void,
    out: *mut *mut c_void,
) -> ComResult<()> {
    static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
    options(context, data, 0)?;
    if iid != IID_IUnknown && iid != IID_IMarshal {
        return Err(E_NOINTERFACE);
    }
    let vtable = register_vtable_once(&VTABLE, || {
        [
            standard_qi as *const () as usize,
            com_add_ref::<Standard> as *const () as usize,
            com_release::<Standard> as *const () as usize,
            standard_class as *const () as usize,
            standard_size as *const () as usize,
            standard_marshal as *const () as usize,
            standard_unmarshal as *const () as usize,
            standard_release_data as *const () as usize,
            standard_disconnect as *const () as usize,
        ]
    });
    out.write_unaligned(Marshal::new(vtable, Standard::new()).cast());
    Ok(())
}

pub unsafe extern "win64" fn CoGetStandardMarshal(
    _iid: *const Guid,
    object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    status((|| {
        out_slot(out)?;
        if object.is_null() {
            log::warn!("CoGetStandardMarshal requires a local source object");
            return Err(E_NOTIMPL);
        }
        options(context, data, flags)?;
        standard_object(IID_IMarshal, context, data, out)
    })())
}

pub unsafe extern "win64" fn InternalCoStdMarshalObject(
    iid: *const Guid,
    context: u32,
    data: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    status((|| {
        out_slot(out)?;
        standard_object(iid_at(iid)?, context, data, out)
    })())
}

// Wine's direct FTM record contains flags, a UINT64 union and a GUID.
// This implementation places the OID and random IPID in those fields.
// No union value, even when it looks like a pointer, is ever dereferenced.
// Only direct FTM methods can consume direct records. An automatic
// transfer also requires an exact match on the outer OR_CUSTOM header.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct FreeThreadedData {
    flags: u32,
    object: [u8; 8],
    token: Guid,
}

const _: () = assert!(size_of::<FreeThreadedData>() == 28);

impl FreeThreadedData {
    fn from_record(record: ObjRef) -> Self {
        let mut flags = 0;
        if record.public_refs == 0 {
            flags |= MSHLFLAGS_TABLESTRONG;
        }
        if record.flags & SORF_NOPING != 0 {
            flags |= MSHLFLAGS_NOPING;
        }
        Self {
            flags,
            object: record.oid,
            token: record.ipid,
        }
    }

    unsafe fn read(stream: *mut c_void) -> ComResult<Self> {
        let mut wire = Self::default();
        let p = std::ptr::addr_of_mut!(wire).cast::<u8>();
        for (offset, length) in [(0, 4), (4, 8), (12, 16)] {
            read_exact(stream, p.add(offset), length)?;
        }
        Ok(wire)
    }

    unsafe fn write(&self, stream: *mut c_void) -> ComResult<()> {
        let p = std::ptr::from_ref(self).cast::<u8>();
        for (offset, length) in [(0, 4), (4, 8), (12, 16)] {
            write_exact(stream, p.add(offset), length)?;
        }
        Ok(())
    }

    fn take(self, release: bool) -> ComResult<Arc<ComPtr>> {
        take_packet(self.token, release, Owner::current(), |packet| {
            packet.marshaler == Marshaler::DirectFtm && Self::from_record(packet.wire) == self
        })
    }
}

pub(in crate::misc) unsafe fn ftm_class(
    context: u32,
    data: *mut c_void,
    flags: u32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    status((|| {
        // Non-local transfers are delegated to the standard marshaler.
        // Its size/marshal methods will reject unsupported destinations.
        let class = if context < MSHCTX_INPROC {
            options(MSHCTX_INPROC, data, flags)?;
            CLSID_STD_MARSHAL
        } else {
            options(context, data, flags)?;
            CLSID_INPROC_FREE_MARSHALER
        };
        validate(out.cast::<Guid>(), true)?;
        out.cast::<Guid>().write_unaligned(class);
        Ok(())
    })())
}

pub(in crate::misc) unsafe fn ftm_size(
    context: u32,
    data: *mut c_void,
    flags: u32,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    status((|| {
        options(context, data, flags)?;
        validate(out, true)?;
        out.write_unaligned(size_of::<FreeThreadedData>() as u32);
        Ok(())
    })())
}

pub(in crate::misc) unsafe fn ftm_marshal(
    stream: *mut c_void,
    iid: *const u8,
    object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
) -> HRESULT {
    if stream.is_null() || object.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    status((|| {
        let packet = Pending::new(
            iid_at(iid.cast())?,
            object,
            context,
            data,
            flags,
            Marshaler::DirectFtm,
        )?;
        FreeThreadedData::from_record(packet.wire).write(stream)?;
        packet.publish()
    })())
}

pub(in crate::misc) unsafe fn ftm_unmarshal(
    stream: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    status((|| {
        out_slot(out)?;
        if stream.is_null() || iid.is_null() {
            return Err(E_INVALIDARG);
        }
        let iid = iid_at(iid.cast())?;
        let owner = Owner::current();
        let identity = FreeThreadedData::read(stream)?.take(false)?;
        let result = query(identity.as_ptr(), &iid)?;
        drop(identity);
        owner.ensure_current()?;
        validate(out, true)?;
        out.write_unaligned(result.into_raw());
        Ok(())
    })())
}

pub(in crate::misc) unsafe fn ftm_release(stream: *mut c_void) -> HRESULT {
    status(
        FreeThreadedData::read(stream)
            .and_then(|wire| wire.take(true))
            .map(drop),
    )
}

// WdtpInterfacePointer is the NDR32 conformant byte array containing the
// ordinary CoMarshalInterface packet. RealFlags controls the destination
// context independently of USER_MARSHAL_CB.Flags.
pub(in crate::misc) const WDTP_BYTES: usize = 8 + OBJREF_BYTES;

// An enclosing VARIANT, SAFEARRAY or STGMEDIUM can carry several normal
// marshaled pointers. Do not expose partial transfers when a later element
// fails. Query only after staging the source, and publish all IPIDs together.
struct Request {
    object: *mut c_void,
    iid: Guid,
    output: *mut u8,
    source: *const u8,
}

impl Request {
    // SafeArrayLock prevents destruction or redimensioning. SafeArrayPutElement
    // can still replace a later interface and release its final reference
    // while an earlier QueryInterface is running.
    unsafe fn validate(&self) -> WireResult<()> {
        if !self.source.is_null() {
            check(self.source, size_of::<*mut c_void>(), false)?;
            if self.source.cast::<*mut c_void>().read_unaligned() != self.object {
                return Err(BAD_STUB);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(in crate::misc) struct Outgoing {
    requests: Vec<Request>,
    pending: Vec<Pending>,
}

pub(in crate::misc) unsafe fn validate_release(object: *mut c_void) -> WireResult<()> {
    if !object.is_null() {
        method(object, 2).map_err(|hr| hr as u32)?;
    }
    Ok(())
}

unsafe fn local_context(flags: *const u32) -> WireResult<u32> {
    check(flags.cast(), 4, false)?;
    let context = flags.read_unaligned() & 0xffff;
    if !matches!(context, MSHCTX_INPROC | MSHCTX_CROSSCTX) {
        log::warn!("OLE user marshal cannot transfer interface pointers in context {context}");
        return Err(CANNOT_SUPPORT);
    }
    Ok(context)
}

impl Outgoing {
    // `output` is null for sizing. For a transfer it names WDTP_BYTES of
    // caller-owned scratch which must remain live until prepare returns.
    pub(in crate::misc) fn queue(
        &mut self,
        object: *mut c_void,
        iid: Guid,
        output: *mut u8,
    ) -> WireResult<()> {
        self.queue_source(object, iid, output, std::ptr::null())
    }

    pub(in crate::misc) fn request_count(&self) -> usize {
        self.requests.len()
    }

    // A non-null source is an interface slot inside a caller-owned medium
    // or a pinned SAFEARRAY. It must stay accessible until prepare returns.
    pub(in crate::misc) fn queue_source(
        &mut self,
        object: *mut c_void,
        iid: Guid,
        output: *mut u8,
        source: *const u8,
    ) -> WireResult<()> {
        self.requests.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        self.requests.push(Request {
            object,
            iid,
            output,
            source,
        });
        Ok(())
    }

    pub(in crate::misc) unsafe fn prepare(&mut self, flags: *const u32) -> WireResult<()> {
        if self.requests.is_empty() {
            return Ok(());
        }
        let context = local_context(flags)?;
        let owner = Owner::current();
        for request in &self.requests {
            let Request {
                object,
                iid,
                output,
                ..
            } = *request;
            request.validate()?;
            // A callback may also replace its own slot. Retain its value
            // until the final QI and all identity comparisons have finished.
            method(object, 1).map_err(|hr| hr as u32)?;
            method(object, 2).map_err(|hr| hr as u32)?;
            let held = ComPtr::retain(object).ok_or(BAD_STUB)?;
            owner.ensure_current().map_err(|hr| hr as u32)?;
            request.validate()?;
            if local_context(flags)? != context {
                return Err(BAD_STUB);
            }
            if output.is_null() {
                check_marshaler(object, &iid, context, 0, false).map_err(|hr| hr as u32)?;
                drop(query(object, &iid).map_err(|hr| hr as u32)?);
            } else {
                self.pending.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
                let packet = Pending::new(iid, object, context, null_mut(), 0, Marshaler::Embedded)
                    .map_err(|hr| hr as u32)?;
                output
                    .cast::<[u32; 2]>()
                    .write_unaligned([OBJREF_BYTES as u32; 2]);
                output.add(8).cast::<ObjRef>().write_unaligned(packet.wire);
                self.pending.push(packet);
            }
            drop(held);
            owner.ensure_current().map_err(|hr| hr as u32)?;
            request.validate()?;
            // QueryInterface or GetUnmarshalClass can reenter a proxy and
            // change its destination. Never publish local records into a
            // different context after such a callback.
            if local_context(flags)? != context {
                return Err(BAD_STUB);
            }
        }
        for request in &self.requests {
            request.validate()?;
        }
        self.requests.clear();
        Ok(())
    }

    pub(in crate::misc) fn publish(mut self) -> WireResult<()> {
        Pending::publish_all(&mut self.pending).map_err(|hr| hr as u32)
    }
}

// Claims hide normal packets from concurrent/reentrant consumers. A
// malformed following value rolls the claims back. Disconnect and apartment
// retirement always take precedence over a rollback.
#[derive(Default)]
pub(in crate::misc) struct Incoming {
    consumer: Option<ApartmentId>,
    claimed: Vec<(Guid, Arc<ComPtr>)>,
}

impl Incoming {
    pub(in crate::misc) unsafe fn receive(
        &mut self,
        flags: *const u32,
        at: *const u8,
        iid: Guid,
    ) -> WireResult<ComPtr> {
        let context = local_context(flags)?;
        check(at, WDTP_BYTES, false)?;
        if at.cast::<[u32; 2]>().read_unaligned() != [OBJREF_BYTES as u32; 2] {
            return Err(BAD_STUB);
        }
        let wire = at.add(8).cast::<ObjRef>().read_unaligned();
        if wire.iid != iid || wire.public_refs != NORMAL_EXT_REFS || wire.flags != 0 {
            return Err(BAD_STUB);
        }
        self.claimed.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        let current = current_apartment_id().ok_or(CO_E_NOTINITIALIZED as u32)?;
        if *self.consumer.get_or_insert(current) != current {
            return Err(RPC_E_WRONG_THREAD as u32);
        }
        let identity = {
            let mut table = packets();
            let packet = table
                .by_ipid
                .get_mut(&wire.ipid)
                .ok_or(CO_E_OBJNOTCONNECTED as u32)?;
            if !packet.ready || !packet.marshaler.standard_record() || packet.wire != wire {
                return Err(RPC_E_INVALID_OBJREF as u32);
            }
            if packet.owner != Owner::Apartment(current) && !packet.agile {
                return Err(RPC_E_WRONG_THREAD as u32);
            }
            packet.ready = false;
            Arc::clone(&packet.identity)
        };
        let object = identity.as_ptr();
        self.claimed.push((wire.ipid, identity));
        let result = query(object, &iid).map_err(|hr| hr as u32)?;
        if local_context(flags)? != context {
            return Err(BAD_STUB);
        }
        Ok(result)
    }

    // A later QueryInterface may synchronously disconnect an earlier
    // element or change the current apartment. Neither event should leave
    // the caller with a partially authorized destination.
    pub(in crate::misc) fn validate(&self) -> WireResult<()> {
        if self.claimed.is_empty() {
            return Ok(());
        }
        if self.consumer != current_apartment_id() {
            return Err(RPC_E_WRONG_THREAD as u32);
        }
        let table = packets();
        for (ipid, identity) in &self.claimed {
            if !table
                .by_ipid
                .get(ipid)
                .is_some_and(|p| !p.ready && Arc::ptr_eq(&p.identity, identity))
            {
                return Err(CO_E_OBJNOTCONNECTED as u32);
            }
        }
        Ok(())
    }

    pub(in crate::misc) fn commit(mut self) {
        if !self.claimed.is_empty() {
            let mut table = packets();
            for (ipid, identity) in &self.claimed {
                // The claim's Arc holds the reference until after unlocking.
                if table
                    .by_ipid
                    .get(ipid)
                    .is_some_and(|p| Arc::ptr_eq(&p.identity, identity))
                {
                    table.remove(ipid);
                }
            }
            drop(table);
            self.claimed.clear();
        }
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if !self.claimed.is_empty() {
            let mut table = packets();
            for (ipid, identity) in &self.claimed {
                if let Some(packet) = table.by_ipid.get_mut(ipid) {
                    if Arc::ptr_eq(&packet.identity, identity) {
                        packet.ready = true;
                    }
                }
            }
        }
    }
}

unsafe fn window_aligned(
    flags: *const u32,
    buffer: *mut u8,
    write: bool,
    align: usize,
    size: usize,
) -> WireResult<*mut u8> {
    let available = buffer_limit(flags, buffer, write)?;
    let pad = buffer.align_offset(align);
    if pad + size > available {
        return Err(INVALID_BOUND);
    }
    let at = buffer.wrapping_add(pad);
    check(at, size, write)?;
    Ok(at)
}

unsafe fn window(
    flags: *const u32,
    buffer: *mut u8,
    write: bool,
    size: usize,
) -> WireResult<*mut u8> {
    window_aligned(flags, buffer, write, 4, size)
}

unsafe fn marshal_bytes(
    flags: *const u32,
    context: u32,
    buffer: *mut u8,
    object: *mut c_void,
    iid: *const Guid,
) -> WireResult<*mut u8> {
    if object.is_null() {
        return Ok(buffer);
    }
    let Ok(iid) = iid_at(iid) else {
        return Ok(buffer);
    };
    // Wine returns the original buffer if CoMarshalInterface fails.
    let Ok((record, packet)) =
        Record::prepare(iid, object, context, null_mut(), 0, Marshaler::Automatic)
    else {
        return Ok(buffer);
    };
    let mut bytes = [0u8; MAX_RECORD_BYTES];
    let len = record.encode(&mut bytes);
    let at = window(flags, buffer, true, 8 + len)?;
    packet.publish().map_err(|hr| hr as u32)?;
    at.cast::<[u32; 2]>().write_unaligned([len as u32; 2]);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.add(8), len);
    Ok(at.add(8 + len))
}

unsafe fn unmarshal_bytes(
    flags: *const u32,
    buffer: *mut u8,
    out: *mut *mut c_void,
    iid: *const Guid,
) -> WireResult<*mut u8> {
    let at = window(flags, buffer, false, 8)?;
    let [len, duplicate] = at.cast::<[u32; 2]>().read_unaligned();
    if len != duplicate
        || !matches!(
            len as usize,
            OBJREF_BYTES | FTM_BYTES | MONIKER_BYTES | MAX_RECORD_BYTES
        )
    {
        return Err(BAD_STUB);
    }
    let len = len as usize;
    window(flags, buffer, false, 8 + len)?;
    validate(out, true).map_err(|hr| hr as u32)?;
    let previous = out.read_unaligned();
    if !previous.is_null() {
        method(previous, 2).map_err(|hr| hr as u32)?;
    }
    let iid = iid_at(iid).map_err(|hr| hr as u32)?;
    let object = Record::decode(std::slice::from_raw_parts(at.add(8), len))
        .and_then(|record| record.unmarshal(iid))
        .map_err(|hr| hr as u32)?;
    validate(out, true).map_err(|hr| hr as u32)?;
    if out.read_unaligned() != previous {
        return Err(BAD_STUB);
    }
    out.write_unaligned(object.into_raw());
    if !previous.is_null() {
        com_call_release(previous);
    }
    Ok(at.add(8 + len))
}

// Raise only at the real exported callout, after dropping all Rust owners.
macro_rules! checked {
    ($entry:ident, $fallback:expr, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(code) => {
                crate::unwind::raise_export_exception(
                    $entry as *const () as usize,
                    "combase.dll",
                    stringify!($entry),
                    code,
                    &[],
                );
                $fallback
            }
        }
    };
}

pub unsafe extern "win64" fn WdtpInterfacePointer_UserSize(
    _flags: *const u32,
    real_flags: u32,
    start: u32,
    object: *mut c_void,
    iid: *const Guid,
) -> u32 {
    let mut bytes = 0;
    if CoGetMarshalSizeMax(&mut bytes, iid, object, real_flags & 0xffff, null_mut(), 0) != S_OK {
        return start;
    }
    let size = start
        .checked_next_multiple_of(4)
        .and_then(|n| n.checked_add(8 + bytes))
        .ok_or(INVALID_BOUND);
    checked!(WdtpInterfacePointer_UserSize, start, size)
}

pub unsafe extern "win64" fn WdtpInterfacePointer_UserMarshal(
    flags: *const u32,
    real_flags: u32,
    buffer: *mut u8,
    object: *mut c_void,
    iid: *const Guid,
) -> *mut u8 {
    checked!(
        WdtpInterfacePointer_UserMarshal,
        buffer,
        marshal_bytes(flags, real_flags & 0xffff, buffer, object, iid)
    )
}

pub unsafe extern "win64" fn WdtpInterfacePointer_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    out: *mut *mut c_void,
    iid: *const Guid,
) -> *mut u8 {
    checked!(
        WdtpInterfacePointer_UserUnmarshal,
        buffer,
        unmarshal_bytes(flags, buffer, out, iid)
    )
}

// NDR64 conformant MInterfacePointer: 8-byte aligned u64 max_count followed by
// u32 ulCntData and the serialized OBJREF payload ([MS-RPCE] 2.2.5.3.4).
unsafe fn marshal_bytes64(
    flags: *const u32,
    context: u32,
    buffer: *mut u8,
    object: *mut c_void,
    iid: *const Guid,
) -> WireResult<*mut u8> {
    if object.is_null() {
        return Ok(buffer);
    }
    let Ok(iid) = iid_at(iid) else {
        return Ok(buffer);
    };
    let Ok((record, packet)) =
        Record::prepare(iid, object, context, null_mut(), 0, Marshaler::Automatic)
    else {
        return Ok(buffer);
    };
    let mut bytes = [0u8; MAX_RECORD_BYTES];
    let len = record.encode(&mut bytes);
    let at = window_aligned(flags, buffer, true, 8, 12 + len)?;
    packet.publish().map_err(|hr| hr as u32)?;
    at.cast::<u64>().write_unaligned(len as u64);
    at.add(8).cast::<u32>().write_unaligned(len as u32);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.add(12), len);
    Ok(at.add(12 + len))
}

unsafe fn unmarshal_bytes64(
    flags: *const u32,
    buffer: *mut u8,
    out: *mut *mut c_void,
    iid: *const Guid,
) -> WireResult<*mut u8> {
    let at = window_aligned(flags, buffer, false, 8, 12)?;
    let max_count = at.cast::<u64>().read_unaligned();
    let len = at.add(8).cast::<u32>().read_unaligned();
    if max_count != u64::from(len)
        || !matches!(
            len as usize,
            OBJREF_BYTES | FTM_BYTES | MONIKER_BYTES | MAX_RECORD_BYTES
        )
    {
        return Err(BAD_STUB);
    }
    let len = len as usize;
    window_aligned(flags, buffer, false, 8, 12 + len)?;
    validate(out, true).map_err(|hr| hr as u32)?;
    let previous = out.read_unaligned();
    if !previous.is_null() {
        method(previous, 2).map_err(|hr| hr as u32)?;
    }
    let iid = iid_at(iid).map_err(|hr| hr as u32)?;
    let object = Record::decode(std::slice::from_raw_parts(at.add(12), len))
        .and_then(|record| record.unmarshal(iid))
        .map_err(|hr| hr as u32)?;
    validate(out, true).map_err(|hr| hr as u32)?;
    if out.read_unaligned() != previous {
        return Err(BAD_STUB);
    }
    out.write_unaligned(object.into_raw());
    if !previous.is_null() {
        com_call_release(previous);
    }
    Ok(at.add(12 + len))
}

pub unsafe extern "win64" fn WdtpInterfacePointer_UserSize64(
    _flags: *const u32,
    real_flags: u32,
    start: u32,
    object: *mut c_void,
    iid: *const Guid,
) -> u32 {
    let mut bytes = 0;
    if CoGetMarshalSizeMax(&mut bytes, iid, object, real_flags & 0xffff, null_mut(), 0) != S_OK {
        return start;
    }
    let size = start
        .checked_next_multiple_of(8)
        .and_then(|n| n.checked_add(12 + bytes))
        .ok_or(INVALID_BOUND);
    checked!(WdtpInterfacePointer_UserSize64, start, size)
}

pub unsafe extern "win64" fn WdtpInterfacePointer_UserMarshal64(
    flags: *const u32,
    real_flags: u32,
    buffer: *mut u8,
    object: *mut c_void,
    iid: *const Guid,
) -> *mut u8 {
    checked!(
        WdtpInterfacePointer_UserMarshal64,
        buffer,
        marshal_bytes64(flags, real_flags & 0xffff, buffer, object, iid)
    )
}

pub unsafe extern "win64" fn WdtpInterfacePointer_UserUnmarshal64(
    flags: *const u32,
    buffer: *mut u8,
    out: *mut *mut c_void,
    iid: *const Guid,
) -> *mut u8 {
    checked!(
        WdtpInterfacePointer_UserUnmarshal64,
        buffer,
        unmarshal_bytes64(flags, buffer, out, iid)
    )
}

pub unsafe extern "win64" fn WdtpInterfacePointer_UserFree(object: *mut c_void) {
    if !object.is_null() {
        checked!(
            WdtpInterfacePointer_UserFree,
            (),
            method(object, 2)
                .map(|_| {
                    com_call_release(object);
                })
                .map_err(|hr| hr as u32)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, IID_IStream};
    use crate::misc::ole32::{
        memory_stream, CoCreateFreeThreadedMarshaler, CoInitializeEx, CoUninitialize,
        GetHGlobalFromStream,
    };

    macro_rules! bind {
        ($name:ident, $ty:ty) => {{
            let implementation: $ty = $name;
            let entry = crate::lookup("combase.dll", stringify!($name)).unwrap();
            assert_eq!(entry, implementation as *const ());
            assert_eq!(crate::lookup("ole32.dll", stringify!($name)), Some(entry));
            std::mem::transmute::<*const (), $ty>(entry)
        }};
    }

    const OTHER: Guid = guid("fc66e2a0-0707-4781-9c4b-77793214a5bd");

    struct TestObject {
        agile: bool,
        no_marshal: bool,
        disconnect: std::sync::atomic::AtomicUsize,
        redirect: std::sync::atomic::AtomicUsize,
        retire: std::sync::atomic::AtomicBool,
    }

    unsafe extern "win64" fn test_qi(
        this: *mut ComObj<TestObject>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let object = ComObj::inner(this);
        let iid = iid.read_unaligned();
        if object.retire.swap(false, Ordering::Relaxed) {
            CoUninitialize();
            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
        }
        if iid == IID_IUnknown {
            let destination = object.redirect.swap(0, Ordering::Relaxed);
            if destination != 0 {
                (destination as *mut u32).write_unaligned(2);
            }
            let victim = object.disconnect.swap(0, Ordering::Relaxed);
            if victim != 0 {
                CoDisconnectObject(victim as *mut c_void, 0);
            }
        }
        if iid == IID_IUnknown
            || iid == OTHER
            || (iid == IID_IAgileObject && object.agile)
            || (iid == IID_INoMarshal && object.no_marshal)
        {
            ComObj::add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            out.write_unaligned(null_mut());
            E_NOINTERFACE
        }
    }

    fn test_object(agile: bool, no_marshal: bool) -> *mut c_void {
        static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
        let table = register_vtable_once(&VTABLE, || {
            [
                test_qi as *const () as usize,
                com_add_ref::<TestObject> as *const () as usize,
                com_release::<TestObject> as *const () as usize,
            ]
        });
        ComObj::new(
            table,
            TestObject {
                agile,
                no_marshal,
                disconnect: Default::default(),
                redirect: Default::default(),
                retire: Default::default(),
            },
        )
        .cast()
    }

    unsafe fn refs(object: *mut c_void) -> u32 {
        ComObj::<TestObject>::ref_count(object.cast())
    }

    #[test]
    fn callback_watch_rejects_slot_table_and_allocation_replacement() {
        unsafe {
            let obj = test_object(false, false);
            let original = obj.cast::<*const usize>().read_unaligned();
            let mut table = [original.add(1).read_unaligned(), original.add(2).read_unaligned()];
            let view = crate::heap::ProcessView::new(9).unwrap();
            let cell = view.as_ptr().cast::<u8>().add(1).cast::<*const usize>();
            cell.write_unaligned(table.as_ptr());
            let watch = MethodWatch::capture(cell.cast(), [0, 1]).unwrap();
            assert_eq!(watch.target(0), Ok(table[0]));
            table.swap(0, 1);
            assert_eq!(watch.target(0), Err(E_POINTER));
            table.swap(0, 1);
            cell.write_unaligned(original.add(1));
            assert_eq!(watch.target(1), Err(E_POINTER));
            cell.write_unaligned(table.as_ptr());
            assert_eq!(watch.target(1), Ok(table[1]));
            drop(view);
            assert_eq!(watch.target(1), Err(E_POINTER));
            com_call_release(obj);
        }
    }

    fn apartment(model: u32, test: impl FnOnce() + Send + 'static) {
        std::thread::spawn(move || unsafe {
            assert_eq!(CoInitializeEx(null_mut(), model), S_OK);
            test();
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    unsafe fn rewind(stream: *mut c_void) {
        assert_eq!(com_call_slot(stream, 5, 0, 0, 0), S_OK);
    }


    #[test]
    fn aggregated_standard_marshaler_delegates_outer_identity_and_groups_packets() {
        apartment(2, || unsafe {
            let source = test_object(false, false);
            let other = test_object(false, false);
            let mut inner = source;
            assert_eq!(CoGetStdMarshalEx(source, 3, &mut inner), E_INVALIDARG);
            assert!(inner.is_null());
            assert_eq!(CoGetStdMarshalEx(source, 2, &mut inner), E_INVALIDARG);
            assert_eq!(CoGetStdMarshalEx(source, 1, &mut inner), S_OK);
            assert_eq!(refs(source), 1);
            let mut marshal = null_mut();
            assert_eq!(com_call_qi(inner, &IID_IMarshal, &mut marshal), S_OK);
            assert_eq!(refs(source), 2);
            let mut identity = null_mut();
            assert_eq!(com_call_qi(marshal, &IID_IUnknown, &mut identity), S_OK);
            assert_eq!(identity, source);
            assert_eq!(com_call_release(identity), 2);
            let stream = memory_stream(&[]);
            let write: unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                *const Guid,
                *mut c_void,
                u32,
                *mut c_void,
                u32,
            ) -> HRESULT = std::mem::transmute(method(marshal, 5).unwrap());
            assert_eq!(
                write(marshal, stream, &OTHER, other, 3, null_mut(), 0),
                E_INVALIDARG
            );
            assert_eq!(
                write(marshal, stream, &OTHER, source, 3, null_mut(), 0),
                S_OK
            );
            rewind(stream);
            assert_eq!(
                com_call_slot(
                    marshal,
                    6,
                    stream as u64,
                    std::ptr::from_ref(&OTHER) as u64,
                    std::ptr::addr_of_mut!(identity) as u64
                ),
                S_OK
            );
            assert_eq!(identity, source);
            assert_eq!(com_call_release(identity), 2);
            rewind(stream);
            assert_eq!(
                write(marshal, stream, &OTHER, source, 3, null_mut(), 0),
                S_OK
            );
            assert_eq!(refs(source), 3);
            assert_eq!(com_call_slot(marshal, 8, 0, 0, 0), S_OK);
            assert_eq!(refs(source), 2);
            com_call_release(stream);
            assert_eq!(com_call_release(marshal), 1);
            assert_eq!(com_call_release(inner), 0);
            assert_eq!(com_call_release(source), 0);
            assert_eq!(com_call_release(other), 0);
        });
    }

    #[test]
    fn standard_objref_fields_and_consumption_match_win64() {
        apartment(2, || unsafe {
            type Size = unsafe extern "win64" fn(
                *mut u32,
                *const Guid,
                *mut c_void,
                u32,
                *mut c_void,
                u32,
            ) -> HRESULT;
            type MarshalFn = unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut c_void,
                u32,
                *mut c_void,
                u32,
            ) -> HRESULT;
            type UnmarshalFn =
                unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT;
            let size = bind!(CoGetMarshalSizeMax, Size);
            let send = bind!(CoMarshalInterface, MarshalFn);
            let get = bind!(CoUnmarshalInterface, UnmarshalFn);
            let release = bind!(
                CoReleaseMarshalData,
                unsafe extern "win64" fn(*mut c_void) -> HRESULT
            );

            let object = test_object(false, false);
            let stream = memory_stream(&[]);
            assert!(!stream.is_null());
            let mut unaligned = [0xcc; 32];
            let n = unaligned.as_mut_ptr().add(1).cast::<u32>();
            let iid = unaligned.as_mut_ptr().add(6).cast::<Guid>();
            let out = unaligned.as_mut_ptr().add(23).cast::<*mut c_void>();
            iid.write_unaligned(IID_IUnknown);
            assert_eq!(size(n, iid, object, 3, null_mut(), 0), S_OK);
            assert_eq!(n.read_unaligned(), 68);
            assert_eq!(refs(object), 1);
            assert_eq!(send(stream, iid, object, 3, null_mut(), 0), S_OK);
            assert_eq!(refs(object), 2);
            rewind(stream);
            let wire = ObjRef::read(stream).unwrap();
            assert_eq!(wire.signature, 0x574f454d);
            assert_eq!(wire.kind, 1);
            assert_eq!(wire.iid, IID_IUnknown);
            assert_eq!((wire.flags, wire.public_refs), (0, 5));
            assert_ne!(wire.oxid, [0; 8]);
            assert_ne!(wire.oid, [0; 8]);
            assert_ne!(wire.ipid, Guid::ZERO);
            assert_eq!(wire.bindings, [0, 0]);
            assert_eq!(ObjRef::read(stream).err(), Some(STG_E_READFAULT));
            for forged in [
                ObjRef {
                    signature: 0,
                    ..wire
                },
                ObjRef { kind: 4, ..wire },
                ObjRef { iid: OTHER, ..wire },
                ObjRef {
                    flags: SORF_NOPING,
                    ..wire
                },
                ObjRef {
                    public_refs: 0,
                    ..wire
                },
                ObjRef {
                    oxid: [0; 8],
                    ..wire
                },
                ObjRef {
                    oid: [0; 8],
                    ..wire
                },
                ObjRef {
                    ipid: Guid::ZERO,
                    ..wire
                },
                ObjRef {
                    bindings: [1, 0],
                    ..wire
                },
            ] {
                assert!(forged.take(false).is_err());
                assert!(forged.take(true).is_err());
                assert_eq!(refs(object), 2);
            }
            rewind(stream);
            assert_eq!(get(stream, &OTHER, out), S_OK);
            assert_eq!(out.read_unaligned(), object);
            assert_eq!(com_call_release(object), 1);
            rewind(stream);
            assert_eq!(get(stream, iid, out), CO_E_OBJNOTCONNECTED);
            assert!(out.read_unaligned().is_null());
            rewind(stream);
            assert_eq!(release(stream), RPC_E_INVALID_OBJREF);
            assert_eq!(
                (unaligned[0], unaligned[5], unaligned[22], unaligned[31]),
                (0xcc, 0xcc, 0xcc, 0xcc)
            );
            assert_eq!(com_call_release(stream), 0);
            assert_eq!(com_call_release(object), 0);
        });
    }

    #[test]
    fn strong_table_disconnect_and_apartment_teardown_release_owners() {
        std::thread::spawn(|| unsafe {
            let disconnect = bind!(
                CoDisconnectObject,
                unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT
            );
            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            let object = test_object(false, false);
            let stream = memory_stream(&[]);
            let mut out = null_mut();
            assert_eq!(
                CoMarshalInterface(stream, &OTHER, object, 4, null_mut(), 5),
                S_OK
            );
            rewind(stream);
            let wire = ObjRef::read(stream).unwrap();
            assert_eq!((wire.flags, wire.public_refs), (0x1000, 0));
            for _ in 0..2 {
                rewind(stream);
                assert_eq!(CoUnmarshalInterface(stream, &Guid::ZERO, &mut out), S_OK);
                assert_eq!(out, object);
                assert_eq!(com_call_release(out), 2);
            }
            rewind(stream);
            assert_eq!(CoReleaseMarshalData(stream), S_OK);
            assert_eq!(refs(object), 1);
            assert!(wire.take(false).is_err());

            rewind(stream);
            for flags in [0, 1] {
                assert_eq!(
                    CoMarshalInterface(stream, &OTHER, object, 3, null_mut(), flags),
                    S_OK
                );
            }
            assert_eq!(refs(object), 3);
            assert_eq!(disconnect(object, 1), E_INVALIDARG);
            assert_eq!(disconnect(object, 0), S_OK);
            assert_eq!(refs(object), 1);
            rewind(stream);
            for _ in 0..2 {
                assert_eq!(
                    CoUnmarshalInterface(stream, &OTHER, &mut out),
                    CO_E_OBJNOTCONNECTED
                );
            }

            rewind(stream);
            assert_eq!(
                CoMarshalInterface(stream, &OTHER, object, 3, null_mut(), 1),
                S_OK
            );
            assert_eq!(refs(object), 2);
            CoUninitialize();
            assert_eq!(refs(object), 1);
            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            rewind(stream);
            assert_eq!(
                CoUnmarshalInterface(stream, &OTHER, &mut out),
                CO_E_OBJNOTCONNECTED
            );
            assert_eq!(com_call_release(stream), 0);
            assert_eq!(com_call_release(object), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn helper_stream_allows_mta_and_agility_but_never_bypasses_sta() {
        type SendFn =
            unsafe extern "win64" fn(*const Guid, *mut c_void, *mut *mut c_void) -> HRESULT;
        type GetFn =
            unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT;
        for (source, target, agile, allowed) in [
            (2, 2, false, false),
            (0, 0, false, true),
            (2, 0, true, true),
            (0, 2, false, false),
        ] {
            apartment(source, move || unsafe {
                let send = bind!(CoMarshalInterThreadInterfaceInStream, SendFn);
                let get = bind!(CoGetInterfaceAndReleaseStream, GetFn);
                let object = test_object(agile, false);
                let mut stream = null_mut();
                assert_eq!(send(&OTHER, object, &mut stream), S_OK);
                assert_eq!(refs(object), 2);
                let expected = object as usize;
                let handle = stream as usize;
                if !allowed {
                    com_call_add_ref(stream);
                }
                apartment(target, move || {
                    let mut out = null_mut();
                    let hr = get(handle as *mut c_void, &Guid::ZERO, &mut out);
                    if allowed {
                        assert_eq!(hr, S_OK);
                        assert_eq!(out as usize, expected);
                        assert_eq!(com_call_release(out), 1);
                    } else {
                        assert_eq!(hr, RPC_E_WRONG_THREAD);
                        assert!(out.is_null());
                    }
                });
                if !allowed {
                    rewind(stream);
                    assert_eq!(CoReleaseMarshalData(stream), S_OK);
                    assert_eq!(com_call_release(stream), 0);
                }
                let mut hglobal = null_mut();
                assert_eq!(GetHGlobalFromStream(stream, &mut hglobal), E_INVALIDARG);
                assert_eq!(com_call_release(object), 0);
            });
        }
    }

    const IID_MONIKER: Guid = guid("0000000f-0000-0000-c000-000000000046");

    #[test]
    fn custom_monikers_bind_the_outer_class_and_iid_to_one_live_target() {
        apartment(2, || unsafe {
            for class in [CLSID_OBJREF_MONIKER, CLSID_POINTER_MONIKER] {
                let target = test_object(false, false);
                let identity = query(target, &IID_IUnknown).unwrap();
                let source = if class == CLSID_OBJREF_MONIKER {
                    moniker::objref_from_target(identity)
                } else {
                    moniker::pointer_from_target(identity)
                };
                let mut size = 0;
                assert_eq!(
                    CoGetMarshalSizeMax(&mut size, &IID_MONIKER, source.as_ptr(), 3, null_mut(), 0),
                    S_OK
                );
                assert_eq!(size, 156);
                let stream = memory_stream(&[]);
                assert_eq!(
                    CoMarshalInterface(stream, &IID_MONIKER, source.as_ptr(), 3, null_mut(), 0),
                    S_OK
                );
                drop(source);
                assert_eq!(refs(target), 2);
                rewind(stream);
                let record = Record::read(stream).unwrap();
                let header = record.header.unwrap();
                assert_eq!(
                    (header.class, header.iid, header.kind, header.size),
                    (class, IID_MONIKER, 4, 68)
                );
                let Body::Standard(wire) = record.body else {
                    panic!("expected standard IUnknown");
                };
                assert_eq!(wire.iid, IID_IUnknown);
                assert_eq!(wire.take(false).err(), Some(RPC_E_INVALID_OBJREF));
                let mut bytes = [0u8; MAX_RECORD_BYTES];
                assert_eq!(record.encode(&mut bytes), 116);
                for offset in [0, 4, 8, 24, 40, 44, 48, 56, 96] {
                    let mut edited = bytes;
                    edited[offset] ^= 1;
                    assert!(Record::decode(&edited[..MONIKER_BYTES])
                        .and_then(|r| r.take(true))
                        .is_err());
                }
                let other = if class == CLSID_OBJREF_MONIKER {
                    CLSID_POINTER_MONIKER
                } else {
                    CLSID_OBJREF_MONIKER
                };
                let forged = Record {
                    header: Some(CustomHeader {
                        class: other,
                        ..header
                    }),
                    ..record
                };
                assert_eq!(forged.take(false).err(), Some(RPC_E_INVALID_OBJREF));
                rewind(stream);
                let mut output = null_mut();
                assert_eq!(CoUnmarshalInterface(stream, &Guid::ZERO, &mut output), S_OK);
                let (got, target_pointer) = moniker_target(output).unwrap();
                assert_eq!(got, class);
                assert_eq!(target_pointer.unwrap().as_ptr(), target);
                assert_eq!(refs(target), 2);
                assert_eq!(com_call_release(output), 0);
                assert_eq!(refs(target), 1);
                rewind(stream);
                assert_eq!(
                    CoUnmarshalInterface(stream, &IID_MONIKER, &mut output),
                    CO_E_OBJNOTCONNECTED
                );
                assert!(output.is_null());
                assert_eq!(com_call_release(stream), 0);
                assert_eq!(com_call_release(target), 0);
            }
        });
    }

    #[test]
    fn table_moniker_release_and_wdtp_require_the_complete_envelope() {
        apartment(2, || unsafe {
            let target = test_object(false, false);
            let source = moniker::pointer_from_target(query(target, &IID_IUnknown).unwrap());
            let stream = memory_stream(&[]);
            assert_eq!(
                CoMarshalInterface(
                    stream,
                    &IID_MONIKER,
                    source.as_ptr(),
                    3,
                    null_mut(),
                    MSHLFLAGS_TABLESTRONG
                ),
                S_OK
            );
            for _ in 0..2 {
                rewind(stream);
                let mut result = null_mut();
                assert_eq!(
                    CoUnmarshalInterface(stream, &IID_IUnknown, &mut result),
                    S_OK
                );
                assert_ne!(result, source.as_ptr());
                assert_eq!(
                    moniker::pointer_target(result).flatten().unwrap().as_ptr(),
                    target
                );
                assert_eq!(com_call_release(result), 0);
                assert_eq!(refs(target), 3);
            }
            rewind(stream);
            assert_eq!(CoReleaseMarshalData(stream), S_OK);
            assert_eq!(refs(target), 2);
            rewind(stream);
            assert_eq!(CoReleaseMarshalData(stream), RPC_E_INVALID_OBJREF);
            let nested =
                moniker::objref_from_target(query(source.as_ptr(), &IID_IUnknown).unwrap());
            assert_eq!(
                CoMarshalInterface(stream, &IID_MONIKER, nested.as_ptr(), 3, null_mut(), 0),
                CO_E_NOT_SUPPORTED
            );
            drop(nested);
            assert_eq!(com_call_release(stream), 0);

            let mut transfer = null_mut();
            assert_eq!(
                CoMarshalInterThreadInterfaceInStream(&IID_MONIKER, source.as_ptr(), &mut transfer),
                S_OK
            );
            let mut result = null_mut();
            assert_eq!(
                CoGetInterfaceAndReleaseStream(transfer, &IID_MONIKER, &mut result),
                S_OK
            );
            assert_eq!(
                moniker::pointer_target(result).flatten().unwrap().as_ptr(),
                target
            );
            assert_eq!(com_call_release(result), 0);

            let cb = [3u32; 8];
            let flags = cb.as_ptr();
            let mut words = [0xcccc_ccccu32; 33];
            let buffer = words.as_mut_ptr().cast::<u8>();
            assert_eq!(
                WdtpInterfacePointer_UserSize(flags, 3, 1, source.as_ptr(), &IID_MONIKER),
                168
            );
            assert_eq!(
                marshal_bytes(flags, 3, buffer.add(1), source.as_ptr(), &IID_MONIKER),
                Ok(buffer.add(128))
            );
            assert_eq!(&words[..3], &[0xcccc_cccc, 116, 116]);
            assert_eq!(words[32], 0xcccc_cccc);
            result = null_mut();
            buffer.add(8).cast::<u32>().write_unaligned(68);
            assert_eq!(
                unmarshal_bytes(flags, buffer.add(1), &mut result, &IID_MONIKER),
                Err(BAD_STUB)
            );
            assert!(result.is_null());
            buffer.add(8).cast::<u32>().write_unaligned(116);
            assert_eq!(
                unmarshal_bytes(flags, buffer.add(1), &mut result, &IID_MONIKER),
                Ok(buffer.add(128))
            );
            assert_eq!(
                moniker::pointer_target(result).flatten().unwrap().as_ptr(),
                target
            );
            assert_eq!(com_call_release(result), 0);
            drop(source);
            assert_eq!(com_call_release(target), 0);
        });
    }

    #[test]
    fn display_names_require_a_live_exact_one_shot_display_packet() {
        apartment(2, || unsafe {
            let object = test_object(false, false);
            let bytes = marshal_display_target(object).unwrap();
            assert_eq!(bytes.len(), 68);
            assert_eq!(&bytes[..4], b"MEOW");
            assert_eq!(&bytes[8..24], &IID_IUnknown.to_bytes());
            assert_eq!(refs(object), 2);
            let packet = bytes.as_ptr().cast::<ObjRef>().read_unaligned();
            assert_eq!(packet.take(false).err(), Some(RPC_E_INVALID_OBJREF));
            assert_eq!(packet.take(true).err(), Some(RPC_E_INVALID_OBJREF));
            let mut wrapped = [0u8; WDTP_BYTES];
            wrapped
                .as_mut_ptr()
                .cast::<[u32; 2]>()
                .write_unaligned([68, 68]);
            wrapped[8..].copy_from_slice(&bytes);
            assert_eq!(
                Incoming::default()
                    .receive(&3, wrapped.as_ptr(), IID_IUnknown)
                    .err(),
                Some(RPC_E_INVALID_OBJREF as u32)
            );
            assert_eq!(
                unmarshal_display_target(&bytes[..67]).err(),
                Some(RPC_E_INVALID_OBJREF)
            );
            for offset in [0, 4, 8, 24, 28, 32, 40, 64] {
                let mut bad = bytes;
                bad[offset] ^= 1;
                assert_eq!(
                    unmarshal_display_target(&bad).err(),
                    Some(RPC_E_INVALID_OBJREF)
                );
                assert_eq!(release_display_target(&bad), Err(RPC_E_INVALID_OBJREF));
            }
            assert_eq!(refs(object), 2);
            let value = unmarshal_display_target(&bytes).unwrap();
            assert_eq!(value.as_ptr(), object);
            assert_eq!(refs(object), 2);
            assert_eq!(
                unmarshal_display_target(&bytes).err(),
                Some(CO_E_OBJNOTCONNECTED)
            );
            drop(value);
            let abandoned = marshal_display_target(object).unwrap();
            release_display_target(&abandoned).unwrap();
            assert_eq!(
                release_display_target(&abandoned),
                Err(RPC_E_INVALID_OBJREF)
            );
            assert_eq!(refs(object), 1);
            for flags in [0, MSHLFLAGS_TABLESTRONG] {
                let normal = Pending::new(
                    IID_IUnknown,
                    object,
                    MSHCTX_INPROC,
                    null_mut(),
                    flags,
                    Marshaler::Automatic,
                )
                .unwrap();
                let wire = normal.wire;
                normal.publish().unwrap();
                let encoded = std::ptr::from_ref(&wire)
                    .cast::<[u8; OBJREF_BYTES]>()
                    .read_unaligned();
                assert_eq!(
                    unmarshal_display_target(&encoded).err(),
                    Some(RPC_E_INVALID_OBJREF)
                );
                assert_eq!(release_display_target(&encoded), Err(RPC_E_INVALID_OBJREF));
                drop(wire.take(true).unwrap());
            }
            assert_eq!(com_call_release(object), 0);
        });
    }

    #[test]
    fn apartment_retirement_during_query_cannot_publish_or_return_a_strong_packet() {
        apartment(2, || unsafe {
            let object = test_object(false, false);
            let stream = memory_stream(&[]);
            let retire = &ComObj::<TestObject>::inner(object.cast()).retire;
            let send = || {
                CoMarshalInterface(
                    stream,
                    &IID_IUnknown,
                    object,
                    MSHCTX_INPROC,
                    null_mut(),
                    MSHLFLAGS_TABLESTRONG,
                )
            };
            let first = current_apartment_id().unwrap();
            // The first QI probes INoMarshal and returns E_NOINTERFACE.
            // A new STA on this thread cannot inherit that partial call.
            retire.store(true, Ordering::Relaxed);
            assert_eq!(send(), CO_E_OBJNOTCONNECTED);
            let next = current_apartment_id().unwrap();
            assert_ne!(first, next);
            assert_eq!(refs(object), 1);
            rewind(stream);
            assert_eq!(ObjRef::read(stream).err(), Some(STG_E_READFAULT));
            assert_eq!(send(), S_OK);
            assert_eq!(refs(object), 2);
            rewind(stream);
            // A successful receiving QI retires the apartment while an
            // Arc snapshot still owns the table's IUnknown reference.
            retire.store(true, Ordering::Relaxed);
            let mut out = object;
            assert_eq!(
                CoUnmarshalInterface(stream, &IID_IUnknown, &mut out),
                CO_E_OBJNOTCONNECTED
            );
            assert!(out.is_null());
            assert_ne!(current_apartment_id(), Some(next));
            assert_eq!(refs(object), 1);
            rewind(stream);
            assert_eq!(CoReleaseMarshalData(stream), RPC_E_INVALID_OBJREF);
            assert_eq!(com_call_release(object), 0);
            assert_eq!(com_call_release(stream), 0);
        });
    }

    #[test]
    fn interface_callbacks_cannot_redirect_a_local_transfer_to_another_context() {
        apartment(2, || unsafe {
            let object = test_object(false, false);
            let redirect = &ComObj::<TestObject>::inner(object.cast()).redirect;
            let mut flags = MSHCTX_INPROC;
            let at = std::ptr::addr_of_mut!(flags);
            let mut wire = [0u8; WDTP_BYTES];
            let send = |wire: &mut [u8; WDTP_BYTES]| {
                let mut outgoing = Outgoing::default();
                outgoing.queue(object, IID_IUnknown, wire.as_mut_ptr())?;
                outgoing.prepare(at)?;
                outgoing.publish()
            };
            redirect.store(at as usize, Ordering::Relaxed);
            assert_eq!(send(&mut wire), Err(CANNOT_SUPPORT));
            assert_eq!((at.read_unaligned(), refs(object)), (2, 1));
            at.write_unaligned(MSHCTX_INPROC);
            send(&mut wire).unwrap();
            assert_eq!(refs(object), 2);
            let receive = || {
                let mut incoming = Incoming::default();
                let result = incoming.receive(at, wire.as_ptr(), IID_IUnknown)?;
                incoming.validate()?;
                incoming.commit();
                Ok(result)
            };
            redirect.store(at as usize, Ordering::Relaxed);
            assert_eq!(receive().err(), Some(CANNOT_SUPPORT));
            assert_eq!((at.read_unaligned(), refs(object)), (2, 2));
            at.write_unaligned(MSHCTX_INPROC);
            drop(receive().unwrap());
            assert_eq!(com_call_release(object), 0);
        });
    }

    #[test]
    fn custom_marshaler_class_is_never_activated_implicitly() {
        unsafe extern "win64" fn qi(
            this: *mut ComObj<()>,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if matches!(iid.read_unaligned(), IID_IUnknown | IID_IMarshal) {
                ComObj::add_ref(this);
                out.write_unaligned(this.cast());
                S_OK
            } else {
                out.write_unaligned(null_mut());
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn class(
            this: *mut ComObj<()>,
            iid: *const Guid,
            source: *mut c_void,
            context: u32,
            data: *mut c_void,
            flags: u32,
            class: *mut Guid,
        ) -> HRESULT {
            if source != this.cast()
                || iid.read_unaligned() != IID_IUnknown
                || context != MSHCTX_INPROC
                || !data.is_null()
                || flags != 0
            {
                return E_INVALIDARG;
            }
            class.write_unaligned(OTHER);
            S_OK
        }
        apartment(2, || unsafe {
            static VTABLE: OnceLock<[usize; 4]> = OnceLock::new();
            let vt = register_vtable_once(&VTABLE, || {
                [
                    qi as *const () as usize,
                    com_add_ref::<()> as *const () as usize,
                    com_release::<()> as *const () as usize,
                    class as *const () as usize,
                ]
            });
            let object = ComObj::new(vt, ()).cast();
            let stream = memory_stream(&[]);
            let mut bytes = 55u32;
            assert_eq!(
                CoGetMarshalSizeMax(
                    &mut bytes,
                    &IID_IUnknown,
                    object,
                    MSHCTX_INPROC,
                    null_mut(),
                    0
                ),
                CO_E_NOT_SUPPORTED
            );
            assert_eq!(bytes, 55);
            assert_eq!(
                CoMarshalInterface(stream, &IID_IUnknown, object, MSHCTX_INPROC, null_mut(), 0),
                CO_E_NOT_SUPPORTED
            );
            rewind(stream);
            assert_eq!(ObjRef::read(stream).err(), Some(STG_E_READFAULT));
            assert_eq!(com_call_release(object), 0);
            assert_eq!(com_call_release(stream), 0);
        });
    }

    #[test]
    fn reentrant_disconnect_cancels_the_entire_interface_batch() {
        apartment(2, || unsafe {
            let first = test_object(false, false);
            let second = test_object(false, false);
            let reenter = &ComObj::<TestObject>::inner(second.cast()).disconnect;
            let mut wire = [[0u8; WDTP_BYTES]; 2];
            let flags = MSHCTX_INPROC;
            let send = |wire: &mut [[u8; WDTP_BYTES]; 2]| {
                let mut outgoing = Outgoing::default();
                outgoing.queue(first, IID_IUnknown, wire[0].as_mut_ptr())?;
                outgoing.queue(second, IID_IUnknown, wire[1].as_mut_ptr())?;
                outgoing.prepare(&flags)?;
                outgoing.publish()
            };
            // The second QI revokes the first pending entry. Neither
            // record may be published, and neither may keep a reference.
            reenter.store(first as usize, Ordering::Relaxed);
            assert_eq!(send(&mut wire), Err(CO_E_OBJNOTCONNECTED as u32));
            assert_eq!((refs(first), refs(second)), (1, 1));
            send(&mut wire).unwrap();
            assert_eq!((refs(first), refs(second)), (2, 2));
            {
                let mut incoming = Incoming::default();
                let a = incoming
                    .receive(&flags, wire[0].as_ptr(), IID_IUnknown)
                    .unwrap();
                assert_eq!(a.as_ptr(), first);
                reenter.store(first as usize, Ordering::Relaxed);
                let b = incoming
                    .receive(&flags, wire[1].as_ptr(), IID_IUnknown)
                    .unwrap();
                assert_eq!(b.as_ptr(), second);
                assert_eq!(incoming.validate(), Err(CO_E_OBJNOTCONNECTED as u32));
            }
            // Rollback cannot restore the disconnected entry. The second
            // entry remains valid and can still be consumed exactly once.
            assert_eq!((refs(first), refs(second)), (1, 2));
            let mut retry = Incoming::default();
            assert!(retry
                .receive(&flags, wire[0].as_ptr(), IID_IUnknown)
                .is_err());
            let b = retry
                .receive(&flags, wire[1].as_ptr(), IID_IUnknown)
                .unwrap();
            retry.validate().unwrap();
            retry.commit();
            drop(b);
            assert_eq!(com_call_release(first), 0);
            assert_eq!(com_call_release(second), 0);
        });
    }

    #[test]
    fn direct_ftm_without_explicit_initialization_uses_checked_28_byte_records() {
        std::thread::spawn(|| unsafe {
            let object = test_object(false, false);
            let stream = memory_stream(&[]);
            let iid = std::ptr::from_ref(&IID_IUnknown).cast::<u8>();
            let mut data = [0xccu8; 24];
            let class = data.as_mut_ptr().add(1);
            let size = data.as_mut_ptr().add(18).cast::<u32>();
            assert_eq!(ftm_class(3, null_mut(), 0, class), S_OK);
            assert_eq!(
                class.cast::<Guid>().read_unaligned(),
                CLSID_INPROC_FREE_MARSHALER
            );
            assert_eq!(ftm_class(0, null_mut(), 0, class), S_OK);
            assert_eq!(class.cast::<Guid>().read_unaligned(), CLSID_STD_MARSHAL);
            assert_eq!(ftm_size(4, null_mut(), 0, size), S_OK);
            assert_eq!(size.read_unaligned(), 28);
            assert_eq!(ftm_size(2, null_mut(), 0, size), CO_E_NOT_SUPPORTED);
            assert_eq!(ftm_size(3, null_mut(), 2, size), CO_E_NOT_SUPPORTED);
            assert_eq!((data[0], data[17], data[22]), (0xcc, 0xcc, 0xcc));
            let mut result = null_mut();
            assert_eq!(ftm_marshal(stream, iid, object, 3, null_mut(), 0), S_OK);
            assert_eq!(refs(object), 2);
            rewind(stream);
            let wire = FreeThreadedData::read(stream).unwrap();
            assert_eq!(wire.flags, 0);
            assert_ne!(wire.object, (object as usize).to_le_bytes());
            assert_ne!(wire.token, Guid::ZERO);
            for bad in [
                FreeThreadedData { flags: 1, ..wire },
                FreeThreadedData {
                    object: (object as usize).to_le_bytes(),
                    ..wire
                },
                FreeThreadedData {
                    token: Guid::ZERO,
                    ..wire
                },
            ] {
                assert!(bad.take(false).is_err());
                assert!(bad.take(true).is_err());
                assert_eq!(refs(object), 2);
            }
            rewind(stream);
            assert_eq!(ftm_unmarshal(stream, iid, &mut result), S_OK);
            assert_eq!(result, object);
            assert_eq!(com_call_release(result), 1);
            rewind(stream);
            assert_eq!(
                ftm_unmarshal(stream, iid, &mut result),
                CO_E_OBJNOTCONNECTED
            );
            assert!(result.is_null());
            rewind(stream);
            assert_eq!(ftm_marshal(stream, iid, object, 4, null_mut(), 5), S_OK);
            for _ in 0..2 {
                rewind(stream);
                assert_eq!(ftm_unmarshal(stream, iid, &mut result), S_OK);
                assert_eq!(result, object);
                assert_eq!(com_call_release(result), 2);
            }
            rewind(stream);
            assert_eq!(ftm_release(stream), S_OK);
            rewind(stream);
            assert_eq!(ftm_release(stream), RPC_E_INVALID_OBJREF);
            assert_eq!(refs(object), 1);
            rewind(stream);
            assert_eq!(ftm_marshal(stream, iid, object, 3, null_mut(), 0), S_OK);
            if matches!(Owner::current(), Owner::Thread(_)) {
                uninitialize_thread();
                rewind(stream);
                assert_eq!(
                    ftm_unmarshal(stream, iid, &mut result),
                    CO_E_OBJNOTCONNECTED
                );
            } else {
                // Other tests may hold an implicit MTA.
                rewind(stream);
                assert_eq!(ftm_release(stream), S_OK);
            }
            assert_eq!(com_call_release(object), 0);
            assert_eq!(com_call_release(stream), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn direct_ftm_isolates_codecs_and_requires_agility_between_apartments() {
        apartment(2, || unsafe {
            let owner = Owner::current();
            for agile in [false, true] {
                let object = test_object(agile, false);
                let stream = memory_stream(&[]);
                let iid = std::ptr::from_ref(&OTHER).cast::<u8>();
                assert_eq!(ftm_marshal(stream, iid, object, 3, null_mut(), 0), S_OK);
                rewind(stream);
                let wire = FreeThreadedData::read(stream).unwrap();
                let record = packets().by_ipid[&wire.token].wire;
                assert!(record.take(false).is_err());
                let standard =
                    Pending::new(OTHER, object, 3, null_mut(), 0, Marshaler::Automatic).unwrap();
                assert_eq!(standard.wire.oid, wire.object);
                assert_ne!(standard.wire.ipid, wire.token);
                let other = standard.wire;
                standard.publish().unwrap();
                assert!(FreeThreadedData::from_record(other).take(true).is_err());
                assert_eq!(packets().objects[&(owner, object as usize)].packets, 2);
                drop(other.take(true).unwrap());
                assert_eq!(refs(object), 2);
                rewind(stream);
                let source = stream as usize;
                let expected = object as usize;
                apartment(2, move || {
                    let mut out = null_mut();
                    let result = ftm_unmarshal(
                        source as *mut c_void,
                        std::ptr::from_ref(&OTHER).cast(),
                        &mut out,
                    );
                    if agile {
                        assert_eq!(result, S_OK);
                        assert_eq!(out as usize, expected);
                        com_call_release(out);
                    } else {
                        assert_eq!(result, RPC_E_WRONG_THREAD);
                        assert!(out.is_null());
                    }
                });
                if !agile {
                    rewind(stream);
                    assert_eq!(ftm_release(stream), S_OK);
                }
                assert!(!packets().objects.contains_key(&(owner, object as usize)));
                assert_eq!(com_call_release(object), 0);
                assert_eq!(com_call_release(stream), 0);
            }
            let short = memory_stream(&[0; 27]);
            let mut out = short;
            assert_eq!(
                ftm_unmarshal(short, std::ptr::from_ref(&OTHER).cast(), &mut out),
                STG_E_READFAULT
            );
            assert!(out.is_null());
            assert_eq!(com_call_release(short), 0);
        });
    }

    #[test]
    fn automatic_ftm_failure_at_each_write_releases_the_requested_interface() {
        unsafe extern "win64" fn write(
            this: *mut usize,
            _: *const u8,
            count: u32,
            written: *mut u32,
        ) -> HRESULT {
            let index = this.add(1).read_unaligned();
            this.add(1).write_unaligned(index + 1);
            let fail = this.add(2).read_unaligned();
            // Header, flags, OID and IPID are four independent stream writes.
            let lengths = [48, 4, 8, 16];
            if lengths.get(index).copied() != Some(count) {
                return E_FAIL;
            }
            written.write_unaligned(if index == fail { count - 1 } else { count });
            S_OK
        }
        apartment(2, || unsafe {
            let mut object = null_mut();
            assert_eq!(CoCreateFreeThreadedMarshaler(null_mut(), &mut object), S_OK);
            static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
            let vt = register_vtable_once(&TABLE, || [0, 0, 0, 0, write as *const () as usize]);
            for fail in 0..4 {
                let mut sink = [vt as usize, 0, fail];
                assert_eq!(
                    CoMarshalInterface(
                        sink.as_mut_ptr().cast(),
                        &IID_IMarshal,
                        object,
                        MSHCTX_INPROC,
                        null_mut(),
                        0
                    ),
                    STG_E_MEDIUMFULL
                );
                assert_eq!(sink[1], fail + 1);
                assert_eq!(com_call_add_ref(object), 2);
                assert_eq!(com_call_release(object), 1);
            }
            assert_eq!(com_call_release(object), 0);
        });
    }

    #[test]
    fn automatic_ftm_binds_the_requested_iid_and_cannot_consume_direct_records() {
        apartment(2, || unsafe {
            let mut object = null_mut();
            assert_eq!(CoCreateFreeThreadedMarshaler(null_mut(), &mut object), S_OK);
            let stream = memory_stream(&[]);
            let mut size = 0;
            let flags = MSHLFLAGS_TABLESTRONG | MSHLFLAGS_NOPING;
            assert_eq!(
                CoGetMarshalSizeMax(&mut size, &IID_IMarshal, object, 3, null_mut(), flags),
                S_OK
            );
            assert_eq!(size, 116);
            assert_eq!(
                CoMarshalInterface(stream, &IID_IMarshal, object, 3, null_mut(), flags),
                S_OK
            );
            rewind(stream);
            let record = Record::read(stream).unwrap();
            let Body::FreeThreaded(header, data) = record.body else {
                panic!("missing FTM body");
            };
            assert_eq!(
                (header.iid, header.class, header.size, data.flags),
                (IID_IMarshal, CLSID_INPROC_FREE_MARSHALER, 28, flags)
            );
            assert_eq!(data.take(true).err(), Some(RPC_E_INVALID_OBJREF));
            assert_ne!(data.object, (object as u64).to_le_bytes());
            let mut bytes = [0u8; MAX_RECORD_BYTES];
            assert_eq!(record.encode(&mut bytes), 76);
            for offset in [0, 4, 8, 24, 40, 44, 48, 52, 60] {
                let mut changed = bytes;
                changed[offset] ^= 1;
                assert!(Record::decode(&changed[..76])
                    .and_then(|r| r.take(true))
                    .is_err());
            }
            // Neither the standard IMarshal nor a direct FTM can release
            // a custom wrapper, even when given the nested 28-byte body.
            assert_eq!(ObjRef::read(stream).err(), Some(STG_E_READFAULT));
            rewind(stream);
            assert_eq!(ObjRef::read(stream).err(), Some(RPC_E_INVALID_OBJREF));
            let raw = memory_stream(&bytes[48..76]);
            assert_eq!(ftm_release(raw), RPC_E_INVALID_OBJREF);
            assert_eq!(com_call_release(raw), 0);
            for iid in [Guid::ZERO, IID_IUnknown] {
                rewind(stream);
                let mut result = null_mut();
                assert_eq!(CoUnmarshalInterface(stream, &iid, &mut result), S_OK);
                assert_eq!(result, object);
                assert_eq!(com_call_release(result), 2);
            }
            rewind(stream);
            assert_eq!(CoReleaseMarshalData(stream), S_OK);
            assert_eq!(record.take(false).err(), Some(CO_E_OBJNOTCONNECTED));

            rewind(stream);
            assert_eq!(
                ftm_marshal(
                    stream,
                    std::ptr::from_ref(&IID_IMarshal).cast(),
                    object,
                    3,
                    null_mut(),
                    0
                ),
                S_OK
            );
            rewind(stream);
            let direct = FreeThreadedData::read(stream).unwrap();
            let forged = Record {
                header: None,
                body: Body::FreeThreaded(header, direct),
            };
            assert_eq!(forged.take(false).err(), Some(RPC_E_INVALID_OBJREF));
            rewind(stream);
            assert_eq!(ftm_release(stream), S_OK);
            assert_eq!(com_call_release(stream), 0);
            assert_eq!(com_call_release(object), 0);
        });
    }

    #[test]
    fn wdtp_and_moniker_wrapped_ftm_use_actual_lengths_and_distinct_bounds() {
        apartment(2, || unsafe {
            let mut object = null_mut();
            assert_eq!(CoCreateFreeThreadedMarshaler(null_mut(), &mut object), S_OK);
            let wrapper = moniker::objref_from_target(query(object, &IID_IUnknown).unwrap());
            let cb = [3u32; 8];
            let flags = cb.as_ptr();
            for (source, iid, actual, bound) in [
                (object, IID_IMarshal, 76usize, 116u32),
                (wrapper.as_ptr(), IID_MONIKER, 124, 204),
            ] {
                let mut words = [0xcccc_ccccu32; 55];
                let base = words.as_mut_ptr().cast::<u8>();
                let mut size = 0;
                assert_eq!(
                    CoGetMarshalSizeMax(&mut size, &iid, source, 4, null_mut(), 0),
                    S_OK
                );
                assert_eq!(size, bound);
                assert_eq!(
                    WdtpInterfacePointer_UserSize(flags, 4, 1, source, &iid),
                    12 + bound
                );
                assert_eq!(
                    marshal_bytes(flags, 4, base.add(1), source, &iid),
                    Ok(base.add(12 + actual))
                );
                assert_eq!(&words[..3], &[0xcccc_cccc, actual as u32, actual as u32]);
                assert_eq!(words[3 + actual / 4], 0xcccc_cccc);
                let payload = std::slice::from_raw_parts(base.add(12), actual);
                let record = Record::decode(payload).unwrap();
                if let Some(header) = record.header {
                    assert_eq!(header.size, 116);
                    let inner = Record::decode(&payload[48..]).unwrap();
                    assert_eq!(inner.take(false).err(), Some(RPC_E_INVALID_OBJREF));
                }
                let mut result = null_mut();
                assert_eq!(
                    unmarshal_bytes(flags, base.add(1), &mut result, &iid),
                    Ok(base.add(12 + actual))
                );
                if actual == 76 {
                    assert_eq!(result, object);
                } else {
                    assert_eq!(
                        moniker::objref_target(result).flatten().unwrap().as_ptr(),
                        object
                    );
                }
                com_call_release(result);
                assert_eq!(record.take(true).err(), Some(RPC_E_INVALID_OBJREF));
            }
            drop(wrapper);
            assert_eq!(com_call_release(object), 0);
        });
    }

    #[test]
    fn checked_free_threaded_marshaler_path_and_bad_iid() {
        apartment(2, || unsafe {
            let mut object = null_mut();
            assert_eq!(CoCreateFreeThreadedMarshaler(null_mut(), &mut object), S_OK);
            let mut stream = null_mut();
            assert_eq!(
                CoMarshalInterThreadInterfaceInStream(&IID_IMarshal, object, &mut stream),
                S_OK
            );
            rewind(stream);
            let record = Record::read(stream).unwrap();
            assert!(record.header.is_none());
            let Body::FreeThreaded(header, data) = record.body else {
                panic!("expected FTM");
            };
            assert_eq!(header.kind, OBJREF_CUSTOM);
            assert_eq!(header.class, CLSID_INPROC_FREE_MARSHALER);
            assert_eq!(header.iid, IID_IMarshal);
            assert_eq!(header.size, 28);
            assert_eq!(data.take(true).err(), Some(RPC_E_INVALID_OBJREF));
            rewind(stream);
            let pointer = stream as usize;
            let expected = object as usize;
            apartment(0, move || {
                let mut out = null_mut();
                assert_eq!(
                    CoGetInterfaceAndReleaseStream(pointer as *mut c_void, &IID_IUnknown, &mut out),
                    S_OK
                );
                assert_eq!(out as usize, expected);
                com_call_release(out);
            });
            assert_eq!(
                CoMarshalInterThreadInterfaceInStream(&IID_IStream, object, &mut stream),
                E_NOINTERFACE
            );
            assert!(stream.is_null());
            assert_eq!(com_call_release(object), 0);
        });
    }

    #[test]
    fn standard_marshal_vtable_class_size_transfer_release_disconnect() {
        apartment(2, || unsafe {
            type GetFn = unsafe extern "win64" fn(
                *const Guid,
                *mut c_void,
                u32,
                *mut c_void,
                u32,
                *mut *mut c_void,
            ) -> HRESULT;
            type Internal = unsafe extern "win64" fn(
                *const Guid,
                u32,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT;
            let standard = bind!(CoGetStandardMarshal, GetFn);
            let internal: Internal = InternalCoStdMarshalObject;
            assert_eq!(
                crate::lookup("combase.dll", "InternalCoStdMarshalObject"),
                Some(internal as *const ())
            );
            let mut marshal = null_mut();
            assert_eq!(internal(&OTHER, 3, null_mut(), &mut marshal), E_NOINTERFACE);
            assert!(marshal.is_null());
            assert_eq!(internal(&IID_IMarshal, 3, null_mut(), &mut marshal), S_OK);
            assert_eq!(com_call_release(marshal), 0);
            let object = test_object(false, false);
            let stream = memory_stream(&[]);
            assert_eq!(
                standard(&OTHER, object, 3, null_mut(), 0, &mut marshal),
                S_OK
            );
            assert_eq!(refs(object), 1);
            let typed: *mut Marshal = marshal.cast();
            let class: unsafe extern "win64" fn(
                *mut Marshal,
                *const Guid,
                *mut c_void,
                u32,
                *mut c_void,
                u32,
                *mut Guid,
            ) -> HRESULT = std::mem::transmute(method(marshal, 3).unwrap());
            let size: unsafe extern "win64" fn(
                *mut Marshal,
                *const Guid,
                *mut c_void,
                u32,
                *mut c_void,
                u32,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(method(marshal, 4).unwrap());
            let send: unsafe extern "win64" fn(
                *mut Marshal,
                *mut c_void,
                *const Guid,
                *mut c_void,
                u32,
                *mut c_void,
                u32,
            ) -> HRESULT = std::mem::transmute(method(marshal, 5).unwrap());
            let mut id = Guid::ZERO;
            let mut n = 0;
            assert_eq!(
                class(typed, &OTHER, object, 3, null_mut(), 0, &mut id),
                S_OK
            );
            assert_eq!(id, CLSID_STD_MARSHAL);
            assert_eq!(size(typed, &OTHER, object, 3, null_mut(), 0, &mut n), S_OK);
            assert_eq!(n, 68);
            let mut result = null_mut::<c_void>();
            let iid = &OTHER as *const Guid as u64;
            let out = std::ptr::addr_of_mut!(result) as u64;
            for slot in 6..=8 {
                rewind(stream);
                assert_eq!(send(typed, stream, &OTHER, object, 3, null_mut(), 0), S_OK);
                assert_eq!(refs(object), 2);
                rewind(stream);
                match slot {
                    6 => {
                        assert_eq!(com_call_slot(marshal, slot, stream as u64, iid, out), S_OK);
                        assert_eq!(result, object);
                        com_call_release(result);
                    }
                    7 => assert_eq!(com_call_slot(marshal, slot, stream as u64, 0, 0), S_OK),
                    _ => assert_eq!(com_call_slot(marshal, slot, 0, 0, 0), S_OK),
                }
                assert_eq!(refs(object), 1);
            }
            assert_eq!(com_call_release(stream), 0);
            assert_eq!(com_call_release(marshal), 0);
            assert_eq!(com_call_release(object), 0);
        });
    }

    #[test]
    fn wdtp_dual_counts_and_in_out_owned_reference() {
        apartment(2, || unsafe {
            let size = bind!(
                WdtpInterfacePointer_UserSize,
                unsafe extern "win64" fn(*const u32, u32, u32, *mut c_void, *const Guid) -> u32
            );
            let send = bind!(
                WdtpInterfacePointer_UserMarshal,
                unsafe extern "win64" fn(
                    *const u32,
                    u32,
                    *mut u8,
                    *mut c_void,
                    *const Guid,
                ) -> *mut u8
            );
            let get = bind!(
                WdtpInterfacePointer_UserUnmarshal,
                unsafe extern "win64" fn(
                    *const u32,
                    *mut u8,
                    *mut *mut c_void,
                    *const Guid,
                ) -> *mut u8
            );
            let free = bind!(
                WdtpInterfacePointer_UserFree,
                unsafe extern "win64" fn(*mut c_void)
            );
            let cb = [2u32; 8];
            let flags = cb.as_ptr();
            let context = 0xffff_0003;
            let mut wire = [0xcccc_ccccu32; 22];
            let base = wire.as_mut_ptr().cast::<u8>();
            let p = base.add(1);
            assert_eq!(size(flags, context, 1, null_mut(), &OTHER), 1);
            assert_eq!(send(flags, context, p, null_mut(), &OTHER), p);
            let object = test_object(false, false);
            let old = test_object(false, false);
            let mut slot = [0xccu8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut c_void>();
            com_call_add_ref(old);
            out.write_unaligned(old);
            assert_eq!(size(flags, context, 1, object, &OTHER), 80);
            assert_eq!(send(flags, context, p, object, &OTHER), base.add(80));
            assert_eq!(wire[..5], [0xcccc_cccc, 68, 68, OBJREF_SIGNATURE, 1]);
            assert_eq!(wire[20], 0xcccc_cccc);
            assert_eq!(refs(object), 2);
            base.add(8).cast::<u32>().write_unaligned(67);
            assert_eq!(unmarshal_bytes(flags, p, out, &OTHER), Err(BAD_STUB));
            assert_eq!(out.read_unaligned(), old);
            assert_eq!(refs(old), 2);
            base.add(8).cast::<u32>().write_unaligned(68);
            assert_eq!(get(flags, p, out, &OTHER), base.add(80));
            assert_eq!(out.read_unaligned(), object);
            assert_eq!(refs(old), 1);
            assert_eq!(refs(object), 2);
            assert_eq!(
                unmarshal_bytes(flags, p, out, &OTHER),
                Err(CO_E_OBJNOTCONNECTED as u32)
            );
            assert_eq!((slot[0], slot[9]), (0xcc, 0xcc));
            free(object);
            assert_eq!(com_call_release(object), 0);
            assert_eq!(com_call_release(old), 0);
        });
    }

    #[test]
    fn short_write_reentrancy_and_unsupported_contexts_leave_no_entry() {
        unsafe extern "win64" fn write(
            this: *mut usize,
            payload: *const ObjRef,
            count: u32,
            written: *mut u32,
        ) -> HRESULT {
            let source = this.add(1).read_unaligned() as *mut c_void;
            let reenter = this.add(2).read_unaligned();
            let wire = payload.read_unaligned();
            assert!(wire.take(false).is_err());
            if reenter == 1 {
                assert_eq!(CoDisconnectObject(source, 0), S_OK);
            } else if reenter == 2 {
                CoUninitialize();
                assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            }
            written.write_unaligned(if reenter == 0 { count - 1 } else { count });
            S_OK
        }
        apartment(2, || unsafe {
            let object = test_object(false, false);
            let no_marshal = test_object(true, true);
            let mut empty = object;
            assert_eq!(
                CoGetStandardMarshal(&OTHER, null_mut(), 3, null_mut(), 0, &mut empty),
                E_NOTIMPL
            );
            assert!(empty.is_null());
            let mut outgoing = Outgoing::default();
            outgoing.queue(object, OTHER, null_mut()).unwrap();
            assert_eq!(outgoing.prepare(&2), Err(CANNOT_SUPPORT));
            assert_eq!(refs(object), 1);
            static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
            let vtable =
                register_vtable_once(&VTABLE, || [0, 0, 0, 0, write as *const () as usize]);
            for (reenter, expected) in [
                (0, STG_E_MEDIUMFULL),
                (1, CO_E_OBJNOTCONNECTED),
                (2, CO_E_OBJNOTCONNECTED),
            ] {
                let mut sink = [vtable as usize, object as usize, reenter];
                let stream = sink.as_mut_ptr().cast();
                assert_eq!(
                    CoMarshalInterface(stream, &OTHER, object, 3, null_mut(), 0),
                    expected
                );
                assert_eq!(refs(object), 1);
            }
            let stream = memory_stream(&[0; 21]);
            let mut out = object;
            assert_eq!(
                CoUnmarshalInterface(stream, &OTHER, &mut out),
                STG_E_READFAULT
            );
            assert!(out.is_null());
            for (ctx, flags, hr) in [
                (0, 0, CO_E_NOT_SUPPORTED),
                (2, 0, CO_E_NOT_SUPPORTED),
                (3, 2, CO_E_NOT_SUPPORTED),
                (3, 3, E_INVALIDARG),
                (3, 8, E_INVALIDARG),
                (99, 0, E_INVALIDARG),
            ] {
                assert_eq!(
                    CoMarshalInterface(stream, &OTHER, object, ctx, null_mut(), flags),
                    hr
                );
            }
            assert_eq!(
                CoMarshalInterface(stream, &OTHER, no_marshal, 3, null_mut(), 0),
                CO_E_NOT_SUPPORTED
            );
            assert_eq!(
                CoMarshalInterface(stream, &IID_IStream, object, 3, null_mut(), 0),
                E_NOINTERFACE
            );
            assert_eq!(
                CoMarshalInterface(stream, &OTHER, usize::MAX as *mut c_void, 3, null_mut(), 0),
                E_POINTER
            );
            assert_eq!(com_call_release(no_marshal), 0);
            assert_eq!(com_call_release(object), 0);
            assert_eq!(com_call_release(stream), 0);
        });
    }

    #[test]
    fn wdtp_interface_pointer_64_roundtrips_and_validates_ndr64_header() {
        apartment(2, || unsafe {
            let object = test_object(false, false);
            let flags = MSHCTX_INPROC;
            let size = WdtpInterfacePointer_UserSize64(&flags, MSHCTX_INPROC, 1, object, &OTHER);
            assert_eq!(size, 8 + 12 + OBJREF_BYTES as u32);
            assert_eq!(
                WdtpInterfacePointer_UserSize64(&flags, MSHCTX_INPROC, 5, null_mut(), &OTHER),
                5
            );
            let mut storage = [0xccu64; 32];
            let base = storage.as_mut_ptr().cast::<u8>();
            let end = WdtpInterfacePointer_UserMarshal64(
                &flags,
                MSHCTX_INPROC,
                base.add(1),
                object,
                &OTHER,
            );
            assert_eq!(end, base.add(8 + 12 + OBJREF_BYTES));
            assert_eq!(base.add(8).cast::<u64>().read_unaligned(), OBJREF_BYTES as u64);
            assert_eq!(base.add(16).cast::<u32>().read_unaligned(), OBJREF_BYTES as u32);
            let mut slot = [0xa5u8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut c_void>();
            out.write_unaligned(null_mut());
            let end2 = WdtpInterfacePointer_UserUnmarshal64(&flags, base.add(1), out, &OTHER);
            assert_eq!(end2, end);
            let returned = out.read_unaligned();
            assert_eq!(returned, object);
            assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
            WdtpInterfacePointer_UserFree(returned);
            // Mismatched max_count vs ulCntData must fail cleanly.
            base.add(8).cast::<u64>().write_unaligned((OBJREF_BYTES + 1) as u64);
            let mut bad_out = 0x123usize as *mut c_void;
            assert_eq!(
                unmarshal_bytes64(&flags, base.add(1), &mut bad_out, &OTHER),
                Err(BAD_STUB)
            );
            assert_eq!(bad_out as usize, 0x123);
            assert_eq!(
                WdtpInterfacePointer_UserMarshal64(
                    &flags,
                    MSHCTX_INPROC,
                    base.add(1),
                    null_mut(),
                    &OTHER
                ),
                base.add(1)
            );
            assert_eq!(com_call_release(object), 0);
        });
    }
}
