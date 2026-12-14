//! rpcrt4.dll. String bindings, UUIDs, status translation and NDR32 marshalling.
//! Registered ncalrpc endpoints can exchange complete NDR32 messages
//! within this process. No network service or authentication is provided.
//!
//! Local API semantics adapted from Wine 12.0-rc2, dlls/rpcrt4/:
//! rpcrt4_main.c (Copyright 2000 Huw D M Davies for CodeWeavers),
//! rpc_binding.c (Copyright 2001 Ove Kåven, TransGaming Technologies,
//! 2003 Mike Hearn, 2004 Filip Navara, 2006 CodeWeavers),
//! rpc_async.c (Copyright 2007 Robert Shearman for CodeWeavers),
//! ndr_ole.c and cproxy.c (Copyright 2001 Ove Kåven, TransGaming Technologies,
//! 2009 Alexandre Julliard), ndr_clientserver.c (Copyright 2002 Ove Kåven,
//! TransGaming Technologies). LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use crate::va::win64_varargs_thunk;
use com::interpreter::local;
pub(crate) use com::factory::registered_proxy_connected;
pub(crate) use com::interpreter::stubless::registered_stubless_call;
use ndr::stub::channel;
use ndr::stub::complex;
use ndr::stub::pointers;
use ndr::stub::unions;
use ndr::stub::values::{self, Kind};
use std::ffi::c_void;
use std::ptr;

mod asynchronous;
mod binding;
mod calls;
mod com;
mod context;
mod endpoint;
mod extended;
mod info170;
mod wmi182;
pub use wmi182::I_RpcLogEvent;
// @exports I_RpcLogEvent
// @exports I_RpcSystemFunction001
pub use info170::I_RpcSystemFunction001;
mod identity;
mod managers;
mod mes;
mod mutex;
mod names;
mod ndr;
mod rpc110;
mod ndr132;
pub use ndr132::*;
// @exports NdrServerMarshall NdrServerUnmarshall RpcRegisterAsyncInfo
pub use rpc110::*;
// @exports NdrGetPartialBuffer NdrGetPipeBuffer NdrIsAppDoneWithPipes NdrMarkNextActivePipe NdrPipePull NdrPipePush NdrPipeSendReceive NdrPipesInitialize
mod object;
mod protocol;
mod registration;
mod server;
mod ss;
mod status;
mod tower;
mod transport;
mod uuid;
mod vector;

/// Called after the loader has registered the mapped rpcrt4 text section.
pub fn initialize_ndr_exports(lookup: impl Fn(&str) -> Option<usize>) {
    ndr::tables::initialize(lookup)
}

mod retail50;
mod rpc58;
pub use rpc58::*;
// @exports I_RpcParseSecurity I_RpcTransConnectionAllocatePacket I_RpcTransConnectionFreePacket I_RpcTransConnectionReallocPacket I_RpcTransGetThreadEvent
// @exports NdrStubInitializeMarshall NdrpCreateProxy NdrpCreateStub NdrpGetProcFormatString NdrpGetTypeFormatString NdrpGetTypeGenCookie NdrpReleaseTypeFormatString NdrpReleaseTypeGenCookie NdrpVarVtOfTypeDesc
pub use retail50::{NdrGetTypeFlags, NdrOutInit, NdrUnmarshallBasetypeInline, NdrpMemoryIncrement, RpcUserFree};
// @exports NdrGetTypeFlags NdrOutInit NdrUnmarshallBasetypeInline NdrpMemoryIncrement RpcUserFree
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "NdrTypeFlags", ptr: crate::Ptr(retail50::NDR_TYPE_FLAGS.as_ptr().cast()) },
    crate::Export { name: "pfnMarshallRoutines", ptr: crate::Ptr(ndr::tables::MARSHAL.as_ptr().cast()) },
    crate::Export { name: "pfnUnmarshallRoutines", ptr: crate::Ptr(ndr::tables::UNMARSHAL.as_ptr().cast()) },
    crate::Export { name: "pfnSizeRoutines", ptr: crate::Ptr(ndr::tables::SIZE.as_ptr().cast()) },
    crate::Export { name: "pfnFreeRoutines", ptr: crate::Ptr(ndr::tables::FREE.as_ptr().cast()) },
    crate::Export { name: "SimpleTypeAlignment", ptr: crate::Ptr(ndr::tables::ALIGNMENT.as_ptr().cast()) },
    crate::Export { name: "SimpleTypeBufferSize", ptr: crate::Ptr(ndr::tables::WIRE_BYTES.as_ptr().cast()) },
    crate::Export { name: "SimpleTypeMemorySize", ptr: crate::Ptr(ndr::tables::MEMORY_BYTES.as_ptr().cast()) },
    crate::Export { name: "I_RpcAbortAsyncCall", ptr: crate::Ptr(I_RpcAsyncAbortCall as *const ()) },
    crate::Export { name: "I_RpcSetAsyncHandle", ptr: crate::Ptr(I_RpcAsyncSetHandle as *const ()) },
    crate::Export { name: "I_RpcBindingInqDynamicEndPoint", ptr: crate::Ptr(I_RpcBindingInqDynamicEndPointA as *const ()) },
    crate::Export { name: "I_RpcNsBindingSetEntryName", ptr: crate::Ptr(I_RpcNsBindingSetEntryNameA as *const ()) },
    crate::Export { name: "RpcErrorNumberOfRecords", ptr: crate::Ptr(RpcErrorGetNumberOfRecords as *const ()) },
    crate::Export { name: "RpcAbortAsyncCall", ptr: crate::Ptr(RpcAsyncAbortCall as *const ()) },
    crate::Export { name: "RpcCancelAsyncCall", ptr: crate::Ptr(RpcAsyncCancelCall as *const ()) },
    crate::Export { name: "RpcCompleteAsyncCall", ptr: crate::Ptr(RpcAsyncCompleteCall as *const ()) },
    crate::Export { name: "RpcGetAsyncCallStatus", ptr: crate::Ptr(RpcAsyncGetCallStatus as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[];

type Uuid = [u8; 16];
const OK: i32 = 0;
const OUT_OF_MEMORY: i32 = 14;
const INVALID_ARG: i32 = 87;
const INVALID_STRING_BINDING: i32 = 1700;
const WRONG_KIND: i32 = 1701;
const INVALID_BINDING: i32 = 1702;
const INVALID_STRING_UUID: i32 = 1705;
const STRING_TOO_LONG: i32 = 1743;
const CANNOT_SUPPORT: i32 = 1764;
const BAD_STUB_DATA: i32 = 1783;
const UUID_LOCAL_ONLY: i32 = 1824;
const MAX_STRING: usize = 65536;

// A GetProcAddress result can identify a synthetic PE export thunk. Never
// treat a synthetic image as general guest code. Callers match one exact
// typed callback slot and invoke its Rust implementation directly.
pub(in crate::misc) fn builtin_thunk(dll: &str, name: &str) -> Option<usize> {
    let loader = crate::try_loader()?;
    let module = loader.get_module_handle(Some(dll))?;
    if !loader.is_builtin_module(module) {
        return None;
    }
    let builtin = crate::builtin_dlls().iter().find(|d| d.name == dll)?;
    let entry = builtin.exports.iter().find(|e| e.name == name)?;
    if crate::lookup(dll, name)? != entry.ptr.0 {
        return None;
    }
    let addr = loader.get_proc_address(module, crate::ProcName::Name(name))?;
    (addr != 0 && loader.module_from_address(addr) == Some(module)).then_some(addr)
}

// Without a guest dispatcher call_guest8 performs a direct native call.
// On an ARM host that must never be used to enter an x64 guest routine.
pub(in crate::misc) fn guest_callback(target: usize) -> bool {
    (cfg!(target_arch = "x86_64") || crate::has_guest_dispatcher())
        && crate::unwind::is_validated_guest_callback_target(target)
}

// Guest pages can contain multiple heap blocks. At an allocation base,
// honor the requested length even when the page or host bucket is larger.
// Stack, image and interior pointers still need the normal mapping check.
fn accessible(address: usize, bytes: usize, write: bool) -> bool {
    address != 0
        && crate::kernel32::memory::inaccessible(address, bytes, write).is_none()
        && unsafe { crate::heap::size(address as _).is_none_or(|n| n >= bytes) }
}

fn readable_slot<T>(slot: *const T) -> bool {
    accessible(slot as usize, size_of::<T>(), false)
}

fn writable_slot<T>(slot: *mut T) -> bool {
    accessible(slot as usize, size_of::<T>(), true)
}

// Validate optional Win64 output slots as one unit. Overlapping slots
// could otherwise invalidate a newly returned allocation or handle.
fn outputs(slots: &[(usize, usize)]) -> bool {
    slots.iter().enumerate().all(|(i, &(base, bytes))| {
        base == 0
            || (accessible(base, bytes, true)
                && slots[..i].iter().all(|&(other, len)| {
                    other == 0
                        || other.saturating_add(len) <= base
                        || base.saturating_add(bytes) <= other
                }))
    })
}

unsafe fn put<T: Copy>(out: *mut *mut T, units: &[T]) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    let Some(bytes) = std::mem::size_of_val(units).checked_add(size_of::<T>()) else {
        out.write_unaligned(ptr::null_mut());
        return OUT_OF_MEMORY;
    };
    let dst = crate::heap::alloc(bytes, true).cast::<T>();
    out.write_unaligned(dst);
    if dst.is_null() {
        return OUT_OF_MEMORY;
    }
    ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len());
    OK
}

unsafe fn free_string<T>(slot: *mut *mut T) -> i32 {
    if slot.is_null() {
        return OK;
    }
    if !writable_slot(slot) || !readable_slot(slot) {
        return INVALID_ARG;
    }
    let value = slot.read_unaligned();
    if !value.is_null() {
        if vector::extent(value.cast(), slot.cast()).is_err() || !crate::heap::free(value.cast()) {
            return INVALID_ARG;
        }
        slot.write_unaligned(ptr::null_mut());
    }
    OK
}

pub unsafe extern "win64" fn UuidCreate(u: *mut u8) -> i32 {
    if !writable_slot(u.cast::<Uuid>()) {
        return INVALID_ARG;
    }
    let g = super::new_guid();
    ptr::copy_nonoverlapping(g.as_ptr(), u, g.len());
    OK
}

pub unsafe extern "win64" fn UuidCreateNil(out: *mut u8) -> i32 {
    if !writable_slot(out.cast::<Uuid>()) {
        return INVALID_ARG;
    }
    out.cast::<Uuid>().write_unaligned([0; 16]);
    OK
}

pub unsafe extern "win64" fn UuidCreateSequential(out: *mut u8) -> i32 {
    if !writable_slot(out.cast::<Uuid>()) {
        return INVALID_ARG;
    }
    out.cast::<Uuid>().write_unaligned(uuid::sequential());
    UUID_LOCAL_ONLY
}

pub unsafe extern "win64" fn I_UuidCreate(out: *mut u8) -> i32 {
    UuidCreateSequential(out)
}

pub unsafe extern "win64" fn UuidFromStringA(s: *const u8, out: *mut u8) -> i32 {
    uuid::from_string(s, out)
}

pub unsafe extern "win64" fn UuidFromStringW(s: *const u16, out: *mut u8) -> i32 {
    uuid::from_string(s, out)
}

pub unsafe extern "win64" fn UuidCompare(a: *const u8, b: *const u8, status: *mut i32) -> i32 {
    uuid::inputs([a, b], status).map_or(0, |[left, right]| uuid::compare(left, right))
}

pub unsafe extern "win64" fn UuidEqual(a: *const u8, b: *const u8, status: *mut i32) -> i32 {
    i32::from(uuid::inputs([a, b], status).is_some_and(|[left, right]| left == right))
}

pub unsafe extern "win64" fn UuidIsNil(id: *const u8, status: *mut i32) -> i32 {
    // Wine returns TRUE for a null UUID without touching Status.
    if id.is_null() { 1 } else { UuidEqual(id, ptr::null(), status) }
}

pub unsafe extern "win64" fn UuidHash(id: *const u8, status: *mut i32) -> u16 {
    uuid::inputs([id], status).map_or(0, |[value]| uuid::hash(value))
}

pub unsafe extern "win64" fn RpcObjectSetType(object: *const u8, ty: *const u8) -> i32 {
    object::set(object, ty)
}

pub unsafe extern "win64" fn RpcObjectInqType(object: *const u8, ty: *mut u8) -> i32 {
    object::query(object, ty)
}

pub unsafe extern "win64" fn RpcObjectSetInqFn(inquiry: usize) -> i32 {
    object::register(inquiry)
}

pub unsafe extern "win64" fn I_RpcAllocate(size: u32) -> *mut c_void {
    crate::heap::alloc(size as usize, false)
}

pub unsafe extern "win64" fn I_RpcFree(block: *mut c_void) {
    crate::heap::free(block);
}

pub unsafe extern "win64" fn I_RpcBCacheAllocate(size: u32) -> *mut c_void {
    crate::heap::alloc(size as usize, false)
}

pub unsafe extern "win64" fn I_RpcBCacheFree(block: *mut c_void) {
    crate::heap::free(block);
}

pub unsafe extern "win64" fn NdrOleAllocate(size: usize) -> *mut c_void {
    super::ole32::CoTaskMemAlloc(size)
}

pub unsafe extern "win64" fn NdrOleFree(block: *mut c_void) {
    super::ole32::CoTaskMemFree(block)
}

pub unsafe extern "win64" fn MesEncodeFixedBufferHandleCreate(
    buffer: *mut u8,
    size: u32,
    encoded: *mut u32,
    out: *mut usize,
) -> i32 {
    mes::create(mes::fixed(mes::ENCODE, buffer as usize, size, encoded as usize), out)
}

pub unsafe extern "win64" fn MesEncodeDynBufferHandleCreate(
    buffer: *mut *mut u8,
    encoded: *mut u32,
    out: *mut usize,
) -> i32 {
    mes::create(mes::dynamic(mes::ENCODE, buffer as usize, 0, encoded as usize), out)
}

