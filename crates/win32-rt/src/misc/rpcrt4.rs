//! rpcrt4.dll. String bindings, UUIDs, status translation and NDR32 marshalling.
//! Binding handles store metadata for generated stubs. They do not open a
//! connection, perform authentication or advertise a transport.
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
use ndr::stub::channel;
use ndr::stub::complex;
use ndr::stub::pointers;
use ndr::stub::unions;
use ndr::stub::values::{self, Kind};
use std::ffi::c_void;
use std::ptr;

mod binding;
mod com;
mod context;
mod extended;
mod managers;
mod mes;
mod ndr;
mod object;
mod protocol;
mod registration;
mod ss;
mod status;
mod tower;
mod uuid;
mod vector;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

type Uuid = [u8; 16];
const OK: i32 = 0;
const OUT_OF_MEMORY: i32 = 14;
const INVALID_ARG: i32 = 87;
const INVALID_STRING_BINDING: i32 = 1700;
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

// Local Oi2 object calls use Win64 integer slots. The thunk homes the
// variadic arguments, preserving a pointer-width CLIENT_CALL_RETURN.
win64_varargs_thunk!(NdrClientCall2 => com::interpreter::client::variadic, isize);

pub unsafe extern "win64" fn NdrpClientCall2(
    desc: *const u8,
    format: *const u8,
    stack: *const u64,
    fpu_args: u8,
) -> isize {
    com::interpreter::client::direct(desc, format, stack, fpu_args)
}

pub unsafe extern "win64" fn NdrStubCall(
    stub: *mut u8,
    channel: *mut u8,
    message: *mut u8,
    phase: *mut u32,
) -> i32 {
    ndr_checked!(NdrStubCall, com::interpreter::call(stub, channel, message, phase))
}

pub unsafe extern "win64" fn NdrStubCall2(
    stub: *mut u8,
    channel: *mut u8,
    message: *mut u8,
    phase: *mut u32,
) -> i32 {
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

pub unsafe extern "win64" fn RpcServerUnregisterIfEx(spec: *const u8, ty: *const u8, _rundown: i32) -> i32 {
    // No server contexts or in-flight calls exist for these local entries.
    managers::unregister(spec, ty)
}

pub unsafe extern "win64" fn RpcAsyncInitializeHandle(state: *mut u8, size: u32) -> i32 {
    // Win64 RPC_ASYNC_STATE, include/rpcasync.h. UserInfo, Event,
    // NotificationType and the notification union are caller-owned.
    if size != 112 || !writable_slot(state.cast::<[u8; 112]>()) {
        return INVALID_ARG;
    }
    state.cast::<[u32; 4]>().write_unaligned([size, 0x4359_5341, 0, 0]);
    state.add(16).cast::<usize>().write_unaligned(0); // StubInfo
    state.add(32).cast::<usize>().write_unaligned(0); // RuntimeInfo
    state.add(80).cast::<[usize; 4]>().write_unaligned([0; 4]);
    OK
}

pub unsafe extern "win64" fn RpcInitializeAsyncHandle(state: *mut u8, size: u32) -> i32 {
    RpcAsyncInitializeHandle(state, size)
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
    if !binding::discard(slot.read_unaligned()) {
        return INVALID_BINDING;
    }
    slot.write_unaligned(0);
    OK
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

pub unsafe extern "win64" fn I_RpcGetCurrentCallHandle() -> usize {
    // Wine sets a thread's server binding only while dispatching an
    // incoming RPC. This runtime does no inbound RPC dispatch. A client
    // descriptor or an in-process COM channel is never a server binding.
    0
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
    protocol::server_bindings(out)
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

#[cfg(test)]
mod tests;
