//! Verified guest-local retail Windows 10 x64 `combase.dll` COM factory,
//! stub-initialization, and WinRT error-reporting exports replacing Wine 12
//! stub entries in `db/wine12_exports.tsv`.
//!
//! # Factual ABI & behavior evidence
//! Static read-only inspection of retail Windows 10 x64 `combase.dll`
//! (`xcrun llvm-objdump -p/-d/-s`) corroborated with Windows SDK / Wine 12
//! headers (`rpcproxy.h`, `rpcndr.h`, `objidlbase.idl`, `roerrorapi.h`):
//!
//! - `NdrOleDllGetClassObject` (retail `#529`, RVA `0x0ea6f0..0x0ea9ec`):
//!   `HRESULT (REFCLSID rclsid, REFIID riid, void **ppv,
//!    const ProxyFileInfo **pProxyFileList, const CLSID *pclsid,
//!    CStdPSFactoryBuffer *pPSFactoryBuffer)`.
//!   - Clears `*ppv = NULL` (`E_POINTER` if `ppv` is inaccessible).
//!   - When `pPSFactoryBuffer->lpVtbl == NULL`, initializes the default
//!     `CStdPSFactoryBuffer` via `rpcrt4::NdrDllGetClassObject` (installing
//!     the `IPSFactoryBuffer` vtable, `pProxyFileList`, and querying `riid`).
//!   - When `pPSFactoryBuffer->lpVtbl != NULL` (already initialized default
//!     factory or custom caller-supplied `IPSFactoryBuffer`), matches `rclsid`
//!     against `pclsid` or `pProxyFileList` (via `NdrpFindInterface`: custom
//!     `pIIDLookupRtn`, `-1` binary search on `CInterfaceProxyHeader::piid`,
//!     or `NULL` linear scan on `CInterfaceStubHeader::piid`), returns
//!     `CLASS_E_CLASSNOTAVAILABLE` (`0x80040111`) on miss, or validates slot 0
//!     (`QueryInterface`) as an executable callback and invokes
//!     `pPSFactoryBuffer->lpVtbl->QueryInterface(pPSFactoryBuffer, riid, ppv)`
//!     (clearing `*ppv` on negative `HRESULT`).
//!
//! - `NdrExtStubInitialize` (retail `#528`, RVA `0x1139a0..0x113a12`):
//!   `void (PRPC_MESSAGE pRpcMsg, PMIDL_STUB_MESSAGE pStubMsg,
//!    PMIDL_STUB_DESC pStubDescriptor, IRpcChannelBuffer *pRpcChannelBuffer)`.
//!   - Validates non-overlapping `pRpcMsg` (`80` bytes), `pStubMsg` (`320`
//!     bytes), `pStubDescriptor` (`0x50` bytes), and `pRpcMsg->Buffer` /
//!     `BufferLength` bounds, raising `RPC_X_BAD_STUB_DATA` (`0x6f7` / `1783`)
//!     from `combase.dll!NdrExtStubInitialize` on invalid descriptors.
//!   - Calls `rpcrt4::NdrServerInitialize(pRpcMsg, pStubMsg, pStubDescriptor)`
//!     and writes `pRpcChannelBuffer` to `pStubMsg->pRpcChannelBuffer`
//!     (`+0xe0`).
//!   - Checks `pStubDescriptor->Version` (`+0x4c`) `<= 0x000a000c`; if higher,
//!     raises `RPC_X_WRONG_STUB_VERSION` (`0x725` / `1829`) before touching
//!     `pRpcChannelBuffer`.
//!   - Validates `pRpcChannelBuffer` vtable slot 6 (`IRpcChannelBuffer::GetDestCtx`,
//!     `+0x30`) as an executable callback (raising `RPC_X_BAD_STUB_DATA` if
//!     invalid) and invokes `GetDestCtx(pRpcChannelBuffer, &pStubMsg->dwDestContext,
//!     &pStubMsg->pvDestContext)` (`+0xc4`, `+0xc8`).
//!
//! - `RoReportCapabilityCheckFailure` (retail `#557`, RVA `0x1e6cc0..0x1e6cf3`
//!   -> `0x018604` -> `0x084ec4`):
//!   `BOOL (HRESULT error, UINT cchMax, PCWSTR message, PSID capabilitySid)`.
//!   - Rejects `capabilitySid == NULL` with `SetLastError(ERROR_INVALID_PARAMETER)`
//!     (`87`) and returns `FALSE` without altering thread restricted error info.
//!   - Rejects `SUCCEEDED(error)` (`error >= 0`) returning `FALSE` without
//!     altering thread restricted error info.
//!   - Reads bounded unaligned `message` (up to `min(cchMax, 512)`, or `512`
//!     when `cchMax == 0`; `NULL` or empty falls back to `"Error 0xXXXXXXXX"`).
//!   - Honors `RO_ERROR_REPORTING_SUPPRESSSETERRORINFO` (returns `TRUE` without
//!     updating thread restricted error info).
//!   - Validates and converts `capabilitySid` via `advapi32::ConvertSidToStringSidW`
//!     (matches retail delay-load IAT `api-ms-win-security-sddl-l1-1-0.dll!ConvertSidToStringSidW`),
//!     skips `SetRestrictedErrorInfo` if conversion fails (returning `TRUE` for a
//!     readable-but-malformed SID with `ERROR_INVALID_SID`, or `FALSE` for
//!     inaccessible guest memory), and otherwise registers and installs an
//!     `IRestrictedErrorInfo` whose `GetErrorDetails` exposes `description`,
//!     `error`, `restrictedDescription`, and `capabilitySid`.
//!
//! # Scope and limitations
//! - Pure guest-local operations; no host policy, SCM/RPCSS brokering, COM+
//!   catalog, Application Verifier, or external process side effects.
//! - When `NdrOleDllGetClassObject` initializes a blank `CStdPSFactoryBuffer`
//!   (`lpVtbl == NULL`), it delegates to `rpcrt4::NdrDllGetClassObject`, whose
//!   `CStdPSFactoryBuffer` installer currently requires a guest `pIIDLookupRtn`
//!   callback for non-empty `ProxyFileInfo` entries (binary `-1` and linear
//!   `NULL` tables are supported for pre-initialized / custom factories).
//! - The remaining 52 Wine 12 `combase.dll` stub exceptions are withheld
//!   (retail inert no-ops, retail `CO_E_NOT_SUPPORTED` stubs, RPCSS/SCM RPCs,
//!   COM+ `CObjectContext`/`comsvcs.dll`, Application Verifier, external hook
//!   DLLs, private `combase`↔`ole32`/`rpcrt4` internal layouts, or cross-module
//!   state requiring shared-file wiring).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    error, interface, lei_vtbl, rei_vtbl, NdrpFindInterface, RestrictedErrorData,
    RestrictedErrorObj, SetRestrictedErrorInfo, RO_ERROR_FLAGS,
    RO_ERROR_REPORTING_SUPPRESSSETERRORINFO,
};
use crate::com::{com_call_release, Guid};
use crate::misc::oleaut32::marshal::check;
use crate::misc::rpcrt4;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_SID: u32 = 1337;
const RPC_X_BAD_STUB_DATA: u32 = 1783; // 0x6f7
const RPC_X_WRONG_STUB_VERSION: u32 = 1829; // 0x725

