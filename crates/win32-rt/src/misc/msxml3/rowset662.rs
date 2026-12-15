//! Safe OLE DB `ExternalRowset` acquisition and teardown for `msxml3.dll`
//! ordinal `#11` (`SetDocumentRowset`).
//!
//! Retail evidence (`msxml3.dll` x64 SP1GDR, `msxml3.pdb`):
//! - `#11` (`0x6e120`) tail-jumps to `Document::SetExternalRowset` (`0x84250`),
//!   which constructs `ExternalRowset` (`0x9b0d0`) and attaches it to the
//!   document.
//! - `ExternalRowset::ExternalRowset` `AddRef`s `pRowset`, queries mandatory
//!   `IID_IRowsetChange`, `IID_IRowsetIndex`, and `IID_IAccessor`, writes the
//!   `RowBuffer` offsets into `DBBINDING[2]` (`obStatus=0, obValue=4` for key;
//!   `obStatus=8, obValue=16` for page payload), and creates the 2-column row
//!   accessor and 1-column key accessor via `IAccessor::CreateAccessor`.
//! - `ExternalRowset::shutdown` (`0x9b540`) releases both accessors via
//!   `IAccessor::ReleaseAccessor` and then releases `IAccessor`,
//!   `IRowsetIndex`, `IRowsetChange`, and `IRowset` in that order.
//!
//! Structural layout of `tagDBBINDING` on x64 (`#pragma pack(push, 8)`,
//! `sizeof == 0x58`) is independently verified against Wine 12
//! `include/oledb.idl`, `include/dbs.idl`, `include/access.idl`, and
//! `include/oledberr.h`.

use crate::com::{guid, Guid};
use crate::heap::ProcessView;
use crate::kernel32::guest::{OutputBatch, RecordInput};
use crate::kernel32::memory::callback_generation;
use crate::misc::combase::interface::{validate_function, MethodWatch};
use crate::misc::oleaut32::marshal::check;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};
use crate::unwind::is_validated_guest_callback_target;
use std::ffi::c_void;
use std::fmt;
use std::mem::{offset_of, size_of};
use std::ops::Range;
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};

// Each attachment holds eight heap watches across calls. Reserve at most
// one eighth of the process table, including nested acquisitions and teardown.
static ATTACHMENTS: AtomicUsize = AtomicUsize::new(0);
struct AttachmentSlot;

impl AttachmentSlot {
    fn reserve() -> Result<Self, HRESULT> {
        ATTACHMENTS
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 64).then_some(n + 1))
            .map(|_| Self)
            .map_err(|_| E_OUTOFMEMORY)
    }
}

impl Drop for AttachmentSlot {
    fn drop(&mut self) {
        ATTACHMENTS.fetch_sub(1, Ordering::Relaxed);
    }
}

// Mandatory OLE DB interface IIDs (Wine 12 rstchg.idl / rstind.idl / access.idl,
// verified against msxml3.dll RVAs 0x9b3d0, 0x9b3e0, 0x9b3c0).
const IID_IROWSET_CHANGE: Guid = guid("0c733a05-2a1c-11ce-ade5-00aa0044773d");
const IID_IROWSET_INDEX: Guid = guid("0c733a82-2a1c-11ce-ade5-00aa0044773d");
const IID_IACCESSOR: Guid = guid("0c733a8c-2a1c-11ce-ade5-00aa0044773d");

// COM vtable slots (IUnknown + IAccessor).
const SLOT_QI: usize = 0;
const SLOT_ADD_REF: usize = 1;
const SLOT_RELEASE: usize = 2;
const SLOT_CREATE_ACCESSOR: usize = 4;
const SLOT_RELEASE_ACCESSOR: usize = 6;

// OLE DB error codes (Wine 12 oledberr.h).
const DB_E_BADBINDINFO: HRESULT = 0x8004_0e08u32 as i32;
const DB_E_ERRORSOCCURRED: HRESULT = 0x8004_0e21u32 as i32;

