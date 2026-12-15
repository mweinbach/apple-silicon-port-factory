//! Restricted `combase!InternalSTAInvoke` (`DDEInvokeInApartment`) for
//! Classic STA apartments.
//!
//! # Retail PE + PDB evidence
//! Verified statically against retail x64 `combase.dll` builds, matching
//! `combase.pdb`, and three live delay-load callers in retail `ole32.dll`
//! (`0x6b238`, `0x6b773`, `0x71993`):
//! - Win10 `10240` (ord `417`, RVA `0x152ea0`) -> tail-jumps to `0x1641c4`.
//! - Win11 `22621` (ord `517`, RVA `0x1b1fe0`) -> tail-jumps to `0x1d5f4c`
//!   (`?DDEInvokeInApartment@@YAJPEAUtagRPCOLEMESSAGE@@KPEAUIRpcStubBuffer@@PEAVIInternalChannelBuffer@@PEAK@Z`).
//! - Win11 `26100` (ord `518`, RVA `0x192270`) -> tail-jumps to `0x1a9910`.
//! - All three export thunks move `[rsp+0x38]` (`pdwFault`) into `[rsp+0x28]`
//!   (discarding `_pIPIDEntry` and `_pv`) and tail-jump to
//!   `DDEInvokeInApartment(pMsg, CallCat, pStub, pChnl, pdwFault)`.
//! - `DDEInvokeInApartment` zeroes `*pdwFault`, reads the interface GUID from
//!   `*(GUID*)((u8*)pMsg->reserved2[1] + 4)` and `wMethod = (u16)pMsg->iMethod & 0x7fff`,
//!   calls `ClassicSTAThreadHandleIncomingCall(&iid, wMethod, CallCat, NULL)`,
//!   and then either pushes `{ CallCat, pPrev }` onto `pTopSCS` and invokes
//!   `pStub->Invoke(pMsg, pChnl)` (slot 5, `+0x28`) on `S_OK`, or calls
//!   `MakeClassicRetryResponseMessage(pMsg, &iid, pChnl, hr)` on retry HRESULTs
//!   (`0x80010001 | 0x8001010a | 0x8001ffff | 0x8001fffd`).
//!
//! # Explicit scope and documented limits
//! - **Classic STA only**: requires explicit per-thread Classic STA
//!   initialization (`com_refs > 0`, `OLETLS_APARTMENTTHREADED` / `0x80`,
//!   `ApartmentId::Sta(_)`). Uninitialized/closing threads fail with
//!   `CO_E_NOTINITIALIZED`; MTA threads fail with `RPC_E_WRONG_THREAD`.
//! - **Nonthrowing `IRpcStubBuffer` only (no fake SEH)**: `win32-rt` has no
//!   guest-SEH `__try/__except` catch boundary around `call_guest8` (`catch_code_if`
//!   lives in `x86-runtime`, which `win32-rt` cannot depend on). `*pdwFault` is
//!   zeroed on entry and remains `0` on normal return; stub hardware/SEH faults
//!   are not caught into `RPC_E_SERVERFAULT` (`0x80010105`).
//! - **Guest-supplied private `IInternalChannelBuffer` only for retry**:
//!   `MakeClassicRetryResponseMessage` invokes `GetDestCtx` (slot 6, `+0x30`)
//!   and undocumented `GetBuffer2` (slot 20, `+0xa0`). Built-in `win32-rt`
//!   channels (e.g. `CCtxChnl`) do not implement `IInternalChannelBuffer` and
//!   are rejected on the retry path. Remote/container destination contexts
//!   (`MSHCTX_DIFFERENTMACHINE = 2`, `MSHCTX_CONTAINER = 5`) are rejected with
//!   `CO_E_NOT_SUPPORTED`.
//! - **Rust-TLS `pTopSCS` and unset `dwTIDCaller`**: `ole_tls.rs` mirrors Wine
//!   12's 320-byte `TlsData` rather than Windows's `0x248`-byte `tagSOleTlsData`.
//!   The active server call category stack lives in bounded Rust TLS and
//!   `IMessageFilter::HandleInComingCall` receives `htaskCaller = 0` and
//!   `lpInterfaceInfo = NULL` (matching retail `pv == NULL`).
//! - **Bounded state**: recursion depth is capped at `MAX_STA_INVOKE_DEPTH`
//!   (16), staged retry frames at `MAX_ACTIVE_RETRY_FRAMES` (32), and retry
//!   payload copies at `MAX_RETRY_COPY_BYTES` (16 MiB).

use super::super::interface::{InputWatch, MethodWatch, validate_function};
use super::super::malloc;
use super::super::{
    current_apartment_id, ApartmentId, CO_E_NOTINITIALIZED, CO_E_NOT_SUPPORTED, E_UNEXPECTED,
};
use super::{active_modal_loop_for_incoming, current_logical_thread_id, ModalLoopMatch, FILTER};
use crate::com::{guid, Guid};
use crate::heap::{private_output_reservation, OutputSpan, OutputWatch, ProcessView};
use crate::kernel32::memory::{inaccessible, with_heap_spans, GuestReservation};
use crate::misc::ole32;
use crate::types::{E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{self, addr_of, addr_of_mut};
use std::sync::atomic::{AtomicUsize, Ordering};

const OLETLS_APARTMENTTHREADED: u32 = 0x80;

const CALLCAT_SYNCHRONOUS: u32 = 1;
const CALLCAT_ASYNC: u32 = 2;
const CALLCAT_INPUTSYNC: u32 = 3;

const CALLTYPE_TOPLEVEL: u32 = 1;
const CALLTYPE_NESTED: u32 = 2;
const CALLTYPE_ASYNC: u32 = 3;
const CALLTYPE_TOPLEVEL_CALLPENDING: u32 = 4;
const CALLTYPE_ASYNC_CALLPENDING: u32 = 5;

const SERVERCALL_ISHANDLED: u32 = 0;
const SERVERCALL_REJECTED: u32 = 1;
const SERVERCALL_RETRYLATER: u32 = 2;

const RPC_E_CALL_REJECTED: HRESULT = 0x8001_0001u32 as i32;
const RPC_E_SERVERCALL_RETRYLATER: HRESULT = 0x8001_010au32 as i32;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010eu32 as i32;
const RPC_E_RETRY_ALT: HRESULT = 0x8001_fffdu32 as i32;
const RPC_E_UNEXPECTED: HRESULT = 0x8001_ffffu32 as i32;

const MSHCTX_DIFFERENTMACHINE: u32 = 2;
const MSHCTX_CONTAINER: u32 = 5;

// Verified against retail combase.dll (`10.0.22621.317`) `.rdata`.
const IID_IRUNDOWN: Guid = guid("00000134-0000-0000-c000-000000000046");
const IID_IREM_UNKNOWN: Guid = guid("00000131-0000-0000-c000-000000000046");
const IID_IREM_UNKNOWN2: Guid = guid("00000143-0000-0000-c000-000000000046");
const IID_IREM_UNKNOWN3: Guid = guid("e1ac57d7-2eeb-4553-b980-f80c69a9e0f7");

const RPC_SERVER_INTERFACE_IID_OFFSET: usize = 4;
const RPC_SERVER_INTERFACE_MIN_BYTES: usize = RPC_SERVER_INTERFACE_IID_OFFSET + size_of::<Guid>();

const IMESSAGE_FILTER_SLOT_HANDLE_INCOMING: usize = 3;
const IRPC_STUB_SLOT_INVOKE: usize = 5;
const IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX: usize = 6;
const IINTERNAL_CHANNEL_SLOT_GET_BUFFER2: usize = 20;
const IINTERNAL_CHANNEL_VTABLE_SLOTS: usize = IINTERNAL_CHANNEL_SLOT_GET_BUFFER2 + 1;
const IINTERNAL_CHANNEL_VTABLE_BYTES: usize = IINTERNAL_CHANNEL_VTABLE_SLOTS * size_of::<usize>();

const MAX_STA_INVOKE_DEPTH: usize = 16;
const MAX_ACTIVE_RETRY_FRAMES: usize = 32;
const MAX_RETRY_COPY_BYTES: usize = 16 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct RpcOleMessage {
    reserved1: *mut c_void,
    data_representation: u32,
    _pad0: u32,
    buffer: *mut c_void,
    cb_buffer: u32,
    i_method: u32,
    reserved2: [*mut c_void; 5],
    rpc_flags: u32,
    _pad1: u32,
}

const _: () = {
    assert!(size_of::<RpcOleMessage>() == 0x50);
    assert!(offset_of!(RpcOleMessage, buffer) == 0x10);
    assert!(offset_of!(RpcOleMessage, cb_buffer) == 0x18);
    assert!(offset_of!(RpcOleMessage, i_method) == 0x1c);
    assert!(offset_of!(RpcOleMessage, reserved2) == 0x20);
    assert!(offset_of!(RpcOleMessage, rpc_flags) == 0x48);
    assert!(size_of::<*mut c_void>() == 8);
    assert!(size_of::<*mut u32>() == 8);
    assert!(size_of::<HRESULT>() == 4);
};

#[repr(C)]
struct StagedRetryBuf {
    dest_ctx: u32,
    #[allow(dead_code)]
    _pad: u32,
    iid: Guid,
}

const _: () = {
    assert!(size_of::<StagedRetryBuf>() == 24);
    assert!(offset_of!(StagedRetryBuf, dest_ctx) == 0);
    assert!(offset_of!(StagedRetryBuf, iid) == 8);
};

static ACTIVE_RETRY_FRAMES: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static STA_INVOKE_DEPTH: Cell<usize> = const { Cell::new(0) };
    // Bounded Rust-TLS mirror of `SOleTlsData::pTopSCS` (`+0xb8`).
    static SERVER_CALL_STACK: RefCell<Vec<(u64, ApartmentId, u32)>> = const { RefCell::new(Vec::new()) };
    static NEXT_SCS_TOKEN: Cell<u64> = const { Cell::new(1) };
}