const NDR_MAX_STUB_VERSION: u32 = 0x000a_000c;
const RPC_MESSAGE_SIZE: usize = 80;
const RPC_MESSAGE_BUFFER_OFFSET: usize = 16;
const RPC_MESSAGE_BUFFER_LENGTH_OFFSET: usize = 24;
const STUB_MESSAGE_MIN_SIZE: usize = 320;
const STUB_MESSAGE_DEST_CTX_OFFSET: usize = 0xc4;
const STUB_MESSAGE_PV_DEST_CTX_OFFSET: usize = 0xc8;
const STUB_MESSAGE_CHANNEL_OFFSET: usize = 0xe0;
const STUB_DESC_MIN_SIZE: usize = 0x50;
const STUB_DESC_VERSION_OFFSET: usize = 0x4c;
const IRPC_CHANNEL_GET_DEST_CTX_SLOT: usize = 6;

const MAX_ORIGINATE_MESSAGE_CHARS: usize = 512;
const SID_HEADER_SIZE: usize = 8;
const SID_MAX_SUB_AUTHORITIES: usize = 15;
const MAX_STRING_SID_CHARS: usize = 256;

/// Retail `combase.dll` `#529` (RVA `0x0ea6f0..0x0ea9ec`), `rpcproxy.h`:
/// `HRESULT NdrOleDllGetClassObject(REFCLSID rclsid, REFIID riid, void **ppv,
///  const ProxyFileInfo **pProxyFileList, const CLSID *pclsid,
///  CStdPSFactoryBuffer *pPSFactoryBuffer)`.
pub unsafe extern "win64" fn NdrOleDllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    p_proxy_file_list: *const *const u8,
    pclsid: *const Guid,
    p_ps_factory_buffer: *mut c_void,
) -> HRESULT {
    if check(ppv.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if check(rclsid.cast(), 16, false).is_err()
        || check(riid.cast(), 16, false).is_err()
        || check(p_proxy_file_list.cast(), 8, false).is_err()
        || check(p_ps_factory_buffer.cast(), 8, false).is_err()
        || (!pclsid.is_null() && check(pclsid.cast(), 16, false).is_err())
    {
        return E_INVALIDARG;
    }

    let existing_vtbl = p_ps_factory_buffer.cast::<usize>().read_unaligned();
    if existing_vtbl == 0 {
        return rpcrt4::NdrDllGetClassObject(
            rclsid.cast(),
            riid.cast(),
            ppv.cast(),
            p_proxy_file_list,
            pclsid.cast(),
            p_ps_factory_buffer.cast(),
        );
    }

    let matched = (!pclsid.is_null() && rclsid.read_unaligned() == pclsid.read_unaligned())
        || NdrpFindInterface(p_proxy_file_list, rclsid, null_mut(), null_mut()) != FALSE;
    if !matched {
        ppv.write_unaligned(null_mut());
        return CLASS_E_CLASSNOTAVAILABLE;
    }

    let qi = match interface::method(p_ps_factory_buffer, 0) {
        Ok(target) => target,
        Err(_) => return E_INVALIDARG,
    };
    let hr = crate::call_guest8(
        qi,
        p_ps_factory_buffer as u64,
        riid as u64,
        ppv as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if check(ppv.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    if hr < 0 {
        ppv.write_unaligned(null_mut());
    }
    hr
}

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    let Some(a_end) = a.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b.checked_add(b_len) else {
        return true;
    };
    a < b_end && b < a_end
}

unsafe fn raise_ext_stub_exception(code: u32) {
    crate::unwind::raise_export_exception(
        NdrExtStubInitialize as *const () as usize,
        "combase.dll",
        "NdrExtStubInitialize",
        code,
        &[],
    );
}

/// Retail `combase.dll` `#528` (RVA `0x1139a0..0x113a12`), `rpcproxy.h`:
/// `void NdrExtStubInitialize(PRPC_MESSAGE pRpcMsg, PMIDL_STUB_MESSAGE pStubMsg,
///  PMIDL_STUB_DESC pStubDescriptor, IRpcChannelBuffer *pRpcChannelBuffer)`.
pub unsafe extern "win64" fn NdrExtStubInitialize(
    p_rpc_msg: *mut u8,
    p_stub_msg: *mut u8,
    p_stub_descriptor: *const u8,
    p_rpc_channel_buffer: *mut c_void,
) {
    if check(p_stub_msg, STUB_MESSAGE_MIN_SIZE, true).is_err()
        || check(p_rpc_msg, RPC_MESSAGE_SIZE, false).is_err()
        || check(p_stub_descriptor, STUB_DESC_MIN_SIZE, false).is_err()
        || ranges_overlap(
            p_stub_msg as usize,
            STUB_MESSAGE_MIN_SIZE,
            p_stub_descriptor as usize,
            STUB_DESC_MIN_SIZE,
        )
        || ranges_overlap(
            p_stub_msg as usize,
            STUB_MESSAGE_MIN_SIZE,
            p_rpc_msg as usize,
            RPC_MESSAGE_SIZE,
        )
    {
        raise_ext_stub_exception(RPC_X_BAD_STUB_DATA);
        return;
    }

    let buf_start = p_rpc_msg
        .add(RPC_MESSAGE_BUFFER_OFFSET)
        .cast::<usize>()
        .read_unaligned();
    let buf_len = p_rpc_msg
        .add(RPC_MESSAGE_BUFFER_LENGTH_OFFSET)
        .cast::<u32>()
        .read_unaligned() as usize;
    if buf_start.checked_add(buf_len).is_none()
        || ranges_overlap(p_stub_msg as usize, STUB_MESSAGE_MIN_SIZE, buf_start, buf_len)
        || (buf_len > 0 && check(buf_start as *const u8, buf_len, false).is_err())
    {
        raise_ext_stub_exception(RPC_X_BAD_STUB_DATA);
        return;
    }

    let _ = rpcrt4::NdrServerInitialize(
        p_rpc_msg as usize,
        p_stub_msg as usize,
        p_stub_descriptor as usize,
    );
    p_stub_msg
        .add(STUB_MESSAGE_CHANNEL_OFFSET)
        .cast::<usize>()
        .write_unaligned(p_rpc_channel_buffer as usize);

    let version = p_stub_descriptor
        .add(STUB_DESC_VERSION_OFFSET)
        .cast::<u32>()
        .read_unaligned();
    if version > NDR_MAX_STUB_VERSION {
        raise_ext_stub_exception(RPC_X_WRONG_STUB_VERSION);
        return;
    }

    let get_dest_ctx = match interface::method(p_rpc_channel_buffer, IRPC_CHANNEL_GET_DEST_CTX_SLOT)
    {
        Ok(target) => target,
        Err(_) => {
            raise_ext_stub_exception(RPC_X_BAD_STUB_DATA);
            return;
        }
    };
    let _ = crate::call_guest8(
        get_dest_ctx,
        p_rpc_channel_buffer as u64,
        p_stub_msg.add(STUB_MESSAGE_DEST_CTX_OFFSET) as u64,
        p_stub_msg.add(STUB_MESSAGE_PV_DEST_CTX_OFFSET) as u64,
        0,
        0,
        0,
        0,
        0,
    );
}

unsafe fn read_bounded_wide(message: LPCWSTR, cch_max: u32) -> Result<Vec<u16>, ()> {
    if message.is_null() {
        return Ok(Vec::new());
    }
    if check(message.cast(), 2, false).is_err() {
        return Err(());
    }
    if message.read_unaligned() == 0 {
        return Ok(Vec::new());
    }
    let limit = if cch_max == 0 {
        MAX_ORIGINATE_MESSAGE_CHARS
    } else {
        (cch_max as usize).min(MAX_ORIGINATE_MESSAGE_CHARS)
    };
    let mut units = Vec::new();
    for i in 0..limit {
        let ptr = message.add(i);
        if check(ptr.cast(), 2, false).is_err() {
            return Err(());
        }
        let ch = ptr.read_unaligned();
        if ch == 0 {
            break;
        }
        units.push(ch);
    }
    Ok(units)
}

unsafe fn convert_guest_sid_to_units(capability_sid: *const c_void) -> Result<Vec<u16>, bool> {
    let sid = capability_sid.cast::<u8>();
    if check(sid, SID_HEADER_SIZE, false).is_err() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_SID);
        return Err(false);
    }
    let revision = sid.read_unaligned();
    let sub_count = sid.add(1).read_unaligned() as usize;
    if revision != 1 || sub_count > SID_MAX_SUB_AUTHORITIES {
        crate::kernel32::process::SetLastError(ERROR_INVALID_SID);
        return Err(true);
    }
    let total_len = SID_HEADER_SIZE + sub_count * 4;
    if check(sid, total_len, false).is_err() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_SID);
        return Err(false);
    }
    let mut wide_sid: LPWSTR = null_mut();
    if crate::advapi32::ConvertSidToStringSidW(sid, &mut wide_sid) == FALSE || wide_sid.is_null() {
        return Err(true);
    }
    let mut units = Vec::new();
    for i in 0..MAX_STRING_SID_CHARS {
        let ch = wide_sid.add(i).read_unaligned();
        if ch == 0 {
            break;
        }
        units.push(ch);
    }
    crate::heap::free(wide_sid.cast());
    Ok(units)
}