pub unsafe extern "win64" fn MesDecodeBufferHandleCreate(buffer: *const u8, size: u32, out: *mut usize) -> i32 {
    mes::create(mes::fixed(mes::DECODE, buffer as usize, size, 0), out)
}

pub unsafe extern "win64" fn MesBufferHandleReset(
    handle: usize,
    style: u32,
    operation: i32,
    buffer: *mut *mut u8,
    size: u32,
    encoded: *mut u32,
) -> i32 {
    if handle == 0 || !readable_slot(buffer) || (operation != mes::DECODE && encoded.is_null()) {
        return INVALID_ARG;
    }
    let setup = match style {
        1 => mes::fixed(operation, buffer.read_unaligned() as usize, size, encoded as usize),
        2 => mes::dynamic(operation, buffer as usize, size, encoded as usize),
        _ => return INVALID_ARG,
    };
    mes::reset(handle, setup)
}

pub unsafe extern "win64" fn MesEncodeIncrementalHandleCreate(
    user: usize,
    alloc: usize,
    write: usize,
    out: *mut usize,
) -> i32 {
    mes::create(mes::incremental(mes::ENCODE, user, alloc, write, 0), out)
}

pub unsafe extern "win64" fn MesDecodeIncrementalHandleCreate(user: usize, read: usize, out: *mut usize) -> i32 {
    mes::create(mes::incremental(mes::DECODE, user, 0, 0, read), out)
}

pub unsafe extern "win64" fn MesIncrementalHandleReset(
    handle: usize,
    user: usize,
    alloc: usize,
    write: usize,
    read: usize,
    operation: i32,
) -> i32 {
    mes::reset_incremental(handle, operation, user, alloc, write, read)
}

pub unsafe extern "win64" fn MesInqProcEncodingId(handle: usize, interface: *mut u8, procedure: *mut u32) -> i32 {
    mes::procedure_id(handle, interface as usize, procedure as usize)
}

pub unsafe extern "win64" fn MesHandleFree(handle: usize) -> i32 {
    mes::free(handle)
}

// Generated stubs receive RPC failures through guest SEH. Complete all
// table operations (including releasing ownership guards) before dispatch.
macro_rules! ndr_checked {
    ($entry:ident, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(code) => {
                crate::unwind::raise_export_exception(
                    $entry as *const () as usize,
                    "rpcrt4.dll",
                    stringify!($entry),
                    code as u32,
                    &[],
                );
                Default::default()
            }
        }
    };
}

pub unsafe extern "win64" fn I_RpcRequestMutex(slot: *mut usize) {
    ndr_checked!(I_RpcRequestMutex, mutex::request(slot))
}
pub unsafe extern "win64" fn I_RpcClearMutex(id: usize) {
    ndr_checked!(I_RpcClearMutex, mutex::clear(id))
}
pub unsafe extern "win64" fn I_RpcDeleteMutex(id: usize) {
    ndr_checked!(I_RpcDeleteMutex, mutex::delete(id))
}

pub unsafe extern "win64" fn GlobalMutexRequestExternal() {
    ndr_checked!(GlobalMutexRequestExternal, mutex::request_global())
}

pub unsafe extern "win64" fn GlobalMutexClearExternal() {
    ndr_checked!(GlobalMutexClearExternal, mutex::clear_global())
}

pub unsafe extern "win64" fn NdrMesSimpleTypeAlignSize(handle: usize) -> usize {
    ndr_checked!(NdrMesSimpleTypeAlignSize, mes::simple_align_size(handle))
}

pub unsafe extern "win64" fn NdrMesSimpleTypeEncode(
    handle: usize,
    desc: *const u8,
    object: *const u8,
    size: i16,
) {
    ndr_checked!(NdrMesSimpleTypeEncode, mes::simple_encode(handle, desc as usize, object as usize, size))
}

pub unsafe extern "win64" fn NdrMesSimpleTypeDecode(handle: usize, object: *mut u8, size: i16) {
    ndr_checked!(NdrMesSimpleTypeDecode, mes::simple_decode(handle, object as usize, size))
}

pub unsafe extern "win64" fn NdrMesTypeAlignSize(
    handle: usize,
    desc: *const u8,
    format: *const u8,
    object: *const u8,
) -> usize {
    ndr_checked!(
        NdrMesTypeAlignSize,
        mes::align_size(handle, desc as usize, format as usize, object as usize)
    )
}

pub unsafe extern "win64" fn NdrMesTypeEncode(
    handle: usize,
    desc: *const u8,
    format: *const u8,
    object: *const u8,
) {
    ndr_checked!(
        NdrMesTypeEncode,
        mes::encode(handle, desc as usize, format as usize, object as usize)
    )
}

pub unsafe extern "win64" fn NdrMesTypeDecode(
    handle: usize,
    desc: *const u8,
    format: *const u8,
    object: *mut u8,
) {
    ndr_checked!(
        NdrMesTypeDecode,
        mes::decode(handle, desc as usize, format as usize, object as usize)
    )
}

pub unsafe extern "win64" fn NdrMesTypeAlignSize2(
    handle: usize,
    info: *const u8,
    desc: *const u8,
    format: *const u8,
    object: *const u8,
) -> usize {
    ndr_checked!(
        NdrMesTypeAlignSize2,
        mes::align_size2(handle, info as usize, desc as usize, format as usize, object as usize)
    )
}

pub unsafe extern "win64" fn NdrMesTypeEncode2(
    handle: usize,
    info: *const u8,
    desc: *const u8,
    format: *const u8,
    object: *const u8,
) {
    ndr_checked!(
        NdrMesTypeEncode2,
        mes::encode2(handle, info as usize, desc as usize, format as usize, object as usize)
    )
}

pub unsafe extern "win64" fn NdrMesTypeDecode2(
    handle: usize,
    info: *const u8,
    desc: *const u8,
    format: *const u8,
    object: *mut u8,
) {
    ndr_checked!(
        NdrMesTypeDecode2,
        mes::decode2(handle, info as usize, desc as usize, format as usize, object as usize)
    )
}

pub unsafe extern "win64" fn NdrMesTypeFree2(
    handle: usize,
    info: *const u8,
    desc: *const u8,
    format: *const u8,
    object: *mut u8,
) {
    ndr_checked!(
        NdrMesTypeFree2,
        mes::free2(handle, info as usize, desc as usize, format as usize, object as usize)
    )
}

win64_varargs_thunk!(NdrMesProcEncodeDecode => ndr_mes_procedure, ());

unsafe extern "win64" fn ndr_mes_procedure(slots: *const u64) {
    ndr_checked!(NdrMesProcEncodeDecode, mes::procedure::invoke(slots as usize))
}

win64_varargs_thunk!(NdrMesProcEncodeDecode2 => ndr_mes_procedure2, isize);

unsafe extern "win64" fn ndr_mes_procedure2(slots: *const u64) -> isize {
    ndr_checked!(
        NdrMesProcEncodeDecode2,
        mes::procedure::invoke2(slots as usize)
    )
}

pub unsafe extern "win64" fn CreateProxyFromTypeInfo(
    info: *mut u8,
    outer: *mut u8,
    iid: *const u8,
    buffer: *mut *mut u8,
    out: *mut *mut u8,
) -> i32 {
    com::typeinfo::create_proxy(info, outer, iid, buffer, out)
}

pub unsafe extern "win64" fn CreateStubFromTypeInfo(
    info: *mut u8,
    iid: *const u8,
    server: *mut u8,
    out: *mut *mut u8,
) -> i32 {
    com::typeinfo::create_stub(info, iid, server, out)
}

pub unsafe extern "win64" fn NdrDllRegisterProxy(
    module: *mut c_void,
    files: *const *const u8,
    clsid: *const u8,
) -> i32 {
    registration::update(module as usize, files as usize, clsid as usize, false)
}

pub unsafe extern "win64" fn NdrDllUnregisterProxy(
    module: *mut c_void,
    files: *const *const u8,
    clsid: *const u8,
) -> i32 {
    registration::update(module as usize, files as usize, clsid as usize, true)
}

pub unsafe extern "win64" fn NdrDllGetClassObject(
    clsid: *const u8,
    iid: *const u8,
    out: *mut *mut u8,
    files: *const *const u8,
    proxy_clsid: *const u8,
    factory: *mut u8,
) -> i32 {
    com::factory::get_class_object(clsid, iid, out, files, proxy_clsid, factory)
}

pub unsafe extern "win64" fn NdrDllCanUnloadNow(factory: *const u8) -> i32 {
    match ndr::stub::refs(factory as usize, false) {
        Ok(0) => 0, // S_OK
        Ok(_) => 1, // S_FALSE
        Err(_) => 0x8000_4003u32 as i32, // E_POINTER
    }
}

pub unsafe extern "win64" fn CStdStubBuffer_CountRefs(stub: *const u8) -> u32 {
    ndr::stub::refs(stub as usize, false).unwrap_or(0)
}

pub unsafe extern "win64" fn CStdStubBuffer_AddRef(stub: *mut u8) -> u32 {
    ndr::stub::refs(stub as usize, true).unwrap_or(0)
}

pub unsafe extern "win64" fn CStdStubBuffer_QueryInterface(
    stub: *mut u8,
    iid: *const u8,
    out: *mut *mut u8,
) -> i32 {
    ndr::stub::query_interface(stub as usize, iid as usize, out as usize)
        .unwrap_or(0x8000_4003u32 as i32) // E_POINTER
}

pub unsafe extern "win64" fn CStdStubBuffer_IsIIDSupported(stub: *mut u8, iid: *const u8) -> *mut u8 {
    if ndr::stub::supports_iid(stub as usize, iid as usize).unwrap_or(false) {
        stub
    } else {
        ptr::null_mut()
    }
}

pub unsafe extern "win64" fn CStdStubBuffer_Connect(stub: *mut u8, server: *mut u8) -> i32 {
    com::connect(stub, server)
}

pub unsafe extern "win64" fn CStdStubBuffer_Disconnect(stub: *mut u8) {
    com::disconnect(stub)
}

pub unsafe extern "win64" fn CStdStubBuffer_DebugServerQueryInterface(stub: *mut u8, out: *mut *mut u8) -> i32 {
    com::debug_query_interface(stub, out)
}

pub unsafe extern "win64" fn CStdStubBuffer_DebugServerRelease(stub: *mut u8, object: *mut u8) {
    com::debug_release(stub, object)
}

pub unsafe extern "win64" fn CStdStubBuffer_Invoke(stub: *mut u8, message: *mut u8, channel: *mut u8) -> i32 {
    com::invoke(stub, message, channel)
}

pub unsafe extern "win64" fn NdrCStdStubBuffer_Release(stub: *mut u8, factory: *mut u8) -> u32 {
    com::release(stub, factory, false)
}

pub unsafe extern "win64" fn NdrCStdStubBuffer2_Release(stub: *mut u8, factory: *mut u8) -> u32 {
    com::release(stub, factory, true)
}

pub unsafe extern "win64" fn NdrStubForwardingFunction(
    stub: *mut u8,
    channel: *mut u8,
    message: *mut u8,
    _phase: *mut u32,
) {
    ndr_checked!(NdrStubForwardingFunction, com::forward(stub, channel, message))
}

pub unsafe extern "win64" fn IUnknown_QueryInterface_Proxy(
    iface: *mut u8,
    iid: *const u8,
    out: *mut *mut u8,
) -> i32 {
    com::proxy_query_interface(iface, iid, out)
}

pub unsafe extern "win64" fn IUnknown_AddRef_Proxy(iface: *mut u8) -> u32 {
    com::proxy_add_ref(iface)
}

pub unsafe extern "win64" fn IUnknown_Release_Proxy(iface: *mut u8) -> u32 {
    com::proxy_release(iface)
}

pub unsafe extern "win64" fn NDRSContextMarshall(handle: usize, wire: usize, rundown: usize) {
    ndr_checked!(
        NDRSContextMarshall,
        context::server::marshal(I_RpcGetCurrentCallHandle(), handle, wire, rundown, 0, 0)
    )
}

pub unsafe extern "win64" fn NDRSContextMarshallEx(
    binding: usize,
    handle: usize,
    wire: usize,
    rundown: usize,
) {
    ndr_checked!(
        NDRSContextMarshallEx,
        context::server::marshal(binding, handle, wire, rundown, 0, 0)
    )
}

pub unsafe extern "win64" fn NDRSContextMarshall2(
    binding: usize,
    handle: usize,
    wire: usize,
    rundown: usize,
    guard: usize,
    flags: u32,
) {
    ndr_checked!(
        NDRSContextMarshall2,
        context::server::marshal(binding, handle, wire, rundown, guard, flags)
    )
}

pub unsafe extern "win64" fn NDRSContextUnmarshall(wire: usize, representation: u32) -> usize {
    ndr_checked!(
        NDRSContextUnmarshall,
        context::server::unmarshal(I_RpcGetCurrentCallHandle(), wire, representation, 0, 0)
    )
}

pub unsafe extern "win64" fn NDRSContextUnmarshallEx(
    binding: usize,
    wire: usize,
    representation: u32,
) -> usize {
    ndr_checked!(
        NDRSContextUnmarshallEx,
        context::server::unmarshal(binding, wire, representation, 0, 0)
    )
}

pub unsafe extern "win64" fn NDRSContextUnmarshall2(
    binding: usize,
    wire: usize,
    representation: u32,
    guard: usize,
    flags: u32,
) -> usize {
    ndr_checked!(
        NDRSContextUnmarshall2,
        context::server::unmarshal(binding, wire, representation, guard, flags)
    )
}

pub unsafe extern "win64" fn NdrServerContextMarshall(stub: usize, handle: usize, rundown: usize) {
    ndr_checked!(
        NdrServerContextMarshall,
        context::server::write_stub(stub, handle, rundown, None)
    )
}