// OLE DB accessor, status, and binding constants (Wine 12 access.idl / dbs.idl).
const DBACCESSOR_ROWDATA: u32 = 0x02;
const DB_INVALID_HACCESSOR: usize = 0;

const DBPART_VALUE: u32 = 1;
const DBPART_STATUS: u32 = 4;
const DBMEMOWNER_CLIENTOWNED: u32 = 0;
const DBPARAMIO_NOTPARAM: u32 = 0;

const DBTYPE_I4: u16 = 3;
const DBTYPE_UI4: u16 = 19;
const DBTYPE_BYTES: u16 = 128;
const DBTYPE_MODIFIER_MASK: u16 = 0xf000;

// x64 tagDBBINDING layout and ExternalRowset RowBuffer offsets.
const DBBINDING_SIZE: usize = 0x58;
const BINDING_ARRAY_BYTES: usize = 2 * DBBINDING_SIZE;
const OFFSET_OB_VALUE: usize = 0x08;
const OFFSET_OB_STATUS: usize = 0x18;

const KEY_STATUS_OFFSET: u64 = 0;
const KEY_VALUE_OFFSET: u64 = 4;
const KEY_MAX_BYTES: u64 = 4;
const PAGE_STATUS_OFFSET: u64 = 8;
const PAGE_VALUE_OFFSET: u64 = 16;
const ROW_BUFFER_SIZE: u64 = 0x1f60;
const PAGE_MAX_BYTES: u64 = ROW_BUFFER_SIZE - PAGE_VALUE_OFFSET;

#[repr(C)]
#[derive(Clone, Copy)]
struct DbBinding {
    i_ordinal: u64,
    ob_value: u64,
    ob_length: u64,
    ob_status: u64,
    p_type_info: u64,
    p_object: u64,
    p_bind_ext: u64,
    dw_part: u32,
    dw_mem_owner: u32,
    e_param_io: u32,
    _pad: u32,
    cb_max_len: u64,
    dw_flags: u32,
    w_type: u16,
    b_precision: u8,
    b_scale: u8,
}

const _: () = assert!(size_of::<DbBinding>() == DBBINDING_SIZE);
const _: () = assert!(offset_of!(DbBinding, i_ordinal) == 0x00);
const _: () = assert!(offset_of!(DbBinding, ob_value) == OFFSET_OB_VALUE);
const _: () = assert!(offset_of!(DbBinding, ob_length) == 0x10);
const _: () = assert!(offset_of!(DbBinding, ob_status) == OFFSET_OB_STATUS);
const _: () = assert!(offset_of!(DbBinding, p_type_info) == 0x20);
const _: () = assert!(offset_of!(DbBinding, p_object) == 0x28);
const _: () = assert!(offset_of!(DbBinding, p_bind_ext) == 0x30);
const _: () = assert!(offset_of!(DbBinding, dw_part) == 0x38);
const _: () = assert!(offset_of!(DbBinding, dw_mem_owner) == 0x3c);
const _: () = assert!(offset_of!(DbBinding, e_param_io) == 0x40);
const _: () = assert!(offset_of!(DbBinding, cb_max_len) == 0x48);
const _: () = assert!(offset_of!(DbBinding, dw_flags) == 0x50);
const _: () = assert!(offset_of!(DbBinding, w_type) == 0x54);
const _: () = assert!(offset_of!(DbBinding, b_precision) == 0x56);
const _: () = assert!(offset_of!(DbBinding, b_scale) == 0x57);

#[repr(C)]
struct QiScratch {
    iid: Guid,
    out: *mut c_void,
}

#[inline]
fn readable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && check(addr as *const u8, len, false).is_ok())
}

#[derive(Clone, Copy)]
struct ValidatedCallback {
    addr: usize,
    generation: Option<u64>,
    guest_target: bool,
}