pub(super) fn uninitialize(id: ApartmentId) {
    let _ = SERVER_CALL_STACK.try_with(|stack| {
        if let Ok(mut frames) = stack.try_borrow_mut() {
            frames.retain(|(_, owner, _)| *owner != id);
        }
    });
}

struct StaInvokeDepthGuard;

impl StaInvokeDepthGuard {
    fn enter() -> Option<Self> {
        STA_INVOKE_DEPTH.with(|depth| {
            let cur = depth.get();
            if cur >= MAX_STA_INVOKE_DEPTH {
                return None;
            }
            depth.set(cur + 1);
            Some(Self)
        })
    }
}

impl Drop for StaInvokeDepthGuard {
    fn drop(&mut self) {
        let _ = STA_INVOKE_DEPTH.try_with(|depth| {
            depth.set(depth.get().saturating_sub(1));
        });
    }
}

struct ServerCallStateGuard {
    token: u64,
}

impl ServerCallStateGuard {
    fn push(apartment_id: ApartmentId, call_cat: u32) -> Self {
        let token = NEXT_SCS_TOKEN.with(|next| {
            let t = next.get();
            next.set(t.wrapping_add(1).max(1));
            t
        });
        SERVER_CALL_STACK.with(|stack| {
            stack.borrow_mut().push((token, apartment_id, call_cat));
        });
        Self { token }
    }
}

impl Drop for ServerCallStateGuard {
    fn drop(&mut self) {
        let _ = SERVER_CALL_STACK.try_with(|stack| {
            if let Ok(mut frames) = stack.try_borrow_mut() {
                if let Some(pos) = frames.iter().rposition(|(tok, _, _)| *tok == self.token) {
                    frames.remove(pos);
                }
            }
        });
    }
}

fn require_classic_sta() -> Result<ApartmentId, HRESULT> {
    if ole32::thread_state_closing() {
        return Err(CO_E_NOTINITIALIZED);
    }
    let (com_refs, _ole_refs, model, _state) = ole32::thread_snapshot();
    if com_refs == 0 {
        return Err(CO_E_NOTINITIALIZED);
    }
    if model != OLETLS_APARTMENTTHREADED {
        return Err(RPC_E_WRONG_THREAD);
    }
    match current_apartment_id() {
        Some(id @ ApartmentId::Sta(_)) => Ok(id),
        _ => Err(RPC_E_WRONG_THREAD),
    }
}

#[inline]
fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a_start.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_len) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

#[inline]
fn readable_range(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0 || addr.checked_add(len).is_none() {
        return false;
    }
    if inaccessible(addr, len, false).is_some() {
        return false;
    }
    !unsafe { malloc::extent(addr as *mut c_void) }.is_some_and(|size| size < len)
}

#[inline]
fn writable_range(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0 || addr.checked_add(len).is_none() {
        return false;
    }
    if inaccessible(addr, len, true).is_some() {
        return false;
    }
    !unsafe { malloc::extent(addr as *mut c_void) }.is_some_and(|size| size < len)
}

unsafe fn read_live_msg(
    msg_span: &OutputSpan,
    p_msg: *const RpcOleMessage,
) -> Option<RpcOleMessage> {
    let mut snapshot = None;
    let live = msg_span.publish(None, || {
        snapshot = Some(p_msg.read_unaligned());
    });
    if live {
        snapshot
    } else {
        None
    }
}

struct WatchedSpan {
    addr: usize,
    len: usize,
    write: bool,
    watch: OutputWatch,
    reservation: Option<GuestReservation>,
}

impl WatchedSpan {
    unsafe fn capture(addr: usize, len: usize, write: bool) -> Option<Self> {
        if len == 0 || addr == 0 || addr.checked_add(len).is_none() {
            return None;
        }
        let watch = OutputWatch::new(addr, len)?;
        let ok = if write {
            writable_range(addr, len)
        } else {
            readable_range(addr, len)
        };
        if !ok {
            return None;
        }
        let reservation = private_output_reservation(addr, len).ok()?;
        Some(Self {
            addr,
            len,
            write,
            watch,
            reservation,
        })
    }

    fn live(&self) -> bool {
        self.watch.with_live(|| match self.reservation {
            Some(r) => with_heap_spans(&[(r, self.addr, self.len, self.write)], || ()).is_some(),
            None => inaccessible(self.addr, self.len, self.write).is_none(),
        }).unwrap_or(false)
    }

    unsafe fn copy_to(&self, dst: &Self, len: usize) -> bool {
        if len == 0 {
            return true;
        }
        if !dst.write
            || len > self.len
            || len > dst.len
            || ranges_overlap(self.addr, len, dst.addr, len)
        {
            return false;
        }
        // Check heap extents BEFORE acquiring WATCHES to preserve lock order
        // (custom heap -> watches -> guest VM).
        if !readable_range(self.addr, len) || !writable_range(dst.addr, len) {
            return false;
        }
        self.watch
            .with_pair(&dst.watch, || {
                // Re-check any non-reserved spans before entering with_heap_spans
                // (never call `inaccessible` inside `with_heap_spans` since both take vm_lock).
                if self.reservation.is_none() && inaccessible(self.addr, len, false).is_some() {
                    return false;
                }
                if dst.reservation.is_none() && inaccessible(dst.addr, len, true).is_some() {
                    return false;
                }
                match (self.reservation, dst.reservation) {
                    (Some(r_src), Some(r_dst)) => with_heap_spans(
                        &[
                            (r_src, self.addr, len, false),
                            (r_dst, dst.addr, len, true),
                        ],
                        || ptr::copy_nonoverlapping(self.addr as *const u8, dst.addr as *mut u8, len),
                    )
                    .is_some(),
                    (Some(r_src), None) => with_heap_spans(
                        &[(r_src, self.addr, len, false)],
                        || ptr::copy_nonoverlapping(self.addr as *const u8, dst.addr as *mut u8, len),
                    )
                    .is_some(),
                    (None, Some(r_dst)) => with_heap_spans(
                        &[(r_dst, dst.addr, len, true)],
                        || ptr::copy_nonoverlapping(self.addr as *const u8, dst.addr as *mut u8, len),
                    )
                    .is_some(),
                    (None, None) => {
                        ptr::copy_nonoverlapping(self.addr as *const u8, dst.addr as *mut u8, len);
                        true
                    }
                }
            })
            .unwrap_or(false)
    }
}

struct StagedRetryFrame {
    _view: ProcessView,
    raw: *mut StagedRetryBuf,
}

impl StagedRetryFrame {
    unsafe fn alloc(disjoint_ranges: &[(usize, usize)]) -> Result<Self, HRESULT> {
        let mut cur = ACTIVE_RETRY_FRAMES.load(Ordering::Acquire);
        loop {
            if cur >= MAX_ACTIVE_RETRY_FRAMES {
                return Err(E_OUTOFMEMORY);
            }
            match ACTIVE_RETRY_FRAMES.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(next) => cur = next,
            }
        }
        let Some(view) = ProcessView::new(size_of::<StagedRetryBuf>()) else {
            ACTIVE_RETRY_FRAMES.fetch_sub(1, Ordering::AcqRel);
            return Err(E_OUTOFMEMORY);
        };
        let raw = view.as_ptr().cast::<StagedRetryBuf>();
        let base = raw as usize;
        let len = size_of::<StagedRetryBuf>();
        let overlaps = disjoint_ranges
            .iter()
            .any(|&(addr, rlen)| ranges_overlap(base, len, addr, rlen));
        if overlaps || !writable_range(base, len) {
            ACTIVE_RETRY_FRAMES.fetch_sub(1, Ordering::AcqRel);
            return Err(if overlaps { E_POINTER } else { E_OUTOFMEMORY });
        }
        Ok(Self { _view: view, raw })
    }

    #[inline]
    fn base(&self) -> usize {
        self.raw as usize
    }

    #[inline]
    fn len(&self) -> usize {
        size_of::<StagedRetryBuf>()
    }

    unsafe fn prepare_dest_ctx(&self, iid: Guid) -> Result<*mut u32, HRESULT> {
        if !writable_range(self.base(), self.len()) {
            return Err(E_POINTER);
        }
        let dest_ctx = addr_of_mut!((*self.raw).dest_ctx);
        let staged_iid = addr_of_mut!((*self.raw).iid);
        dest_ctx.write_unaligned(0);
        staged_iid.write_unaligned(iid);
        Ok(dest_ctx)
    }

    unsafe fn read_dest_ctx(&self) -> Result<u32, HRESULT> {
        let p = addr_of!((*self.raw).dest_ctx);
        if !readable_range(p as usize, size_of::<u32>()) {
            return Err(E_POINTER);
        }
        Ok(p.read_unaligned())
    }

    unsafe fn write_iid(&self, iid: Guid) -> Result<*const Guid, HRESULT> {
        let p = addr_of_mut!((*self.raw).iid);
        if !writable_range(p as usize, size_of::<Guid>()) {
            return Err(E_POINTER);
        }
        p.write_unaligned(iid);
        Ok(p.cast_const())
    }
}