pub unsafe extern "win64" fn NdrServerContextNewMarshall(
    stub: usize,
    handle: usize,
    rundown: usize,
    format: usize,
) {
    ndr_checked!(
        NdrServerContextNewMarshall,
        context::server::write_stub(stub, handle, rundown, Some(format))
    )
}

pub unsafe extern "win64" fn NdrContextHandleInitialize(stub: usize, format: usize) -> usize {
    ndr_checked!(
        NdrContextHandleInitialize,
        context::server::read_stub(stub, Some(format), true)
    )
}

pub unsafe extern "win64" fn NdrServerContextUnmarshall(stub: usize) -> usize {
    ndr_checked!(
        NdrServerContextUnmarshall,
        context::server::read_stub(stub, None, false)
    )
}

pub unsafe extern "win64" fn NdrServerContextNewUnmarshall(stub: usize, format: usize) -> usize {
    ndr_checked!(
        NdrServerContextNewUnmarshall,
        context::server::read_stub(stub, Some(format), false)
    )
}

pub unsafe extern "win64" fn RpcSsDontSerializeContext() {
    context::server::dont_serialize()
}

pub unsafe extern "win64" fn I_RpcSsDontSerializeContext() {
    RpcSsDontSerializeContext()
}

pub unsafe extern "win64" fn RpcSsContextLockExclusive(binding: usize, user: usize) -> i32 {
    context::server::lock(current_or_explicit(binding), user, true)
}

pub unsafe extern "win64" fn RpcSsContextLockShared(binding: usize, user: usize) -> i32 {
    context::server::lock(current_or_explicit(binding), user, false)
}