impl ValidatedCallback {
    const ZERO: Self = Self {
        addr: 0,
        generation: None,
        guest_target: false,
    };

    fn capture(addr: usize) -> Result<Self, HRESULT> {
        let target = validate_function(addr)?;
        let guest_target = is_validated_guest_callback_target(target);
        let generation = callback_generation(target);
        if guest_target && generation.is_none() {
            return Err(E_POINTER);
        }
        Ok(Self {
            addr: target,
            generation,
            guest_target,
        })
    }

    fn verify_live(&self) -> Result<usize, HRESULT> {
        if self.addr == 0 {
            return Err(E_POINTER);
        }
        let target = validate_function(self.addr)?;
        if target != self.addr
            || is_validated_guest_callback_target(target) != self.guest_target
            || callback_generation(target) != self.generation
        {
            return Err(E_POINTER);
        }
        Ok(target)
    }
}

struct WatchedMethods<const N: usize> {
    watch: MethodWatch<N>,
    callbacks: [(usize, ValidatedCallback); N],
}

impl<const N: usize> WatchedMethods<N> {
    unsafe fn capture(object: *mut c_void, slots: [usize; N]) -> Result<Self, HRESULT> {
        if object.is_null() {
            return Err(E_POINTER);
        }
        let watch = MethodWatch::capture(object, slots)?;
        let mut callbacks = [(0usize, ValidatedCallback::ZERO); N];
        for (entry, slot) in callbacks.iter_mut().zip(slots) {
            let target = watch.target(slot)?;
            let cb = ValidatedCallback::capture(target)?;
            *entry = (slot, cb);
        }
        Ok(Self { watch, callbacks })
    }

    unsafe fn target(&self, slot: usize) -> Result<usize, HRESULT> {
        let target = self.watch.target(slot)?;
        let &(_, cb) = self
            .callbacks
            .iter()
            .find(|(s, _)| *s == slot)
            .ok_or(E_POINTER)?;
        let live = cb.verify_live()?;
        if live != target {
            return Err(E_POINTER);
        }
        Ok(live)
    }

    fn overlaps(&self, range: Range<usize>) -> bool {
        self.watch.overlaps(range)
    }
}

struct OwnedCom<const N: usize> {
    raw: usize,
    methods: WatchedMethods<N>,
}

impl<const N: usize> OwnedCom<N> {
    unsafe fn capture(ptr: *mut c_void, slots: [usize; N]) -> Result<Self, HRESULT> {
        let methods = WatchedMethods::capture(ptr, slots)?;
        Ok(Self {
            raw: ptr as usize,
            methods,
        })
    }

    fn from_watched(ptr: *mut c_void, methods: WatchedMethods<N>) -> Self {
        Self {
            raw: ptr as usize,
            methods,
        }
    }

    #[inline]
    fn raw_u64(&self) -> u64 {
        self.raw as u64
    }

    #[inline]
    unsafe fn target(&self, slot: usize) -> Result<usize, HRESULT> {
        self.methods.target(slot)
    }

    fn overlaps(&self, range: Range<usize>) -> bool {
        self.methods.overlaps(range)
    }
}