impl Drop for StagedRetryFrame {
    fn drop(&mut self) {
        ACTIVE_RETRY_FRAMES.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Lifetime-safe reference to a registered `IMessageFilter` that re-validates
/// `IUnknown::Release` (slot 2) on drop and never holds any TLS borrow across
/// guest calls.
struct CheckedFilterRef(*mut c_void, MethodWatch<3>);

impl CheckedFilterRef {
    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        let identity = MethodWatch::capture(ptr, [1, 2, IMESSAGE_FILTER_SLOT_HANDLE_INCOMING])?;
        let add_ref = identity.target(1)?;
        if crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_POINTER);
        }
        identity.target(2)?;
        Ok(Self(ptr, identity))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for CheckedFilterRef {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = self.1.target(2) {
                let _ = crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

#[inline]
fn is_bypass_system_iid(iid: Guid) -> bool {
    iid == IID_IRUNDOWN
        || iid == IID_IREM_UNKNOWN
        || iid == IID_IREM_UNKNOWN2
        || iid == IID_IREM_UNKNOWN3
}

#[inline]
fn is_retry_result(hr: HRESULT) -> bool {
    matches!(
        hr,
        RPC_E_CALL_REJECTED | RPC_E_SERVERCALL_RETRYLATER | RPC_E_UNEXPECTED | RPC_E_RETRY_ALT
    )
}

unsafe fn classic_sta_handle_incoming_call(
    apt_id: ApartmentId,
    iid: Guid,
    call_cat: u32,
) -> Result<HRESULT, HRESULT> {
    if is_bypass_system_iid(iid) {
        return Ok(S_OK);
    }
    let Some((_, ptr)) = FILTER
        .with(|slot| slot.get())
        .filter(|(owner, ptr)| *owner == apt_id && !ptr.is_null())
    else {
        return Ok(S_OK);
    };

    let held = CheckedFilterRef::retain(ptr)?;
    // Guest AddRef may uninitialize the STA or revoke/replace the filter.
    if require_classic_sta()? != apt_id {
        return Err(RPC_E_WRONG_THREAD);
    }
    if FILTER.with(|slot| slot.get()) != Some((apt_id, ptr)) {
        return Ok(S_OK);
    }
    let handle_incoming = held.1.target(IMESSAGE_FILTER_SLOT_HANDLE_INCOMING)?;

    // Snapshot modal loop match BEFORE invoking guest code (no RefCell borrow held).
    let logical_tid = current_logical_thread_id();
    let modal = active_modal_loop_for_incoming(apt_id, logical_tid);
    let (dw_call_type, dw_tick_count) = if call_cat == CALLCAT_ASYNC {
        let ty = match modal {
            ModalLoopMatch::None => CALLTYPE_ASYNC,
            ModalLoopMatch::Nested { .. } | ModalLoopMatch::OtherLogicalThread => {
                CALLTYPE_ASYNC_CALLPENDING
            }
        };
        (ty, 0u32)
    } else {
        match modal {
            ModalLoopMatch::None => (CALLTYPE_TOPLEVEL, 0u32),
            ModalLoopMatch::Nested { elapsed_ms } => (CALLTYPE_NESTED, elapsed_ms),
            ModalLoopMatch::OtherLogicalThread => (CALLTYPE_TOPLEVEL_CALLPENDING, 0u32),
        }
    };

    // Retail ClassicSTAThreadHandleIncomingCall passes htaskCaller = tls->dwTIDCaller
    // (0 when unset) and lpInterfaceInfo = NULL when pv == NULL.
    let action = crate::call_guest8(
        handle_incoming,
        held.as_ptr() as u64,
        dw_call_type as u64,
        0,
        dw_tick_count as u64,
        0,
        0,
        0,
        0,
    ) as u32;

    drop(held);

    // Revalidate that the STA survived both HandleInComingCall and Release.
    if require_classic_sta()? != apt_id {
        return Err(RPC_E_WRONG_THREAD);
    }

    let hr = if action == SERVERCALL_ISHANDLED {
        S_OK
    } else if matches!(call_cat, CALLCAT_ASYNC | CALLCAT_INPUTSYNC) {
        S_OK
    } else {
        match action {
            SERVERCALL_REJECTED => RPC_E_CALL_REJECTED,
            SERVERCALL_RETRYLATER => RPC_E_SERVERCALL_RETRYLATER,
            _ => RPC_E_UNEXPECTED,
        }
    };
    Ok(hr)
}

unsafe fn validate_retry_slot(vtbl: *const usize, slot: usize) -> Result<usize, HRESULT> {
    let target = vtbl.add(slot).read_unaligned();
    if target == 0 {
        return Err(E_NOTIMPL);
    }
    if crate::has_guest_dispatcher() {
        // Under real guest execution, only guest-supplied private channels
        // (executable guest PE code or committed executable guest VM pages)
        // are accepted on the retry path. Built-in host channels (e.g. CCtxChnl)
        // do not implement IInternalChannelBuffer::GetBuffer2.
        if crate::unwind::is_validated_guest_callback_target(target)
            && crate::kernel32::threadpool::valid_callback(target)
        {
            Ok(target)
        } else {
            Err(CO_E_NOT_SUPPORTED)
        }
    } else {
        validate_function(target)
    }
}

struct ValidatedRetryChannel {
    methods: MethodWatch<2>,
    get_dest_ctx: usize,
    get_buffer2: usize,
}

unsafe fn validate_private_retry_channel(
    p_chnl: *mut c_void,
) -> Result<ValidatedRetryChannel, HRESULT> {
    if p_chnl.is_null() || !readable_range(p_chnl as usize, size_of::<usize>()) {
        return Err(E_POINTER);
    }
    let vtbl = p_chnl.cast::<*const usize>().read_unaligned();
    if vtbl.is_null() {
        return Err(E_POINTER);
    }
    if crate::has_guest_dispatcher() {
        // Check slot 6 (GetDestCtx) BEFORE reading past IRpcChannelBuffer bounds
        // so built-in host channels with 9-slot static vtables (CCtxChnl) are
        // rejected with CO_E_NOT_SUPPORTED without ever reading past slot 8.
        let prefix_bytes = (IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX + 1) * size_of::<usize>();
        if !readable_range(vtbl as usize, prefix_bytes) {
            return Err(E_POINTER);
        }
        let _ = validate_retry_slot(vtbl, IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX)?;
    }

    if !readable_range(vtbl as usize, IINTERNAL_CHANNEL_VTABLE_BYTES) {
        return Err(E_POINTER);
    }
    // Validate required slots (6 = GetDestCtx, 20 = GetBuffer2) and verify that
    // every populated slot in 0..=20 is a valid callable target.
    let get_dest_ctx = validate_retry_slot(vtbl, IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX)?;
    let get_buffer2 = validate_retry_slot(vtbl, IINTERNAL_CHANNEL_SLOT_GET_BUFFER2)?;
    for slot in 0..IINTERNAL_CHANNEL_VTABLE_SLOTS {
        if slot == IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX
            || slot == IINTERNAL_CHANNEL_SLOT_GET_BUFFER2
        {
            continue;
        }
        let target = vtbl.add(slot).read_unaligned();
        if target != 0 {
            let _ = validate_retry_slot(vtbl, slot)?;
        }
    }

    Ok(ValidatedRetryChannel {
        methods: MethodWatch::capture(p_chnl, [
            IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX, IINTERNAL_CHANNEL_SLOT_GET_BUFFER2,
        ])?,
        get_dest_ctx,
        get_buffer2,
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_classic_retry_response_message(
    apt_id: ApartmentId,
    p_msg: *mut RpcOleMessage,
    msg_span: &OutputSpan,
    pdw_fault: *mut u32,
    fault_out: &OutputSpan,
    iid: Guid,
    p_chnl: *mut c_void,
    chnl_watch: &WatchedSpan,
    entry_buf_watch: Option<&WatchedSpan>,
    retry_hr: HRESULT,
) -> HRESULT {
    if !chnl_watch.live() {
        return E_POINTER;
    }
    let validated = match validate_private_retry_channel(p_chnl) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let Some(pre_msg) = read_live_msg(msg_span, p_msg.cast_const()) else {
        return E_POINTER;
    };
    if entry_buf_watch.is_some_and(|s| !s.live()) {
        return E_POINTER;
    }

    let stage = match StagedRetryFrame::alloc(&[
        (p_msg as usize, size_of::<RpcOleMessage>()),
        (pdw_fault as usize, size_of::<u32>()),
        (p_chnl as usize, size_of::<usize>()),
        (pre_msg.buffer as usize, pre_msg.cb_buffer as usize),
    ]) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let dest_ctx_ptr = match stage.prepare_dest_ctx(iid) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let hr_dest = crate::call_guest8(
        validated.get_dest_ctx,
        p_chnl as u64,
        dest_ctx_ptr as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr_dest < 0 {
        return hr_dest;
    }

    match require_classic_sta() {
        Ok(id) if id == apt_id => {}
        Ok(_) => return RPC_E_WRONG_THREAD,
        Err(hr) => return hr,
    }

    let dest_ctx = match stage.read_dest_ctx() {
        Ok(ctx) => ctx,
        Err(hr) => return hr,
    };
    if matches!(dest_ctx, MSHCTX_DIFFERENTMACHINE | MSHCTX_CONTAINER) {
        return CO_E_NOT_SUPPORTED;
    }

    // Re-read pMsg right before GetBuffer2 (matching retail 0x1d6458) and
    // pin old_buf across GetBuffer2 so retirement/UAF+reuse is caught.
    let Some(before_buf_msg) = read_live_msg(msg_span, p_msg.cast_const()) else {
        return E_POINTER;
    };
    let old_buf = before_buf_msg.buffer as usize;
    let old_cb = before_buf_msg.cb_buffer as usize;
    if old_cb > MAX_RETRY_COPY_BYTES {
        return E_INVALIDARG;
    }
    let old_span = if old_cb > 0 {
        if old_buf == 0 {
            return E_INVALIDARG;
        }
        if !entry_buf_watch.is_some_and(|s| s.addr == old_buf && old_cb <= s.len && s.live()) {
            return E_POINTER;
        }
        if ranges_overlap(p_msg as usize, size_of::<RpcOleMessage>(), old_buf, old_cb)
            || ranges_overlap(pdw_fault as usize, size_of::<u32>(), old_buf, old_cb)
            || ranges_overlap(stage.base(), stage.len(), old_buf, old_cb)
        {
            return E_INVALIDARG;
        }
        let Some(span) = WatchedSpan::capture(old_buf, old_cb, false) else {
            return E_POINTER;
        };
        Some(span)
    } else {
        None
    };

    // Revalidate channel allocation, vtable, and slot 20 after GetDestCtx.
    if !chnl_watch.live() {
        return E_POINTER;
    }
    for slot in [IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX, IINTERNAL_CHANNEL_SLOT_GET_BUFFER2] {
        if let Err(hr) = validated.methods.target(slot) {
            return hr;
        }
    }

    let staged_iid = match stage.write_iid(iid) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let hr_buf = crate::call_guest8(
        validated.get_buffer2,
        p_chnl as u64,
        p_msg as u64,
        staged_iid as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr_buf < 0 {
        return hr_buf;
    }

    match require_classic_sta() {
        Ok(id) if id == apt_id => {}
        Ok(_) => return RPC_E_WRONG_THREAD,
        Err(hr) => return hr,
    }

    if !fault_out.publish(None, || pdw_fault.write_unaligned(0)) {
        return E_POINTER;
    }

    // Revalidate pMsg, copy length, overlap, and both allocations after GetBuffer2.
    let Some(after_msg) = read_live_msg(msg_span, p_msg.cast_const()) else {
        return E_POINTER;
    };
    let new_buf = after_msg.buffer as usize;
    let new_cb = after_msg.cb_buffer as usize;
    if new_cb > old_cb || new_cb > MAX_RETRY_COPY_BYTES {
        return E_INVALIDARG;
    }
    if new_cb > 0 {
        let Some(old_span) = old_span.as_ref() else {
            return E_INVALIDARG;
        };
        if new_buf == 0 {
            return E_POINTER;
        }
        if ranges_overlap(old_buf, old_cb, new_buf, new_cb)
            || ranges_overlap(p_msg as usize, size_of::<RpcOleMessage>(), new_buf, new_cb)
            || ranges_overlap(pdw_fault as usize, size_of::<u32>(), new_buf, new_cb)
            || ranges_overlap(stage.base(), stage.len(), new_buf, new_cb)
        {
            return E_POINTER;
        }
        let Some(new_span) = WatchedSpan::capture(new_buf, new_cb, true) else {
            return E_POINTER;
        };
        if !old_span.copy_to(&new_span, new_cb) {
            return E_POINTER;
        }
    }

    retry_hr
}

/// `HRESULT WINAPI InternalSTAInvoke(RPCOLEMESSAGE *pMsg, DWORD CallCat, IRpcStubBuffer *pStub, IInternalChannelBuffer *pChnl, void *_pIPIDEntry, void *_pv, DWORD *pdwFault)`
///
/// Restricted Classic STA implementation of `combase!InternalSTAInvoke`
/// (`DDEInvokeInApartment`). Supports real guest-initialized Classic STA
/// threads, nonthrowing `IRpcStubBuffer::Invoke` dispatch (no fake SEH),
/// lifetime-safe `IMessageFilter::HandleInComingCall` with logical-thread
/// modal loop classification, and guest-supplied private `IInternalChannelBuffer`
/// retry response construction.
pub unsafe extern "win64" fn InternalSTAInvoke(
    p_msg: *mut c_void,
    call_cat: u32,
    p_stub: *mut c_void,
    p_chnl: *mut c_void,
    _p_ipid_entry: *mut c_void,
    _pv: *mut c_void,
    pdw_fault: *mut u32,
) -> HRESULT {
    let Some(fault_out) =
        OutputSpan::capture(pdw_fault as usize, size_of::<u32>(), writable_range)
    else {
        return E_POINTER;
    };

    let apt_id = match require_classic_sta() {
        Ok(id) => id,
        Err(hr) => return hr,
    };

    let Some(_depth) = StaInvokeDepthGuard::enter() else {
        return E_UNEXPECTED;
    };

    if !matches!(
        call_cat,
        CALLCAT_SYNCHRONOUS | CALLCAT_ASYNC | CALLCAT_INPUTSYNC
    ) {
        return E_INVALIDARG;
    }

    if p_msg.is_null() || p_stub.is_null() || p_chnl.is_null() {
        return E_INVALIDARG;
    }

    let Some(msg_span) =
        OutputSpan::capture(p_msg as usize, size_of::<RpcOleMessage>(), writable_range)
    else {
        return E_POINTER;
    };

    let fault_addr = pdw_fault as usize;
    let fault_len = size_of::<u32>();
    if ranges_overlap(fault_addr, fault_len, p_msg as usize, size_of::<RpcOleMessage>())
        || ranges_overlap(fault_addr, fault_len, p_stub as usize, size_of::<usize>())
        || ranges_overlap(fault_addr, fault_len, p_chnl as usize, size_of::<usize>())
    {
        return E_INVALIDARG;
    }

    let msg_ptr = p_msg.cast::<RpcOleMessage>();
    let Some(entry_msg) = read_live_msg(&msg_span, msg_ptr.cast_const()) else {
        return E_POINTER;
    };

    let iface_ptr = entry_msg.reserved2[1];
    if iface_ptr.is_null() {
        return E_INVALIDARG;
    }
    if !readable_range(iface_ptr as usize, RPC_SERVER_INTERFACE_MIN_BYTES) {
        return E_POINTER;
    }
    if ranges_overlap(
        fault_addr,
        fault_len,
        iface_ptr as usize,
        RPC_SERVER_INTERFACE_MIN_BYTES,
    ) {
        return E_INVALIDARG;
    }
    let iid = (iface_ptr as *const u8)
        .add(RPC_SERVER_INTERFACE_IID_OFFSET)
        .cast::<Guid>()
        .read_unaligned();

    let entry_buf = entry_msg.buffer as usize;
    let entry_cb = entry_msg.cb_buffer as usize;
    if entry_cb > 0 {
        if entry_buf == 0 {
            return E_INVALIDARG;
        }
        if entry_buf.checked_add(entry_cb).is_none() {
            return E_POINTER;
        }
        if ranges_overlap(fault_addr, fault_len, entry_buf, entry_cb)
            || ranges_overlap(
                p_msg as usize,
                size_of::<RpcOleMessage>(),
                entry_buf,
                entry_cb,
            )
        {
            return E_INVALIDARG;
        }
    }

    let entry_buf_watch = if entry_cb > 0 {
        if entry_cb > MAX_RETRY_COPY_BYTES {
            return E_INVALIDARG;
        }
        let Some(watch) = WatchedSpan::capture(entry_buf, entry_cb, false) else {
            return E_POINTER;
        };
        Some(watch)
    } else {
        None
    };

    let stub_watch = match MethodWatch::capture(p_stub, [IRPC_STUB_SLOT_INVOKE]) {
        Ok(watch) => watch,
        Err(hr) => return hr,
    };
    let Ok(iface_watch) = InputWatch::capture(iface_ptr as usize, RPC_SERVER_INTERFACE_MIN_BYTES) else {
        return E_POINTER;
    };
    let stub_vtbl = p_stub.cast::<*const usize>().read_unaligned() as usize;
    if ranges_overlap(
        fault_addr,
        fault_len,
        stub_vtbl,
        (IRPC_STUB_SLOT_INVOKE + 1) * size_of::<usize>(),
    ) {
        return E_INVALIDARG;
    }

    let Some(chnl_watch) = WatchedSpan::capture(p_chnl as usize, size_of::<usize>(), false) else {
        return E_POINTER;
    };
    if !readable_range(p_chnl as usize, size_of::<usize>()) {
        return E_POINTER;
    }
    let chnl_vtbl = p_chnl.cast::<*const usize>().read_unaligned();
    if chnl_vtbl.is_null() || !readable_range(chnl_vtbl as usize, size_of::<usize>()) {
        return E_POINTER;
    }
    if ranges_overlap(fault_addr, fault_len, chnl_vtbl as usize, size_of::<usize>()) {
        return E_INVALIDARG;
    }
    let Ok(channel_table) = InputWatch::capture(chnl_vtbl as usize, size_of::<usize>()) else {
        return E_POINTER;
    };

    if !fault_out.publish(None, || pdw_fault.write_unaligned(0)) {
        return E_POINTER;
    }

    let filter_hr = match classic_sta_handle_incoming_call(apt_id, iid, call_cat) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };

    // A reentrant filter can retire or replace the request before either
    // the stub or the channel consumes it.
    let Some(current) = read_live_msg(&msg_span, msg_ptr.cast_const()) else {
        return E_POINTER;
    };
    if current.buffer != entry_msg.buffer || current.cb_buffer != entry_msg.cb_buffer
        || current.reserved2[1] != iface_ptr || current.i_method != entry_msg.i_method
        || !iface_watch.live()
        || iface_ptr.cast::<u8>().add(RPC_SERVER_INTERFACE_IID_OFFSET).cast::<Guid>().read_unaligned() != iid
        || !channel_table.live()
        || entry_buf_watch.as_ref().is_some_and(|s| !s.live())
        || !chnl_watch.live() || p_chnl.cast::<*const usize>().read_unaligned() != chnl_vtbl
        || !fault_out.publish(None, || pdw_fault.write_unaligned(0))
    {
        return E_POINTER;
    }
    if filter_hr == S_OK {
        let invoke_target = match stub_watch.target(IRPC_STUB_SLOT_INVOKE) {
            Ok(t) => t,
            Err(hr) => return hr,
        };
        let _scs = ServerCallStateGuard::push(apt_id, call_cat);
        return crate::call_guest8(
            invoke_target,
            p_stub as u64,
            p_msg as u64,
            p_chnl as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
    }

    if !is_retry_result(filter_hr) {
        return filter_hr;
    }

    make_classic_retry_response_message(
        apt_id,
        msg_ptr,
        &msg_span,
        pdw_fault,
        &fault_out,
        iid,
        p_chnl,
        &chnl_watch,
        entry_buf_watch.as_ref(),
        filter_hr,
    )
}

#[cfg(test)]
mod tests {
    use super::super::super::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use super::super::{
        CoRegisterMessageFilter, CoWaitForMultipleHandles, ModalLoopGuard,
        COWAIT_DISPATCH_WINDOW_MESSAGES,
    };
    use super::*;
    use crate::com::{com_add_ref, com_release, register_vtable_once, ComObj};
    use crate::kernel32::memory::{GetProcessHeap, HeapAlloc, HeapFree};
    use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent};
    use crate::types::{FALSE, HANDLE, S_FALSE};
    use crate::user32::message::{current_queue, GetQueueStatus, QS_SENDMESSAGE};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering as AtomicOrd};
    use std::sync::{Arc, OnceLock};

    fn active_server_call_cat(id: ApartmentId) -> Option<u32> {
        SERVER_CALL_STACK.with(|stack| {
            stack.borrow().iter().rev().find(|(_, owner, _)| *owner == id).map(|(_, _, cat)| *cat)
        })
    }

    fn push_test_modal_loop(apartment_id: ApartmentId, logical_tid: Guid) -> ModalLoopGuard {
        ModalLoopGuard::push_for_test(apartment_id, logical_tid)
    }

    const IID_TEST_APP: Guid = guid("11223344-5566-7788-99aa-bbccddeeff00");
    const IID_OTHER_LTID: Guid = guid("99887766-5544-3322-1100-ffeeddccbbaa");
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct TestServerInterface {
        length: u32,
        iid: Guid,
        pad: [u8; 0x4c],
    }

    impl TestServerInterface {
        fn new(iid: Guid) -> Self {
            Self {
                length: 0x60,
                iid,
                pad: [0; 0x4c],
            }
        }
    }

    fn make_msg(
        iface: *mut TestServerInterface,
        buf: *mut u8,
        cb: u32,
        method_idx: u32,
    ) -> RpcOleMessage {
        RpcOleMessage {
            reserved1: null_mut(),
            data_representation: 0x0000_0010,
            _pad0: 0,
            buffer: buf.cast(),
            cb_buffer: cb,
            i_method: method_idx,
            reserved2: [null_mut(), iface.cast(), null_mut(), null_mut(), null_mut()],
            rpc_flags: 0,
            _pad1: 0,
        }
    }

    struct StubState {
        calls: Cell<u32>,
        last_msg: Cell<usize>,
        last_chnl: Cell<usize>,
        observed_scs: Cell<Option<u32>>,
        return_hr: Cell<HRESULT>,
        recurse_limit_hr: Cell<HRESULT>,
        recurse: Cell<bool>,
    }

    impl Default for StubState {
        fn default() -> Self {
            Self {
                calls: Cell::new(0),
                last_msg: Cell::new(0),
                last_chnl: Cell::new(0),
                observed_scs: Cell::new(None),
                return_hr: Cell::new(S_OK),
                recurse_limit_hr: Cell::new(S_OK),
                recurse: Cell::new(false),
            }
        }
    }

    unsafe extern "win64" fn stub_invoke(
        this: *mut ComObj<StubState>,
        p_msg: *mut c_void,
        p_chnl: *mut c_void,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        st.calls.set(st.calls.get() + 1);
        st.last_msg.set(p_msg as usize);
        st.last_chnl.set(p_chnl as usize);
        if let Some(id @ ApartmentId::Sta(_)) = current_apartment_id() {
            st.observed_scs.set(active_server_call_cat(id));
        }
        if st.recurse.get() {
            let mut fault = 0x5555_5555u32;
            let hr = InternalSTAInvoke(
                p_msg,
                CALLCAT_SYNCHRONOUS,
                this.cast(),
                p_chnl,
                null_mut(),
                null_mut(),
                &mut fault,
            );
            if hr == E_UNEXPECTED {
                st.recurse_limit_hr.set(hr);
            }
            return hr;
        }
        st.return_hr.get()
    }

    fn new_stub(return_hr: HRESULT) -> *mut ComObj<StubState> {
        static VT: OnceLock<[usize; 6]> = OnceLock::new();
        let table = register_vtable_once(&VT, || {
            [
                0,
                com_add_ref::<StubState> as *const () as usize,
                com_release::<StubState> as *const () as usize,
                0,
                0,
                stub_invoke as *const () as usize,
            ]
        });
        let st = StubState::default();
        st.return_hr.set(return_hr);
        ComObj::new(table, st)
    }

    #[derive(Clone, Copy)]
    enum FilterSideEffect {
        None,
        RevokeSelf,
        UninitializeCom,
    }

    struct IncomingFilterState {
        calls: Cell<u32>,
        last_call_type: Cell<u32>,
        last_htask: Cell<u64>,
        last_tick_count: Cell<u32>,
        last_iface_info: Cell<usize>,
        refcount_during_call: Cell<u32>,
        return_action: Cell<u32>,
        side_effect: Cell<FilterSideEffect>,
    }

    impl Default for IncomingFilterState {
        fn default() -> Self {
            Self {
                calls: Cell::new(0),
                last_call_type: Cell::new(0),
                last_htask: Cell::new(u64::MAX),
                last_tick_count: Cell::new(u32::MAX),
                last_iface_info: Cell::new(usize::MAX),
                refcount_during_call: Cell::new(0),
                return_action: Cell::new(SERVERCALL_ISHANDLED),
                side_effect: Cell::new(FilterSideEffect::None),
            }
        }
    }

    unsafe extern "win64" fn filter_handle_incoming(
        this: *mut ComObj<IncomingFilterState>,
        dw_call_type: u32,
        htask_caller: u64,
        dw_tick_count: u32,
        lp_iface_info: *mut c_void,
    ) -> u32 {
        let st = ComObj::inner(this);
        st.calls.set(st.calls.get() + 1);
        st.last_call_type.set(dw_call_type);
        st.last_htask.set(htask_caller);
        st.last_tick_count.set(dw_tick_count);
        st.last_iface_info.set(lp_iface_info as usize);
        match st.side_effect.get() {
            FilterSideEffect::None => {}
            FilterSideEffect::RevokeSelf => {
                assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            }
            FilterSideEffect::UninitializeCom => {
                CoUninitialize();
            }
        }
        st.refcount_during_call.set(ComObj::ref_count(this));
        st.return_action.get()
    }

    unsafe extern "win64" fn filter_message_pending(
        _this: *mut ComObj<IncomingFilterState>,
        _task: usize,
        _elapsed: u32,
        _pending_type: u32,
    ) -> u32 {
        2 // PENDINGMSG_WAITDEFPROCESS
    }

    fn new_incoming_filter(action: u32) -> *mut ComObj<IncomingFilterState> {
        static VT: OnceLock<[usize; 6]> = OnceLock::new();
        let table = register_vtable_once(&VT, || {
            [
                0,
                com_add_ref::<IncomingFilterState> as *const () as usize,
                com_release::<IncomingFilterState> as *const () as usize,
                filter_handle_incoming as *const () as usize,
                0,
                filter_message_pending as *const () as usize,
            ]
        });
        let st = IncomingFilterState::default();
        st.return_action.set(action);
        ComObj::new(table, st)
    }

    #[derive(Clone, Copy)]
    enum ChannelBufMode {
        AllocFresh { new_cb: Option<u32> },
        Fail(HRESULT),
        ReturnSameBuffer,
        ReturnOverlapOldPlus4,
        FreeOldBufDuringCallback,
        FreeMsgDuringCallback,
    }

    struct PrivateChannelState {
        dest_ctx_calls: Cell<u32>,
        get_buf2_calls: Cell<u32>,
        dest_ctx_value: Cell<u32>,
        dest_ctx_hr: Cell<HRESULT>,
        clear_slot20_in_dest_ctx: Cell<*mut usize>,
        last_iid: Cell<Guid>,
        mode: Cell<ChannelBufMode>,
        allocated_buf: Cell<*mut u8>,
    }

    impl Default for PrivateChannelState {
        fn default() -> Self {
            Self {
                dest_ctx_calls: Cell::new(0),
                get_buf2_calls: Cell::new(0),
                dest_ctx_value: Cell::new(3), // MSHCTX_INPROC
                dest_ctx_hr: Cell::new(S_OK),
                clear_slot20_in_dest_ctx: Cell::new(null_mut()),
                last_iid: Cell::new(Guid::ZERO),
                mode: Cell::new(ChannelBufMode::AllocFresh { new_cb: None }),
                allocated_buf: Cell::new(null_mut()),
            }
        }
    }

    unsafe extern "win64" fn chnl_get_dest_ctx(
        this: *mut ComObj<PrivateChannelState>,
        pdw_dest_ctx: *mut u32,
        _ppv_dest_ctx: *mut *mut c_void,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        st.dest_ctx_calls.set(st.dest_ctx_calls.get() + 1);
        if !pdw_dest_ctx.is_null() {
            pdw_dest_ctx.write_unaligned(st.dest_ctx_value.get());
        }
        let slot20 = st.clear_slot20_in_dest_ctx.get();
        if !slot20.is_null() {
            slot20.write_unaligned(0);
        }
        st.dest_ctx_hr.get()
    }

    unsafe extern "win64" fn chnl_get_buffer2(
        this: *mut ComObj<PrivateChannelState>,
        p_msg: *mut RpcOleMessage,
        riid: *const Guid,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        st.get_buf2_calls.set(st.get_buf2_calls.get() + 1);
        if !riid.is_null() {
            st.last_iid.set(riid.read_unaligned());
        }
        let mut msg = p_msg.read_unaligned();
        match st.mode.get() {
            ChannelBufMode::AllocFresh { new_cb } => {
                let target_cb = new_cb.unwrap_or(msg.cb_buffer);
                let alloc_len = (target_cb as usize).max(1);
                let fresh = HeapAlloc(GetProcessHeap(), 0, alloc_len).cast::<u8>();
                assert!(!fresh.is_null());
                ptr::write_bytes(fresh, 0xee, alloc_len);
                st.allocated_buf.set(fresh);
                msg.buffer = fresh.cast();
                msg.cb_buffer = target_cb;
                p_msg.write_unaligned(msg);
                S_OK
            }
            ChannelBufMode::Fail(hr) => hr,
            ChannelBufMode::ReturnSameBuffer => S_OK,
            ChannelBufMode::ReturnOverlapOldPlus4 => {
                msg.buffer = msg.buffer.cast::<u8>().add(4).cast();
                msg.cb_buffer = msg.cb_buffer.saturating_sub(4);
                p_msg.write_unaligned(msg);
                S_OK
            }
            ChannelBufMode::FreeOldBufDuringCallback => {
                let old = msg.buffer;
                assert_ne!(HeapFree(GetProcessHeap(), 0, old), 0);
                let alloc_len = (msg.cb_buffer as usize).max(1);
                let fresh = HeapAlloc(GetProcessHeap(), 0, alloc_len).cast::<u8>();
                assert!(!fresh.is_null());
                st.allocated_buf.set(fresh);
                msg.buffer = fresh.cast();
                p_msg.write_unaligned(msg);
                S_OK
            }
            ChannelBufMode::FreeMsgDuringCallback => {
                let alloc_len = (msg.cb_buffer as usize).max(1);
                let fresh = HeapAlloc(GetProcessHeap(), 0, alloc_len).cast::<u8>();
                assert!(!fresh.is_null());
                st.allocated_buf.set(fresh);
                msg.buffer = fresh.cast();
                p_msg.write_unaligned(msg);
                assert_ne!(HeapFree(GetProcessHeap(), 0, p_msg.cast()), 0);
                S_OK
            }
        }
    }

    fn new_private_channel() -> *mut ComObj<PrivateChannelState> {
        static VT: OnceLock<[usize; IINTERNAL_CHANNEL_VTABLE_SLOTS]> = OnceLock::new();
        let table = register_vtable_once(&VT, || {
            let mut slots = [0usize; IINTERNAL_CHANNEL_VTABLE_SLOTS];
            slots[1] = com_add_ref::<PrivateChannelState> as *const () as usize;
            slots[2] = com_release::<PrivateChannelState> as *const () as usize;
            slots[IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX] =
                chnl_get_dest_ctx as *const () as usize;
            slots[IINTERNAL_CHANNEL_SLOT_GET_BUFFER2] =
                chnl_get_buffer2 as *const () as usize;
            slots
        });
        ComObj::new(table, PrivateChannelState::default())
    }

    unsafe fn free_channel_buf(chnl: *mut ComObj<PrivateChannelState>) {
        let p = ComObj::inner(chnl).allocated_buf.replace(null_mut());
        if !p.is_null() {
            assert_ne!(HeapFree(GetProcessHeap(), 0, p.cast()), 0);
        }
    }

    #[test]
    fn rejects_non_sta_invalid_args_and_aliasing() {
        std::thread::spawn(|| unsafe {
            let mut iface = TestServerInterface::new(IID_TEST_APP);
            let mut payload = [0x11u8; 16];
            let mut msg = make_msg(&mut iface, payload.as_mut_ptr(), 16, 4);
            let stub = new_stub(S_OK);
            let chnl = new_private_channel();
            let mut fault = 0xdead_beefu32;

            // Uninitialized thread rejected without touching pdwFault.
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(fault, 0xdead_beef);

            // MTA thread rejected cleanly.
            assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                RPC_E_WRONG_THREAD
            );
            assert_eq!(fault, 0xdead_beef);
            CoUninitialize();

            // Classic STA argument & aliasing validation.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                E_POINTER
            );
            for bad_cat in [0u32, 4u32, 99u32] {
                assert_eq!(
                    InternalSTAInvoke(
                        (&mut msg as *mut RpcOleMessage).cast(),
                        bad_cat,
                        stub.cast(),
                        chnl.cast(),
                        null_mut(),
                        null_mut(),
                        &mut fault,
                    ),
                    E_INVALIDARG
                );
            }
            assert_eq!(
                InternalSTAInvoke(
                    null_mut(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    null_mut(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_INVALIDARG
            );

            // Aliasing pdwFault with pMsg, reserved2[1], payload, or pStub rejected.
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    (&mut msg as *mut RpcOleMessage).cast::<u32>(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    (&mut iface as *mut TestServerInterface).cast::<u32>().add(1),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    payload.as_mut_ptr().cast::<u32>(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    stub.cast::<u32>(),
                ),
                E_INVALIDARG
            );

            // pMsg overlapping its own payload buffer rejected.
            let mut bad_msg = make_msg(
                &mut iface,
                (&mut msg as *mut RpcOleMessage).cast::<u8>(),
                16,
                4,
            );
            bad_msg.buffer = (&mut bad_msg as *mut RpcOleMessage).cast();
            assert_eq!(
                InternalSTAInvoke(
                    (&mut bad_msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_INVALIDARG
            );

            // Null reserved2[1] rejected.
            let mut no_iface_msg = make_msg(null_mut(), payload.as_mut_ptr(), 16, 4);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut no_iface_msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_INVALIDARG
            );

            // Stub with null slot 5 (Invoke) rejected cleanly with E_NOTIMPL.
            static EMPTY_STUB_VT: OnceLock<[usize; 6]> = OnceLock::new();
            let empty_vt = register_vtable_once(&EMPTY_STUB_VT, || {
                [
                    0,
                    com_add_ref::<StubState> as *const () as usize,
                    com_release::<StubState> as *const () as usize,
                    0,
                    0,
                    0,
                ]
            });
            let bad_stub = ComObj::new(empty_vt, StubState::default());
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    bad_stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_NOTIMPL
            );
            assert_eq!(fault, 0xdead_beef);
            assert_eq!(ComObj::inner(stub).calls.get(), 0);

            assert_eq!(com_release(bad_stub), 0);
            assert_eq!(com_release(stub), 0);
            assert_eq!(com_release(chnl), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn invokes_stub_with_unaligned_inputs_pushes_scs_and_bypasses_system_iids() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let apt = current_apartment_id().unwrap();
            assert_eq!(active_server_call_cat(apt), None);

            // Unaligned (+1) buffers for RPCOLEMESSAGE, RPC_SERVER_INTERFACE, and pdwFault.
            let mut iface_raw = [0xa5u8; size_of::<TestServerInterface>() + 2];
            let iface_ptr = iface_raw.as_mut_ptr().add(1).cast::<TestServerInterface>();
            iface_ptr.write_unaligned(TestServerInterface::new(IID_TEST_APP));

            let mut msg_raw = [0x5au8; size_of::<RpcOleMessage>() + 2];
            let msg_ptr = msg_raw.as_mut_ptr().add(1).cast::<RpcOleMessage>();
            let mut payload = [0x42u8; 12];
            msg_ptr.write_unaligned(make_msg(iface_ptr, payload.as_mut_ptr(), 12, 0x8007));

            let mut fault_raw = [0x3cu8; 6];
            let fault_ptr = fault_raw.as_mut_ptr().add(1).cast::<u32>();
            fault_ptr.write_unaligned(0x1234_5678);

            let stub = new_stub(S_FALSE);
            let chnl = new_private_channel();
            // Ignored arg5/arg6 may carry non-zero sentinel values.
            assert_eq!(
                InternalSTAInvoke(
                    msg_ptr.cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    0x1111usize as *mut c_void,
                    0x2222usize as *mut c_void,
                    fault_ptr,
                ),
                S_FALSE
            );
            assert_eq!(fault_ptr.read_unaligned(), 0);
            assert_eq!((fault_raw[0], fault_raw[5]), (0x3c, 0x3c));
            assert_eq!((msg_raw[0], msg_raw[size_of::<RpcOleMessage>() + 1]), (0x5a, 0x5a));
            assert_eq!(ComObj::inner(stub).calls.get(), 1);
            assert_eq!(ComObj::inner(stub).last_msg.get(), msg_ptr as usize);
            assert_eq!(ComObj::inner(stub).last_chnl.get(), chnl as usize);
            assert_eq!(
                ComObj::inner(stub).observed_scs.get(),
                Some(CALLCAT_SYNCHRONOUS)
            );
            assert_eq!(active_server_call_cat(apt), None);

            // Propagates stub error HRESULT cleanly without invoking retry path.
            ComObj::inner(stub).return_hr.set(E_ACCESSDENIED);
            fault_ptr.write_unaligned(0xffff_ffff);
            assert_eq!(
                InternalSTAInvoke(
                    msg_ptr.cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    fault_ptr,
                ),
                E_ACCESSDENIED
            );
            assert_eq!(fault_ptr.read_unaligned(), 0);
            assert_eq!(ComObj::inner(chnl).dest_ctx_calls.get(), 0);

            // Register rejecting filter; verify the 4 system IIDs bypass it completely.
            let filter = new_incoming_filter(SERVERCALL_REJECTED);
            assert_eq!(CoRegisterMessageFilter(filter.cast(), null_mut()), S_OK);
            ComObj::inner(stub).return_hr.set(S_OK);
            for sys_iid in [
                IID_IRUNDOWN,
                IID_IREM_UNKNOWN,
                IID_IREM_UNKNOWN2,
                IID_IREM_UNKNOWN3,
            ] {
                iface_ptr.write_unaligned(TestServerInterface::new(sys_iid));
                assert_eq!(
                    InternalSTAInvoke(
                        msg_ptr.cast(),
                        CALLCAT_SYNCHRONOUS,
                        stub.cast(),
                        chnl.cast(),
                        null_mut(),
                        null_mut(),
                        fault_ptr,
                    ),
                    S_OK
                );
            }
            assert_eq!(ComObj::inner(filter).calls.get(), 0);
            assert_eq!(ComObj::inner(stub).calls.get(), 6);

            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            assert_eq!(com_release(filter), 0);
            assert_eq!(com_release(stub), 0);
            assert_eq!(com_release(chnl), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn message_filter_calltypes_async_inputsync_and_lifetime_revocation() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let apt = current_apartment_id().unwrap();
            let mut iface = TestServerInterface::new(IID_TEST_APP);
            let mut payload = [0x77u8; 8];
            let mut msg = make_msg(&mut iface, payload.as_mut_ptr(), 8, 3);
            let stub = new_stub(S_OK);
            let chnl = new_private_channel();
            let filter = new_incoming_filter(SERVERCALL_ISHANDLED);
            assert_eq!(CoRegisterMessageFilter(filter.cast(), null_mut()), S_OK);
            let mut fault = 99u32;

            // 1. Top-level sync without modal loop -> CALLTYPE_TOPLEVEL (1), tick=0, info=NULL.
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                S_OK
            );
            assert_eq!(ComObj::inner(filter).last_call_type.get(), CALLTYPE_TOPLEVEL);
            assert_eq!(ComObj::inner(filter).last_htask.get(), 0);
            assert_eq!(ComObj::inner(filter).last_tick_count.get(), 0);
            assert_eq!(ComObj::inner(filter).last_iface_info.get(), 0);
            assert_eq!(ComObj::inner(stub).calls.get(), 1);

            // 2. Async without modal loop -> CALLTYPE_ASYNC (3); REJECTED still maps to S_OK.
            ComObj::inner(filter).return_action.set(SERVERCALL_REJECTED);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_ASYNC,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                S_OK
            );
            assert_eq!(ComObj::inner(filter).last_call_type.get(), CALLTYPE_ASYNC);
            assert_eq!(ComObj::inner(filter).last_tick_count.get(), 0);
            assert_eq!(ComObj::inner(stub).calls.get(), 2);

            // 3. Input-sync -> RETRYLATER still maps to S_OK and runs stub.
            ComObj::inner(filter)
                .return_action
                .set(SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_INPUTSYNC,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                S_OK
            );
            assert_eq!(ComObj::inner(filter).last_call_type.get(), CALLTYPE_TOPLEVEL);
            assert_eq!(ComObj::inner(stub).calls.get(), 3);

            // 4. Inside real CoWaitForMultipleHandles modal loop (same logical TID):
            //    sync -> CALLTYPE_NESTED (2); async -> CALLTYPE_ASYNC_CALLPENDING (5).
            ComObj::inner(filter)
                .return_action
                .set(SERVERCALL_ISHANDLED);
            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!event.is_null());
            let q = current_queue();
            let sync_call_type = Arc::new(AtomicU32::new(0));
            let async_call_type = Arc::new(AtomicU32::new(0));
            let sync_hr = Arc::new(AtomicI32::new(-1));
            let async_hr = Arc::new(AtomicI32::new(-1));
            let sync_ct_cb = Arc::clone(&sync_call_type);
            let async_ct_cb = Arc::clone(&async_call_type);
            let sync_hr_cb = Arc::clone(&sync_hr);
            let async_hr_cb = Arc::clone(&async_hr);
            let msg_addr = (&mut msg as *mut RpcOleMessage) as usize;
            let stub_addr = stub as usize;
            let chnl_addr = chnl as usize;
            let filter_addr = filter as usize;
            let ev_addr = event as usize;
            q.call(move || {
                GetQueueStatus(QS_SENDMESSAGE);
                let mut f1 = 1u32;
                let hr1 = InternalSTAInvoke(
                    msg_addr as *mut c_void,
                    CALLCAT_SYNCHRONOUS,
                    stub_addr as *mut c_void,
                    chnl_addr as *mut c_void,
                    null_mut(),
                    null_mut(),
                    &mut f1,
                );
                sync_hr_cb.store(hr1, AtomicOrd::SeqCst);
                sync_ct_cb.store(
                    ComObj::inner(filter_addr as *mut ComObj<IncomingFilterState>)
                        .last_call_type
                        .get(),
                    AtomicOrd::SeqCst,
                );
                let mut f2 = 1u32;
                let hr2 = InternalSTAInvoke(
                    msg_addr as *mut c_void,
                    CALLCAT_ASYNC,
                    stub_addr as *mut c_void,
                    chnl_addr as *mut c_void,
                    null_mut(),
                    null_mut(),
                    &mut f2,
                );
                async_hr_cb.store(hr2, AtomicOrd::SeqCst);
                async_ct_cb.store(
                    ComObj::inner(filter_addr as *mut ComObj<IncomingFilterState>)
                        .last_call_type
                        .get(),
                    AtomicOrd::SeqCst,
                );
                SetEvent(ev_addr as HANDLE);
            });
            let mut wait_idx = u32::MAX;
            assert_eq!(
                CoWaitForMultipleHandles(
                    COWAIT_DISPATCH_WINDOW_MESSAGES,
                    2000,
                    1,
                    &event,
                    &mut wait_idx,
                ),
                S_OK
            );
            assert_eq!(sync_hr.load(AtomicOrd::SeqCst), S_OK);
            assert_eq!(sync_call_type.load(AtomicOrd::SeqCst), CALLTYPE_NESTED);
            assert_eq!(async_hr.load(AtomicOrd::SeqCst), S_OK);
            assert_eq!(
                async_call_type.load(AtomicOrd::SeqCst),
                CALLTYPE_ASYNC_CALLPENDING
            );
            CloseHandle(event);

            // 5. Active modal loop with DIFFERENT logical TID -> CALLTYPE_TOPLEVEL_CALLPENDING (4).
            {
                let _other_loop = push_test_modal_loop(apt, IID_OTHER_LTID);
                assert_eq!(
                    InternalSTAInvoke(
                        (&mut msg as *mut RpcOleMessage).cast(),
                        CALLCAT_SYNCHRONOUS,
                        stub.cast(),
                        chnl.cast(),
                        null_mut(),
                        null_mut(),
                        &mut fault,
                    ),
                    S_OK
                );
                assert_eq!(
                    ComObj::inner(filter).last_call_type.get(),
                    CALLTYPE_TOPLEVEL_CALLPENDING
                );
                assert_eq!(ComObj::inner(filter).last_tick_count.get(), 0);
            }

            // 6. Lifetime-safe filter: HandleInComingCall revokes itself mid-callback.
            ComObj::inner(filter)
                .side_effect
                .set(FilterSideEffect::RevokeSelf);
            assert_eq!(ComObj::ref_count(filter), 2);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                S_OK
            );
            // Held ref kept object alive during callback (caller + held = 2), then released to 1.
            assert_eq!(ComObj::inner(filter).refcount_during_call.get(), 2);
            assert_eq!(ComObj::ref_count(filter), 1);

            // 7. Filter with missing slot 3 (HandleInComingCall = 0) rejected with E_NOTIMPL.
            static NO_SLOT3_VT: OnceLock<[usize; 6]> = OnceLock::new();
            let no_slot3_table = register_vtable_once(&NO_SLOT3_VT, || {
                [
                    0,
                    com_add_ref::<IncomingFilterState> as *const () as usize,
                    com_release::<IncomingFilterState> as *const () as usize,
                    0,
                    0,
                    filter_message_pending as *const () as usize,
                ]
            });
            let no_slot3 = ComObj::new(no_slot3_table, IncomingFilterState::default());
            assert_eq!(CoRegisterMessageFilter(no_slot3.cast(), null_mut()), S_OK);
            let calls_before = ComObj::inner(stub).calls.get();
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_NOTIMPL
            );
            assert_eq!(ComObj::inner(stub).calls.get(), calls_before);
            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            assert_eq!(com_release(no_slot3), 0);

            // 8. Filter that calls CoUninitialize() mid-callback aborts cleanly without stub invoke.
            ComObj::inner(filter)
                .side_effect
                .set(FilterSideEffect::UninitializeCom);
            assert_eq!(CoRegisterMessageFilter(filter.cast(), null_mut()), S_OK);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(ComObj::inner(stub).calls.get(), calls_before);
            assert_eq!(ComObj::ref_count(filter), 1);

            assert_eq!(com_release(filter), 0);
            assert_eq!(com_release(stub), 0);
            assert_eq!(com_release(chnl), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn retry_response_copies_payload_and_validates_private_channel_and_hazards() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut iface = TestServerInterface::new(IID_TEST_APP);
            let stub = new_stub(S_OK);
            let filter = new_incoming_filter(SERVERCALL_REJECTED);
            assert_eq!(CoRegisterMessageFilter(filter.cast(), null_mut()), S_OK);
            let chnl = new_private_channel();
            let mut fault = 0xabcd_ef01u32;

            // 1. Positive retry for REJECTED, RETRYLATER, and unknown action (0x8001ffff).
            let src_payload: [u8; 16] = *b"0123456789abcdef";
            for (action, expected_hr) in [
                (SERVERCALL_REJECTED, RPC_E_CALL_REJECTED),
                (SERVERCALL_RETRYLATER, RPC_E_SERVERCALL_RETRYLATER),
                (99u32, RPC_E_UNEXPECTED),
            ] {
                ComObj::inner(filter).return_action.set(action);
                ComObj::inner(chnl)
                    .mode
                    .set(ChannelBufMode::AllocFresh { new_cb: None });
                let mut local_src = src_payload;
                let mut msg = make_msg(&mut iface, local_src.as_mut_ptr(), 16, 6);
                assert_eq!(
                    InternalSTAInvoke(
                        (&mut msg as *mut RpcOleMessage).cast(),
                        CALLCAT_SYNCHRONOUS,
                        stub.cast(),
                        chnl.cast(),
                        null_mut(),
                        null_mut(),
                        &mut fault,
                    ),
                    expected_hr
                );
                assert_eq!(fault, 0);
                assert_eq!(ComObj::inner(stub).calls.get(), 0);
                assert_eq!(ComObj::inner(chnl).last_iid.get(), IID_TEST_APP);
                let out_ptr = msg.buffer.cast::<u8>();
                assert_ne!(out_ptr, local_src.as_mut_ptr());
                assert_eq!(std::slice::from_raw_parts(out_ptr, 16), &src_payload);
                free_channel_buf(chnl);
            }

            // 2. GetBuffer2 shrinking cbBuffer (16 -> 6) copies 6 bytes; zero-length retry works.
            ComObj::inner(filter).return_action.set(SERVERCALL_REJECTED);
            ComObj::inner(chnl)
                .mode
                .set(ChannelBufMode::AllocFresh { new_cb: Some(6) });
            let mut local_src = src_payload;
            let mut msg = make_msg(&mut iface, local_src.as_mut_ptr(), 16, 6);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                RPC_E_CALL_REJECTED
            );
            assert_eq!(
                std::slice::from_raw_parts(msg.buffer.cast::<u8>(), 6),
                &src_payload[..6]
            );
            free_channel_buf(chnl);

            ComObj::inner(chnl)
                .mode
                .set(ChannelBufMode::AllocFresh { new_cb: Some(0) });
            let mut empty_msg = make_msg(&mut iface, null_mut(), 0, 6);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut empty_msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                RPC_E_CALL_REJECTED
            );
            free_channel_buf(chnl);

            // 3. GetBuffer2 error propagates instead of retry HR.
            ComObj::inner(chnl)
                .mode
                .set(ChannelBufMode::Fail(E_OUTOFMEMORY));
            let mut msg = make_msg(&mut iface, local_src.as_mut_ptr(), 16, 6);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_OUTOFMEMORY
            );

            // 4. Remote/container GetDestCtx rejected with CO_E_NOT_SUPPORTED.
            ComObj::inner(chnl)
                .mode
                .set(ChannelBufMode::AllocFresh { new_cb: None });
            for remote_ctx in [MSHCTX_DIFFERENTMACHINE, MSHCTX_CONTAINER] {
                ComObj::inner(chnl).dest_ctx_value.set(remote_ctx);
                let mut msg = make_msg(&mut iface, local_src.as_mut_ptr(), 16, 6);
                assert_eq!(
                    InternalSTAInvoke(
                        (&mut msg as *mut RpcOleMessage).cast(),
                        CALLCAT_SYNCHRONOUS,
                        stub.cast(),
                        chnl.cast(),
                        null_mut(),
                        null_mut(),
                        &mut fault,
                    ),
                    CO_E_NOT_SUPPORTED
                );
            }
            ComObj::inner(chnl).dest_ctx_value.set(3);

            // 5. Overlap hazards (same buffer or interior overlap) rejected with E_POINTER.
            for mode in [
                ChannelBufMode::ReturnSameBuffer,
                ChannelBufMode::ReturnOverlapOldPlus4,
            ] {
                ComObj::inner(chnl).mode.set(mode);
                let mut msg = make_msg(&mut iface, local_src.as_mut_ptr(), 16, 6);
                assert_eq!(
                    InternalSTAInvoke(
                        (&mut msg as *mut RpcOleMessage).cast(),
                        CALLCAT_SYNCHRONOUS,
                        stub.cast(),
                        chnl.cast(),
                        null_mut(),
                        null_mut(),
                        &mut fault,
                    ),
                    E_POINTER
                );
            }

            // 6. GetBuffer2 inflating cbBuffer beyond old_cb rejected with E_INVALIDARG.
            ComObj::inner(chnl)
                .mode
                .set(ChannelBufMode::AllocFresh { new_cb: Some(32) });
            let mut msg = make_msg(&mut iface, local_src.as_mut_ptr(), 16, 6);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_INVALIDARG
            );
            free_channel_buf(chnl);

            // 7. GetBuffer2 freeing old_buf during callback caught by OutputWatch -> E_POINTER.
            let heap_old = HeapAlloc(GetProcessHeap(), 0, 16).cast::<u8>();
            assert!(!heap_old.is_null());
            ptr::copy_nonoverlapping(src_payload.as_ptr(), heap_old, 16);
            ComObj::inner(chnl)
                .mode
                .set(ChannelBufMode::FreeOldBufDuringCallback);
            let mut msg = make_msg(&mut iface, heap_old, 16, 6);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_POINTER
            );
            free_channel_buf(chnl);

            // 8. GetBuffer2 freeing pMsg during callback caught by OutputSpan -> E_POINTER.
            let heap_msg = HeapAlloc(GetProcessHeap(), 0, size_of::<RpcOleMessage>())
                .cast::<RpcOleMessage>();
            assert!(!heap_msg.is_null());
            heap_msg.write_unaligned(make_msg(&mut iface, local_src.as_mut_ptr(), 16, 6));
            ComObj::inner(chnl)
                .mode
                .set(ChannelBufMode::FreeMsgDuringCallback);
            assert_eq!(
                InternalSTAInvoke(
                    heap_msg.cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_POINTER
            );
            free_channel_buf(chnl);

            // 9. Short heap-allocated vtable (9 slots, like IRpcChannelBuffer2) rejected.
            let short_vtbl = HeapAlloc(GetProcessHeap(), 0, 9 * size_of::<usize>()).cast::<usize>();
            assert!(!short_vtbl.is_null());
            ptr::write_bytes(short_vtbl.cast::<u8>(), 0, 9 * size_of::<usize>());
            let dest_fn = chnl_get_dest_ctx as *const () as usize;
            let buf2_fn = chnl_get_buffer2 as *const () as usize;
            crate::register_native_va(dest_fn as u64, dest_fn);
            crate::register_native_va(buf2_fn as u64, buf2_fn);
            short_vtbl.add(IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX).write_unaligned(dest_fn);
            let short_chnl = ComObj::new(short_vtbl.cast_const(), PrivateChannelState::default());
            let mut msg = make_msg(&mut iface, local_src.as_mut_ptr(), 16, 6);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    short_chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_POINTER
            );
            assert_eq!(com_release(short_chnl), 0);
            assert_ne!(HeapFree(GetProcessHeap(), 0, short_vtbl.cast()), 0);

            // 10. Mutable 21-slot vtable whose slot 20 is cleared by GetDestCtx is caught on revalidation.
            let mut_vtbl =
                HeapAlloc(GetProcessHeap(), 0, IINTERNAL_CHANNEL_VTABLE_BYTES).cast::<usize>();
            assert!(!mut_vtbl.is_null());
            ptr::write_bytes(mut_vtbl.cast::<u8>(), 0, IINTERNAL_CHANNEL_VTABLE_BYTES);
            mut_vtbl
                .add(IINTERNAL_CHANNEL_SLOT_GET_DEST_CTX)
                .write_unaligned(dest_fn);
            mut_vtbl
                .add(IINTERNAL_CHANNEL_SLOT_GET_BUFFER2)
                .write_unaligned(buf2_fn);
            let mut_chnl = ComObj::new(mut_vtbl.cast_const(), PrivateChannelState::default());
            ComObj::inner(mut_chnl)
                .clear_slot20_in_dest_ctx
                .set(mut_vtbl.add(IINTERNAL_CHANNEL_SLOT_GET_BUFFER2));
            let mut msg = make_msg(&mut iface, local_src.as_mut_ptr(), 16, 6);
            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    mut_chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_NOTIMPL
            );
            assert_eq!(ComObj::inner(mut_chnl).dest_ctx_calls.get(), 1);
            assert_eq!(ComObj::inner(mut_chnl).get_buf2_calls.get(), 0);
            assert_eq!(com_release(mut_chnl), 0);
            assert_ne!(HeapFree(GetProcessHeap(), 0, mut_vtbl.cast()), 0);

            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            assert_eq!(com_release(filter), 0);
            assert_eq!(com_release(stub), 0);
            assert_eq!(com_release(chnl), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn recursion_depth_bound_enforced() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let apt = current_apartment_id().unwrap();
            let mut iface = TestServerInterface::new(IID_TEST_APP);
            let mut msg = make_msg(&mut iface, null_mut(), 0, 5);
            let stub = new_stub(S_OK);
            ComObj::inner(stub).recurse.set(true);
            let chnl = new_private_channel();
            let mut fault = 1u32;

            assert_eq!(
                InternalSTAInvoke(
                    (&mut msg as *mut RpcOleMessage).cast(),
                    CALLCAT_SYNCHRONOUS,
                    stub.cast(),
                    chnl.cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                E_UNEXPECTED
            );
            assert_eq!(ComObj::inner(stub).calls.get(), MAX_STA_INVOKE_DEPTH as u32);
            assert_eq!(ComObj::inner(stub).recurse_limit_hr.get(), E_UNEXPECTED);
            assert_eq!(active_server_call_cat(apt), None);

            assert_eq!(com_release(stub), 0);
            assert_eq!(com_release(chnl), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