pub unsafe extern "win64" fn RpcSsGetContextBinding(handle: usize, out: *mut usize) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    match context::binding(handle) {
        Ok(binding) => {
            out.write_unaligned(binding);
            OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn NDRCContextBinding(handle: usize) -> usize {
    ndr_checked!(NDRCContextBinding, context::binding(handle))
}

pub unsafe extern "win64" fn NDRCContextMarshall(handle: usize, wire: *mut u8) {
    ndr_checked!(NDRCContextMarshall, context::marshal(handle, wire))
}

pub unsafe extern "win64" fn NDRCContextUnmarshall(
    slot: *mut usize,
    binding: usize,
    wire: *const u8,
    representation: u32,
) {
    ndr_checked!(NDRCContextUnmarshall, context::unmarshal(slot, binding, wire, representation))
}

pub unsafe extern "win64" fn NdrClientContextMarshall(stub: *mut u8, handle: usize, check: i32) {
    ndr_checked!(NdrClientContextMarshall, context::client_marshal(stub, handle, check))
}

pub unsafe extern "win64" fn NdrClientContextUnmarshall(stub: *mut u8, slot: *mut usize, binding: usize) {
    ndr_checked!(NdrClientContextUnmarshall, context::client_unmarshal(stub, slot, binding))
}

pub unsafe extern "win64" fn NdrContextHandleSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(NdrContextHandleSize, context::size(stub, memory, format))
}

// Thread teardown runs after guest DLL detach, while the exiting thread
// still owns its RPC stub environments and application error records.
pub(crate) fn clear_thread_state() {
    ss::clear_thread_state();
    extended::clear();
}

pub unsafe extern "win64" fn RpcSsEnableAllocate() {
    ndr_checked!(RpcSsEnableAllocate, ss::enable())
}

pub unsafe extern "win64" fn RpcSsDisableAllocate() {
    ndr_checked!(RpcSsDisableAllocate, ss::disable())
}

pub unsafe extern "win64" fn RpcSsAllocate(size: usize) -> *mut c_void {
    ndr_checked!(RpcSsAllocate, ss::allocate(size))
}

pub unsafe extern "win64" fn RpcSsFree(node: *mut c_void) {
    ndr_checked!(RpcSsFree, ss::free(node))
}

pub unsafe extern "win64" fn RpcSsGetThreadHandle() -> usize {
    ss::thread_handle()
}

pub unsafe extern "win64" fn RpcSsSetThreadHandle(handle: usize) {
    ndr_checked!(RpcSsSetThreadHandle, ss::set_thread(handle))
}

pub unsafe extern "win64" fn RpcSsSetClientAllocFree(alloc: usize, free: usize) {
    ndr_checked!(RpcSsSetClientAllocFree, ss::set_client(alloc, free))
}

pub unsafe extern "win64" fn RpcSsSwapClientAllocFree(
    alloc: usize,
    free: usize,
    old_alloc: *mut usize,
    old_free: *mut usize,
) {
    ndr_checked!(RpcSsSwapClientAllocFree, ss::swap_client(alloc, free, old_alloc, old_free))
}

pub unsafe extern "win64" fn RpcSmEnableAllocate() -> i32 {
    ss::enable().err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcSmDisableAllocate() -> i32 {
    ss::disable().err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcSmAllocate(size: usize, status: *mut i32) -> *mut c_void {
    ss::sm_allocate(size, status)
}

pub unsafe extern "win64" fn RpcSmFree(node: *mut c_void) -> i32 {
    ss::free(node).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcSmClientFree(node: *mut c_void) -> i32 {
    ss::client_free(node).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcSmGetThreadHandle(status: *mut i32) -> usize {
    ss::sm_thread_handle(status)
}

pub unsafe extern "win64" fn RpcSmSetThreadHandle(handle: usize) -> i32 {
    ss::set_thread(handle).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcSmSetClientAllocFree(alloc: usize, free: usize) -> i32 {
    ss::set_client(alloc, free).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcSmSwapClientAllocFree(
    alloc: usize,
    free: usize,
    old_alloc: *mut usize,
    old_free: *mut usize,
) -> i32 {
    ss::swap_client(alloc, free, old_alloc, old_free).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn NdrRpcSsEnableAllocate(stub: usize) {
    ndr_checked!(NdrRpcSsEnableAllocate, ss::enable_stub(stub))
}

pub unsafe extern "win64" fn NdrRpcSsDisableAllocate(stub: usize) {
    ndr_checked!(NdrRpcSsDisableAllocate, ss::disable_stub(stub))
}

pub unsafe extern "win64" fn NdrRpcSsDefaultAllocate(size: usize) -> *mut c_void {
    crate::heap::alloc(size, false)
}

pub unsafe extern "win64" fn NdrRpcSsDefaultFree(block: *mut c_void) {
    if !block.is_null() && !crate::heap::free(block) {
        ndr_checked!(NdrRpcSsDefaultFree, Err::<(), i32>(INVALID_ARG));
    }
}

pub unsafe extern "win64" fn NdrRpcSmClientAllocate(size: usize) -> *mut c_void {
    ndr_checked!(NdrRpcSmClientAllocate, ss::client_allocate(size))
}

pub unsafe extern "win64" fn NdrRpcSmClientFree(node: *mut c_void) {
    ndr_checked!(NdrRpcSmClientFree, ss::client_free(node))
}

pub unsafe extern "win64" fn NdrRpcSmSetClientToOsf(stub: *mut u8) {
    ndr_checked!(NdrRpcSmSetClientToOsf, ss::set_client_osf(stub))
}

pub unsafe extern "win64" fn RpcSsDestroyClientContext(slot: *mut usize) {
    ndr_checked!(RpcSsDestroyClientContext, context::destroy(slot))
}

pub unsafe extern "win64" fn RpcSmDestroyClientContext(slot: *mut usize) -> i32 {
    context::destroy(slot).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn NdrProxyInitialize(
    iface: *mut u8,
    msg: *mut u8,
    stub: *mut u8,
    desc: *const u8,
    op: u32,
) {
    ndr_checked!(
        NdrProxyInitialize,
        channel::proxy_initialize(iface as usize, msg as usize, stub as usize, desc as usize, op)
    )
}

pub unsafe extern "win64" fn NdrProxyGetBuffer(iface: *mut u8, stub: *mut u8) {
    ndr_checked!(NdrProxyGetBuffer, channel::proxy_get(iface as usize, stub as usize))
}

pub unsafe extern "win64" fn NdrProxySendReceive(_iface: *mut u8, stub: *mut u8) {
    ndr_checked!(NdrProxySendReceive, channel::proxy_exchange(stub as usize))
}

pub unsafe extern "win64" fn NdrProxyFreeBuffer(_iface: *mut u8, stub: *mut u8) {
    ndr_checked!(NdrProxyFreeBuffer, channel::proxy_free(stub as usize))
}

// Integer and pointer varargs are first homed in their Win64 stack slots.
// Non-object failures cross the guest exception boundary, whereas an OLE
// method uses NdrProxyErrorHandler to return its HRESULT.
unsafe extern "win64" fn interpreted_client(slots: *const u64) -> isize {
    if ndr::read::<usize>(slots as usize, 8).is_ok_and(|format| local::ordinary(format)) {
        ndr_checked!(NdrClientCall2, local::variadic(slots, false, false))
    } else {
        com::interpreter::client::variadic(slots)
    }
}

unsafe extern "win64" fn interpreted_proxy(slots: *const u64) -> isize {
    ndr_checked!(NdrClientCall3, local::variadic(slots, true, false))
}

unsafe extern "win64" fn async_client(slots: *const u64) -> isize {
    ndr_checked!(NdrAsyncClientCall, local::variadic(slots, false, true))
}

unsafe extern "win64" fn async_proxy(slots: *const u64) -> isize {
    ndr_checked!(Ndr64AsyncClientCall, local::variadic(slots, true, true))
}

win64_varargs_thunk!(NdrClientCall2 => interpreted_client, isize);
win64_varargs_thunk!(NdrClientCall3 => interpreted_proxy, isize);
win64_varargs_thunk!(NdrAsyncClientCall => async_client, isize);
win64_varargs_thunk!(Ndr64AsyncClientCall => async_proxy, isize);
win64_varargs_thunk!(NdrDcomAsyncClientCall => com::interpreter::client::variadic, isize);

pub unsafe extern "win64" fn NdrServerCall(message: usize) {
    ndr_checked!(NdrServerCall, local::server(message, false, &mut 0));
}

pub unsafe extern "win64" fn NdrServerCall2(message: usize) {
    ndr_checked!(NdrServerCall2, local::server(message, false, &mut 0));
}

pub unsafe extern "win64" fn NdrServerCallAll(message: usize) {
    ndr_checked!(NdrServerCallAll, local::server(message, false, &mut 0));
}

pub unsafe extern "win64" fn NdrAsyncServerCall(message: usize) {
    ndr_checked!(NdrAsyncServerCall, local::server(message, true, &mut 0));
}

pub unsafe extern "win64" fn NdrAsyncStubCall(
    stub: *mut u8,
    channel: *mut u8,
    message: *mut u8,
    phase: *mut u32,
) -> i32 {
    if stub.is_null() && channel.is_null() {
        return ndr_checked!(
            NdrAsyncStubCall,
            local::server(message as usize, true, phase)
        );
    }
    ndr_checked!(
        NdrAsyncStubCall,
        com::interpreter::call(stub, channel, message, phase)
    )
}

pub unsafe extern "win64" fn NdrDcomAsyncStubCall(
    stub: *mut u8,
    channel: *mut u8,
    message: *mut u8,
    phase: *mut u32,
) -> i32 {
    ndr_checked!(
        NdrDcomAsyncStubCall,
        com::interpreter::call(stub, channel, message, phase)
    )
}

pub unsafe extern "win64" fn NdrpClientCall2(
    desc: *const u8,
    format: *const u8,
    stack: *const u64,
    fpu_args: u8,
) -> isize {
    if local::ordinary(format as usize) {
        return ndr_checked!(NdrpClientCall2,local::direct(
            desc as usize, format as usize, stack as usize, None, false
        ));
    }
    com::interpreter::client::direct(desc, format, stack, fpu_args)
}

pub unsafe extern "win64" fn NdrStubCall(
    stub: *mut u8,
    channel: *mut u8,
    message: *mut u8,
    phase: *mut u32,
) -> i32 {
    if stub.is_null() && channel.is_null() {
        return ndr_checked!(NdrStubCall, local::server(message as usize, false, phase));
    }
    ndr_checked!(NdrStubCall, com::interpreter::call(stub, channel, message, phase))
}

pub unsafe extern "win64" fn NdrStubCall2(
    stub: *mut u8,
    channel: *mut u8,
    message: *mut u8,
    phase: *mut u32,
) -> i32 {
    if stub.is_null() && channel.is_null() {
        return ndr_checked!(NdrStubCall2, local::server(message as usize, false, phase));
    }
    ndr_checked!(NdrStubCall2, com::interpreter::call(stub, channel, message, phase))
}

pub unsafe extern "win64" fn NdrStubInitialize(
    msg: *mut u8,
    stub: *mut u8,
    desc: *const u8,
    channel: *mut u8,
) {
    ndr_checked!(
        NdrStubInitialize,
        channel::stub_initialize(msg as usize, stub as usize, desc as usize, channel as usize)
    )
}

pub unsafe extern "win64" fn NdrStubGetBuffer(iface: *mut u8, channel: *mut u8, stub: *mut u8) {
    ndr_checked!(NdrStubGetBuffer, channel::stub_get(iface as usize, channel as usize, stub as usize))
}

pub unsafe extern "win64" fn NdrClearOutParameters(stub: *mut u8, format: *const u8, arg: *mut c_void) {
    ndr_checked!(
        NdrClearOutParameters,
        ndr::stub::clear::out(stub as usize, format as usize, arg as usize)
    )
}

pub unsafe extern "win64" fn NdrCorrelationInitialize(stub: *mut u8, cache: *mut u8, size: u32, flags: u32) {
    ndr_checked!(
        NdrCorrelationInitialize,
        ndr::stub::correlation::initialize(stub as usize, cache as usize, size, flags)
    )
}

pub unsafe extern "win64" fn NdrCorrelationPass(stub: *mut u8) {
    ndr_checked!(NdrCorrelationPass, ndr::stub::correlation::pass(stub as usize))
}

pub unsafe extern "win64" fn NdrCorrelationFree(stub: *mut u8) {
    ndr_checked!(NdrCorrelationFree, ndr::stub::correlation::free(stub as usize))
}

pub unsafe extern "win64" fn NdrClientInitialize(msg: usize, stub: usize, desc: usize, op: u32) {
    ndr_checked!(
        NdrClientInitialize,
        ndr::stub::initialize(msg, stub, desc, Some(op))
    )
}
pub unsafe extern "win64" fn NdrServerInitialize(msg: usize, stub: usize, desc: usize) -> *mut u8 {
    ndr_checked!(
        NdrServerInitialize,
        ndr::stub::initialize(msg, stub, desc, None)
    );
    ptr::null_mut()
}
pub unsafe extern "win64" fn NdrServerInitializeUnmarshall(
    stub: usize,
    desc: usize,
    msg: usize,
) -> *mut u8 {
    ndr_checked!(
        NdrServerInitializeUnmarshall,
        ndr::stub::initialize(msg, stub, desc, None)
    );
    ptr::null_mut()
}
pub unsafe extern "win64" fn NdrServerInitializeMarshall(msg: usize, stub: usize) {
    ndr_checked!(
        NdrServerInitializeMarshall,
        ndr::legacy::marshall(msg, stub)
    )
}
pub unsafe extern "win64" fn NdrServerInitializePartial(
    msg: usize,
    stub: usize,
    desc: usize,
    requested: u32,
) {
    ndr_checked!(
        NdrServerInitializePartial,
        ndr::legacy::partial(msg, stub, desc, requested)
    )
}
pub unsafe extern "win64" fn NdrNsGetBuffer(stub: usize, size: u32, handle: usize) -> *mut u8 {
    ndr_checked!(NdrNsGetBuffer, names::buffer(stub, size, handle))
}
pub unsafe extern "win64" fn NdrNsSendReceive(stub: usize, end: usize, auto: usize) -> *mut u8 {
    ndr_checked!(NdrNsSendReceive, names::exchange(stub, end, auto))
}
pub unsafe extern "win64" fn NdrGetDcomProtocolVersion(stub: usize, out: *mut [u16; 2]) -> i32 {
    ndr::legacy::dcom_version(stub, out)
}
pub unsafe extern "win64" fn NdrUserMarshalSimpleTypeConvert(
    flags: usize,
    buffer: usize,
    format: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrUserMarshalSimpleTypeConvert,
        ndr::legacy::convert(flags, buffer, format)
    )
}

pub unsafe extern "win64" fn NdrClientInitializeNew(msg: *mut u8, stub: *mut u8, desc: *const u8, op: u32) {
    ndr_checked!(
        NdrClientInitializeNew,
        ndr::stub::initialize(msg as usize, stub as usize, desc as usize, Some(op))
    )
}

pub unsafe extern "win64" fn NdrServerInitializeNew(msg: *mut u8, stub: *mut u8, desc: *const u8) -> *mut u8 {
    ndr_checked!(
        NdrServerInitializeNew,
        ndr::stub::initialize(msg as usize, stub as usize, desc as usize, None)
    );
    ptr::null_mut()
}

pub unsafe extern "win64" fn NdrGetBuffer(stub: *mut u8, size: u32, handle: usize) -> *mut u8 {
    ndr_checked!(NdrGetBuffer, ndr::stub::get_buffer(stub as usize, size, handle))
}

pub unsafe extern "win64" fn NdrFreeBuffer(stub: *mut u8) {
    ndr_checked!(NdrFreeBuffer, ndr::stub::free_buffer(stub as usize))
}

pub unsafe extern "win64" fn NdrAllocate(stub: *mut u8, len: usize) -> *mut c_void {
    ndr_checked!(NdrAllocate, ndr::stub::allocate(stub as usize, len)).cast()
}

pub unsafe extern "win64" fn NdrGetUserMarshalInfo(flags: *const u32, level: u32, info: *mut u8) -> i32 {
    ndr::stub::marshal_info(flags as usize, level, info as usize).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn NdrTypeSize(stub: usize, memory: usize, format: usize) {
    ndr_checked!(
        NdrTypeSize,
        ndr::types::dispatch(ndr::types::Action::Size, stub, memory, format)
    );
}

pub unsafe extern "win64" fn NdrTypeMarshall(stub: usize, memory: usize, format: usize) -> *mut u8 {
    ndr_checked!(
        NdrTypeMarshall,
        ndr::types::dispatch(ndr::types::Action::Marshal, stub, memory, format)
    )
}

pub unsafe extern "win64" fn NdrTypeUnmarshall(
    stub: usize,
    slot: usize,
    format: usize,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrTypeUnmarshall,
        ndr::types::dispatch(
            ndr::types::Action::Unmarshal(force != 0),
            stub,
            slot,
            format
        )
    )
}

pub unsafe extern "win64" fn NdrTypeFree(stub: usize, memory: usize, format: usize) {
    ndr_checked!(
        NdrTypeFree,
        ndr::types::dispatch(ndr::types::Action::Free, stub, memory, format)
    );
}

pub unsafe extern "win64" fn NdrGetSimpleTypeBufferSize(code: u8) -> u32 {
    ndr::tables::WIRE_BYTES[code as usize] as u32
}

pub unsafe extern "win64" fn NdrGetSimpleTypeMemorySize(code: u8) -> u32 {
    ndr::tables::MEMORY_BYTES[code as usize] as u32
}

pub unsafe extern "win64" fn NdrGetSimpleTypeBufferAlignment(code: u8) -> u32 {
    ndr::tables::ALIGNMENT[code as usize] as u32
}

pub unsafe extern "win64" fn NdrSimpleTypeMarshall(stub: *mut u8, memory: *const u8, format: u8) {
    ndr_checked!(NdrSimpleTypeMarshall, ndr::stub::simple(stub as usize, memory as usize, format, true))
}

pub unsafe extern "win64" fn NdrSimpleTypeUnmarshall(stub: *mut u8, memory: *mut u8, format: u8) {
    ndr_checked!(NdrSimpleTypeUnmarshall, ndr::stub::simple(stub as usize, memory as usize, format, false))
}

pub unsafe extern "win64" fn NdrPointerBufferSize(stub: *mut u8, pointer: *const u8, format: *const u8) {
    ndr_checked!(NdrPointerBufferSize, pointers::buffer_size(stub as usize, pointer as usize, format as usize))
}

pub unsafe extern "win64" fn NdrPointerMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(NdrPointerMemorySize, pointers::memory_size(stub as usize, format as usize))
}

pub unsafe extern "win64" fn NdrPointerMarshall(
    stub: *mut u8,
    pointer: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(NdrPointerMarshall, pointers::marshal(stub as usize, pointer as usize, format as usize))
}

pub unsafe extern "win64" fn NdrPointerUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    _force: u8,
) -> *mut u8 {
    ndr_checked!(NdrPointerUnmarshall, pointers::unmarshal(stub as usize, slot as usize, format as usize))
}

pub unsafe extern "win64" fn NdrPointerFree(stub: *mut u8, pointer: *mut u8, format: *const u8) {
    ndr_checked!(NdrPointerFree, pointers::free(stub as usize, pointer as usize, format as usize))
}

pub unsafe extern "win64" fn NdrRangeUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(NdrRangeUnmarshall, values::range(stub as usize, slot as usize, format as usize, force != 0))
}

pub unsafe extern "win64" fn NdrConvert(stub: *mut u8, format: *const u8) {
    ndr_checked!(NdrConvert, ndr::convert::convert(stub as usize, format as usize, None))
}

pub unsafe extern "win64" fn NdrConvert2(stub: *mut u8, format: *const u8, count: i32) {
    ndr_checked!(NdrConvert2, ndr::convert::convert(stub as usize, format as usize, Some(count)))
}

pub unsafe extern "win64" fn NdrInterfacePointerBufferSize(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(NdrInterfacePointerBufferSize, com::interface::buffer_size(stub, memory, format))
}

pub unsafe extern "win64" fn NdrInterfacePointerMarshall(
    stub: *mut u8,
    memory: *mut u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(NdrInterfacePointerMarshall, com::interface::marshal(stub, memory, format))
}

pub unsafe extern "win64" fn NdrInterfacePointerUnmarshall(
    stub: *mut u8,
    out: *mut *mut u8,
    format: *const u8,
    must_alloc: u8,
) -> *mut u8 {
    ndr_checked!(NdrInterfacePointerUnmarshall, com::interface::unmarshal(stub, out, format, must_alloc))
}

pub unsafe extern "win64" fn NdrInterfacePointerFree(_stub: *mut u8, memory: *mut u8, _format: *const u8) {
    ndr_checked!(NdrInterfacePointerFree, com::interface_free(memory))
}

pub unsafe extern "win64" fn NdrInterfacePointerMemorySize(stub: *mut u8, _format: *const u8) -> u32 {
    ndr_checked!(NdrInterfacePointerMemorySize, com::interface_memory_size(stub))
}

pub unsafe extern "win64" fn NdrByteCountPointerBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrByteCountPointerBufferSize,
        ndr::bytecount::buffer_size(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrByteCountPointerMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrByteCountPointerMarshall,
        ndr::bytecount::marshal(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrByteCountPointerUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrByteCountPointerUnmarshall,
        ndr::bytecount::unmarshal(stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrByteCountPointerFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrByteCountPointerFree,
        ndr::bytecount::free(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrXmitOrRepAsBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrXmitOrRepAsBufferSize,
        ndr::xmit::buffer_size(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrXmitOrRepAsMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrXmitOrRepAsMemorySize,
        ndr::xmit::memory_size(stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrXmitOrRepAsMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrXmitOrRepAsMarshall,
        ndr::xmit::marshal(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrXmitOrRepAsUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrXmitOrRepAsUnmarshall,
        ndr::xmit::unmarshal(stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrXmitOrRepAsFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrXmitOrRepAsFree,
        ndr::xmit::free(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrUserMarshalBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrUserMarshalBufferSize,
        ndr::usermarshal::buffer_size(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrUserMarshalMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrUserMarshalMemorySize,
        ndr::usermarshal::memory_size(stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrUserMarshalMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrUserMarshalMarshall,
        ndr::usermarshal::marshal(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrUserMarshalUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrUserMarshalUnmarshall,
        ndr::usermarshal::unmarshal(stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrUserMarshalFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrUserMarshalFree,
        ndr::usermarshal::free(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrEncapsulatedUnionBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrEncapsulatedUnionBufferSize,
        unions::buffer_size(unions::Form::Encapsulated, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrEncapsulatedUnionMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrEncapsulatedUnionMemorySize,
        unions::memory_size(unions::Form::Encapsulated, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrEncapsulatedUnionMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrEncapsulatedUnionMarshall,
        unions::marshal(unions::Form::Encapsulated, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrEncapsulatedUnionUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrEncapsulatedUnionUnmarshall,
        unions::unmarshal(unions::Form::Encapsulated, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrEncapsulatedUnionFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrEncapsulatedUnionFree,
        unions::free(unions::Form::Encapsulated, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrNonEncapsulatedUnionBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrNonEncapsulatedUnionBufferSize,
        unions::buffer_size(unions::Form::NonEncapsulated, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrNonEncapsulatedUnionMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrNonEncapsulatedUnionMemorySize,
        unions::memory_size(unions::Form::NonEncapsulated, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrNonEncapsulatedUnionMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrNonEncapsulatedUnionMarshall,
        unions::marshal(unions::Form::NonEncapsulated, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrNonEncapsulatedUnionUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrNonEncapsulatedUnionUnmarshall,
        unions::unmarshal(unions::Form::NonEncapsulated, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrNonEncapsulatedUnionFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrNonEncapsulatedUnionFree,
        unions::free(unions::Form::NonEncapsulated, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrHardStructBufferSize(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) {
    ndr_checked!(
        NdrHardStructBufferSize,
        ndr::stub::hard::buffer_size(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrHardStructMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrHardStructMemorySize,
        ndr::stub::hard::memory_size(stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrHardStructMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrHardStructMarshall,
        ndr::stub::hard::marshal(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrHardStructUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrHardStructUnmarshall,
        ndr::stub::hard::unmarshal(stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrHardStructFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrHardStructFree,
        ndr::stub::hard::free(stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrComplexStructBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrComplexStructBufferSize,
        complex::buffer_size(complex::Form::Struct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrComplexStructMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrComplexStructMemorySize,
        complex::memory_size(complex::Form::Struct, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrComplexStructMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrComplexStructMarshall,
        complex::marshal(complex::Form::Struct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrComplexStructUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrComplexStructUnmarshall,
        complex::unmarshal(complex::Form::Struct, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrComplexStructFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrComplexStructFree,
        complex::free(complex::Form::Struct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrComplexArrayBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrComplexArrayBufferSize,
        complex::buffer_size(complex::Form::Array, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrComplexArrayMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrComplexArrayMemorySize,
        complex::memory_size(complex::Form::Array, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrComplexArrayMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrComplexArrayMarshall,
        complex::marshal(complex::Form::Array, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrComplexArrayUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrComplexArrayUnmarshall,
        complex::unmarshal(complex::Form::Array, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrComplexArrayFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrComplexArrayFree,
        complex::free(complex::Form::Array, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrSimpleStructBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrSimpleStructBufferSize,
        values::buffer_size(Kind::SimpleStruct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrSimpleStructMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrSimpleStructMemorySize,
        values::memory_size(Kind::SimpleStruct, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrSimpleStructMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrSimpleStructMarshall,
        values::marshal(Kind::SimpleStruct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrSimpleStructUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrSimpleStructUnmarshall,
        values::unmarshal(Kind::SimpleStruct, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrSimpleStructFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrSimpleStructFree,
        values::free(Kind::SimpleStruct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantStructBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrConformantStructBufferSize,
        values::buffer_size(Kind::ConformantStruct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantStructMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrConformantStructMemorySize,
        values::memory_size(Kind::ConformantStruct, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantStructMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantStructMarshall,
        values::marshal(Kind::ConformantStruct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantStructUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantStructUnmarshall,
        values::unmarshal(Kind::ConformantStruct, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrConformantStructFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrConformantStructFree,
        values::free(Kind::ConformantStruct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingStructBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrConformantVaryingStructBufferSize,
        values::buffer_size(Kind::ConformantVaryingStruct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingStructMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrConformantVaryingStructMemorySize,
        values::memory_size(Kind::ConformantVaryingStruct, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingStructMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantVaryingStructMarshall,
        values::marshal(Kind::ConformantVaryingStruct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingStructUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantVaryingStructUnmarshall,
        values::unmarshal(Kind::ConformantVaryingStruct, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingStructFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrConformantVaryingStructFree,
        values::free(Kind::ConformantVaryingStruct, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrFixedArrayBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrFixedArrayBufferSize,
        values::buffer_size(Kind::FixedArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrFixedArrayMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrFixedArrayMemorySize,
        values::memory_size(Kind::FixedArray, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrFixedArrayMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrFixedArrayMarshall,
        values::marshal(Kind::FixedArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrFixedArrayUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrFixedArrayUnmarshall,
        values::unmarshal(Kind::FixedArray, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrFixedArrayFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrFixedArrayFree,
        values::free(Kind::FixedArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantArrayBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrConformantArrayBufferSize,
        values::buffer_size(Kind::ConformantArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantArrayMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrConformantArrayMemorySize,
        values::memory_size(Kind::ConformantArray, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantArrayMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantArrayMarshall,
        values::marshal(Kind::ConformantArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantArrayUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantArrayUnmarshall,
        values::unmarshal(Kind::ConformantArray, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrConformantArrayFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrConformantArrayFree,
        values::free(Kind::ConformantArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingArrayBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrConformantVaryingArrayBufferSize,
        values::buffer_size(Kind::ConformantVaryingArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingArrayMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrConformantVaryingArrayMemorySize,
        values::memory_size(Kind::ConformantVaryingArray, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingArrayMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantVaryingArrayMarshall,
        values::marshal(Kind::ConformantVaryingArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingArrayUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantVaryingArrayUnmarshall,
        values::unmarshal(Kind::ConformantVaryingArray, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrConformantVaryingArrayFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrConformantVaryingArrayFree,
        values::free(Kind::ConformantVaryingArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrVaryingArrayBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrVaryingArrayBufferSize,
        values::buffer_size(Kind::VaryingArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrVaryingArrayMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrVaryingArrayMemorySize,
        values::memory_size(Kind::VaryingArray, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrVaryingArrayMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrVaryingArrayMarshall,
        values::marshal(Kind::VaryingArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrVaryingArrayUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrVaryingArrayUnmarshall,
        values::unmarshal(Kind::VaryingArray, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrVaryingArrayFree(stub: *mut u8, memory: *mut u8, format: *const u8) {
    ndr_checked!(
        NdrVaryingArrayFree,
        values::free(Kind::VaryingArray, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantStringBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrConformantStringBufferSize,
        values::buffer_size(Kind::ConformantString, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantStringMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrConformantStringMemorySize,
        values::memory_size(Kind::ConformantString, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantStringMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantStringMarshall,
        values::marshal(Kind::ConformantString, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrConformantStringUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrConformantStringUnmarshall,
        values::unmarshal(Kind::ConformantString, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrNonConformantStringBufferSize(stub: *mut u8, memory: *const u8, format: *const u8) {
    ndr_checked!(
        NdrNonConformantStringBufferSize,
        values::buffer_size(Kind::NonConformantString, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrNonConformantStringMemorySize(stub: *mut u8, format: *const u8) -> u32 {
    ndr_checked!(
        NdrNonConformantStringMemorySize,
        values::memory_size(Kind::NonConformantString, stub as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrNonConformantStringMarshall(
    stub: *mut u8,
    memory: *const u8,
    format: *const u8,
) -> *mut u8 {
    ndr_checked!(
        NdrNonConformantStringMarshall,
        values::marshal(Kind::NonConformantString, stub as usize, memory as usize, format as usize)
    )
}

pub unsafe extern "win64" fn NdrNonConformantStringUnmarshall(
    stub: *mut u8,
    slot: *mut *mut u8,
    format: *const u8,
    force: u8,
) -> *mut u8 {
    ndr_checked!(
        NdrNonConformantStringUnmarshall,
        values::unmarshal(Kind::NonConformantString, stub as usize, slot as usize, format as usize, force != 0)
    )
}

pub unsafe extern "win64" fn NdrFullPointerXlatInit(count: u32, side: i32) -> *mut u8 {
    match ndr::full_pointer::init(count, side) {
        Ok(key) => key as *mut u8,
        Err(_) => ptr::null_mut(),
    }
}

pub unsafe extern "win64" fn NdrFullPointerXlatFree(table: *mut u8) {
    ndr::full_pointer::destroy(table as usize);
}

pub unsafe extern "win64" fn NdrFullPointerQueryPointer(
    table: *mut u8,
    pointer: *mut c_void,
    phase: u8,
    out: *mut u32,
) -> i32 {
    ndr_checked!(
        NdrFullPointerQueryPointer,
        ndr::full_pointer::query_pointer(table as usize, pointer as usize, phase, out)
    )
}

pub unsafe extern "win64" fn NdrFullPointerQueryRefId(
    table: *mut u8,
    id: u32,
    phase: u8,
    out: *mut *mut c_void,
) -> i32 {
    ndr_checked!(
        NdrFullPointerQueryRefId,
        ndr::full_pointer::query_id(table as usize, id, phase, out.cast())
    )
}

pub unsafe extern "win64" fn NdrFullPointerInsertRefId(table: *mut u8, id: u32, pointer: *mut c_void) {
    ndr_checked!(
        NdrFullPointerInsertRefId,
        ndr::full_pointer::insert(table as usize, id, pointer as usize)
    )
}

pub unsafe extern "win64" fn NdrFullPointerFree(table: *mut u8, pointer: *mut c_void) -> i32 {
    ndr_checked!(
        NdrFullPointerFree,
        ndr::full_pointer::free(table as usize, pointer as usize)
    )
}

pub unsafe extern "win64" fn RpcIfInqId(spec: *const u8, out: *mut u8) -> i32 {
    // The RPC_CLIENT_INTERFACE and RPC_SERVER_INTERFACE headers share a
    // DWORD followed by an RPC_SYNTAX_IDENTIFIER (UUID, major, minor).
    if !readable_slot(spec.cast::<[u8; 24]>()) || !writable_slot(out.cast::<[u8; 20]>()) {
        return INVALID_ARG;
    }
    let id = spec.add(4).cast::<[u8; 20]>().read_unaligned();
    out.cast::<[u8; 20]>().write_unaligned(id);
    OK
}

pub unsafe extern "win64" fn RpcServerRegisterIf(
    spec: *const u8,
    ty: *const u8,
    epv: *const c_void,
) -> i32 {
    managers::register(spec, ty, epv, 0, u32::MAX, 0, ptr::null())
}

pub unsafe extern "win64" fn RpcServerRegisterIfEx(
    spec: *const u8,
    ty: *const u8,
    epv: *const c_void,
    flags: u32,
    _max_calls: u32,
    callback: usize,
) -> i32 {
    managers::register(spec, ty, epv, flags, u32::MAX, callback, ptr::null())
}

pub unsafe extern "win64" fn RpcServerRegisterIf3(
    spec: *const u8,
    ty: *const u8,
    epv: *const c_void,
    flags: u32,
    _max_calls: u32,
    max_rpc_size: u32,
    callback: usize,
    security: *const c_void,
) -> i32 {
    managers::register(spec, ty, epv, flags, max_rpc_size, callback, security)
}

pub unsafe extern "win64" fn RpcServerInqIf(spec: *const u8, ty: *const u8, epv: *mut *mut c_void) -> i32 {
    managers::inquire(spec, ty, epv)
}

pub unsafe extern "win64" fn RpcServerUnregisterIfEx(spec: *const u8, ty: *const u8, rundown: i32) -> i32 {
    managers::unregister(spec, ty, rundown != 0)
}

pub unsafe extern "win64" fn RpcAsyncInitializeHandle(state: *mut u8, size: u32) -> i32 {
    asynchronous::initialize(state as usize, size)
}

pub unsafe extern "win64" fn RpcInitializeAsyncHandle(state: *mut u8, size: u32) -> i32 {
    RpcAsyncInitializeHandle(state, size)
}

// BlobSize is SIZE_T on Win64, including on the input side of Load.
pub unsafe extern "win64" fn RpcErrorSaveErrorInfo(
    handle: *mut u8,
    out: *mut *mut u8,
    size: *mut usize,
) -> i32 {
    extended::blob::save(handle, out, size)
}

pub unsafe extern "win64" fn RpcErrorLoadErrorInfo(
    data: *const u8,
    size: usize,
    handle: *mut u8,
) -> i32 {
    extended::blob::load(data, size, handle)
}

pub unsafe extern "win64" fn I_RpcGetExtendedError() -> i32 {
    extended::latest()
}
pub unsafe extern "win64" fn I_RpcTurnOnEEInfoPropagation() -> i32 {
    extended::turn_on()
}

pub unsafe extern "win64" fn RpcErrorAddRecord(info: *const u8) -> i32 {
    extended::add(info)
}

pub unsafe extern "win64" fn RpcErrorClearInformation() {
    extended::clear()
}

pub unsafe extern "win64" fn RpcErrorStartEnumeration(handle: *mut u8) -> i32 {
    extended::start(handle)
}

pub unsafe extern "win64" fn RpcErrorResetEnumeration(handle: *mut u8) -> i32 {
    extended::reset(handle)
}

pub unsafe extern "win64" fn RpcErrorEndEnumeration(handle: *mut u8) -> i32 {
    extended::end(handle)
}

// The Windows SDK names this entry RpcErrorGetNumberOfRecords.
pub unsafe extern "win64" fn RpcErrorGetNumberOfRecords(handle: *mut u8, out: *mut i32) -> i32 {
    extended::count(handle, out)
}

pub unsafe extern "win64" fn RpcErrorGetNextRecord(handle: *mut u8, copy_strings: i32, info: *mut u8) -> i32 {
    extended::next(handle, copy_strings, info)
}

pub unsafe extern "win64" fn RpcExceptionFilter(exception: u32) -> i32 {
    // Include the additional Windows CONTINUE_SEARCH cases identified by
    // Wine's dlls/rpcrt4/tests/rpc.c test_RpcExceptionFilter.
    match exception {
        0x8000_0001..=0x8000_0003 | 0xc000_0005 | 0xc000_0006 | 0xc000_001d
        | 0xc000_0096 | 0xc000_00aa | 0xc000_00fd | 0xc000_0194 | 0xc000_0235 => 0,
        _ => 1,
    }
}

pub unsafe extern "win64" fn I_RpcExceptionFilter(exception: u32) -> i32 {
    RpcExceptionFilter(exception)
}

pub unsafe extern "win64" fn RpcRaiseException(exception: i32) {
    crate::unwind::raise_export_exception(
        RpcRaiseException as *const () as usize,
        "rpcrt4.dll",
        "RpcRaiseException",
        exception as u32,
        &[],
    );
}

pub unsafe extern "win64" fn I_RpcMapWin32Status(code: i32) -> i32 {
    status::nt_status(code as u32) as i32
}

pub unsafe extern "win64" fn NdrProxyErrorHandler(exception: u32) -> i32 {
    if (exception as i32) <= 0 {
        exception as i32
    } else {
        (0x8007_0000 | (exception & 0xffff)) as i32
    }
}

pub unsafe extern "win64" fn NdrMapCommAndFaultStatus(
    _stub: *mut u8,
    comm: *mut u32,
    fault: *mut u32,
    code: i32,
) -> i32 {
    if !writable_slot(comm) || !writable_slot(fault) {
        return INVALID_ARG;
    }
    let communication = matches!(
        code,
        6 | 1702 | 1717 | 1722 | 1723 | 1727 | 1728 | 1730 | 1732 | 1745 | 1753 | 1820
    );
    comm.write_unaligned(if communication { code as u32 } else { 0 });
    fault.write_unaligned(if communication { 0 } else { code as u32 });
    OK
}

pub unsafe extern "win64" fn DceErrorInqTextA(code: i32, out: *mut u8) -> i32 {
    if out.is_null() {
        return INVALID_ARG;
    }
    let text = status::text(code as u32);
    if crate::kernel32::memory::inaccessible(out as usize, text.len() + 1, true).is_some()
        || !crate::strings::write_ansi_buf(&text, out, 256).0
    {
        return INVALID_ARG;
    }
    OK
}

pub unsafe extern "win64" fn DceErrorInqTextW(code: i32, out: *mut u16) -> i32 {
    if out.is_null() {
        return INVALID_ARG;
    }
    let text = status::text(code as u32);
    let required = text.encode_utf16().count() + 1;
    if required > 256 || crate::kernel32::memory::inaccessible(out as usize, required * 2, true).is_some() {
        return INVALID_ARG;
    }
    crate::strings::write_wide_z(out, 256, &text);
    OK
}

pub unsafe extern "win64" fn UuidToStringA(uuid: *const u8, out: *mut *mut u8) -> i32 {
    if !readable_slot(uuid.cast::<Uuid>()) {
        return INVALID_ARG;
    }
    let text = super::guid_string(uuid);
    put(out, text.trim_matches(['{', '}']).as_bytes())
}

pub unsafe extern "win64" fn UuidToStringW(uuid: *const u8, out: *mut *mut u16) -> i32 {
    if !readable_slot(uuid.cast::<Uuid>()) {
        return INVALID_ARG;
    }
    let text = super::guid_string(uuid);
    put(out, &text.trim_matches(['{', '}']).encode_utf16().collect::<Vec<_>>())
}

pub unsafe extern "win64" fn RpcStringFreeA(slot: *mut *mut u8) -> i32 {
    free_string(slot)
}

pub unsafe extern "win64" fn RpcStringBindingComposeA(
    obj: *const u8,
    protocol: *const u8,
    addr: *const u8,
    endpoint: *const u8,
    options: *const u8,
    out: *mut *mut u8,
) -> i32 {
    binding::compose_raw([obj, protocol, addr, endpoint, options], out)
}

pub unsafe extern "win64" fn RpcStringBindingParseA(
    s: *const u8,
    obj: *mut *mut u8,
    protocol: *mut *mut u8,
    addr: *mut *mut u8,
    endpoint: *mut *mut u8,
    options: *mut *mut u8,
) -> i32 {
    binding::parse_raw(s, [obj, protocol, addr, endpoint, options])
}

pub unsafe extern "win64" fn RpcBindingFromStringBindingA(s: *const u8, out: *mut usize) -> i32 {
    // Reject lossy endpoint conversion before creating a descriptor.
    binding::create(
        binding::component(s).and_then(|s| String::from_utf8(s).map_err(|_| INVALID_STRING_BINDING)),
        out,
    )
}

pub unsafe extern "win64" fn RpcBindingToStringBindingA(h: usize, out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return binding::validate(h).err().unwrap_or(OK);
    }
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    out.write_unaligned(ptr::null_mut());
    match binding::render(h) {
        Ok(s) => put(out, s.as_bytes()),
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn RpcStringFreeW(slot: *mut *mut u16) -> i32 {
    free_string(slot)
}

pub unsafe extern "win64" fn RpcStringBindingComposeW(
    obj: *const u16,
    protocol: *const u16,
    addr: *const u16,
    endpoint: *const u16,
    options: *const u16,
    out: *mut *mut u16,
) -> i32 {
    binding::compose_raw([obj, protocol, addr, endpoint, options], out)
}

pub unsafe extern "win64" fn RpcStringBindingParseW(
    s: *const u16,
    obj: *mut *mut u16,
    protocol: *mut *mut u16,
    addr: *mut *mut u16,
    endpoint: *mut *mut u16,
    options: *mut *mut u16,
) -> i32 {
    binding::parse_raw(s, [obj, protocol, addr, endpoint, options])
}

pub unsafe extern "win64" fn RpcBindingFromStringBindingW(s: *const u16, out: *mut usize) -> i32 {
    binding::create(
        binding::component(s).and_then(|s| String::from_utf16(&s).map_err(|_| INVALID_STRING_BINDING)),
        out,
    )
}

pub unsafe extern "win64" fn RpcBindingToStringBindingW(h: usize, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return binding::validate(h).err().unwrap_or(OK);
    }
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    out.write_unaligned(ptr::null_mut());
    match binding::render(h) {
        Ok(s) => put(out, &s.encode_utf16().collect::<Vec<_>>()),
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn RpcBindingCopy(h: usize, out: *mut usize) -> i32 {
    binding::duplicate(h, out)
}

pub unsafe extern "win64" fn RpcBindingReset(h: usize) -> i32 {
    binding::reset(h)
}

pub unsafe extern "win64" fn RpcBindingFree(slot: *mut usize) -> i32 {
    if !writable_slot(slot) || !readable_slot(slot) {
        return INVALID_ARG;
    }
    binding::free_slot(slot)
}

pub unsafe extern "win64" fn RpcBindingVectorFree(slot: *mut *mut u8) -> i32 {
    binding::free_vector(slot)
}

pub unsafe extern "win64" fn RpcMgmtSetComTimeout(h: usize, value: u32) -> i32 {
    binding::set_com_timeout(h, value)
}

pub unsafe extern "win64" fn RpcMgmtInqComTimeout(h: usize, out: *mut u32) -> i32 {
    binding::inq_com_timeout(h, out)
}

pub unsafe extern "win64" fn RpcBindingSetOption(h: usize, option: u32, value: usize) -> i32 {
    binding::set_option(h, option, value)
}

pub unsafe extern "win64" fn RpcBindingInqOption(h: usize, option: u32, out: *mut usize) -> i32 {
    binding::inq_option(h, option, out)
}

pub unsafe extern "win64" fn I_RpcBindingInqTransportType(h: usize, out: *mut u32) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    if let Err(e) = binding::validate(h) {
        return e;
    }
    // This describes the requested protocol, not connection availability.
    out.write_unaligned(4); // TRANSPORT_TYPE_LPC, include/rpcdcep.h
    OK
}

pub unsafe extern "win64" fn TowerConstruct(
    object: *const u8,
    syntax: *const u8,
    protseq: *const u8,
    endpoint: *const u8,
    address: *const u8,
    out: *mut *mut u8,
) -> i32 {
    tower::construct(object, syntax, protseq, endpoint, address, out)
}

pub unsafe extern "win64" fn TowerExplode(
    input: *const u8,
    object: *mut u8,
    syntax: *mut u8,
    protseq: *mut *mut u8,
    endpoint: *mut *mut u8,
    address: *mut *mut u8,
) -> i32 {
    tower::explode(input, object, syntax, protseq, endpoint, address)
}

pub unsafe extern "win64" fn I_RpcConnectionInqSockBuffSize(
    receive: *mut u32,
    send: *mut u32,
) -> i32 {
    server::socket_sizes(receive, send)
}
pub unsafe extern "win64" fn I_RpcConnectionSetSockBuffSize(receive: u32, send: u32) -> i32 {
    server::configure_sizes(receive, send)
}
pub unsafe extern "win64" fn I_RpcServerSetAddressChangeFn(callback: usize) -> i32 {
    server::set_address_change(callback)
}
pub unsafe extern "win64" fn I_RpcServerInqAddressChangeFn() -> usize {
    server::address_change()
}

pub unsafe extern "win64" fn I_RpcServerRegisterForwardFunction(callback: usize) -> i32 {
    server::register_forward(callback)
}

pub unsafe extern "win64" fn NDRcopy(target: *mut c_void, source: *const c_void, size: u32) {
    ndr_checked!(NDRcopy, ndr::ndr1::copy(target as usize, source as usize, size))
}

pub unsafe extern "win64" fn MIDL_wchar_strlen(source: *const u16) -> usize {
    ndr_checked!(MIDL_wchar_strlen, ndr::ndr1::wchar_strlen(source as usize))
}

pub unsafe extern "win64" fn MIDL_wchar_strcpy(target: *mut c_void, source: *const u16) {
    ndr_checked!(
        MIDL_wchar_strcpy,
        ndr::ndr1::wchar_strcpy(target as usize, source as usize)
    )
}

pub unsafe extern "win64" fn char_from_ndr(msg: usize, target: *mut u8) {
    ndr_checked!(char_from_ndr, ndr::ndr1::char_from_ndr(msg, target as usize))
}

pub unsafe extern "win64" fn char_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: *mut u8,
) {
    ndr_checked!(
        char_array_from_ndr,
        ndr::ndr1::char_array_from_ndr(msg, lower, upper, target as usize)
    )
}

pub unsafe extern "win64" fn short_from_ndr(msg: usize, target: *mut u16) {
    ndr_checked!(short_from_ndr, ndr::ndr1::short_from_ndr(msg, target as usize))
}

pub unsafe extern "win64" fn short_from_ndr_temp(
    source: *mut *mut u8,
    target: *mut u16,
    format: u32,
) {
    ndr_checked!(
        short_from_ndr_temp,
        ndr::ndr1::short_from_ndr_temp(source as usize, target as usize, format)
    )
}

pub unsafe extern "win64" fn short_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: *mut u16,
) {
    ndr_checked!(
        short_array_from_ndr,
        ndr::ndr1::short_array_from_ndr(msg, lower, upper, target as usize)
    )
}

pub unsafe extern "win64" fn long_from_ndr(msg: usize, target: *mut u32) {
    ndr_checked!(long_from_ndr, ndr::ndr1::long_from_ndr(msg, target as usize))
}

pub unsafe extern "win64" fn long_from_ndr_temp(
    source: *mut *mut u8,
    target: *mut u32,
    format: u32,
) {
    ndr_checked!(
        long_from_ndr_temp,
        ndr::ndr1::long_from_ndr_temp(source as usize, target as usize, format)
    )
}

pub unsafe extern "win64" fn long_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: *mut u32,
) {
    ndr_checked!(
        long_array_from_ndr,
        ndr::ndr1::long_array_from_ndr(msg, lower, upper, target as usize)
    )
}

pub unsafe extern "win64" fn enum_from_ndr(msg: usize, target: *mut u32) {
    ndr_checked!(enum_from_ndr, ndr::ndr1::enum_from_ndr(msg, target as usize))
}

pub unsafe extern "win64" fn float_from_ndr(msg: usize, target: *mut u32) {
    ndr_checked!(float_from_ndr, ndr::ndr1::float_from_ndr(msg, target as usize))
}

pub unsafe extern "win64" fn float_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: *mut u32,
) {
    ndr_checked!(
        float_array_from_ndr,
        ndr::ndr1::float_array_from_ndr(msg, lower, upper, target as usize)
    )
}

pub unsafe extern "win64" fn double_from_ndr(msg: usize, target: *mut u64) {
    ndr_checked!(double_from_ndr, ndr::ndr1::double_from_ndr(msg, target as usize))
}

pub unsafe extern "win64" fn double_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: *mut u64,
) {
    ndr_checked!(
        double_array_from_ndr,
        ndr::ndr1::double_array_from_ndr(msg, lower, upper, target as usize)
    )
}

pub unsafe extern "win64" fn NdrPartialIgnoreClientBufferSize(stub: usize, memory: usize) {
    ndr_checked!(
        NdrPartialIgnoreClientBufferSize,
        ndr::partial_ignore::client_buffer_size(stub, memory)
    )
}

pub unsafe extern "win64" fn NdrPartialIgnoreClientMarshall(stub: usize, memory: usize) {
    ndr_checked!(
        NdrPartialIgnoreClientMarshall,
        ndr::partial_ignore::client_marshall(stub, memory)
    )
}

pub unsafe extern "win64" fn NdrPartialIgnoreServerUnmarshall(stub: usize, memory_slot: usize) {
    ndr_checked!(
        NdrPartialIgnoreServerUnmarshall,
        ndr::partial_ignore::server_unmarshall(stub, memory_slot)
    )
}

pub unsafe extern "win64" fn NdrPartialIgnoreServerInitialize(
    stub: usize,
    memory_slot: usize,
    format: usize,
) {
    ndr_checked!(
        NdrPartialIgnoreServerInitialize,
        ndr::partial_ignore::server_initialize(stub, memory_slot, format)
    )
}

pub unsafe extern "win64" fn RpcServerInqCallAttributesA(binding: usize, attrs: usize) -> i32 {
    calls::attributes(binding, attrs)
}

pub unsafe extern "win64" fn RpcServerInqCallAttributesW(binding: usize, attrs: usize) -> i32 {
    calls::attributes(binding, attrs)
}

pub unsafe extern "win64" fn I_RpcBindingInqConnId(
    binding: usize,
    id: *mut usize,
    first: *mut i32,
) -> i32 {
    calls::connection(binding, id, first)
}

pub unsafe extern "win64" fn I_RpcServerInqLocalConnAddress(
    binding: usize,
    buffer: usize,
    size: *mut u32,
    format: *mut u32,
) -> i32 {
    calls::local_address(binding, buffer, size, format)
}

pub unsafe extern "win64" fn RpcFreeAuthorizationContext(slot: *mut usize) -> i32 {
    identity::release_context(slot)
}

pub unsafe extern "win64" fn RpcCertGeneratePrincipalNameA(
    context: usize,
    flags: u32,
    out: *mut *mut u8,
) -> i32 {
    identity::certificate_name(context, flags, out)
}
pub unsafe extern "win64" fn RpcCertGeneratePrincipalNameW(
    context: usize,
    flags: u32,
    out: *mut *mut u16,
) -> i32 {
    identity::certificate_name(context, flags, out)
}

pub unsafe extern "win64" fn RpcMgmtInqDefaultProtectLevel(service: u32, level: *mut u32) -> i32 {
    identity::default_level(service, level)
}

pub unsafe extern "win64" fn I_RpcBindingInqWireIdForSnego(binding: usize, wire: *mut u8) -> i32 {
    identity::wire_id(binding, wire)
}

pub unsafe extern "win64" fn I_RpcIfInqTransferSyntaxes(
    spec: usize,
    buffer: *mut [u8; 20],
    capacity: u32,
    count: *mut u32,
) -> i32 {
    managers::transfer_syntaxes(spec, buffer, capacity, count)
}

pub unsafe extern "win64" fn I_RpcGetCurrentCallHandle() -> usize {
    calls::current().map_or(0, |frame| frame.server)
}

pub unsafe extern "win64" fn I_RpcBindingInqLocalClientPID(h: usize, pid: *mut u32) -> i32 {
    protocol::client_pid(h, pid)
}

pub unsafe extern "win64" fn RpcNetworkIsProtseqValidA(name: *const u8) -> i32 {
    protocol::check(name)
}

pub unsafe extern "win64" fn RpcNetworkIsProtseqValidW(name: *const u16) -> i32 {
    protocol::check(name)
}

pub unsafe extern "win64" fn RpcNetworkInqProtseqsA(out: *mut *mut u8) -> i32 {
    protocol::enumerate(out)
}

pub unsafe extern "win64" fn RpcNetworkInqProtseqsW(out: *mut *mut u8) -> i32 {
    protocol::enumerate(out)
}

pub unsafe extern "win64" fn RpcServerInqBindings(out: *mut *mut u8) -> i32 {
    server::bindings(out)
}

pub unsafe extern "win64" fn RpcProtseqVectorFreeA(slot: *mut *mut u8) -> i32 {
    vector::free_protocols::<u8>(slot).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcProtseqVectorFreeW(slot: *mut *mut u8) -> i32 {
    vector::free_protocols::<u16>(slot).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcIfIdVectorFree(slot: *mut *mut u8) -> i32 {
    vector::free_interfaces(slot).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcMgmtStatsVectorFree(slot: *mut *mut u8) -> i32 {
    vector::free_stats(slot)
}

pub unsafe extern "win64" fn RpcBindingInqObject(binding: usize, object: *mut u8) -> i32 {
    if !writable_slot(object.cast::<Uuid>()) {
        return INVALID_ARG;
    }
    match binding::object(binding) {
        Ok(value) => {
            object.cast::<Uuid>().write_unaligned(value);
            OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn RpcBindingSetObject(binding: usize, object: *const u8) -> i32 {
    let Some([value]) = uuid::inputs([object], ptr::null_mut()) else {
        return INVALID_ARG;
    };
    binding::set_object(binding, value)
}

pub unsafe extern "win64" fn I_RpcBindingCopy(binding: usize, out: *mut usize) -> i32 {
    binding::duplicate(binding, out)
}

pub unsafe extern "win64" fn I_RpcBindingSetAsync(binding: usize, blocking: usize) -> i32 {
    binding::set_async(binding, blocking)
}

pub unsafe extern "win64" fn RpcBindingServerFromClient(binding: usize, out: *mut usize) -> i32 {
    binding::server_from_client(current_or_explicit(binding), out)
}

pub unsafe extern "win64" fn RpcServerRegisterIf2(
    spec: *const u8,
    ty: *const u8,
    epv: *const c_void,
    flags: u32,
    _max_calls: u32,
    max_rpc_size: u32,
    callback: usize,
) -> i32 {
    managers::register(spec, ty, epv, flags, max_rpc_size, callback, ptr::null())
}

pub unsafe extern "win64" fn RpcServerUnregisterIf(
    spec: *const u8,
    ty: *const u8,
    _wait: u32,
) -> i32 {
    managers::unregister(spec, ty, false)
}

fn current_or_explicit(binding: usize) -> usize {
    if binding == 0 {
        unsafe { I_RpcGetCurrentCallHandle() }
    } else {
        binding
    }
}

pub unsafe extern "win64" fn RpcImpersonateClient(binding: usize) -> i32 {
    identity::impersonation(current_or_explicit(binding))
}

pub unsafe extern "win64" fn RpcRevertToSelfEx(binding: usize) -> i32 {
    identity::impersonation(current_or_explicit(binding))
}

pub unsafe extern "win64" fn RpcRevertToSelf() -> i32 {
    RpcRevertToSelfEx(0)
}

pub unsafe extern "win64" fn I_RpcBindingInqSecurityContext(
    binding: usize,
    out: *mut usize,
) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    // A requested protection level never constitutes a negotiated context.
    binding::validate(binding).err().unwrap_or(1765)
}

pub unsafe extern "win64" fn I_RpcNsBindingSetEntryNameA(
    binding: usize,
    syntax: u32,
    name: *const u8,
) -> i32 {
    binding::set_entry(binding, syntax, name)
}

pub unsafe extern "win64" fn RpcNsBindingInqEntryNameA(
    binding: usize,
    syntax: u32,
    out: *mut *mut u8,
) -> i32 {
    binding::entry(binding, syntax, out)
}

pub unsafe extern "win64" fn RpcServerInqDefaultPrincNameA(service: u32, out: *mut *mut u8) -> i32 {
    identity::default_name(service, out)
}

pub unsafe extern "win64" fn RpcServerRegisterAuthInfoA(
    name: *const u8,
    service: u32,
    get_key: usize,
    arg: usize,
) -> i32 {
    identity::register(name, service, get_key, arg)
}

pub unsafe extern "win64" fn RpcMgmtInqServerPrincNameA(
    binding: usize,
    service: u32,
    out: *mut *mut u8,
) -> i32 {
    identity::registered_name(binding, service, out)
}

pub unsafe extern "win64" fn RpcBindingSetAuthInfoA(
    binding: usize,
    principal: *const u8,
    level: u32,
    service: u32,
    identity: usize,
    authorization: u32,
) -> i32 {
    RpcBindingSetAuthInfoExA(
        binding,
        principal,
        level,
        service,
        identity,
        authorization,
        ptr::null(),
    )
}

pub unsafe extern "win64" fn RpcBindingSetAuthInfoExA(
    binding: usize,
    principal: *const u8,
    level: u32,
    service: u32,
    identity: usize,
    authorization: u32,
    qos: *const u8,
) -> i32 {
    identity::set(
        binding,
        principal,
        level,
        service,
        identity,
        authorization,
        qos,
    )
}

pub unsafe extern "win64" fn RpcBindingInqAuthInfoA(
    binding: usize,
    principal: *mut *mut u8,
    level: *mut u32,
    service: *mut u32,
    identity: *mut usize,
    authorization: *mut u32,
) -> i32 {
    RpcBindingInqAuthInfoExA(
        binding,
        principal,
        level,
        service,
        identity,
        authorization,
        1,
        ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn RpcBindingInqAuthInfoExA(
    binding: usize,
    principal: *mut *mut u8,
    level: *mut u32,
    service: *mut u32,
    identity: *mut usize,
    authorization: *mut u32,
    version: u32,
    qos: *mut u8,
) -> i32 {
    identity::inquire(
        binding,
        principal,
        level,
        service,
        identity,
        authorization,
        version,
        qos,
    )
}

pub unsafe extern "win64" fn RpcBindingInqAuthClientA(
    binding: usize,
    privileges: *mut usize,
    principal: *mut *mut u8,
    level: *mut u32,
    service: *mut u32,
    authorization: *mut u32,
) -> i32 {
    RpcBindingInqAuthClientExA(
        binding,
        privileges,
        principal,
        level,
        service,
        authorization,
        0,
    )
}

pub unsafe extern "win64" fn RpcBindingInqAuthClientExA(
    binding: usize,
    _privileges: *mut usize,
    _principal: *mut *mut u8,
    _level: *mut u32,
    _service: *mut u32,
    _authorization: *mut u32,
    flags: u32,
) -> i32 {
    identity::inbound(current_or_explicit(binding), flags)
}

pub unsafe extern "win64" fn I_RpcNsInterfaceExported(
    syntax: u32,
    name: *const u16,
    spec: *const u8,
) -> i32 {
    names::notify(syntax, name, spec, true)
}
pub unsafe extern "win64" fn I_RpcNsInterfaceUnexported(
    syntax: u32,
    name: *const u16,
    spec: *const u8,
) -> i32 {
    names::notify(syntax, name, spec, false)
}
pub unsafe extern "win64" fn I_RpcBindingToStaticStringBindingW(
    h: usize,
    out: *mut *mut u16,
) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    match binding::render_static(h, true) {
        Ok(text) => put(out, &text.encode_utf16().collect::<Vec<_>>()),
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn I_RpcNsBindingSetEntryNameW(
    binding: usize,
    syntax: u32,
    name: *const u16,
) -> i32 {
    binding::set_entry(binding, syntax, name)
}

pub unsafe extern "win64" fn RpcNsBindingInqEntryNameW(
    binding: usize,
    syntax: u32,
    out: *mut *mut u16,
) -> i32 {
    binding::entry(binding, syntax, out)
}

pub unsafe extern "win64" fn RpcServerInqDefaultPrincNameW(
    service: u32,
    out: *mut *mut u16,
) -> i32 {
    identity::default_name(service, out)
}

pub unsafe extern "win64" fn RpcServerRegisterAuthInfoW(
    name: *const u16,
    service: u32,
    get_key: usize,
    arg: usize,
) -> i32 {
    identity::register(name, service, get_key, arg)
}

pub unsafe extern "win64" fn RpcMgmtInqServerPrincNameW(
    binding: usize,
    service: u32,
    out: *mut *mut u16,
) -> i32 {
    identity::registered_name(binding, service, out)
}

pub unsafe extern "win64" fn RpcBindingSetAuthInfoW(
    binding: usize,
    principal: *const u16,
    level: u32,
    service: u32,
    identity: usize,
    authorization: u32,
) -> i32 {
    RpcBindingSetAuthInfoExW(
        binding,
        principal,
        level,
        service,
        identity,
        authorization,
        ptr::null(),
    )
}

pub unsafe extern "win64" fn RpcBindingSetAuthInfoExW(
    binding: usize,
    principal: *const u16,
    level: u32,
    service: u32,
    identity: usize,
    authorization: u32,
    qos: *const u8,
) -> i32 {
    identity::set(
        binding,
        principal,
        level,
        service,
        identity,
        authorization,
        qos,
    )
}

pub unsafe extern "win64" fn RpcBindingInqAuthInfoW(
    binding: usize,
    principal: *mut *mut u16,
    level: *mut u32,
    service: *mut u32,
    identity: *mut usize,
    authorization: *mut u32,
) -> i32 {
    RpcBindingInqAuthInfoExW(
        binding,
        principal,
        level,
        service,
        identity,
        authorization,
        1,
        ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn RpcBindingInqAuthInfoExW(
    binding: usize,
    principal: *mut *mut u16,
    level: *mut u32,
    service: *mut u32,
    identity: *mut usize,
    authorization: *mut u32,
    version: u32,
    qos: *mut u8,
) -> i32 {
    identity::inquire(
        binding,
        principal,
        level,
        service,
        identity,
        authorization,
        version,
        qos,
    )
}

pub unsafe extern "win64" fn RpcBindingInqAuthClientW(
    binding: usize,
    privileges: *mut usize,
    principal: *mut *mut u16,
    level: *mut u32,
    service: *mut u32,
    authorization: *mut u32,
) -> i32 {
    RpcBindingInqAuthClientExW(
        binding,
        privileges,
        principal,
        level,
        service,
        authorization,
        0,
    )
}

pub unsafe extern "win64" fn RpcBindingInqAuthClientExW(
    binding: usize,
    _privileges: *mut usize,
    _principal: *mut *mut u16,
    _level: *mut u32,
    _service: *mut u32,
    _authorization: *mut u32,
    flags: u32,
) -> i32 {
    identity::inbound(current_or_explicit(binding), flags)
}

pub unsafe extern "win64" fn RpcEpRegisterA(
    spec: *const u8,
    bindings: *const u8,
    objects: *const u8,
    annotation: *const u8,
) -> i32 {
    endpoint::change(
        spec,
        bindings,
        objects,
        annotation,
        endpoint::Change::Replace,
    )
}

pub unsafe extern "win64" fn RpcEpRegisterW(
    spec: *const u8,
    bindings: *const u8,
    objects: *const u8,
    annotation: *const u16,
) -> i32 {
    endpoint::change(
        spec,
        bindings,
        objects,
        annotation,
        endpoint::Change::Replace,
    )
}

pub unsafe extern "win64" fn RpcEpRegisterNoReplaceA(
    spec: *const u8,
    bindings: *const u8,
    objects: *const u8,
    annotation: *const u8,
) -> i32 {
    endpoint::change(
        spec,
        bindings,
        objects,
        annotation,
        endpoint::Change::Append,
    )
}

pub unsafe extern "win64" fn RpcEpRegisterNoReplaceW(
    spec: *const u8,
    bindings: *const u8,
    objects: *const u8,
    annotation: *const u16,
) -> i32 {
    endpoint::change(
        spec,
        bindings,
        objects,
        annotation,
        endpoint::Change::Append,
    )
}

pub unsafe extern "win64" fn RpcEpUnregister(
    spec: *const u8,
    bindings: *const u8,
    objects: *const u8,
) -> i32 {
    endpoint::change(
        spec,
        bindings,
        objects,
        ptr::null::<u8>(),
        endpoint::Change::Remove,
    )
}

pub unsafe extern "win64" fn RpcEpResolveBinding(binding: usize, spec: *const u8) -> i32 {
    endpoint::resolve(binding, spec).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcMgmtEpEltInqBegin(
    mapper: usize,
    kind: u32,
    interface: *const u8,
    option: u32,
    object: *const u8,
    out: *mut usize,
) -> i32 {
    endpoint::begin(mapper, kind, interface, option, object, out)
}

pub unsafe extern "win64" fn RpcMgmtEpEltInqNextA(
    inquiry: usize,
    interface: *mut u8,
    binding: *mut usize,
    object: *mut u8,
    annotation: *mut *mut u8,
) -> i32 {
    endpoint::next(inquiry, interface, binding, object, annotation)
}

pub unsafe extern "win64" fn RpcMgmtEpEltInqNextW(
    inquiry: usize,
    interface: *mut u8,
    binding: *mut usize,
    object: *mut u8,
    annotation: *mut *mut u16,
) -> i32 {
    endpoint::next(inquiry, interface, binding, object, annotation)
}

pub unsafe extern "win64" fn RpcMgmtEpEltInqDone(slot: *mut usize) -> i32 {
    endpoint::done(slot)
}

pub unsafe extern "win64" fn RpcMgmtEpUnregister(
    mapper: usize,
    interface: *const u8,
    binding: usize,
    object: *const u8,
) -> i32 {
    endpoint::remove(mapper, interface, binding, object)
}

pub unsafe extern "win64" fn I_RpcBindingInqDynamicEndPointA(
    binding: usize,
    out: *mut *mut u8,
) -> i32 {
    binding::dynamic_endpoint(binding, out)
}

pub unsafe extern "win64" fn I_RpcBindingInqDynamicEndPointW(
    binding: usize,
    out: *mut *mut u16,
) -> i32 {
    binding::dynamic_endpoint(binding, out)
}

pub unsafe extern "win64" fn RpcServerUseAllProtseqs(
    max_calls: u32,
    security: *const c_void,
) -> i32 {
    RpcServerUseAllProtseqsEx(max_calls, security, ptr::null())
}

pub unsafe extern "win64" fn RpcServerUseAllProtseqsEx(
    _max_calls: u32,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    server::use_all(security, policy)
}

pub unsafe extern "win64" fn RpcServerUseAllProtseqsIf(
    max_calls: u32,
    spec: *const u8,
    security: *const c_void,
) -> i32 {
    RpcServerUseAllProtseqsIfEx(max_calls, spec, security, ptr::null())
}

pub unsafe extern "win64" fn RpcServerUseAllProtseqsIfEx(
    _max_calls: u32,
    spec: *const u8,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    server::use_interface::<u8>(None, spec, security, policy)
}

pub unsafe extern "win64" fn RpcServerListen(minimum: u32, max_calls: u32, dont_wait: u32) -> i32 {
    server::listen(minimum, max_calls, dont_wait)
}

pub unsafe extern "win64" fn RpcMgmtIsServerListening(binding: usize) -> i32 {
    server::listening(binding)
}

pub unsafe extern "win64" fn RpcMgmtStopServerListening(binding: usize) -> i32 {
    server::stop(binding)
}

pub unsafe extern "win64" fn RpcMgmtWaitServerListen() -> i32 {
    server::wait()
}

pub unsafe extern "win64" fn RpcMgmtSetServerStackSize(bytes: u32) -> i32 {
    server::stack_size(bytes)
}

pub unsafe extern "win64" fn RpcMgmtSetAuthorizationFn(callback: usize) -> i32 {
    server::set_authorization(callback)
}

pub unsafe extern "win64" fn RpcMgmtInqIfIds(binding: usize, out: *mut *mut u8) -> i32 {
    server::interfaces(binding, out)
}

pub unsafe extern "win64" fn RpcMgmtInqStats(binding: usize, out: *mut *mut u8) -> i32 {
    server::stats(binding, out)
}

pub unsafe extern "win64" fn RpcMgmtEnableIdleCleanup() -> i32 {
    server::enable_cleanup()
}

pub unsafe extern "win64" fn RpcServerYield() {
    crate::kernel32::time::SwitchToThread();
}

pub unsafe extern "win64" fn I_RpcPauseExecution(milliseconds: u32) {
    crate::kernel32::time::Sleep(milliseconds)
}

pub unsafe extern "win64" fn I_RpcServerStartListening(window: usize) -> i32 {
    if window != 0 {
        // The legacy message-loop transport has no host provider.
        return CANNOT_SUPPORT;
    }
    server::listen(1, 1234, 1)
}

pub unsafe extern "win64" fn I_RpcServerStopListening() -> i32 {
    server::stop(0)
}

pub unsafe extern "win64" fn I_RpcWindowProc(
    window: usize,
    message: u32,
    _wparam: u32,
    _lparam: u32,
) -> u32 {
    // The NT process-local transport never owns a Win9x mswmsg RPC window
    // (I_RpcServerStartListening rejects non-zero window handles with
    // RPC_S_CANNOT_SUPPORT). Leave every message unhandled, matching Win64 NT.
    if window != 0 {
        log::warn!(
            "rpcrt4!I_RpcWindowProc({window:#x}, {message:#x}): Win9x mswmsg window transport is unavailable on Win64 NT"
        );
    }
    0
}

pub unsafe extern "win64" fn RpcServerUseProtseqA(
    protocol: *const u8,
    max_calls: u32,
    security: *const c_void,
) -> i32 {
    RpcServerUseProtseqExA(protocol, max_calls, security, ptr::null())
}

pub unsafe extern "win64" fn RpcServerUseProtseqExA(
    protocol: *const u8,
    max_calls: u32,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    RpcServerUseProtseqEpExA(protocol, max_calls, ptr::null(), security, policy)
}

pub unsafe extern "win64" fn RpcServerUseProtseqEpA(
    protocol: *const u8,
    max_calls: u32,
    endpoint: *const u8,
    security: *const c_void,
) -> i32 {
    RpcServerUseProtseqEpExA(protocol, max_calls, endpoint, security, ptr::null())
}

pub unsafe extern "win64" fn RpcServerUseProtseqEpExA(
    protocol: *const u8,
    max_calls: u32,
    endpoint: *const u8,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    I_RpcServerUseProtseqEp2A(ptr::null(), protocol, max_calls, endpoint, security, policy)
}

pub unsafe extern "win64" fn RpcServerUseProtseqIfA(
    protocol: *const u8,
    max_calls: u32,
    spec: *const u8,
    security: *const c_void,
) -> i32 {
    RpcServerUseProtseqIfExA(protocol, max_calls, spec, security, ptr::null())
}

pub unsafe extern "win64" fn RpcServerUseProtseqIfExA(
    protocol: *const u8,
    _max_calls: u32,
    spec: *const u8,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    server::use_interface(Some(protocol), spec, security, policy)
}

pub unsafe extern "win64" fn I_RpcServerUseProtseq2A(
    address: *const u8,
    protocol: *const u8,
    max_calls: u32,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    I_RpcServerUseProtseqEp2A(address, protocol, max_calls, ptr::null(), security, policy)
}

pub unsafe extern "win64" fn I_RpcServerUseProtseqEp2A(
    address: *const u8,
    protocol: *const u8,
    _max_calls: u32,
    endpoint: *const u8,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    server::use_endpoint(address, protocol, endpoint, security, policy)
}

pub unsafe extern "win64" fn RpcServerUseProtseqW(
    protocol: *const u16,
    max_calls: u32,
    security: *const c_void,
) -> i32 {
    RpcServerUseProtseqExW(protocol, max_calls, security, ptr::null())
}

pub unsafe extern "win64" fn RpcServerUseProtseqExW(
    protocol: *const u16,
    max_calls: u32,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    RpcServerUseProtseqEpExW(protocol, max_calls, ptr::null(), security, policy)
}

pub unsafe extern "win64" fn RpcServerUseProtseqEpW(
    protocol: *const u16,
    max_calls: u32,
    endpoint: *const u16,
    security: *const c_void,
) -> i32 {
    RpcServerUseProtseqEpExW(protocol, max_calls, endpoint, security, ptr::null())
}

pub unsafe extern "win64" fn RpcServerUseProtseqEpExW(
    protocol: *const u16,
    max_calls: u32,
    endpoint: *const u16,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    I_RpcServerUseProtseqEp2W(ptr::null(), protocol, max_calls, endpoint, security, policy)
}

pub unsafe extern "win64" fn RpcServerUseProtseqIfW(
    protocol: *const u16,
    max_calls: u32,
    spec: *const u8,
    security: *const c_void,
) -> i32 {
    RpcServerUseProtseqIfExW(protocol, max_calls, spec, security, ptr::null())
}

pub unsafe extern "win64" fn RpcServerUseProtseqIfExW(
    protocol: *const u16,
    _max_calls: u32,
    spec: *const u8,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    server::use_interface(Some(protocol), spec, security, policy)
}

pub unsafe extern "win64" fn I_RpcServerUseProtseq2W(
    address: *const u16,
    protocol: *const u16,
    max_calls: u32,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    I_RpcServerUseProtseqEp2W(address, protocol, max_calls, ptr::null(), security, policy)
}

pub unsafe extern "win64" fn I_RpcServerUseProtseqEp2W(
    address: *const u16,
    protocol: *const u16,
    _max_calls: u32,
    endpoint: *const u16,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    server::use_endpoint(address, protocol, endpoint, security, policy)
}

pub unsafe extern "win64" fn I_RpcNegotiateTransferSyntax(msg: usize) -> i32 {
    transport::negotiate(msg, false, ptr::null())
        .err()
        .unwrap_or(OK)
}

pub unsafe extern "win64" fn I_RpcGetBuffer(msg: usize) -> i32 {
    I_RpcGetBufferWithObject(msg, ptr::null())
}

pub unsafe extern "win64" fn I_RpcGetBufferWithObject(msg: usize, object: *const u8) -> i32 {
    transport::negotiate(msg, true, object).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn I_RpcFreeBuffer(msg: usize) -> i32 {
    transport::free(msg).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn I_RpcFreePipeBuffer(msg: usize) -> i32 {
    I_RpcFreeBuffer(msg)
}

pub unsafe extern "win64" fn I_RpcReallocPipeBuffer(msg: usize, bytes: u32) -> i32 {
    transport::reallocate(msg, bytes).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn I_RpcSend(msg: usize) -> i32 {
    transport::send(msg).err().unwrap_or(OK)
}

// Wine's one-argument entry handles complete messages. The additional
// Size slot in the Windows prototype is only needed for partial receives.
pub unsafe extern "win64" fn I_RpcReceive(msg: usize) -> i32 {
    transport::receive(msg).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn I_RpcSendReceive(msg: usize) -> i32 {
    transport::send(msg)
        .and_then(|()| transport::receive(msg))
        .err()
        .unwrap_or(OK)
}

pub unsafe extern "win64" fn NdrSendReceive(stub: *mut u8, end: *mut u8) -> *mut u8 {
    ndr_checked!(
        NdrSendReceive,
        transport::exchange_stub(stub as usize, end as usize)
    )
}

pub unsafe extern "win64" fn RpcMgmtSetCancelTimeout(seconds: i32) -> i32 {
    calls::timeout(seconds)
}

pub unsafe extern "win64" fn RpcCancelThread(thread: *mut c_void) -> i32 {
    calls::cancel(thread, None)
}

pub unsafe extern "win64" fn RpcCancelThreadEx(thread: *mut c_void, seconds: i32) -> i32 {
    calls::cancel(thread, Some(seconds))
}

pub unsafe extern "win64" fn RpcTestCancel() -> i32 {
    calls::test(0)
}

pub unsafe extern "win64" fn RpcServerTestCancel(binding: usize) -> i32 {
    calls::test(binding)
}

pub unsafe extern "win64" fn I_RpcServerInqTransportType(out: *mut u32) -> i32 {
    let Some(frame) = calls::current() else {
        return calls::NO_CALL;
    };
    I_RpcBindingInqTransportType(frame.server, out)
}

pub unsafe extern "win64" fn I_RpcBindingIsClientLocal(binding: usize, out: *mut u32) -> i32 {
    if binding == 0 && calls::current().is_none() {
        return calls::NO_CALL;
    }
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    match binding::is_server(current_or_explicit(binding)) {
        Ok(true) => {
            out.write_unaligned(1);
            OK
        }
        Ok(false) => WRONG_KIND,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn I_RpcAsyncSetHandle(msg: usize, state: usize) -> i32 {
    transport::attach(msg, state).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcAsyncRegisterInfo(state: usize) -> i32 {
    asynchronous::update(state).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn RpcAsyncGetCallStatus(state: usize) -> i32 {
    asynchronous::status(state)
}

pub unsafe extern "win64" fn RpcAsyncCompleteCall(state: usize, reply: *mut c_void) -> i32 {
    asynchronous::complete(state, reply).err().unwrap_or(OK)
}

pub unsafe extern "win64" fn I_RpcAsyncAbortCall(state: usize, code: u32) -> i32 {
    asynchronous::cancel(state, code as i32)
}

pub unsafe extern "win64" fn RpcAsyncAbortCall(state: usize, code: u32) -> i32 {
    I_RpcAsyncAbortCall(state, code)
}

pub unsafe extern "win64" fn RpcAsyncCancelCall(state: usize, _abort: i32) -> i32 {
    // Both modes signal cooperative cancellation. A local server may
    // already be executing guest code, which must be allowed to unwind.
    asynchronous::cancel(state, calls::CANCELLED)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod window_proc_tests {
    use super::*;

    #[test]
    fn rpc_window_proc_leaves_messages_unhandled_without_touching_last_error() {
        unsafe {
            crate::teb::set_last_error(0x2468);
            assert_eq!(I_RpcWindowProc(0, 0x0400, 0, 0), 0);
            assert_eq!(I_RpcWindowProc(0x1234, 0x0401, 1, 2), 0);
            assert_eq!(crate::teb::last_error(), 0x2468);
        }
    }

    #[test]
    fn bcache_and_legacy_aliases_resolve_and_allocate() {
        unsafe {
            let block = I_RpcBCacheAllocate(48);
            assert!(!block.is_null());
            ptr::write_bytes(block.cast::<u8>(), 0x5a, 48);
            I_RpcBCacheFree(block);
            I_RpcBCacheFree(ptr::null_mut());

            for (alias, target) in [
                ("I_RpcSetAsyncHandle", "I_RpcAsyncSetHandle"),
                ("I_RpcBindingInqDynamicEndPoint", "I_RpcBindingInqDynamicEndPointA"),
                ("I_RpcNsBindingSetEntryName", "I_RpcNsBindingSetEntryNameA"),
                ("RpcErrorNumberOfRecords", "RpcErrorGetNumberOfRecords"),
            ] {
                assert_eq!(
                    crate::lookup("rpcrt4.dll", alias),
                    crate::lookup("rpcrt4.dll", target),
                    "{alias}"
                );
                assert!(crate::lookup("rpcrt4.dll", alias).is_some(), "{alias}");
            }
            for sym in [
                "GlobalMutexRequestExternal",
                "GlobalMutexClearExternal",
                "I_RpcBCacheAllocate",
                "I_RpcBCacheFree",
                "I_RpcServerRegisterForwardFunction",
                "NDRcopy",
                "MIDL_wchar_strlen",
                "MIDL_wchar_strcpy",
                "char_from_ndr",
                "char_array_from_ndr",
                "short_from_ndr",
                "short_from_ndr_temp",
                "short_array_from_ndr",
                "long_from_ndr",
                "long_from_ndr_temp",
                "long_array_from_ndr",
                "enum_from_ndr",
                "float_from_ndr",
                "float_array_from_ndr",
                "double_from_ndr",
                "double_array_from_ndr",
                "NdrPartialIgnoreClientBufferSize",
                "NdrPartialIgnoreClientMarshall",
                "NdrPartialIgnoreServerUnmarshall",
                "NdrPartialIgnoreServerInitialize",
            ] {
                assert!(crate::lookup("rpcrt4.dll", sym).is_some(), "{sym}");
            }
        }
    }
}