/// Retail `combase.dll` `#557` (RVA `0x1e6cc0..0x1e6cf3` -> `0x018604` ->
/// `0x084ec4`):
/// `BOOL RoReportCapabilityCheckFailure(HRESULT error, UINT cchMax,
///  PCWSTR message, PSID capabilitySid)`.
pub unsafe extern "win64" fn RoReportCapabilityCheckFailure(
    error: HRESULT,
    cch_max: u32,
    message: LPCWSTR,
    capability_sid: *const c_void,
) -> BOOL {
    if capability_sid.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if error >= 0 {
        return FALSE;
    }
    let Ok(message_units) = read_bounded_wide(message, cch_max) else {
        return FALSE;
    };
    let flags = RO_ERROR_FLAGS.load(Ordering::Acquire);
    if (flags & RO_ERROR_REPORTING_SUPPRESSSETERRORINFO) != 0 {
        return TRUE;
    }
    let sid_units = match convert_guest_sid_to_units(capability_sid) {
        Ok(units) => units,
        Err(still_true) => return if still_true { TRUE } else { FALSE },
    };
    let desc = if message_units.is_empty() {
        crate::strings::to_wide(&format!("Error 0x{:08X}", error as u32))
    } else {
        message_units.clone()
    };
    let obj = Box::into_raw(Box::new(RestrictedErrorObj {
        vtbl_rei: rei_vtbl(),
        vtbl_lei: lei_vtbl(),
        refs: AtomicU32::new(1),
        trace: error::Trace::new(),
        data: RestrictedErrorData {
            error,
            description: desc,
            restricted_description: message_units,
            capability_sid: sid_units,
            reference: error::reference(),
            frames: OnceLock::new(),
            lang_exception: null_mut(),
        },
    }));
    if !error::register(obj) {
        drop(Box::from_raw(obj));
        return FALSE;
    }
    let info = obj as *mut c_void;
    let hr = SetRestrictedErrorInfo(info);
    com_call_release(info);
    if hr < 0 {
        return FALSE;
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_slot_raw, com_release, guid, qi_helper, register_vtable, ComObj,
        IID_IUnknown,
    };
    use crate::misc::oleaut32;
    use super::super::{
        GetRestrictedErrorInfo, RoClearError, RoResolveRestrictedErrorInfoReference,
        RoSetErrorReportingFlags, RO_ERROR_REPORTING_USESETERRORINFO,
    };
    use std::cell::Cell;
    use std::ptr::null;

    const IID_IPS_FACTORY_BUFFER: Guid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a");
    const CLSID_EXPLICIT: Guid = guid("10203040-5060-7080-90a0-b0c0d0e0f001");
    const IID_LINEAR: Guid = guid("bbbb0000-0000-0000-0000-000000000042");
    const IID_MISSING: Guid = guid("ffffffff-ffff-ffff-ffff-ffffffffffff");
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

    #[repr(C)]
    struct TestProxyHeader {
        stubless_info: *const c_void,
        piid: *const Guid,
    }

    #[repr(C)]
    struct TestStubHeader {
        piid: *const Guid,
    }

    #[repr(C)]
    struct TestProxyFileInfo {
        proxy_vtbl_list: *const *const u8,
        stub_vtbl_list: *const *const u8,
        names_array: *const c_void,
        delegated_iids: *const c_void,
        iid_lookup_rtn: usize,
        table_size: u16,
        table_version: u16,
        async_iid_lookup: *const c_void,
        filler2: usize,
        filler3: usize,
        filler4: usize,
    }

    unsafe extern "win64" fn custom_factory_qi(
        this: *mut ComObj<Cell<u32>>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let count = ComObj::inner(this);
        count.set(count.get() + 1);
        qi_helper(this, iid, out, &[IID_IPS_FACTORY_BUFFER])
    }

    #[test]
    fn ndr_ole_dll_get_class_object_handles_blank_and_custom_factories() {
        unsafe {
            let empty_list: [*const u8; 1] = [null()];
            let mut blank_factory = [0usize; 3];
            let mut out: *mut c_void = 0x1234 as *mut c_void;

            // Parameter validation.
            assert_eq!(
                NdrOleDllGetClassObject(
                    &CLSID_EXPLICIT,
                    &IID_IPS_FACTORY_BUFFER,
                    null_mut(),
                    empty_list.as_ptr(),
                    &CLSID_EXPLICIT,
                    blank_factory.as_mut_ptr().cast(),
                ),
                E_POINTER
            );
            assert_eq!(
                NdrOleDllGetClassObject(
                    null(),
                    &IID_IPS_FACTORY_BUFFER,
                    &mut out,
                    empty_list.as_ptr(),
                    &CLSID_EXPLICIT,
                    blank_factory.as_mut_ptr().cast(),
                ),
                E_INVALIDARG
            );
            assert!(out.is_null());

            // Blank CStdPSFactoryBuffer (lpVtbl == NULL) delegates to rpcrt4::NdrDllGetClassObject.
            assert_eq!(
                NdrOleDllGetClassObject(
                    &CLSID_EXPLICIT,
                    &IID_IPS_FACTORY_BUFFER,
                    &mut out,
                    empty_list.as_ptr(),
                    &CLSID_EXPLICIT,
                    blank_factory.as_mut_ptr().cast(),
                ),
                S_OK
            );
            assert_eq!(out, blank_factory.as_mut_ptr().cast());
            assert_ne!(blank_factory[0], 0);
            assert_eq!(rpcrt4::NdrDllCanUnloadNow(blank_factory.as_ptr().cast()), S_FALSE);

            // Second call on now-initialized default factory increments RefCount.
            let mut out2: *mut c_void = null_mut();
            assert_eq!(
                NdrOleDllGetClassObject(
                    &CLSID_EXPLICIT,
                    &IID_IUnknown,
                    &mut out2,
                    empty_list.as_ptr(),
                    &CLSID_EXPLICIT,
                    blank_factory.as_mut_ptr().cast(),
                ),
                S_OK
            );
            assert_eq!(out2, blank_factory.as_mut_ptr().cast());

            // Miss returns CLASS_E_CLASSNOTAVAILABLE and zeroes *ppv.
            let mut miss_out: *mut c_void = 0xdead as *mut c_void;
            assert_eq!(
                NdrOleDllGetClassObject(
                    &IID_MISSING,
                    &IID_IPS_FACTORY_BUFFER,
                    &mut miss_out,
                    empty_list.as_ptr(),
                    &CLSID_EXPLICIT,
                    blank_factory.as_mut_ptr().cast(),
                ),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(miss_out.is_null());

            // Release both references back to zero so NdrDllCanUnloadNow reports S_OK.
            assert_eq!(com_call_release(out), 1);
            assert_eq!(com_call_release(out2), 0);
            assert_eq!(rpcrt4::NdrDllCanUnloadNow(blank_factory.as_ptr().cast()), S_OK);

            // Pre-initialized custom IPSFactoryBuffer with binary search (-1) and linear (NULL).
            let vtbl = register_vtable([
                custom_factory_qi as *const () as usize,
                com_add_ref::<Cell<u32>> as *const () as usize,
                com_release::<Cell<u32>> as *const () as usize,
            ]);
            let custom = ComObj::new(vtbl.as_ptr(), Cell::new(0));

            let mut sorted_iids = [Guid::ZERO; 10];
            for (i, slot) in sorted_iids.iter_mut().enumerate() {
                let mut bytes = [0u8; 16];
                bytes[0] = (i as u8) * 10 + 1;
                bytes[15] = 0x55;
                *slot = Guid::from_bytes(bytes);
            }
            let proxy_hdrs: [TestProxyHeader; 10] = std::array::from_fn(|i| TestProxyHeader {
                stubless_info: null(),
                piid: &sorted_iids[i],
            });
            let proxy_ptrs: [*const u8; 11] = std::array::from_fn(|i| {
                if i < 10 {
                    (&proxy_hdrs[i] as *const TestProxyHeader).cast()
                } else {
                    null()
                }
            });
            let pfi_binary = TestProxyFileInfo {
                proxy_vtbl_list: proxy_ptrs.as_ptr(),
                stub_vtbl_list: null(),
                names_array: null(),
                delegated_iids: null(),
                iid_lookup_rtn: usize::MAX,
                table_size: 10,
                table_version: 2,
                async_iid_lookup: null(),
                filler2: 0,
                filler3: 0,
                filler4: 0,
            };

            let stub_hdr_lin = TestStubHeader { piid: &IID_LINEAR };
            let proxy_hdr_lin = TestProxyHeader {
                stubless_info: null(),
                piid: &IID_LINEAR,
            };
            let lin_proxies: [*const u8; 2] = [(&proxy_hdr_lin as *const TestProxyHeader).cast(), null()];
            let lin_stubs: [*const u8; 2] = [(&stub_hdr_lin as *const TestStubHeader).cast(), null()];
            let pfi_linear = TestProxyFileInfo {
                proxy_vtbl_list: lin_proxies.as_ptr(),
                stub_vtbl_list: lin_stubs.as_ptr(),
                names_array: null(),
                delegated_iids: null(),
                iid_lookup_rtn: 0,
                table_size: 1,
                table_version: 1,
                async_iid_lookup: null(),
                filler2: 0,
                filler3: 0,
                filler4: 0,
            };
            let list: [*const u8; 3] = [
                (&pfi_binary as *const TestProxyFileInfo).cast(),
                (&pfi_linear as *const TestProxyFileInfo).cast(),
                null(),
            ];

            // Odd-aligned rclsid, riid, and ppv with guard bytes.
            let mut raw_clsid = [0xAAu8; 18];
            let mut raw_iid = [0xBBu8; 18];
            let mut raw_ppv = [0xCCu8; 10];
            raw_clsid.as_mut_ptr().add(1).cast::<Guid>().write_unaligned(sorted_iids[7]);
            raw_iid
                .as_mut_ptr()
                .add(1)
                .cast::<Guid>()
                .write_unaligned(IID_IPS_FACTORY_BUFFER);
            assert_eq!(
                NdrOleDllGetClassObject(
                    raw_clsid.as_ptr().add(1).cast(),
                    raw_iid.as_ptr().add(1).cast(),
                    raw_ppv.as_mut_ptr().add(1).cast(),
                    list.as_ptr(),
                    null(),
                    custom.cast(),
                ),
                S_OK
            );
            assert_eq!(raw_ppv[0], 0xCC);
            assert_eq!(raw_ppv[9], 0xCC);
            let got = raw_ppv.as_ptr().add(1).cast::<*mut c_void>().read_unaligned();
            assert_eq!(got, custom.cast());
            assert_eq!(ComObj::inner(custom).get(), 1);
            assert_eq!(com_call_release(got), 1);

            // Linear scan hit + E_NOINTERFACE propagation clears *ppv.
            let mut lin_out: *mut c_void = null_mut();
            assert_eq!(
                NdrOleDllGetClassObject(
                    &IID_LINEAR,
                    &IID_IUnknown,
                    &mut lin_out,
                    list.as_ptr(),
                    null(),
                    custom.cast(),
                ),
                S_OK
            );
            assert_eq!(lin_out, custom.cast());
            assert_eq!(com_call_release(lin_out), 1);

            let mut bad_iface_out: *mut c_void = 0xbeef as *mut c_void;
            assert_eq!(
                NdrOleDllGetClassObject(
                    &IID_LINEAR,
                    &IID_MISSING,
                    &mut bad_iface_out,
                    list.as_ptr(),
                    null(),
                    custom.cast(),
                ),
                E_NOINTERFACE
            );
            assert!(bad_iface_out.is_null());

            // Forged non-executable vtable slot 0 is rejected without dispatch.
            let rw_data = [0xC3u8; 16];
            let bad_vtbl = [rw_data.as_ptr() as usize; 3];
            let mut forged = [bad_vtbl.as_ptr() as usize, 1, 0];
            assert_eq!(
                NdrOleDllGetClassObject(
                    &IID_LINEAR,
                    &IID_IUnknown,
                    &mut bad_iface_out,
                    list.as_ptr(),
                    null(),
                    forged.as_mut_ptr().cast(),
                ),
                E_INVALIDARG
            );
            assert!(bad_iface_out.is_null());

            assert_eq!(com_release(custom), 0);
        }
    }

    struct ChannelState {
        calls: Cell<u32>,
        dest_ctx: u32,
        dest_data: usize,
    }

    unsafe extern "win64" fn channel_qi(
        this: *mut ComObj<ChannelState>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn channel_stub_noop(_this: *mut ComObj<ChannelState>) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn channel_get_dest_ctx(
        this: *mut ComObj<ChannelState>,
        pdw_dest_context: *mut u32,
        ppv_dest_context: *mut usize,
    ) -> HRESULT {
        let state = ComObj::inner(this);
        state.calls.set(state.calls.get() + 1);
        pdw_dest_context.write_unaligned(state.dest_ctx);
        ppv_dest_context.write_unaligned(state.dest_data);
        S_OK
    }

    #[test]
    fn ndr_ext_stub_initialize_populates_fields_and_enforces_version_limit() {
        unsafe {
            let vtbl = register_vtable([
                channel_qi as *const () as usize,
                com_add_ref::<ChannelState> as *const () as usize,
                com_release::<ChannelState> as *const () as usize,
                channel_stub_noop as *const () as usize,
                channel_stub_noop as *const () as usize,
                channel_stub_noop as *const () as usize,
                channel_get_dest_ctx as *const () as usize,
                channel_stub_noop as *const () as usize,
            ]);
            let channel = ComObj::new(
                vtbl.as_ptr(),
                ChannelState {
                    calls: Cell::new(0),
                    dest_ctx: 3, // MSHCTX_INPROC
                    dest_data: 0x1234_5678,
                },
            );

            let wire_payload = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
            let mut raw_msg = [0x5Au8; RPC_MESSAGE_SIZE + 2];
            let mut raw_stub = [0xA5u8; STUB_MESSAGE_MIN_SIZE + 2];
            let mut raw_desc = [0x3Cu8; STUB_DESC_MIN_SIZE + 2];

            let msg = raw_msg.as_mut_ptr().add(1);
            let stub = raw_stub.as_mut_ptr().add(1);
            let desc = raw_desc.as_mut_ptr().add(1);
            std::ptr::write_bytes(msg, 0, RPC_MESSAGE_SIZE);
            std::ptr::write_bytes(desc, 0, STUB_DESC_MIN_SIZE);

            msg.add(RPC_MESSAGE_BUFFER_OFFSET)
                .cast::<usize>()
                .write_unaligned(wire_payload.as_ptr() as usize);
            msg.add(RPC_MESSAGE_BUFFER_LENGTH_OFFSET)
                .cast::<u32>()
                .write_unaligned(wire_payload.len() as u32);
            desc.add(STUB_DESC_VERSION_OFFSET)
                .cast::<u32>()
                .write_unaligned(NDR_MAX_STUB_VERSION);

            // Odd-aligned valid initialization at exact max version 0x000a000c.
            NdrExtStubInitialize(msg, stub, desc, channel.cast());

            assert_eq!(raw_msg[0], 0x5A);
            assert_eq!(raw_msg[RPC_MESSAGE_SIZE + 1], 0x5A);
            assert_eq!(raw_stub[0], 0xA5);
            assert_eq!(raw_stub[STUB_MESSAGE_MIN_SIZE + 1], 0xA5);
            assert_eq!(raw_desc[0], 0x3C);
            assert_eq!(raw_desc[STUB_DESC_MIN_SIZE + 1], 0x3C);

            assert_eq!(stub.cast::<usize>().read_unaligned(), msg as usize);
            assert_eq!(
                stub.add(8).cast::<usize>().read_unaligned(),
                wire_payload.as_ptr() as usize
            );
            assert_eq!(
                stub.add(24).cast::<usize>().read_unaligned(),
                wire_payload.as_ptr() as usize + wire_payload.len()
            );
            assert_eq!(
                stub.add(STUB_MESSAGE_CHANNEL_OFFSET)
                    .cast::<usize>()
                    .read_unaligned(),
                channel as usize
            );
            assert_eq!(
                stub.add(STUB_MESSAGE_DEST_CTX_OFFSET)
                    .cast::<u32>()
                    .read_unaligned(),
                3
            );
            assert_eq!(
                stub.add(STUB_MESSAGE_PV_DEST_CTX_OFFSET)
                    .cast::<usize>()
                    .read_unaligned(),
                0x1234_5678
            );
            assert_eq!(ComObj::inner(channel).calls.get(), 1);

            // Version > 0x000a000c raises RPC_X_WRONG_STUB_VERSION before GetDestCtx.
            desc.add(STUB_DESC_VERSION_OFFSET)
                .cast::<u32>()
                .write_unaligned(NDR_MAX_STUB_VERSION + 1);
            NdrExtStubInitialize(msg, stub, desc, channel.cast());
            assert_eq!(ComObj::inner(channel).calls.get(), 1);
            assert_eq!(
                stub.add(STUB_MESSAGE_CHANNEL_OFFSET)
                    .cast::<usize>()
                    .read_unaligned(),
                channel as usize
            );
            assert_eq!(
                stub.add(STUB_MESSAGE_DEST_CTX_OFFSET)
                    .cast::<u32>()
                    .read_unaligned(),
                2 // reset to MSHCTX_DIFFERENTMACHINE by NdrServerInitialize; GetDestCtx skipped
            );

            // Forged non-executable channel slot 6 does not dispatch.
            desc.add(STUB_DESC_VERSION_OFFSET)
                .cast::<u32>()
                .write_unaligned(0x50002);
            let rw_data = [0xC3u8; 16];
            let bad_vtbl = [rw_data.as_ptr() as usize; 8];
            let mut forged_channel = [bad_vtbl.as_ptr() as usize];
            NdrExtStubInitialize(msg, stub, desc, forged_channel.as_mut_ptr().cast());
            assert_eq!(
                stub.add(STUB_MESSAGE_DEST_CTX_OFFSET)
                    .cast::<u32>()
                    .read_unaligned(),
                2
            );

            assert_eq!(com_release(channel), 0);
        }
    }

    #[test]
    fn ro_report_capability_check_failure_populates_capability_sid_and_validates_inputs() {
        std::thread::spawn(|| unsafe {
            RoClearError();
            assert_eq!(RoSetErrorReportingFlags(RO_ERROR_REPORTING_USESETERRORINFO), S_OK);

            // Build S-1-15-3-1024-42 in an odd-aligned guest buffer with guard bytes.
            let mut raw_sid = [0xDDu8; 2 + 8 + 3 * 4];
            let sid = raw_sid.as_mut_ptr().add(1);
            sid.write_unaligned(1); // Revision = 1
            sid.add(1).write_unaligned(3); // SubAuthorityCount = 3
            sid.add(2).write_bytes(0, 5);
            sid.add(7).write_unaligned(15); // SECURITY_APP_PACKAGE_AUTHORITY (15)
            sid.add(8).cast::<u32>().write_unaligned(3);
            sid.add(12).cast::<u32>().write_unaligned(1024);
            sid.add(16).cast::<u32>().write_unaligned(42);

            // NULL capabilitySid -> FALSE + ERROR_INVALID_PARAMETER.
            crate::kernel32::process::SetLastError(0);
            let msg = crate::strings::to_wide_z("Capability missing");
            assert_eq!(
                RoReportCapabilityCheckFailure(E_ACCESSDENIED, 18, msg.as_ptr(), null()),
                FALSE
            );
            assert_eq!(
                crate::kernel32::process::GetLastError(),
                ERROR_INVALID_PARAMETER
            );
            let mut none_rei: *mut c_void = null_mut();
            assert_eq!(GetRestrictedErrorInfo(&mut none_rei), S_FALSE);

            // S_OK / S_FALSE -> FALSE without installing error info.
            assert_eq!(
                RoReportCapabilityCheckFailure(S_OK, 18, msg.as_ptr(), sid.cast()),
                FALSE
            );
            assert_eq!(
                RoReportCapabilityCheckFailure(S_FALSE, 18, msg.as_ptr(), sid.cast()),
                FALSE
            );
            assert_eq!(GetRestrictedErrorInfo(&mut none_rei), S_FALSE);

            // Valid failure with odd-aligned truncated UTF-16 message.
            let mut raw_msg = [0xEEu8; 2 + 20 * 2];
            for (i, &ch) in msg.iter().enumerate() {
                raw_msg
                    .as_mut_ptr()
                    .add(1 + i * 2)
                    .cast::<u16>()
                    .write_unaligned(ch);
            }
            assert_eq!(
                RoReportCapabilityCheckFailure(
                    E_ACCESSDENIED,
                    10,
                    raw_msg.as_ptr().add(1).cast(),
                    sid.cast(),
                ),
                TRUE
            );
            assert_eq!(raw_sid[0], 0xDD);
            assert_eq!(raw_sid[raw_sid.len() - 1], 0xDD);
            assert_eq!(raw_msg[0], 0xEE);

            let mut rei: *mut c_void = null_mut();
            assert_eq!(GetRestrictedErrorInfo(&mut rei), S_OK);
            assert!(!rei.is_null());

            let mut desc: *mut u16 = null_mut();
            let mut hr_out: HRESULT = 0;
            let mut rdesc: *mut u16 = null_mut();
            let mut cap_sid: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    rei,
                    3,
                    &[
                        (&mut desc as *mut *mut u16) as u64,
                        (&mut hr_out as *mut HRESULT) as u64,
                        (&mut rdesc as *mut *mut u16) as u64,
                        (&mut cap_sid as *mut *mut u16) as u64,
                    ],
                ),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(hr_out, E_ACCESSDENIED);
            assert_eq!(crate::strings::from_wide(desc), "Capability");
            assert_eq!(crate::strings::from_wide(rdesc), "Capability");
            assert_eq!(crate::strings::from_wide(cap_sid), "S-1-15-3-1024-42");

            // Reference round-trip via RoResolveRestrictedErrorInfoReference.
            let mut ref_str: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot_raw(rei, 4, &[(&mut ref_str as *mut *mut u16) as u64]),
                Some(S_OK as u32 as u64)
            );
            assert!(!ref_str.is_null());
            let mut resolved: *mut c_void = null_mut();
            assert_eq!(RoResolveRestrictedErrorInfoReference(ref_str, &mut resolved), S_OK);
            assert_eq!(resolved, rei);

            oleaut32::SysFreeString(desc);
            oleaut32::SysFreeString(rdesc);
            oleaut32::SysFreeString(cap_sid);
            oleaut32::SysFreeString(ref_str);
            assert_eq!(com_call_release(resolved), 1);
            assert_eq!(com_call_release(rei), 0);

            // NULL message falls back to formatted HRESULT while preserving capabilitySid.
            assert_eq!(
                RoReportCapabilityCheckFailure(E_ACCESSDENIED, 0, null(), sid.cast()),
                TRUE
            );
            let mut rei2: *mut c_void = null_mut();
            assert_eq!(GetRestrictedErrorInfo(&mut rei2), S_OK);
            let mut d2: *mut u16 = null_mut();
            let mut hr2: HRESULT = 0;
            let mut rd2: *mut u16 = null_mut();
            let mut sid2: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    rei2,
                    3,
                    &[
                        (&mut d2 as *mut *mut u16) as u64,
                        (&mut hr2 as *mut HRESULT) as u64,
                        (&mut rd2 as *mut *mut u16) as u64,
                        (&mut sid2 as *mut *mut u16) as u64,
                    ],
                ),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(hr2, E_ACCESSDENIED);
            assert_eq!(crate::strings::from_wide(d2), "Error 0x80070005");
            assert!(rd2.is_null());
            assert_eq!(crate::strings::from_wide(sid2), "S-1-15-3-1024-42");
            oleaut32::SysFreeString(d2);
            oleaut32::SysFreeString(sid2);
            assert_eq!(com_call_release(rei2), 0);

            // Malformed SID leaves thread error info untouched and sets ERROR_INVALID_SID.
            let bad_sid = [2u8, 0, 0, 0, 0, 0, 0, 15];
            crate::kernel32::process::SetLastError(0);
            assert_eq!(
                RoReportCapabilityCheckFailure(E_ACCESSDENIED, 0, msg.as_ptr(), bad_sid.as_ptr().cast()),
                TRUE
            );
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_INVALID_SID);
            assert_eq!(GetRestrictedErrorInfo(&mut none_rei), S_FALSE);

            // RO_ERROR_REPORTING_SUPPRESSSETERRORINFO skips setting thread error info.
            assert_eq!(
                RoSetErrorReportingFlags(RO_ERROR_REPORTING_SUPPRESSSETERRORINFO),
                S_OK
            );
            assert_eq!(
                RoReportCapabilityCheckFailure(E_ACCESSDENIED, 0, msg.as_ptr(), sid.cast()),
                TRUE
            );
            assert_eq!(GetRestrictedErrorInfo(&mut none_rei), S_FALSE);
            assert_eq!(RoSetErrorReportingFlags(RO_ERROR_REPORTING_USESETERRORINFO), S_OK);
        })
        .join()
        .unwrap();
    }
}
