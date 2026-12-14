//! Remaining verified local RPCRT4 NDR type/COM helpers, transport/security
//! helpers, and documented in-process `Rpc*` operations.
//!
//! # Factual ABI & behavior evidence
//! Verified via read-only static inspection (`xcrun llvm-objdump -p/-d/-s`) of
//! retail Windows 10 x64 `rpcrt4.dll` and `combase.dll` corroborated with
//! Windows SDK / Wine 12 headers (`rpcndr.h`, `rpcdce.h`, `rpcproxy.h`,
//! `oaidl.idl`):
//!
//! ## Public & private NDR COM/type helpers (9 Wine 12 stub replacements)
//! All 9 exports in retail `rpcrt4.dll` forward through
//! `pNdrOleExportForwardTable` (`combase.dll!NdrOleInitializeExtension` RVA
//! `0x14dc40`, table RVA `0x285970`):
//! - `NdrStubInitializeMarshall` (`rpcrt4` `#1336` RVA `0xc53d0`, slot `+0xf8`
//!   -> `combase` RVA `0x1e9500..0x1e9533`):
//!   `void (PRPC_MESSAGE pRpcMsg, PMIDL_STUB_MESSAGE pStubMsg,
//!   IRpcChannelBuffer *pRpcChannelBuffer)`.
//!   Clears bit 1 (`& !2`) of `pStubMsg->BitFields` (`+0xc0`), zeroes
//!   `BufferLength` (`+0x28`), `FullPtrRefId` (`+0x50`), and `StackTop`
//!   (`+0x88`), and invokes `pRpcChannelBuffer->GetDestCtx` (vtable slot 6,
//!   `+0x30`) writing `&pStubMsg->dwDestContext` (`+0xc4`) and
//!   `&pStubMsg->pvDestContext` (`+0xc8`). Raises `RPC_X_BAD_STUB_DATA`
//!   (`1783`) on invalid stub message or channel vtable.
//! - `NdrpGetTypeGenCookie` (`rpcrt4` `#1363` RVA `0x55140`, slot `+0x120` ->
//!   `combase` RVA `0x176860..0x1768e2`):
//!   `HRESULT (void **ppTypeGenCookie)`.
//!   Returns `E_POINTER` if `ppTypeGenCookie` is null/inaccessible; allocates a
//!   16-byte `CTypeGen` cookie `{ pTypeFormat, cbTypeFormat, offset }` pointed
//!   at the read-only static base type format table.
//! - `NdrpReleaseTypeGenCookie` (`rpcrt4` `#1366` RVA `0xc5530`, slot `+0x130`
//!   -> `combase` RVA `0x130c30..0x130c48`, inner `0x130b24..0x130b7f`):
//!   `HRESULT (void *pTypeGenCookie)`.
//!   Returns `S_OK` on `NULL`; otherwise releases any heap-grown
//!   `pTypeFormat` (skipping the static base table) and frees the cookie.
//! - `NdrpGetTypeFormatString` (`rpcrt4` `#1362` RVA `0x55240`, slot `+0x118`
//!   -> `combase` RVA `0x178d40..0x178d77`):
//!   `HRESULT (void *pTypeGenCookie, PFORMAT_STRING *ppTypeFormatString,
//!   USHORT *pLength)`.
//!   Returns `E_INVALIDARG` on `NULL`/invalid cookie, transfers ownership of
//!   the cookie's current type format buffer to `*ppTypeFormatString`, writes
//!   `min(offset, cbTypeFormat)` to `*pLength`, and resets the cookie to the
//!   static base type format table.
//! - `NdrpReleaseTypeFormatString` (`rpcrt4` `#1365` RVA `0x550e0`, slot
//!   `+0x128` -> `combase` RVA `0x177ff0..0x17801b`):
//!   `HRESULT (PFORMAT_STRING pTypeFormatString)`.
//!   Returns `S_OK` on `NULL` or the static base table pointer; frees
//!   heap-allocated buffers transferred from `NdrpGetTypeFormatString`.
//! - `NdrpVarVtOfTypeDesc` (`rpcrt4` `#1367` RVA `0x55070`, slot `+0x138` ->
//!   `combase` RVA `0x12ec30..0x12ecb0`, core `0x12f808..0x12fb10`,
//!   userdefined `0x13024c..0x1304af`):
//!   `HRESULT (ITypeInfo *pTypeInfo, TYPEDESC *pTypeDesc, VARTYPE *pvt)`.
//!   Maps Automation `TYPEDESC` (Win64 16-byte layout: union at `+0x00`,
//!   `vt: u16` at `+0x08`) to NDR `VARTYPE`: normalizes `VT_INT -> VT_I4`,
//!   `VT_UINT -> VT_UI4`, rejects `VT_VOID` and nested `VT_ARRAY|VT_BYREF`
//!   with `DISP_E_BADVARTYPE` (`0x80020008`), maps `VT_SAFEARRAY` to
//!   `inner | VT_ARRAY`, handles `VT_PTR` single/double indirection (`0x0ffe`)
//!   and interface pointer flattening (`VT_DISPATCH`/`0x49`), and resolves
//!   `VT_USERDEFINED` via `ITypeInfo::GetRefTypeInfo` + `GetTypeAttr` for
//!   `TKIND_ENUM`, `TKIND_RECORD`, `TKIND_INTERFACE`, `TKIND_DISPATCH` (dual
//!   vs dispinterface), `TKIND_COCLASS` (default interface), and `TKIND_ALIAS`.
//! - `NdrpGetProcFormatString` (`rpcrt4` `#1361` RVA `0x551a0`, slot `+0x110`
//!   -> `combase` RVA `0x12dd00..0x12dd48`, core `0x12efa0..0x12f470`,
//!   param emitter `0x12fbc8..0x1301d0`):
//!   `HRESULT (void *pTypeGenCookie, ITypeInfo *pTypeInfo,
//!   FUNCDESC *pFuncDesc, USHORT iMethod, PFORMAT_STRING pFormat,
//!   USHORT *pcbFormat)`.
//!   Emits a Win64 NDR32 `-Oif` object procedure format string (26-byte header
//!   with `0x33`/`0x6c`, 10-byte Win64 extension header including XMM float
//!   mask, 6-byte parameter descriptors, and trailing `HRESULT` return
//!   descriptor), appending complex/pointer type descriptors into the cookie's
//!   type format buffer as needed.
//! - `NdrpCreateProxy` (`rpcrt4` `#1359` RVA `0xc5440`, slot `+0x100` ->
//!   `combase` RVA `0x0ebc50..0x0ebd03`):
//!   `HRESULT (REFIID riid, IUnknown *punkOuter, IRpcProxyBuffer **ppProxy,
//!   void **ppv)`.
//!   Resolves `IPSFactoryBuffer` via `CoGetPSClsid` + `CoGetClassObject`
//!   (`CLSCTX_INPROC_SERVER`), invokes `CreateProxy(punkOuter, riid, ppProxy,
//!   ppv)`, balances the aggregation ref on `punkOuter` when `*ppv != NULL &&
//!   punkOuter != NULL`, releases the factory, and clears `*ppProxy`/`*ppv` on
//!   failure.
//! - `NdrpCreateStub` (`rpcrt4` `#1360` RVA `0xc54c0`, slot `+0x108` ->
//!   `combase` RVA `0x0ebff0..0x0ec085`):
//!   `HRESULT (REFIID riid, IUnknown *punkServer, IRpcStubBuffer **ppStub)`.
//!   Resolves `IPSFactoryBuffer` via `CoGetPSClsid` + `CoGetClassObject`,
//!   invokes `CreateStub(riid, punkServer, ppStub)`, releases the factory, and
//!   clears `*ppStub` on failure.
//!
//! ## Local `I_Rpc*` helpers (5 Wine 12 stub replacements)
//! - `I_RpcParseSecurity` (`rpcrt4` `#1095`, RVA `0x45920..0x45b28`):
//!   `RPC_STATUS (RPC_WSTR NetworkOptions, SECURITY_QUALITY_OF_SERVICE *SecurityQos)`.
//!   Case-insensitive UTF-16 parser (`_wcsnicmp`) for
//!   `security=<anonymous|identification|impersonation|delegation> <dynamic|static> <true|false>`
//!   writing `Length = 12`, `ImpersonationLevel = 0..=3`,
//!   `ContextTrackingMode = 0|1`, `EffectiveOnly = 0|1`, or returning
//!   `RPC_S_INVALID_NETWORK_OPTIONS` (`1724` / `0x6bc`).
//! - `I_RpcTransConnectionAllocatePacket` (`rpcrt4` `#1129`, RVA `0xa0a00` ->
//!   `0x33f00`): `void *(void *Conn, UINT Size)`. Allocates a packet from the
//!   RPC buffer cache (`I_RpcBCacheAllocate`).
//! - `I_RpcTransConnectionFreePacket` (`rpcrt4` `#1130`, RVA `0xa19a0`):
//!   `void (void *Conn, void *Buf)`. Frees a packet via `I_RpcBCacheFree`.
//! - `I_RpcTransConnectionReallocPacket` (`rpcrt4` `#1131`, RVA `0x93670`):
//!   `RPC_STATUS (void *Conn, void **Buf, UINT OldSize, UINT NewSize)`.
//!   Allocates a replacement packet, copies `min(OldSize, NewSize)` bytes when
//!   `OldSize != 0`, frees the prior packet, and updates `*Buf`.
//! - `I_RpcTransGetThreadEvent` (`rpcrt4` `#1135`, RVA `0x9f240`):
//!   `HANDLE (void)`. Returns a lazily created per-thread auto-reset Win32
//!   event handle.
//!
//! # Intentionally withheld Wine 12 `rpcrt4.dll` stubs (29 remaining)
//! - Absent from retail Win10 x64 `rpcrt4.dll` (x86-only legacy / unverified
//!   Win64 ABI): `NdrServerMarshall`, `NdrServerUnmarshall`,
//!   `NdrGetPartialBuffer`, `NdrGetPipeBuffer`, `NdrIsAppDoneWithPipes`,
//!   `NdrMarkNextActivePipe`, `NdrPipePull`, `NdrPipePush`,
//!   `NdrPipeSendReceive`, `NdrPipesDone`, `NdrPipesInitialize`,
//!   `NdrpSetRpcSsDefaults`, `RpcRegisterAsyncInfo`, `I_RpcProxyNewConnection`,
//!   `data_from_ndr`, `data_into_ndr`, `data_size_ndr`, `tree_into_ndr`,
//!   `tree_peek_ndr`, `tree_size_ndr`.
//! - Retail failure-only stubs (`0xaeb60` -> `RPC_S_CANNOT_SUPPORT` `0x6e4`):
//!   `I_RpcTransDatagramAllocate`, `I_RpcTransDatagramAllocate2`,
//!   `I_RpcTransDatagramFree`.
//! - Host/network/ETW/WMI/credential/private-transport-plugin internals:
//!   `I_RpcEnableWmiTrace`, `I_RpcLogEvent`, `I_RpcServerAllocateIpPort`,
//!   `I_RpcSystemFunction001`, `I_RpcTransIoCancelled`,
//!   `I_RpcTransServerNewConnection`.
//!
//! # Scope and limitations
//! - Purely guest-local in-process `ncalrpc` / COM / NDR32 operations; no host
//!   sockets, external processes, network traffic, ETW/WMI, or OS credentials.
//! - `NdrpGetProcFormatString` supports scalar, `BYREF`, `BSTR`, `VARIANT`,
//!   `LPSTR`/`LPWSTR`, `IUnknown`/`IDispatch`/`VT_INTERFACE`, `DECIMAL`,
//!   `FILETIME`, `SAFEARRAY`, and `VT_USERDEFINED` alias/enum/interface
//!   descriptors; arbitrary `TKIND_RECORD` field layouts return `E_NOTIMPL`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    accessible, readable_slot, writable_slot, I_RpcBCacheAllocate, I_RpcBCacheFree,
    Uuid, BAD_STUB_DATA, INVALID_ARG,
    MAX_STRING, OK, OUT_OF_MEMORY,
};
use crate::com::Guid;
use crate::kernel32::threads::{CloseHandle, CreateEventW};
use crate::misc::combase;
use crate::thread::defer_lock;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, S_OK,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{self, null_mut};
use std::sync::{LazyLock, Mutex};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const DISP_E_BADVARTYPE: HRESULT = 0x8002_0008u32 as i32;
const CLSCTX_INPROC_SERVER: u32 = 1;