impl<const N: usize> Drop for OwnedCom<N> {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release_fn) = self.methods.target(SLOT_RELEASE) {
                let _ = crate::call_guest8(release_fn, self.raw as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

unsafe fn safe_release_fresh(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    if let Ok(methods) = WatchedMethods::capture(ptr, [SLOT_RELEASE]) {
        if let Ok(release_fn) = methods.target(SLOT_RELEASE) {
            let _ = crate::call_guest8(release_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

fn validate_binding(binding: &DbBinding, is_page: bool) -> Result<(), HRESULT> {
    // Reject secondary pointers, provider-owned storage, parameter I/O, and binding flags.
    if binding.p_type_info != 0
        || binding.p_object != 0
        || binding.p_bind_ext != 0
        || binding.dw_mem_owner != DBMEMOWNER_CLIENTOWNED
        || binding.e_param_io != DBPARAMIO_NOTPARAM
        || binding.dw_flags != 0
    {
        return Err(DB_E_BADBINDINFO);
    }

    // ExternalRowset only initializes obValue and obStatus (never obLength).
    // Reject DBPART_LENGTH, unknown DBPART bits, and bindings without DBPART_VALUE.
    if (binding.dw_part & !(DBPART_VALUE | DBPART_STATUS)) != 0
        || (binding.dw_part & DBPART_VALUE) == 0
    {
        return Err(DB_E_BADBINDINFO);
    }

    // Reject BYREF / VECTOR / ARRAY / RESERVED indirection modifiers.
    if (binding.w_type & DBTYPE_MODIFIER_MASK) != 0 {
        return Err(DB_E_BADBINDINFO);
    }

    if !is_page {
        // Key column at obValue=4 before page status at offset 8 (4-byte inline pageId).
        match binding.w_type {
            // OLE DB ignores cbMaxLen for fixed-size types.
            DBTYPE_I4 | DBTYPE_UI4 => {}
            DBTYPE_BYTES => {
                if binding.cb_max_len == 0 || binding.cb_max_len > KEY_MAX_BYTES {
                    return Err(DB_E_BADBINDINFO);
                }
            }
            _ => return Err(DB_E_BADBINDINFO),
        }
    } else {
        // Opaque inline page payload at obValue=16 inside the 0x1f60-byte RowBuffer.
        if binding.w_type != DBTYPE_BYTES
            || binding.cb_max_len == 0
            || binding.cb_max_len > PAGE_MAX_BYTES
        {
            return Err(DB_E_BADBINDINFO);
        }
    }

    Ok(())
}

unsafe fn query_watched<const N: usize>(
    rowset: &OwnedCom<3>,
    iid: Guid,
    slots: [usize; N],
    binding_range: Range<usize>,
) -> Result<OwnedCom<N>, HRESULT> {
    let scratch = ProcessView::new(size_of::<QiScratch>()).ok_or(E_OUTOFMEMORY)?;
    let raw = scratch.as_ptr().cast::<QiScratch>();
    let scratch_base = raw as usize;
    let scratch_len = size_of::<QiScratch>();
    addr_of_mut!((*raw).iid).write_unaligned(iid);
    addr_of_mut!((*raw).out).write_unaligned(null_mut());

    let qi_fn = rowset.target(SLOT_QI)?;
    let hr = crate::call_guest8(
        qi_fn,
        rowset.raw_u64(),
        addr_of!((*raw).iid) as u64,
        addr_of_mut!((*raw).out) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;

    if !readable_range(scratch_base, scratch_len) {
        drop(scratch);
        return Err(E_POINTER);
    }
    let out = addr_of!((*raw).out).read_unaligned();
    drop(scratch);

    if hr != S_OK {
        if hr >= 0 && !out.is_null() {
            safe_release_fresh(out);
        }
        return Err(if hr < 0 { hr } else { E_NOINTERFACE });
    }
    if out.is_null() {
        return Err(E_NOINTERFACE);
    }

    let iface = match OwnedCom::capture(out, slots) {
        Ok(iface) => iface,
        Err(err) => {
            safe_release_fresh(out);
            return Err(err);
        }
    };
    if iface.overlaps(binding_range) {
        drop(iface);
        return Err(E_INVALIDARG);
    }
    Ok(iface)
}

unsafe fn release_accessor(accessor: &OwnedCom<3>, handle: usize) {
    if handle == DB_INVALID_HACCESSOR {
        return;
    }
    if let Ok(release_fn) = accessor.target(SLOT_RELEASE_ACCESSOR) {
        let _ = crate::call_guest8(
            release_fn,
            accessor.raw_u64(),
            handle as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
    }
}

unsafe fn create_accessor(
    accessor: &OwnedCom<3>,
    bindings: *const u8,
    count: usize,
) -> Result<usize, HRESULT> {
    debug_assert!(count == 1 || count == 2);
    let scratch = ProcessView::new(size_of::<usize>()).ok_or(E_OUTOFMEMORY)?;

    let create_fn = accessor.target(SLOT_CREATE_ACCESSOR)?;
    let hr = crate::call_guest8(
        create_fn,
        accessor.raw_u64(),
        DBACCESSOR_ROWDATA as u64,
        count as u64,
        bindings as u64,
        0,
        scratch.as_ptr() as u64,
        0,
        0,
    ) as HRESULT;

    let handle = usize::from_le_bytes(
        crate::kernel32::guest::read(scratch.as_ptr().cast()).map_err(|_| E_POINTER)?
    );
    drop(scratch);

    if hr != S_OK {
        if hr >= 0 && handle != DB_INVALID_HACCESSOR {
            release_accessor(accessor, handle);
        }
        return Err(if hr < 0 { hr } else { DB_E_ERRORSOCCURRED });
    }
    if handle == DB_INVALID_HACCESSOR {
        return Err(E_FAIL);
    }
    Ok(handle)
}

/// Owned guest OLE DB rowset attachment for `SetDocumentRowset` (ordinal `#11`).
///
/// Holds generation-pinned `IRowset`, `IRowsetChange`, `IRowsetIndex`,
/// `IAccessor`, and the validated row and key `HACCESSOR` handles. Dropping
/// releases both accessors and all four COM interfaces outside any DOM lock.
pub(super) struct ExternalRowset {
    _slot: AttachmentSlot,
    rowset: Option<OwnedCom<3>>,
    rowset_change: Option<OwnedCom<1>>,
    rowset_index: Option<OwnedCom<1>>,
    accessor: Option<OwnedCom<3>>,
    h_accessor_row: Option<usize>,
    h_accessor_key: Option<usize>,
}

impl fmt::Debug for ExternalRowset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalRowset")
            .field("rowset", &self.rowset.as_ref().map(|c| c.raw))
            .field("rowset_change", &self.rowset_change.as_ref().map(|c| c.raw))
            .field("rowset_index", &self.rowset_index.as_ref().map(|c| c.raw))
            .field("accessor", &self.accessor.as_ref().map(|c| c.raw))
            .field("h_accessor_row", &self.h_accessor_row)
            .field("h_accessor_key", &self.h_accessor_key)
            .finish()
    }
}

impl ExternalRowset {
    /// Validate `rowset` and `binding` (`DBBINDING[2]`), acquire the four
    /// mandatory OLE DB interfaces, publish the offsets, then create both
    /// accessors using the caller's original array (SP7 RVA 9b0d0).
    pub(super) unsafe fn acquire(rowset: *mut c_void, binding: *mut c_void) -> Result<Self, i32> {
        if rowset.is_null() || binding.is_null() {
            return Err(E_POINTER);
        }

        let binding_addr = binding as usize;
        let binding_end = binding_addr
            .checked_add(BINDING_ARRAY_BYTES)
            .ok_or(E_POINTER)?;
        let binding_range = binding_addr..binding_end;

        let slot = AttachmentSlot::reserve()?;
        let input = RecordInput::new(binding_addr, BINDING_ARRAY_BYTES).ok_or(E_POINTER)?;
        let offsets = [OFFSET_OB_STATUS, OFFSET_OB_VALUE,
            DBBINDING_SIZE + OFFSET_OB_STATUS, DBBINDING_SIZE + OFFSET_OB_VALUE];
        let output = OutputBatch::capture(offsets.map(|offset| (binding_addr + offset, 8)))
            .ok_or(E_POINTER)?;

        let rowset_methods =
            WatchedMethods::capture(rowset, [SLOT_QI, SLOT_ADD_REF, SLOT_RELEASE])?;
        if rowset_methods.overlaps(binding_range.clone()) {
            return Err(E_INVALIDARG);
        }

        // Snapshot caller DBBINDING[2] unaligned under the watched span and
        // validate before invoking any guest COM callbacks or mutating outputs.
        let mut snapshot = [0u8; BINDING_ARRAY_BYTES];
        if !input.copy(binding.cast(), &mut snapshot) {
            return Err(E_POINTER);
        }
        let bindings = snapshot.as_ptr().cast::<[DbBinding; 2]>().read_unaligned();
        validate_binding(&bindings[0], false)?;
        validate_binding(&bindings[1], true)?;

        let unchanged = |expected: &[u8; BINDING_ARRAY_BYTES]| {
            let mut current = [0; BINDING_ARRAY_BYTES];
            input.copy(binding.cast(), &mut current) && current == *expected
        };

        // 1. AddRef pRowset and immediately bind RAII ownership.
        let add_ref_fn = rowset_methods.target(SLOT_ADD_REF)?;
        let _ = crate::call_guest8(add_ref_fn, rowset as u64, 0, 0, 0, 0, 0, 0, 0);
        let rowset_ref = OwnedCom::from_watched(rowset, rowset_methods);

        // 2. Query mandatory OLE DB interfaces in retail order.
        let rowset_change = query_watched(
            &rowset_ref,
            IID_IROWSET_CHANGE,
            [SLOT_RELEASE],
            binding_range.clone(),
        )?;
        let rowset_index = query_watched(
            &rowset_ref,
            IID_IROWSET_INDEX,
            [SLOT_RELEASE],
            binding_range.clone(),
        )?;
        let accessor = query_watched(
            &rowset_ref,
            IID_IACCESSOR,
            [SLOT_RELEASE, SLOT_CREATE_ACCESSOR, SLOT_RELEASE_ACCESSOR],
            binding_range,
        )?;

        let mut owned = Self {
            _slot: slot,
            rowset: Some(rowset_ref),
            rowset_change: Some(rowset_change),
            rowset_index: Some(rowset_index),
            accessor: Some(accessor),
            h_accessor_row: None,
            h_accessor_key: None,
        };

        // The four stores precede CreateAccessor, even when it fails.
        let fields = [KEY_STATUS_OFFSET, KEY_VALUE_OFFSET, PAGE_STATUS_OFFSET, PAGE_VALUE_OFFSET]
            .map(u64::to_le_bytes);
        if !unchanged(&snapshot) || !output.publish(fields.each_ref().map(|v| v.as_slice())) {
            return Err(E_POINTER);
        }
        for (at, value) in offsets.into_iter().zip(fields) {
            snapshot[at..at + 8].copy_from_slice(&value);
        }
        let acc = owned.accessor.as_ref().ok_or(E_POINTER)?;
        for count in [2, 1] {
            if !unchanged(&snapshot) {
                return Err(E_POINTER);
            }
            let handle = create_accessor(acc, binding.cast(), count)?;
            if count == 2 {
                owned.h_accessor_row = Some(handle);
            } else {
                owned.h_accessor_key = Some(handle);
            }
        }
        if !unchanged(&snapshot) {
            return Err(E_POINTER);
        }
        Ok(owned)
    }
}

impl Drop for ExternalRowset {
    fn drop(&mut self) {
        unsafe {
            if let Some(accessor) = self.accessor.take() {
                if let Some(handle) = self.h_accessor_row.take() {
                    release_accessor(&accessor, handle);
                }
                if let Some(handle) = self.h_accessor_key.take() {
                    release_accessor(&accessor, handle);
                }
                drop(accessor);
            } else {
                self.h_accessor_row = None;
                self.h_accessor_key = None;
            }
            drop(self.rowset_index.take());
            drop(self.rowset_change.take());
            drop(self.rowset.take());
        }
    }
}