const RPC_S_INVALID_NETWORK_OPTIONS: i32 = 1724; // 0x6bc

const STUB_MESSAGE_MIN_SIZE: usize = 320;
const STUB_OFF_BUFFER_LENGTH: usize = 0x28;
const STUB_OFF_FULL_PTR_REF_ID: usize = 0x50;
const STUB_OFF_STACK_TOP: usize = 0x88;
const STUB_OFF_BITFIELDS: usize = 0xc0;
const STUB_OFF_DEST_CTX: usize = 0xc4;
const STUB_OFF_PV_DEST_CTX: usize = 0xc8;
const IRPC_CHANNEL_GET_DEST_CTX_SLOT: usize = 6;

const MAX_PACKET_BYTES: usize = 64 << 20;
const MAX_TYPE_DEPTH: usize = 32;
const MAX_PROC_PARAMS: usize = 64;

const IID_IPS_FACTORY_BUFFER: Uuid = [
    0xd0, 0x69, 0xf5, 0xd5, 0x3b, 0x59, 0x1a, 0x10, 0xb5, 0x69, 0x08, 0x00, 0x2b, 0x2d, 0xbf, 0x7a,
];
const IID_IUNKNOWN: Uuid = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IDISPATCH: Uuid = [
    0x00, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

// VARTYPE constants (Win32 wtypes.h / oaidl.h + internal COM VT_INTERFACE)
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_HRESULT: u16 = 25;
const VT_PTR: u16 = 26;
const VT_SAFEARRAY: u16 = 27;
const VT_CARRAY: u16 = 28;
const VT_USERDEFINED: u16 = 29;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_FILETIME: u16 = 64;
const VT_STREAM: u16 = 66;
const VT_STORAGE: u16 = 67;
const VT_INTERFACE: u16 = 0x49;
const VT_MULTI_PTR: u16 = 0x0ffe;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;

// ITypeInfo vtable slots
const ITYPEINFO_RELEASE: usize = 2;
const ITYPEINFO_GET_TYPE_ATTR: usize = 3;
const ITYPEINFO_GET_REF_TYPE_OF_IMPL: usize = 8;
const ITYPEINFO_GET_IMPL_TYPE_FLAGS: usize = 9;
const ITYPEINFO_GET_REF_TYPE_INFO: usize = 14;
const ITYPEINFO_RELEASE_TYPE_ATTR: usize = 19;

const TKIND_ENUM: u32 = 0;
const TKIND_RECORD: u32 = 1;
const TKIND_INTERFACE: u32 = 3;
const TKIND_DISPATCH: u32 = 4;
const TKIND_COCLASS: u32 = 5;
const TKIND_ALIAS: u32 = 6;

const TYPEFLAG_FDUAL: u16 = 0x40;
const IMPLTYPEFLAG_FDEFAULT: i32 = 0x1;
const IMPLTYPEFLAG_FSOURCE: i32 = 0x2;

// NDR32 format characters (ndrtypes.h)
const FC_SMALL: u8 = 0x03;
const FC_SHORT: u8 = 0x06;
const FC_LONG: u8 = 0x08;
const FC_FLOAT: u8 = 0x0a;
const FC_HYPER: u8 = 0x0b;
const FC_DOUBLE: u8 = 0x0c;
const FC_RP: u8 = 0x11;
const FC_UP: u8 = 0x12;
const FC_STRUCT: u8 = 0x15;
const FC_C_CSTRING: u8 = 0x22;
const FC_C_WSTRING: u8 = 0x25;
const FC_IP: u8 = 0x2f;
const FC_AUTO_HANDLE: u8 = 0x33;
const FC_CONSTANT_IID: u8 = 0x5a;
const FC_END: u8 = 0x5b;
const FC_USER_MARSHAL: u8 = 0xb4;

// Standard NDR32 static base type format table (cleanly constructed from public
// NDR32 format rules; zero retail bytes copied).
// Layout:
//   +0x00 (2B): 0x00, 0x00                        (NDR type format header)
//   +0x02 (4B): FC_UP, 0x08, FC_C_CSTRING, FC_END (LPSTR)
//   +0x06 (4B): FC_UP, 0x08, FC_C_WSTRING, FC_END (LPWSTR)
//   +0x0a (10B): FC_USER_MARSHAL BSTR             (flags=0x83, idx=0, mem=8, wire=4, off=0)
//   +0x14 (10B): FC_USER_MARSHAL VARIANT          (flags=0x83, idx=1, mem=24, wire=8, off=0)
//   +0x1e (10B): FC_USER_MARSHAL SAFEARRAY        (flags=0x83, idx=2, mem=8, wire=4, off=0)
//   +0x28 (10B): FC_STRUCT DECIMAL                (align=7, size=16, 4xFC_LONG, FC_END)
//   +0x32 (8B):  FC_STRUCT FILETIME               (align=3, size=8, 2xFC_LONG, FC_END)
//   +0x3a (18B): FC_IP IUnknown                   (FC_IP, FC_CONSTANT_IID, IID_IUNKNOWN)
//   +0x4c (18B): FC_IP IDispatch                  (FC_IP, FC_CONSTANT_IID, IID_IDISPATCH)
//   Total = 0x5e (94) bytes.
const BASE_OFF_LPSTR: u16 = 0x02;
const BASE_OFF_LPWSTR: u16 = 0x06;
const BASE_OFF_BSTR: u16 = 0x0a;
const BASE_OFF_VARIANT: u16 = 0x14;
const BASE_OFF_SAFEARRAY: u16 = 0x1e;
const BASE_OFF_DECIMAL: u16 = 0x28;
const BASE_OFF_FILETIME: u16 = 0x32;
const BASE_OFF_IUNKNOWN: u16 = 0x3a;
const BASE_OFF_IDISPATCH: u16 = 0x4c;

static BASE_TYPE_FORMAT: [u8; 94] = [
    // +0x00: header
    0x00, 0x00,
    // +0x02: LPSTR (unique simple pointer to conformant char string)
    FC_UP, 0x08, FC_C_CSTRING, FC_END,
    // +0x06: LPWSTR (unique simple pointer to conformant wide string)
    FC_UP, 0x08, FC_C_WSTRING, FC_END,
    // +0x0a: BSTR user marshal descriptor
    FC_USER_MARSHAL, 0x83, 0x00, 0x00, 0x08, 0x00, 0x04, 0x00, 0x00, 0x00,
    // +0x14: VARIANT user marshal descriptor
    FC_USER_MARSHAL, 0x83, 0x01, 0x00, 0x18, 0x00, 0x08, 0x00, 0x00, 0x00,
    // +0x1e: SAFEARRAY user marshal descriptor
    FC_USER_MARSHAL, 0x83, 0x02, 0x00, 0x08, 0x00, 0x04, 0x00, 0x00, 0x00,
    // +0x28: DECIMAL (16 bytes, 8-byte aligned)
    FC_STRUCT, 0x07, 0x10, 0x00, FC_LONG, FC_LONG, FC_LONG, FC_LONG, 0x5c, FC_END,
    // +0x32: FILETIME (8 bytes, 4-byte aligned)
    FC_STRUCT, 0x03, 0x08, 0x00, FC_LONG, FC_LONG, 0x5c, FC_END,
    // +0x3a: IUnknown interface pointer
    FC_IP, FC_CONSTANT_IID,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
    // +0x4c: IDispatch interface pointer
    FC_IP, FC_CONSTANT_IID,
    0x00, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

// ---------------------------------------------------------------------------
// Internal state registries
// ---------------------------------------------------------------------------

#[derive(Default)]
struct TypeGenRegistry {
    cookies: HashMap<usize, Vec<u8>>,
    heap_formats: HashMap<usize, Box<[u8]>>,
}

static TYPE_GEN: LazyLock<Mutex<TypeGenRegistry>> = LazyLock::new(Default::default);

struct ThreadEventSlot(Cell<HANDLE>);

impl Drop for ThreadEventSlot {
    fn drop(&mut self) {
        let h = self.0.replace(null_mut());
        if !h.is_null() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

thread_local! {
    static RPC_THREAD_EVENT: ThreadEventSlot = const { ThreadEventSlot(Cell::new(null_mut())) };
}

// ---------------------------------------------------------------------------
// Generic memory & string helpers
// ---------------------------------------------------------------------------

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

unsafe fn read_cstr_w(ptr: *const u16) -> Result<String, i32> {
    if ptr.is_null() {
        return Ok(String::new());
    }
    let mut units = Vec::new();
    for i in 0..MAX_STRING {
        let addr = (ptr as usize)
            .checked_add(i.checked_mul(2).ok_or(INVALID_ARG)?)
            .ok_or(INVALID_ARG)?;
        if !accessible(addr, 2, false) {
            return Err(INVALID_ARG);
        }
        let u = (addr as *const u16).read_unaligned();
        if u == 0 {
            return String::from_utf16(&units).map_err(|_| INVALID_ARG);
        }
        units.push(u);
    }
    Err(INVALID_ARG)
}

// ---------------------------------------------------------------------------
// 1. NdrStubInitializeMarshall
// ---------------------------------------------------------------------------

/// `rpcrt4.dll!NdrStubInitializeMarshall` (`#1336`, RVA `0xc53d0` ->
/// `combase.dll` RVA `0x1e9500`).
pub unsafe extern "win64" fn NdrStubInitializeMarshall(
    _p_rpc_msg: *mut c_void,
    p_stub_msg: *mut u8,
    p_rpc_channel_buffer: *mut c_void,
) {
    let stub_addr = p_stub_msg as usize;
    if p_stub_msg.is_null()
        || p_rpc_channel_buffer.is_null()
        || !accessible(stub_addr, STUB_MESSAGE_MIN_SIZE, true)
    {
        crate::unwind::raise_export_exception(
            NdrStubInitializeMarshall as *const () as usize,
            "rpcrt4.dll",
            "NdrStubInitializeMarshall",
            BAD_STUB_DATA as u32,
            &[],
        );
        return;
    }

    let get_dest_ctx = match combase::interface::method(
        p_rpc_channel_buffer,
        IRPC_CHANNEL_GET_DEST_CTX_SLOT,
    ) {
        Ok(target) => target,
        Err(_) => {
            crate::unwind::raise_export_exception(
                NdrStubInitializeMarshall as *const () as usize,
                "rpcrt4.dll",
                "NdrStubInitializeMarshall",
                BAD_STUB_DATA as u32,
                &[],
            );
            return;
        }
    };

    let bits = p_stub_msg
        .add(STUB_OFF_BITFIELDS)
        .cast::<u32>()
        .read_unaligned();
    p_stub_msg
        .add(STUB_OFF_BITFIELDS)
        .cast::<u32>()
        .write_unaligned(bits & !0x2u32);
    p_stub_msg
        .add(STUB_OFF_BUFFER_LENGTH)
        .cast::<u32>()
        .write_unaligned(0);
    p_stub_msg
        .add(STUB_OFF_FULL_PTR_REF_ID)
        .cast::<u32>()
        .write_unaligned(0);
    p_stub_msg
        .add(STUB_OFF_STACK_TOP)
        .cast::<usize>()
        .write_unaligned(0);

    let _ = crate::call_guest8(
        get_dest_ctx,
        p_rpc_channel_buffer as u64,
        p_stub_msg.add(STUB_OFF_DEST_CTX) as u64,
        p_stub_msg.add(STUB_OFF_PV_DEST_CTX) as u64,
        0,
        0,
        0,
        0,
        0,
    );
}

// ---------------------------------------------------------------------------
// 2-5. CTypeGen cookie & type format string lifecycle
// ---------------------------------------------------------------------------

unsafe fn reset_cookie_to_base(cookie: *mut u8) {
    let base_len = BASE_TYPE_FORMAT.len() as u16;
    cookie
        .cast::<usize>()
        .write_unaligned(BASE_TYPE_FORMAT.as_ptr() as usize);
    cookie.add(8).cast::<u16>().write_unaligned(base_len);
    cookie.add(10).cast::<u16>().write_unaligned(base_len);
    cookie.add(12).cast::<u32>().write_unaligned(0);
}

fn append_type_bytes(bytes: &mut Vec<u8>, extra: &[u8]) -> Result<u16, HRESULT> {
    let offset = bytes.len();
    if offset + extra.len() > u16::MAX as usize { return Err(E_FAIL); }
    bytes.extend_from_slice(extra);
    Ok(offset as u16)
}

/// `rpcrt4.dll!NdrpGetTypeGenCookie` (`#1363`, RVA `0x55140` -> `combase.dll`
/// RVA `0x176860`).
pub unsafe extern "win64" fn NdrpGetTypeGenCookie(pp_type_gen_cookie: *mut *mut c_void) -> HRESULT {
    if pp_type_gen_cookie.is_null() || !writable_slot(pp_type_gen_cookie) {
        return E_POINTER;
    }
    let cookie = crate::heap::alloc(16, true).cast::<u8>();
    if cookie.is_null() {
        return E_OUTOFMEMORY;
    }
    reset_cookie_to_base(cookie);
    defer_lock(&TYPE_GEN).cookies.insert(cookie as usize, BASE_TYPE_FORMAT.to_vec());
    pp_type_gen_cookie.write_unaligned(cookie.cast());
    S_OK
}

/// `rpcrt4.dll!NdrpReleaseTypeGenCookie` (`#1366`, RVA `0xc5530` ->
/// `combase.dll` RVA `0x130c30`).
pub unsafe extern "win64" fn NdrpReleaseTypeGenCookie(p_type_gen_cookie: *mut c_void) -> HRESULT {
    if p_type_gen_cookie.is_null() {
        return S_OK;
    }
    let addr = p_type_gen_cookie as usize;
    if defer_lock(&TYPE_GEN).cookies.remove(&addr).is_none() {
        return E_INVALIDARG;
    }
    crate::heap::free(p_type_gen_cookie);
    S_OK
}

/// `rpcrt4.dll!NdrpGetTypeFormatString` (`#1362`, RVA `0x55240` ->
/// `combase.dll` RVA `0x178d40`).
pub unsafe extern "win64" fn NdrpGetTypeFormatString(
    p_type_gen_cookie: *mut c_void,
    pp_type_format_string: *mut *const u8,
    p_length: *mut u16,
) -> HRESULT {
    if p_type_gen_cookie.is_null() {
        return E_INVALIDARG;
    }
    if pp_type_format_string.is_null()
        || p_length.is_null()
        || !writable_slot(pp_type_format_string)
        || !writable_slot(p_length)
    {
        return E_POINTER;
    }
    if ranges_overlap(
        pp_type_format_string as usize,
        size_of::<usize>(),
        p_length as usize,
        size_of::<u16>(),
    ) {
        return E_INVALIDARG;
    }

    let cookie_addr = p_type_gen_cookie as usize;
    if ranges_overlap(cookie_addr, 16, pp_type_format_string as usize, 8)
        || ranges_overlap(cookie_addr, 16, p_length as usize, 2) { return E_INVALIDARG; }
    let mut reg = defer_lock(&TYPE_GEN);
    let Some(bytes) = reg.cookies.get_mut(&cookie_addr) else { return E_INVALIDARG };
    let len = bytes.len() as u16;
    let fmt_ptr = if bytes.len() == BASE_TYPE_FORMAT.len() {
        BASE_TYPE_FORMAT.as_ptr()
    } else {
        let owned = std::mem::replace(bytes, BASE_TYPE_FORMAT.to_vec()).into_boxed_slice();
        let ptr = owned.as_ptr();
        reg.heap_formats.insert(ptr as usize, owned);
        ptr
    };
    drop(reg);
    pp_type_format_string.write_unaligned(fmt_ptr as *const u8);
    p_length.write_unaligned(len);
    S_OK
}

/// `rpcrt4.dll!NdrpReleaseTypeFormatString` (`#1365`, RVA `0x550e0` ->
/// `combase.dll` RVA `0x177ff0`).
pub unsafe extern "win64" fn NdrpReleaseTypeFormatString(
    p_type_format_string: *const u8,
) -> HRESULT {
    if p_type_format_string.is_null() {
        return S_OK;
    }
    let addr = p_type_format_string as usize;
    if addr == BASE_TYPE_FORMAT.as_ptr() as usize {
        return S_OK;
    }
    let removed = defer_lock(&TYPE_GEN).heap_formats.remove(&addr);
    if removed.is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// 6. NdrpVarVtOfTypeDesc
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ResolvedType {
    vt: u16,
    iid: Option<Uuid>,
    multi_ptr_base: u16,
    multi_ptr_depth: u32,
}

impl ResolvedType {
    const fn simple(vt: u16) -> Self {
        Self {
            vt,
            iid: None,
            multi_ptr_base: 0,
            multi_ptr_depth: 0,
        }
    }
}

unsafe fn call_typeinfo_slot(
    type_info: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
) -> Result<HRESULT, HRESULT> {
    let target = combase::interface::method(type_info, slot)?;
    Ok(crate::call_guest8(target, type_info as u64, a1, a2, 0, 0, 0, 0, 0) as HRESULT)
}

unsafe fn release_typeinfo(type_info: *mut c_void) {
    if !type_info.is_null() {
        if let Ok(target) = combase::interface::method(type_info, ITYPEINFO_RELEASE) {
            let _ = crate::call_guest8(target, type_info as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

unsafe fn resolve_interface_typeattr(attr: *const u8) -> Result<ResolvedType, HRESULT> {
    let typekind = attr.add(0x2c).cast::<u32>().read_unaligned();
    let guid = attr.cast::<Uuid>().read_unaligned();
    match typekind {
        TKIND_INTERFACE => Ok(ResolvedType {
            vt: VT_INTERFACE,
            iid: Some(guid),
            multi_ptr_base: 0,
            multi_ptr_depth: 0,
        }),
        TKIND_DISPATCH => {
            let flags = attr.add(0x3a).cast::<u16>().read_unaligned();
            if flags & TYPEFLAG_FDUAL != 0 {
                Ok(ResolvedType {
                    vt: VT_INTERFACE,
                    iid: Some(guid),
                    multi_ptr_base: 0,
                    multi_ptr_depth: 0,
                })
            } else {
                Ok(ResolvedType {
                    vt: VT_DISPATCH,
                    iid: Some(IID_IDISPATCH),
                    multi_ptr_base: 0,
                    multi_ptr_depth: 0,
                })
            }
        }
        _ => Err(DISP_E_BADVARTYPE),
    }
}

unsafe fn resolve_coclass_default_interface(
    coclass_info: *mut c_void,
    c_impl_types: u16,
) -> Result<ResolvedType, HRESULT> {
    for idx in 0..c_impl_types {
        let mut impl_flags: i32 = 0;
        let hr = call_typeinfo_slot(
            coclass_info,
            ITYPEINFO_GET_IMPL_TYPE_FLAGS,
            idx as u64,
            ptr::addr_of_mut!(impl_flags) as u64,
        )?;
        if hr < 0 {
            return Err(hr);
        }
        if (impl_flags & IMPLTYPEFLAG_FDEFAULT) != 0 && (impl_flags & IMPLTYPEFLAG_FSOURCE) == 0 {
            let mut hreftype: u32 = 0;
            let hr = call_typeinfo_slot(
                coclass_info,
                ITYPEINFO_GET_REF_TYPE_OF_IMPL,
                idx as u64,
                ptr::addr_of_mut!(hreftype) as u64,
            )?;
            if hr < 0 {
                return Err(hr);
            }
            let mut iface_info: *mut c_void = null_mut();
            let hr = call_typeinfo_slot(
                coclass_info,
                ITYPEINFO_GET_REF_TYPE_INFO,
                hreftype as u64,
                ptr::addr_of_mut!(iface_info) as u64,
            )?;
            if hr < 0 {
                return Err(hr);
            }
            if iface_info.is_null() {
                return Err(E_POINTER);
            }
            let mut attr: *mut u8 = null_mut();
            let attr_hr = call_typeinfo_slot(
                iface_info,
                ITYPEINFO_GET_TYPE_ATTR,
                ptr::addr_of_mut!(attr) as u64,
                0,
            );
            let res = match attr_hr {
                Ok(h) if h >= 0 && !attr.is_null() && accessible(attr as usize, 96, false) => {
                    resolve_interface_typeattr(attr)
                }
                Ok(h) if h < 0 => Err(h),
                Ok(_) => Err(E_POINTER),
                Err(h) => Err(h),
            };
            if !attr.is_null() {
                let _ = call_typeinfo_slot(
                    iface_info,
                    ITYPEINFO_RELEASE_TYPE_ATTR,
                    attr as u64,
                    0,
                );
            }
            release_typeinfo(iface_info);
            return res;
        }
    }
    Err(DISP_E_BADVARTYPE)
}

unsafe fn resolve_userdefined(
    type_info: *mut c_void,
    hreftype: u32,
    depth: usize,
) -> Result<ResolvedType, HRESULT> {
    if depth >= MAX_TYPE_DEPTH {
        return Err(DISP_E_BADVARTYPE);
    }
    if type_info.is_null() {
        return Err(E_POINTER);
    }
    let mut ref_info: *mut c_void = null_mut();
    let hr = call_typeinfo_slot(
        type_info,
        ITYPEINFO_GET_REF_TYPE_INFO,
        hreftype as u64,
        ptr::addr_of_mut!(ref_info) as u64,
    )?;
    if hr < 0 {
        return Err(hr);
    }
    if ref_info.is_null() {
        return Err(E_POINTER);
    }

    let mut attr: *mut u8 = null_mut();
    let attr_hr = call_typeinfo_slot(
        ref_info,
        ITYPEINFO_GET_TYPE_ATTR,
        ptr::addr_of_mut!(attr) as u64,
        0,
    );
    let res = match attr_hr {
        Ok(h) if h < 0 => Err(h),
        Err(h) => Err(h),
        Ok(_) => {
            if attr.is_null() || !accessible(attr as usize, 96, false) {
                Err(E_POINTER)
            } else {
                let typekind = attr.add(0x2c).cast::<u32>().read_unaligned();
                match typekind {
                    TKIND_ENUM => Ok(ResolvedType::simple(VT_I4)),
                    TKIND_RECORD => Ok(ResolvedType::simple(VT_USERDEFINED)),
                    TKIND_INTERFACE | TKIND_DISPATCH => resolve_interface_typeattr(attr),
                    TKIND_COCLASS => {
                        let c_impl = attr.add(0x34).cast::<u16>().read_unaligned();
                        resolve_coclass_default_interface(ref_info, c_impl)
                    }
                    TKIND_ALIAS => resolve_typedesc(ref_info, attr.add(0x40), depth + 1),
                    _ => Err(DISP_E_BADVARTYPE),
                }
            }
        }
    };

    if !attr.is_null() {
        let _ = call_typeinfo_slot(ref_info, ITYPEINFO_RELEASE_TYPE_ATTR, attr as u64, 0);
    }
    release_typeinfo(ref_info);
    res
}

unsafe fn resolve_typedesc(
    type_info: *mut c_void,
    type_desc: *const u8,
    depth: usize,
) -> Result<ResolvedType, HRESULT> {
    if depth >= MAX_TYPE_DEPTH {
        return Err(DISP_E_BADVARTYPE);
    }
    if type_desc.is_null() || !accessible(type_desc as usize, 16, false) {
        return Err(E_POINTER);
    }
    let vt = type_desc.add(8).cast::<u16>().read_unaligned();
    match vt {
        VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_BSTR | VT_DISPATCH | VT_ERROR
        | VT_BOOL | VT_VARIANT | VT_UNKNOWN | VT_DECIMAL | VT_I1 | VT_UI1 | VT_UI2 | VT_UI4
        | VT_I8 | VT_UI8 | VT_HRESULT | VT_CARRAY | VT_LPSTR | VT_LPWSTR | VT_FILETIME
        | VT_STREAM | VT_STORAGE => Ok(ResolvedType::simple(vt)),
        VT_INT => Ok(ResolvedType::simple(VT_I4)),
        VT_UINT => Ok(ResolvedType::simple(VT_UI4)),
        VT_SAFEARRAY => {
            let inner_ptr = type_desc.cast::<*const u8>().read_unaligned();
            let mut inner = resolve_typedesc(type_info, inner_ptr, depth + 1)?;
            if inner.vt & (VT_ARRAY | VT_BYREF) != 0 {
                return Err(DISP_E_BADVARTYPE);
            }
            inner.vt |= VT_ARRAY;
            Ok(inner)
        }
        VT_USERDEFINED => {
            let hreftype = type_desc.cast::<u32>().read_unaligned();
            resolve_userdefined(type_info, hreftype, depth + 1)
        }
        VT_PTR => {
            let inner_ptr = type_desc.cast::<*const u8>().read_unaligned();
            if inner_ptr.is_null() || !accessible(inner_ptr as usize, 16, false) {
                return Err(E_POINTER);
            }
            let inner_vt = inner_ptr.add(8).cast::<u16>().read_unaligned();
            if matches!(inner_vt, VT_DISPATCH | VT_UNKNOWN | VT_STREAM | VT_STORAGE) {
                return Ok(ResolvedType::simple(inner_vt | VT_BYREF));
            }
            if inner_vt == VT_PTR {
                let inner2_ptr = inner_ptr.cast::<*const u8>().read_unaligned();
                if inner2_ptr.is_null() || !accessible(inner2_ptr as usize, 16, false) {
                    return Err(E_POINTER);
                }
                if inner2_ptr.add(8).cast::<u16>().read_unaligned() == VT_USERDEFINED {
                    let hreftype = inner2_ptr.cast::<u32>().read_unaligned();
                    let mut resolved = resolve_userdefined(type_info, hreftype, depth + 1)?;
                    if resolved.vt == VT_INTERFACE {
                        resolved.vt = VT_BYREF | VT_INTERFACE;
                        return Ok(resolved);
                    }
                    if resolved.vt == VT_DISPATCH {
                        resolved.vt = VT_BYREF | VT_DISPATCH;
                        return Ok(resolved);
                    }
                    if resolved.vt == VT_MULTI_PTR {
                        resolved.multi_ptr_depth = resolved.multi_ptr_depth.saturating_add(1);
                        return Ok(resolved);
                    }
                    let base = resolved.vt;
                    resolved.vt = VT_MULTI_PTR;
                    if base & VT_BYREF != 0 {
                        resolved.multi_ptr_base = base;
                        resolved.multi_ptr_depth = 2;
                    } else {
                        resolved.multi_ptr_base = base | VT_BYREF;
                        resolved.multi_ptr_depth = 1;
                    }
                    return Ok(resolved);
                }
            }
            let mut inner = resolve_typedesc(type_info, inner_ptr, depth + 1)?;
            if inner.vt & VT_BYREF != 0 {
                let prev = inner.vt;
                inner.vt = VT_MULTI_PTR;
                inner.multi_ptr_base = prev;
                inner.multi_ptr_depth = 1;
                Ok(inner)
            } else if inner.vt == VT_MULTI_PTR {
                inner.multi_ptr_depth = inner.multi_ptr_depth.saturating_add(1);
                Ok(inner)
            } else if inner.vt == VT_DISPATCH || inner.vt == VT_INTERFACE {
                // Single pointer to COM interface flattens to interface VARTYPE.
                Ok(inner)
            } else {
                inner.vt |= VT_BYREF;
                Ok(inner)
            }
        }
        _ => Err(DISP_E_BADVARTYPE),
    }
}

/// `rpcrt4.dll!NdrpVarVtOfTypeDesc` (`#1367`, RVA `0x55070` -> `combase.dll`
/// RVA `0x12ec30`).
pub unsafe extern "win64" fn NdrpVarVtOfTypeDesc(
    p_type_info: *mut c_void,
    p_type_desc: *const u8,
    p_vt: *mut u16,
) -> HRESULT {
    if p_vt.is_null() || !writable_slot(p_vt) {
        return E_POINTER;
    }
    p_vt.write_unaligned(0);
    match resolve_typedesc(p_type_info, p_type_desc, 0) {
        Ok(resolved) => {
            p_vt.write_unaligned(resolved.vt);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// 7. NdrpGetProcFormatString
// ---------------------------------------------------------------------------

fn base_fc_for_vt(base_vt: u16) -> Option<(u8, u32)> {
    match base_vt {
        VT_I1 | VT_UI1 => Some((FC_SMALL, 1)),
        VT_I2 | VT_UI2 | VT_BOOL => Some((FC_SHORT, 2)),
        VT_I4 | VT_UI4 | VT_ERROR | VT_INT | VT_UINT | VT_HRESULT => Some((FC_LONG, 4)),
        VT_R4 => Some((FC_FLOAT, 4)),
        VT_I8 | VT_UI8 | VT_CY => Some((FC_HYPER, 8)),
        VT_R8 | VT_DATE => Some((FC_DOUBLE, 8)),
        _ => None,
    }
}

fn emit_complex_type_offset(
    cookie: &mut Vec<u8>,
    resolved: ResolvedType,
) -> Result<(u16, bool), HRESULT> {
    let byref = (resolved.vt & VT_BYREF) != 0;
    let is_array = (resolved.vt & VT_ARRAY) != 0;
    let base_vt = resolved.vt & !(VT_BYREF | VT_ARRAY);

    let target_offset = if is_array {
        BASE_OFF_SAFEARRAY
    } else {
        match base_vt {
            VT_BSTR => BASE_OFF_BSTR,
            VT_VARIANT => BASE_OFF_VARIANT,
            VT_LPSTR => BASE_OFF_LPSTR,
            VT_LPWSTR => BASE_OFF_LPWSTR,
            VT_DECIMAL => BASE_OFF_DECIMAL,
            VT_FILETIME => BASE_OFF_FILETIME,
            VT_UNKNOWN => BASE_OFF_IUNKNOWN,
            VT_DISPATCH => BASE_OFF_IDISPATCH,
            VT_INTERFACE => {
                let iid = resolved.iid.unwrap_or(IID_IUNKNOWN);
                if iid == IID_IUNKNOWN {
                    BASE_OFF_IUNKNOWN
                } else if iid == IID_IDISPATCH {
                    BASE_OFF_IDISPATCH
                } else {
                    let mut desc = [0u8; 18];
                    desc[0] = FC_IP;
                    desc[1] = FC_CONSTANT_IID;
                    desc[2..18].copy_from_slice(&iid);
                    append_type_bytes(cookie, &desc)?
                }
            }
            _ => return Err(E_NOTIMPL),
        }
    };

    if !byref {
        return Ok((target_offset, false));
    }

    // Wrap target descriptor in an FC_RP pointer descriptor appended to cookie.
    let cur_off = cookie.len() as i32;
    let rel_pos = cur_off + 2;
    let delta = (target_offset as i32) - rel_pos;
    let rel = i16::try_from(delta).map_err(|_| E_FAIL)?;
    let ptr_flags = if matches!(base_vt, VT_UNKNOWN | VT_DISPATCH | VT_INTERFACE) {
        0x10u8 // FC_POINTER_DEREF for IFoo**
    } else {
        0x00u8
    };
    let mut ptr_desc = [FC_RP, ptr_flags, 0, 0];
    ptr_desc[2..4].copy_from_slice(&rel.to_le_bytes());
    let ptr_off = append_type_bytes(cookie, &ptr_desc)?;
    Ok((ptr_off, true))
}

/// `rpcrt4.dll!NdrpGetProcFormatString` (`#1361`, RVA `0x551a0` ->
/// `combase.dll` RVA `0x12dd00`).
pub unsafe extern "win64" fn NdrpGetProcFormatString(
    p_type_gen_cookie: *mut c_void,
    p_type_info: *mut c_void,
    p_func_desc: *const u8,
    i_method: u16,
    p_format: *mut u8,
    pcb_format: *mut u16,
) -> HRESULT {
    if p_type_gen_cookie.is_null() {
        return E_INVALIDARG;
    }
    if p_func_desc.is_null() || p_format.is_null() || pcb_format.is_null() {
        return E_POINTER;
    }
    if !accessible(p_func_desc as usize, 88, false) || !writable_slot(pcb_format) {
        return E_POINTER;
    }

    let cookie_addr = p_type_gen_cookie as usize;
    if !defer_lock(&TYPE_GEN).cookies.contains_key(&cookie_addr) || !accessible(cookie_addr, 16, true) {
        return E_INVALIDARG;
    }

    let c_params_raw = p_func_desc.add(0x24).cast::<i16>().read_unaligned();
    if c_params_raw < 0 || (c_params_raw as usize) > MAX_PROC_PARAMS {
        return E_INVALIDARG;
    }
    let c_params = c_params_raw as usize;
    let params_ptr = p_func_desc.add(0x10).cast::<*const u8>().read_unaligned();
    if c_params > 0 && (params_ptr.is_null() || !accessible(params_ptr as usize, c_params * 32, false))
    {
        return E_POINTER;
    }

    let total_bytes = 26 + (c_params + 1) * 6;
    if !accessible(p_format as usize, total_bytes, true) {
        return E_POINTER;
    }
    if ranges_overlap(p_format as usize, total_bytes, pcb_format as usize, 2) {
        return E_INVALIDARG;
    }

    let mut params = Vec::with_capacity(c_params);
    for idx in 0..c_params {
        let elem = params_ptr.add(idx * 32);
        if !accessible(elem as usize, 32, false) { return E_POINTER; }
        let raw_flags = elem.add(0x18).cast::<u16>().read_unaligned();
        let resolved = match resolve_typedesc(p_type_info, elem, 0) {
            Ok(r) => r,
            Err(hr) => return hr,
        };
        let mut dir = raw_flags;
        if dir & 0x08 != 0 {
            dir |= 0x02; // PARAMFLAG_FRETVAL implies PARAMFLAG_FOUT
        }
        if dir & 0x03 == 0 {
            if resolved.vt & (VT_BYREF | VT_ARRAY) != 0 {
                dir |= 0x03; // IN | OUT
            } else {
                dir |= 0x01; // IN
            }
        }
        params.push((resolved, dir));
    }

    let mut client_buf_size: u32 = 0;
    let mut server_buf_size: u32 = 8; // return HRESULT wire size
    let mut client_must_size = false;
    let mut server_must_size = false;
    let mut client_corr = false;
    let mut server_corr = false;
    let mut float_mask: u16 = 0;

    for (idx, &(resolved, dir)) in params.iter().enumerate() {
        let is_in = (dir & 0x01) != 0;
        let is_out = (dir & 0x02) != 0;
        let byref = (resolved.vt & VT_BYREF) != 0;
        let base_vt = resolved.vt & !VT_BYREF;

        if !byref && idx < 3 {
            let slot = idx + 1; // slot 0 is `this`
            if base_vt == VT_R4 {
                float_mask |= 0x1u16 << (slot * 2);
            } else if base_vt == VT_R8 || base_vt == VT_DATE {
                float_mask |= 0x2u16 << (slot * 2);
            }
        }

        if let Some((_, wire_sz)) = base_fc_for_vt(base_vt) {
            let align = wire_sz.min(8);
            if is_in {
                client_buf_size = ((client_buf_size + align - 1) & !(align - 1)) + wire_sz;
            }
            if is_out {
                server_buf_size = ((server_buf_size + align - 1) & !(align - 1)) + wire_sz;
            }
        } else {
            if is_in {
                client_must_size = true;
                client_corr = true;
            }
            if is_out {
                server_must_size = true;
                server_corr = true;
            }
        }
    }

    if client_buf_size > u16::MAX as u32 || server_buf_size > u16::MAX as u32 {
        return E_FAIL;
    }

    let stack_size = ((c_params + 2) * 8) as u16; // this + c_params + return
    let mut oi2_flags: u8 = 0x44; // HasReturn (0x04) | HasExtensions (0x40)
    if server_must_size {
        oi2_flags |= 0x01; // ServerMustSize
    }
    if client_must_size {
        oi2_flags |= 0x02; // ClientMustSize
    }
    let mut ext_flags: u8 = 0;
    if client_corr || server_corr {
        ext_flags |= 0x01; // HasNewCorrDesc
    }
    if server_corr {
        ext_flags |= 0x02; // ClientCorrCheck
    }
    if client_corr {
        ext_flags |= 0x04; // ServerCorrCheck
    }

    let mut out = Vec::with_capacity(total_bytes);
    out.push(FC_AUTO_HANDLE);
    out.push(0x6c); // Oi_OBJECT_PROC | Oi_HAS_RPCFLAGS | Oi_USE_NEW_INIT_ROUTINES
    out.extend_from_slice(&0u32.to_le_bytes()); // rpc_flags
    out.extend_from_slice(&i_method.to_le_bytes());
    out.extend_from_slice(&stack_size.to_le_bytes());
    out.extend_from_slice(&(client_buf_size as u16).to_le_bytes());
    out.extend_from_slice(&(server_buf_size as u16).to_le_bytes());
    out.push(oi2_flags);
    out.push((c_params + 1) as u8);
    // Win64 NDR_PROC_HEADER_EXTS64 (10 bytes)
    out.push(0x0a);
    out.push(ext_flags);
    out.extend_from_slice(&0u16.to_le_bytes()); // client_corr_hint
    out.extend_from_slice(&0u16.to_le_bytes()); // server_corr_hint
    out.extend_from_slice(&0u16.to_le_bytes()); // notify_index
    out.extend_from_slice(&float_mask.to_le_bytes());

    // ITypeInfo callbacks can revoke a cookie or invalidate caller outputs.
    if !accessible(p_format as usize, total_bytes, true) || !writable_slot(pcb_format) { return E_POINTER; }
    let mut registry = defer_lock(&TYPE_GEN);
    let Some(current) = registry.cookies.get_mut(&cookie_addr) else { return E_INVALIDARG; };
    let mut next = current.clone();
    let mut stack_off: u16 = 8; // skip `this`
    for &(resolved, dir) in &params {
        let is_in = (dir & 0x01) != 0;
        let is_out = (dir & 0x02) != 0;
        let byref = (resolved.vt & VT_BYREF) != 0;
        let base_vt = resolved.vt & !VT_BYREF;

        if let Some((fc, _)) = base_fc_for_vt(base_vt) {
            let mut attr: u16 = 0x0040; // IsBaseType
            if is_in {
                attr |= 0x0008; // IsIn
            }
            if is_out {
                attr |= 0x0010; // IsOut
            }
            if byref {
                attr |= 0x0100; // IsSimpleRef
                if !is_in {
                    attr |= 0x2000; // ServerAllocSize = 8 bytes
                }
            }
            out.extend_from_slice(&attr.to_le_bytes());
            out.extend_from_slice(&stack_off.to_le_bytes());
            out.push(fc);
            out.push(0);
        } else {
            let (type_off, is_ptr_wrap) = match emit_complex_type_offset(&mut next, resolved) {
                Ok(v) => v,
                Err(hr) => return hr,
            };
            let mut attr: u16 = 0x0003; // MustSize | MustFree
            if is_in {
                attr |= 0x0008;
            }
            if is_out {
                attr |= 0x0010;
            }
            if !is_ptr_wrap && matches!(base_vt, VT_BSTR | VT_VARIANT | VT_DECIMAL | VT_FILETIME) {
                attr |= 0x0080; // IsByValue
            }
            if is_ptr_wrap && !is_in {
                attr |= 0x2000; // ServerAllocSize = 8 bytes
            }
            out.extend_from_slice(&attr.to_le_bytes());
            out.extend_from_slice(&stack_off.to_le_bytes());
            out.extend_from_slice(&type_off.to_le_bytes());
        }
        stack_off = stack_off.wrapping_add(8);
    }

    // Trailing HRESULT return descriptor: IsOut | IsReturn | IsBaseType (0x0070)
    out.extend_from_slice(&0x0070u16.to_le_bytes());
    out.extend_from_slice(&stack_off.to_le_bytes());
    out.push(FC_LONG);
    out.push(0);

    *current = next;
    ptr::copy_nonoverlapping(out.as_ptr(), p_format, out.len());
    pcb_format.write_unaligned(out.len() as u16);
    S_OK
}

// ---------------------------------------------------------------------------
// 8-9. NdrpCreateProxy & NdrpCreateStub
// ---------------------------------------------------------------------------

unsafe fn resolve_ps_factory(riid: *const u8) -> Result<(*mut c_void, Guid), HRESULT> {
    if riid.is_null() || !accessible(riid as usize, 16, false) {
        return Err(E_POINTER);
    }
    let iid_guid = riid.cast::<Guid>().read_unaligned();
    let mut ps_clsid = Guid::default();
    let hr = combase::CoGetPSClsid(&iid_guid, &mut ps_clsid);
    if hr < 0 {
        return Err(hr);
    }
    let mut factory: *mut c_void = null_mut();
    let hr = combase::CoGetClassObject(
        (&ps_clsid as *const Guid).cast::<u8>(),
        CLSCTX_INPROC_SERVER,
        null_mut(),
        IID_IPS_FACTORY_BUFFER.as_ptr(),
        &mut factory,
    );
    if hr < 0 {
        return Err(hr);
    }
    if factory.is_null() {
        return Err(E_FAIL);
    }
    Ok((factory, iid_guid))
}

/// `rpcrt4.dll!NdrpCreateProxy` (`#1359`, RVA `0xc5440` -> `combase.dll`
/// RVA `0x0ebc50`).
pub unsafe extern "win64" fn NdrpCreateProxy(
    riid: *const u8,
    punk_outer: *mut c_void,
    pp_proxy: *mut *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if pp_proxy.is_null() || ppv.is_null() || !writable_slot(pp_proxy) || !writable_slot(ppv) {
        return E_POINTER;
    }
    if ranges_overlap(
        pp_proxy as usize,
        size_of::<usize>(),
        ppv as usize,
        size_of::<usize>(),
    ) {
        return E_INVALIDARG;
    }
    pp_proxy.write_unaligned(null_mut());
    ppv.write_unaligned(null_mut());
    let (factory, iid) = match resolve_ps_factory(riid) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut proxy: *mut c_void = null_mut();
    let mut object: *mut c_void = null_mut();

    let create_proxy_fn = combase::interface::method(factory, 3);
    let release_fn = combase::interface::method(factory, 2);
    let hr = match create_proxy_fn {
        Ok(target) => crate::call_guest8(
            target,
            factory as u64,
            punk_outer as u64,
            (&iid as *const Guid) as u64,
            (&mut proxy as *mut *mut c_void) as u64,
            (&mut object as *mut *mut c_void) as u64,
            0,
            0,
            0,
        ) as HRESULT,
        Err(e) => e,
    };

    if hr >= 0 && !object.is_null() && !punk_outer.is_null() {
        if let Ok(outer_rel) = combase::interface::method(punk_outer, 2) {
            let _ = crate::call_guest8(outer_rel, punk_outer as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }

    if let Ok(rel) = release_fn {
        let _ = crate::call_guest8(rel, factory as u64, 0, 0, 0, 0, 0, 0, 0);
    }

    if hr >= 0 {
        if !writable_slot(pp_proxy) || !writable_slot(ppv) {
            if !object.is_null() && punk_outer.is_null() { release_typeinfo(object); }
            if !proxy.is_null() { release_typeinfo(proxy); }
            return E_POINTER;
        }
        pp_proxy.write_unaligned(proxy);
        ppv.write_unaligned(object);
    }
    hr
}

/// `rpcrt4.dll!NdrpCreateStub` (`#1360`, RVA `0xc54c0` -> `combase.dll`
/// RVA `0x0ebff0`).
pub unsafe extern "win64" fn NdrpCreateStub(
    riid: *const u8,
    punk_server: *mut c_void,
    pp_stub: *mut *mut c_void,
) -> HRESULT {
    if pp_stub.is_null() || !writable_slot(pp_stub) {
        return E_POINTER;
    }
    pp_stub.write_unaligned(null_mut());
    let (factory, iid) = match resolve_ps_factory(riid) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut stub: *mut c_void = null_mut();

    let create_stub_fn = combase::interface::method(factory, 4);
    let release_fn = combase::interface::method(factory, 2);
    let hr = match create_stub_fn {
        Ok(target) => crate::call_guest8(
            target,
            factory as u64,
            (&iid as *const Guid) as u64,
            punk_server as u64,
            (&mut stub as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT,
        Err(e) => e,
    };

    if let Ok(rel) = release_fn {
        let _ = crate::call_guest8(rel, factory as u64, 0, 0, 0, 0, 0, 0, 0);
    }

    if hr >= 0 {
        if !writable_slot(pp_stub) {
            if !stub.is_null() { release_typeinfo(stub); }
            return E_POINTER;
        }
        pp_stub.write_unaligned(stub);
    }
    hr
}

// ---------------------------------------------------------------------------
// 10. I_RpcParseSecurity
// ---------------------------------------------------------------------------

fn strip_ascii_ci<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let head = input.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &input[prefix.len()..])
}

/// `rpcrt4.dll!I_RpcParseSecurity` (`#1095`, RVA `0x45920..0x45b28`).
pub unsafe extern "win64" fn I_RpcParseSecurity(
    network_options: *const u16,
    security_qos: *mut u8,
) -> i32 {
    if network_options.is_null() || security_qos.is_null() || !accessible(security_qos as usize, 12, true)
    {
        return INVALID_ARG;
    }
    let Ok(text) = read_cstr_w(network_options) else {
        return RPC_S_INVALID_NETWORK_OPTIONS;
    };
    let Some(rest) = strip_ascii_ci(&text, "security=") else {
        return RPC_S_INVALID_NETWORK_OPTIONS;
    };
    let (level, rest) = if let Some(r) = strip_ascii_ci(rest, "anonymous") {
        (0u32, r)
    } else if let Some(r) = strip_ascii_ci(rest, "identification") {
        (1u32, r)
    } else if let Some(r) = strip_ascii_ci(rest, "impersonation") {
        (2u32, r)
    } else if let Some(r) = strip_ascii_ci(rest, "delegation") {
        (3u32, r)
    } else {
        return RPC_S_INVALID_NETWORK_OPTIONS;
    };

    let Some(rest) = rest.strip_prefix(' ') else {
        return RPC_S_INVALID_NETWORK_OPTIONS;
    };
    let (tracking, rest) = if let Some(r) = strip_ascii_ci(rest, "dynamic") {
        (1u8, r)
    } else if let Some(r) = strip_ascii_ci(rest, "static") {
        (0u8, r)
    } else {
        return RPC_S_INVALID_NETWORK_OPTIONS;
    };

    let Some(rest) = rest.strip_prefix(' ') else {
        return RPC_S_INVALID_NETWORK_OPTIONS;
    };
    let (effective, rest) = if let Some(r) = strip_ascii_ci(rest, "true") {
        (1u8, r)
    } else if let Some(r) = strip_ascii_ci(rest, "false") {
        (0u8, r)
    } else {
        return RPC_S_INVALID_NETWORK_OPTIONS;
    };
    if !rest.is_empty() {
        return RPC_S_INVALID_NETWORK_OPTIONS;
    }

    security_qos.cast::<u32>().write_unaligned(12);
    security_qos.add(4).cast::<u32>().write_unaligned(level);
    security_qos.add(8).write_unaligned(tracking);
    security_qos.add(9).write_unaligned(effective);
    OK
}

// ---------------------------------------------------------------------------
// 11-14. I_RpcTransConnection* packet helpers & I_RpcTransGetThreadEvent
// ---------------------------------------------------------------------------

/// `rpcrt4.dll!I_RpcTransConnectionAllocatePacket` (`#1129`, RVA `0xa0a00`).
pub unsafe extern "win64" fn I_RpcTransConnectionAllocatePacket(
    _conn: *mut c_void,
    size: u32,
) -> *mut c_void {
    if (size as usize) > MAX_PACKET_BYTES {
        return null_mut();
    }
    I_RpcBCacheAllocate(size)
}

/// `rpcrt4.dll!I_RpcTransConnectionFreePacket` (`#1130`, RVA `0xa19a0`).
pub unsafe extern "win64" fn I_RpcTransConnectionFreePacket(
    _conn: *mut c_void,
    buf: *mut c_void,
) {
    if !buf.is_null() {
        I_RpcBCacheFree(buf);
    }
}

/// `rpcrt4.dll!I_RpcTransConnectionReallocPacket` (`#1131`, RVA `0x93670`).
pub unsafe extern "win64" fn I_RpcTransConnectionReallocPacket(
    _conn: *mut c_void,
    p_buf: *mut *mut c_void,
    old_size: u32,
    new_size: u32,
) -> i32 {
    if p_buf.is_null() || !writable_slot(p_buf) || !readable_slot(p_buf) {
        return INVALID_ARG;
    }
    if (new_size as usize) > MAX_PACKET_BYTES {
        return OUT_OF_MEMORY;
    }
    let old_ptr = p_buf.read_unaligned();
    let copy_len = (old_size as usize).min(new_size as usize);
    if old_ptr.is_null() && old_size != 0 {
        return INVALID_ARG;
    }
    if !old_ptr.is_null() {
        let Some(capacity) = crate::heap::size(old_ptr) else { return INVALID_ARG };
        if old_size as usize > capacity
            || ranges_overlap(p_buf as usize, 8, old_ptr as usize, capacity)
            || !accessible(old_ptr as usize, copy_len, false)
        {
            return INVALID_ARG;
        }
    }
    let next = I_RpcBCacheAllocate(new_size);
    if next.is_null() {
        return OUT_OF_MEMORY;
    }
    if !old_ptr.is_null() {
        if copy_len > 0 {
            ptr::copy_nonoverlapping(old_ptr.cast::<u8>(), next.cast::<u8>(), copy_len);
        }
        I_RpcBCacheFree(old_ptr);
    }
    p_buf.write_unaligned(next);
    OK
}

/// `rpcrt4.dll!I_RpcTransGetThreadEvent` (`#1135`, RVA `0x9f240`).
pub unsafe extern "win64" fn I_RpcTransGetThreadEvent() -> HANDLE {
    RPC_THREAD_EVENT.with(|slot| {
        let existing = slot.0.get();
        if !existing.is_null() {
            return existing;
        }
        let created = CreateEventW(null_mut(), 0, 0, ptr::null());
        if !created.is_null() {
            slot.0.set(created);
        }
        created
    })
}

// ---------------------------------------------------------------------------
// Native unit tests (must stay at bottom of file for build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    fn to_wide_nul(s: &str) -> Vec<u16> {
    let mut out: Vec<u16> = s.encode_utf16().collect();
    out.push(0);
    out
}


    use super::*;
    use crate::com::register_vtable_ptrs;
    use crate::misc::combase::{
        CoInitializeEx, CoRegisterClassObject, CoRegisterPSClsid, CoRevokeClassObject,
        CoUninitialize,
    };
    use std::sync::atomic::{AtomicU32, Ordering};

    // ---- Test COM objects ----

    static DEST_CTX_CALLS: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn fake_channel_get_dest_ctx(
        _this: *mut c_void,
        pdw_dest_ctx: *mut u32,
        ppv_dest_ctx: *mut *mut c_void,
    ) -> HRESULT {
        DEST_CTX_CALLS.fetch_add(1, Ordering::SeqCst);
        if !pdw_dest_ctx.is_null() {
            pdw_dest_ctx.write_unaligned(3); // MSHCTX_INPROC
        }
        if !ppv_dest_ctx.is_null() {
            ppv_dest_ctx.write_unaligned(0x1234_5678usize as *mut c_void);
        }
        S_OK
    }

    unsafe extern "win64" fn dummy_qi(
        this: *mut c_void,
        _riid: *const u8,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !ppv.is_null() {
            ppv.write_unaligned(this);
        }
        S_OK
    }

    unsafe extern "win64" fn dummy_addref(_this: *mut c_void) -> u32 {
        2
    }

    unsafe extern "win64" fn dummy_release(_this: *mut c_void) -> u32 {
        1
    }

    static FAKE_CHANNEL_VTBL: LazyLock<[usize; 8]> = LazyLock::new(|| [
        dummy_qi as *const () as usize,
        dummy_addref as *const () as usize,
        dummy_release as *const () as usize,
        0,
        0,
        0,
        fake_channel_get_dest_ctx as *const () as usize,
        0,
    ]);

    #[repr(C)]
    struct FakeChannel {
        vtbl: *const usize,
    }

    #[test]
    fn ndr_stub_initialize_marshall_resets_fields_and_calls_get_dest_ctx() {
        unsafe {
            register_vtable_ptrs(&*FAKE_CHANNEL_VTBL);
            DEST_CTX_CALLS.store(0, Ordering::SeqCst);
            let mut stub_buf = [0u8; STUB_MESSAGE_MIN_SIZE + 4];
            let stub = stub_buf.as_mut_ptr().add(1); // intentionally unaligned
            stub.add(STUB_OFF_BUFFER_LENGTH)
                .cast::<u32>()
                .write_unaligned(0x9999);
            stub.add(STUB_OFF_FULL_PTR_REF_ID)
                .cast::<u32>()
                .write_unaligned(0x77);
            stub.add(STUB_OFF_STACK_TOP)
                .cast::<usize>()
                .write_unaligned(0xdead_beef);
            stub.add(STUB_OFF_BITFIELDS)
                .cast::<u32>()
                .write_unaligned(0x0000_0007);

            let mut channel = FakeChannel {
                vtbl: FAKE_CHANNEL_VTBL.as_ptr(),
            };
            NdrStubInitializeMarshall(
                null_mut(),
                stub,
                (&mut channel as *mut FakeChannel).cast(),
            );

            assert_eq!(DEST_CTX_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(
                stub.add(STUB_OFF_BITFIELDS).cast::<u32>().read_unaligned(),
                0x0000_0005
            );
            assert_eq!(
                stub.add(STUB_OFF_BUFFER_LENGTH).cast::<u32>().read_unaligned(),
                0
            );
            assert_eq!(
                stub.add(STUB_OFF_FULL_PTR_REF_ID).cast::<u32>().read_unaligned(),
                0
            );
            assert_eq!(
                stub.add(STUB_OFF_STACK_TOP).cast::<usize>().read_unaligned(),
                0
            );
            assert_eq!(
                stub.add(STUB_OFF_DEST_CTX).cast::<u32>().read_unaligned(),
                3
            );
            assert_eq!(
                stub.add(STUB_OFF_PV_DEST_CTX).cast::<usize>().read_unaligned(),
                0x1234_5678
            );
        }
    }

    // ---- Fake ITypeInfo for NdrpVarVtOfTypeDesc & NdrpGetProcFormatString ----

    #[repr(C)]
    struct FakeTypeInfo {
        vtbl: *const usize,
        kind: u32,
        flags: u16,
        iid: Uuid,
        alias_vt: u16,
    }

    static TYPEATTR_RELEASED: AtomicU32 = AtomicU32::new(0);
    static TYPEINFO_RELEASED: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn ti_release(_this: *mut c_void) -> u32 {
        TYPEINFO_RELEASED.fetch_add(1, Ordering::SeqCst);
        0
    }

    unsafe extern "win64" fn ti_get_type_attr(this: *mut c_void, pp_attr: *mut *mut u8) -> HRESULT {
        let info = &*(this as *const FakeTypeInfo);
        let attr = crate::heap::alloc(96, true).cast::<u8>();
        if attr.is_null() {
            return E_OUTOFMEMORY;
        }
        attr.cast::<Uuid>().write_unaligned(info.iid);
        attr.add(0x2c).cast::<u32>().write_unaligned(info.kind);
        attr.add(0x3a).cast::<u16>().write_unaligned(info.flags);
        // tdescAlias at +0x40 (16 bytes: union +0x00, vt +0x08)
        attr.add(0x48).cast::<u16>().write_unaligned(info.alias_vt);
        pp_attr.write_unaligned(attr);
        S_OK
    }

    unsafe extern "win64" fn ti_get_ref_type_info(
        this: *mut c_void,
        hreftype: u32,
        pp_ti: *mut *mut c_void,
    ) -> HRESULT {
        let _ = this;
        let child = crate::heap::alloc(size_of::<FakeTypeInfo>(), true).cast::<FakeTypeInfo>();
        if child.is_null() {
            return E_OUTOFMEMORY;
        }
        let (kind, flags, alias_vt, iid) = match hreftype {
            1 => (TKIND_ENUM, 0, 0, [0u8; 16]),
            2 => (TKIND_RECORD, 0, 0, [0u8; 16]),
            3 => (TKIND_INTERFACE, 0, 0, [0x42u8; 16]),
            4 => (TKIND_DISPATCH, 0, 0, IID_IDISPATCH),
            5 => (TKIND_DISPATCH, TYPEFLAG_FDUAL, 0, [0x77u8; 16]),
            6 => (TKIND_ALIAS, 0, VT_INT, [0u8; 16]),
            _ => {
                crate::heap::free(child.cast());
                return E_INVALIDARG;
            }
        };
        child.write(FakeTypeInfo {
            vtbl: FAKE_TI_VTBL.as_ptr(),
            kind,
            flags,
            iid,
            alias_vt,
        });
        pp_ti.write_unaligned(child.cast());
        S_OK
    }

    unsafe extern "win64" fn ti_release_type_attr(_this: *mut c_void, attr: *mut u8) {
        TYPEATTR_RELEASED.fetch_add(1, Ordering::SeqCst);
        crate::heap::free(attr.cast());
    }

    unsafe extern "win64" fn ti_free_child_release(this: *mut c_void) -> u32 {
        TYPEINFO_RELEASED.fetch_add(1, Ordering::SeqCst);
        crate::heap::free(this);
        0
    }

    static FAKE_TI_ROOT_VTBL: LazyLock<[usize; 21]> = LazyLock::new(|| [
        dummy_qi as *const () as usize,
        dummy_addref as *const () as usize,
        ti_release as *const () as usize,
        ti_get_type_attr as *const () as usize,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        ti_get_ref_type_info as *const () as usize,
        0,
        0,
        0,
        0,
        ti_release_type_attr as *const () as usize,
        0,
    ]);

    static FAKE_TI_VTBL: LazyLock<[usize; 21]> = LazyLock::new(|| [
        dummy_qi as *const () as usize,
        dummy_addref as *const () as usize,
        ti_free_child_release as *const () as usize,
        ti_get_type_attr as *const () as usize,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        ti_get_ref_type_info as *const () as usize,
        0,
        0,
        0,
        0,
        ti_release_type_attr as *const () as usize,
        0,
    ]);

    #[test]
    fn typegen_cookie_var_vt_and_proc_format_roundtrip() {
        unsafe {
            register_vtable_ptrs(&*FAKE_TI_ROOT_VTBL);
            register_vtable_ptrs(&*FAKE_TI_VTBL);
            TYPEATTR_RELEASED.store(0, Ordering::SeqCst);
            TYPEINFO_RELEASED.store(0, Ordering::SeqCst);
            assert_eq!(NdrpGetTypeGenCookie(null_mut()), E_POINTER);
            assert_eq!(NdrpReleaseTypeGenCookie(null_mut()), S_OK);
            assert_eq!(NdrpReleaseTypeFormatString(ptr::null()), S_OK);

            let mut cookie: *mut c_void = null_mut();
            assert_eq!(NdrpGetTypeGenCookie(&mut cookie), S_OK);
            assert!(!cookie.is_null());

            let mut fmt_ptr: *const u8 = ptr::null();
            let mut fmt_len: u16 = 0;
            assert_eq!(
                NdrpGetTypeFormatString(cookie, &mut fmt_ptr, &mut fmt_len),
                S_OK
            );
            assert_eq!(fmt_ptr, BASE_TYPE_FORMAT.as_ptr());
            assert_eq!(fmt_len as usize, BASE_TYPE_FORMAT.len());
            assert_eq!(NdrpReleaseTypeFormatString(fmt_ptr), S_OK);

            // NdrpVarVtOfTypeDesc checks
            let mut root_ti = FakeTypeInfo {
                vtbl: FAKE_TI_ROOT_VTBL.as_ptr(),
                kind: TKIND_INTERFACE,
                flags: 0,
                iid: [0; 16],
                alias_vt: 0,
            };
            let ti_ptr = (&mut root_ti as *mut FakeTypeInfo).cast::<c_void>();

            let mut td = [0u8; 16];
            let mut vt: u16 = 0xdead;
            td[8..10].copy_from_slice(&VT_INT.to_le_bytes());
            assert_eq!(NdrpVarVtOfTypeDesc(ti_ptr, td.as_ptr(), &mut vt), S_OK);
            assert_eq!(vt, VT_I4);

            td[8..10].copy_from_slice(&VT_UINT.to_le_bytes());
            assert_eq!(NdrpVarVtOfTypeDesc(ti_ptr, td.as_ptr(), &mut vt), S_OK);
            assert_eq!(vt, VT_UI4);

            td[8..10].copy_from_slice(&24u16.to_le_bytes()); // VT_VOID
            assert_eq!(
                NdrpVarVtOfTypeDesc(ti_ptr, td.as_ptr(), &mut vt),
                DISP_E_BADVARTYPE
            );

            // VT_USERDEFINED -> enum / interface / dual / non-dual dispatch / alias
            for (href, expected) in [
                (1u32, VT_I4),
                (2u32, VT_USERDEFINED),
                (3u32, VT_INTERFACE),
                (4u32, VT_DISPATCH),
                (5u32, VT_INTERFACE),
                (6u32, VT_I4),
            ] {
                td[0..4].copy_from_slice(&href.to_le_bytes());
                td[8..10].copy_from_slice(&VT_USERDEFINED.to_le_bytes());
                assert_eq!(NdrpVarVtOfTypeDesc(ti_ptr, td.as_ptr(), &mut vt), S_OK);
                assert_eq!(vt, expected);
            }

            // VT_PTR -> VT_PTR -> VT_USERDEFINED (interface**) => VT_BYREF | VT_INTERFACE
            let mut inner_ud = [0u8; 16];
            inner_ud[0..4].copy_from_slice(&3u32.to_le_bytes());
            inner_ud[8..10].copy_from_slice(&VT_USERDEFINED.to_le_bytes());
            let mut ptr1 = [0u8; 16];
            ptr1[0..8].copy_from_slice(&(inner_ud.as_ptr() as usize).to_le_bytes());
            ptr1[8..10].copy_from_slice(&VT_PTR.to_le_bytes());
            let mut ptr2 = [0u8; 16];
            ptr2[0..8].copy_from_slice(&(ptr1.as_ptr() as usize).to_le_bytes());
            ptr2[8..10].copy_from_slice(&VT_PTR.to_le_bytes());
            assert_eq!(NdrpVarVtOfTypeDesc(ti_ptr, ptr2.as_ptr(), &mut vt), S_OK);
            assert_eq!(vt, VT_BYREF | VT_INTERFACE);

            // NdrpGetProcFormatString: 2 params: [in] double, [out, retval] IFoo**
            let mut elems = [0u8; 64];
            elems[8..10].copy_from_slice(&VT_R8.to_le_bytes());
            elems[24..26].copy_from_slice(&0x0001u16.to_le_bytes()); // PARAMFLAG_FIN

            elems[32..48].copy_from_slice(&ptr2);
            elems[56..58].copy_from_slice(&0x000au16.to_le_bytes()); // FOUT | FRETVAL

            let mut funcdesc = [0u8; 88];
            funcdesc[0x10..0x18].copy_from_slice(&(elems.as_ptr() as usize).to_le_bytes());
            funcdesc[0x24..0x26].copy_from_slice(&2i16.to_le_bytes());

            let mut proc_buf = [0u8; 128];
            let mut proc_len: u16 = 0;
            assert_eq!(
                NdrpGetProcFormatString(
                    cookie,
                    ti_ptr,
                    funcdesc.as_ptr(),
                    5,
                    proc_buf.as_mut_ptr(),
                    &mut proc_len,
                ),
                S_OK
            );
            assert_eq!(proc_len, 26 + 3 * 6);
            assert_eq!(proc_buf[0], FC_AUTO_HANDLE);
            assert_eq!(proc_buf[1], 0x6c);
            assert_eq!(u16::from_le_bytes([proc_buf[6], proc_buf[7]]), 5);
            assert_eq!(u16::from_le_bytes([proc_buf[8], proc_buf[9]]), 32);
            assert_eq!(proc_buf[15], 3); // 2 params + return
            assert_eq!(proc_buf[16], 0x0a); // Win64 ext header size
            // Param 0 is double at Win64 slot 1 -> float_mask bits [3:2] = 2 (0x0008)
            assert_eq!(u16::from_le_bytes([proc_buf[24], proc_buf[25]]), 0x0008);

            // Cookie now has heap-grown type format string with custom IID
            let mut grown_ptr: *const u8 = ptr::null();
            let mut grown_len: u16 = 0;
            assert_eq!(
                NdrpGetTypeFormatString(cookie, &mut grown_ptr, &mut grown_len),
                S_OK
            );
            assert_ne!(grown_ptr, BASE_TYPE_FORMAT.as_ptr());
            assert!(grown_len as usize > BASE_TYPE_FORMAT.len());
            assert_eq!(NdrpReleaseTypeFormatString(grown_ptr), S_OK);
            assert_eq!(NdrpReleaseTypeGenCookie(cookie), S_OK);
            assert!(TYPEATTR_RELEASED.load(Ordering::SeqCst) >= 8);
            assert!(TYPEINFO_RELEASED.load(Ordering::SeqCst) >= 8);
        }
    }

    // ---- NdrpCreateProxy / NdrpCreateStub with registered IPSFactoryBuffer ----

    static PS_CREATE_PROXY_CALLS: AtomicU32 = AtomicU32::new(0);
    static PS_CREATE_STUB_CALLS: AtomicU32 = AtomicU32::new(0);
    static PS_OUTER_RELEASES: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn mock_ps_create_proxy(
        _this: *mut c_void,
        _punk_outer: *mut c_void,
        _riid: *const u8,
        pp_proxy: *mut *mut c_void,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        PS_CREATE_PROXY_CALLS.fetch_add(1, Ordering::SeqCst);
        pp_proxy.write_unaligned(0x1111_2222usize as *mut c_void);
        ppv.write_unaligned(0x3333_4444usize as *mut c_void);
        S_OK
    }

    unsafe extern "win64" fn mock_ps_create_stub(
        _this: *mut c_void,
        _riid: *const u8,
        _punk_server: *mut c_void,
        pp_stub: *mut *mut c_void,
    ) -> HRESULT {
        PS_CREATE_STUB_CALLS.fetch_add(1, Ordering::SeqCst);
        pp_stub.write_unaligned(0x5555_6666usize as *mut c_void);
        S_OK
    }

    unsafe extern "win64" fn mock_outer_release(_this: *mut c_void) -> u32 {
        PS_OUTER_RELEASES.fetch_add(1, Ordering::SeqCst);
        1
    }

    static MOCK_PS_FACTORY_VTBL: LazyLock<[usize; 5]> = LazyLock::new(|| [
        dummy_qi as *const () as usize,
        dummy_addref as *const () as usize,
        dummy_release as *const () as usize,
        mock_ps_create_proxy as *const () as usize,
        mock_ps_create_stub as *const () as usize,
    ]);

    static MOCK_OUTER_VTBL: LazyLock<[usize; 3]> = LazyLock::new(|| [
        dummy_qi as *const () as usize,
        dummy_addref as *const () as usize,
        mock_outer_release as *const () as usize,
    ]);

    #[repr(C)]
    struct MockComObj {
        vtbl: *const usize,
    }

    #[test]
    fn ndrp_create_proxy_and_stub_use_registered_ps_factory() {
        std::thread::spawn(|| unsafe {
            register_vtable_ptrs(&*MOCK_PS_FACTORY_VTBL);
            register_vtable_ptrs(&*MOCK_OUTER_VTBL);
            PS_CREATE_PROXY_CALLS.store(0, Ordering::SeqCst);
            PS_CREATE_STUB_CALLS.store(0, Ordering::SeqCst);
            PS_OUTER_RELEASES.store(0, Ordering::SeqCst);

            let init_hr = CoInitializeEx(null_mut(), 0);
            let test_iid = Guid {
                d1: 0x5858_0001,
                d2: 0x1111,
                d3: 0x2222,
                d4: [1, 2, 3, 4, 5, 6, 7, 8],
            };
            let test_clsid = Guid {
                d1: 0x5858_0002,
                d2: 0x3333,
                d3: 0x4444,
                d4: [8, 7, 6, 5, 4, 3, 2, 1],
            };
            let mut factory = MockComObj {
                vtbl: MOCK_PS_FACTORY_VTBL.as_ptr(),
            };
            let mut outer = MockComObj {
                vtbl: MOCK_OUTER_VTBL.as_ptr(),
            };

            let mut reg_cookie: u32 = 0;
            assert_eq!(
                CoRegisterClassObject(
                    (&test_clsid as *const Guid).cast(),
                    (&mut factory as *mut MockComObj).cast(),
                    CLSCTX_INPROC_SERVER,
                    1, // REGCLS_MULTIPLEUSE
                    &mut reg_cookie,
                ),
                S_OK
            );
            assert_eq!(CoRegisterPSClsid(&test_iid, &test_clsid), S_OK);

            let mut proxy: *mut c_void = null_mut();
            let mut iface: *mut c_void = null_mut();
            assert_eq!(
                NdrpCreateProxy(
                    (&test_iid as *const Guid).cast(),
                    (&mut outer as *mut MockComObj).cast(),
                    &mut proxy,
                    &mut iface,
                ),
                S_OK
            );
            assert_eq!(proxy as usize, 0x1111_2222);
            assert_eq!(iface as usize, 0x3333_4444);
            assert_eq!(PS_CREATE_PROXY_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(PS_OUTER_RELEASES.load(Ordering::SeqCst), 1);

            let mut stub: *mut c_void = null_mut();
            assert_eq!(
                NdrpCreateStub(
                    (&test_iid as *const Guid).cast(),
                    null_mut(),
                    &mut stub,
                ),
                S_OK
            );
            assert_eq!(stub as usize, 0x5555_6666);
            assert_eq!(PS_CREATE_STUB_CALLS.load(Ordering::SeqCst), 1);

            let _ = CoRevokeClassObject(reg_cookie);
            if init_hr >= 0 {
                CoUninitialize();
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn parse_security_and_transport_packet_helpers() {
        unsafe {
            let mut qos = [0xeeu8; 12];
            let s1 = to_wide_nul("security=impersonation dynamic true");
            assert_eq!(I_RpcParseSecurity(s1.as_ptr(), qos.as_mut_ptr()), OK);
            assert_eq!(u32::from_le_bytes(qos[0..4].try_into().unwrap()), 12);
            assert_eq!(u32::from_le_bytes(qos[4..8].try_into().unwrap()), 2);
            assert_eq!(qos[8], 1);
            assert_eq!(qos[9], 1);

            let s2 = to_wide_nul("SECURITY=DELEGATION STATIC FALSE");
            assert_eq!(I_RpcParseSecurity(s2.as_ptr(), qos.as_mut_ptr()), OK);
            assert_eq!(u32::from_le_bytes(qos[4..8].try_into().unwrap()), 3);
            assert_eq!(qos[8], 0);
            assert_eq!(qos[9], 0);

            let bad = to_wide_nul("security=impersonation dynamic maybe");
            assert_eq!(
                I_RpcParseSecurity(bad.as_ptr(), qos.as_mut_ptr()),
                RPC_S_INVALID_NETWORK_OPTIONS
            );

            // Transport packet allocate / realloc / free
            let mut pkt = I_RpcTransConnectionAllocatePacket(null_mut(), 16);
            assert!(!pkt.is_null());
            ptr::copy_nonoverlapping(b"0123456789abcdef".as_ptr(), pkt.cast::<u8>(), 16);
            let initial = pkt;
            assert_eq!(I_RpcTransConnectionReallocPacket(null_mut(), &mut pkt, 17, 32), INVALID_ARG);
            assert_eq!(initial, pkt);
            assert_eq!(
                I_RpcTransConnectionReallocPacket(null_mut(), &mut pkt, 16, 32),
                OK
            );
            assert!(!pkt.is_null());
            let mut check = [0u8; 16];
            ptr::copy_nonoverlapping(pkt.cast::<u8>(), check.as_mut_ptr(), 16);
            assert_eq!(&check, b"0123456789abcdef");
            I_RpcTransConnectionFreePacket(null_mut(), pkt);

            // Thread event handle is cached per thread
            let ev1 = I_RpcTransGetThreadEvent();
            let ev2 = I_RpcTransGetThreadEvent();
            assert!(!ev1.is_null());
            assert_eq!(ev1, ev2);
        }
    }

}
