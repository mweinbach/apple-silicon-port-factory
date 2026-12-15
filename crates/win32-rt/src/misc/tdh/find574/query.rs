//! WBEM COM traversal for `tdh!TdhpFindMatchClassFromWBEM`
//! (verified against Windows 11 `tdh.dll` 10.0.26100.712 RVA `0x239d0`,
//! `0x24304`, and `0x25680`; Windows 10 18362.329 RVA `0x7b70`).
//!
//! Traverses a non-NULL caller-supplied `IWbemServices` without `AddRef`/`Release`:
//! 1. `svc->CreateClassEnum(BSTR("EventTrace"), 0x20001, NULL, &prov_enum)`
//! 2. Provider `GetQualifierSet()->Get(L"Guid")` + `Get(L"__CLASS")`
//! 3. `svc->CreateClassEnum(BSTR(provider_class), 0x20001, NULL, &cat_enum)`
//! 4. Category `GetQualifierSet()->Get(L"Guid")` / `L"EventVersion"` / `L"DisplayName"`
//!    + `Get(L"__CLASS")`
//! 5. `svc->CreateClassEnum(BSTR(category_class), 0x20001, NULL, &evt_enum)`
//! 6. Single event `GetQualifierSet()->Get(L"EventType")` (scalar) / `L"EventTypeName"`,
//!    `Clone(&cloned)`, and `cloned->GetNames(L"WmiDataId", 3, VT_I4(1), &psa)`
//!    requiring non-`S_OK` or an empty 1-D `BSTR` `SAFEARRAY` (0 properties).

use core::ffi::c_void;
use core::mem::size_of;
use std::collections::BTreeSet;

use crate::heap::{self, ProcessView};
use crate::kernel32::guest::RecordInput;
use crate::misc::combase::interface::MethodWatch;
use crate::types::err::{ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED};
use crate::types::{HRESULT, S_OK};

const SLOT_RELEASE: usize = 2;
const SLOT_SVC_CREATE_CLASS_ENUM: usize = 12;
const SLOT_ENUM_NEXT: usize = 4;
const SLOT_CLASS_GET_QUALIFIER_SET: usize = 3;
const SLOT_CLASS_GET: usize = 4;
const SLOT_CLASS_GET_NAMES: usize = 7;
const SLOT_CLASS_CLONE: usize = 12;
const SLOT_QUALIFIER_GET: usize = 3;

const WBEM_ENUM_FLAGS: u64 = 0x20001;
const WBEM_INFINITE: u64 = u32::MAX as u64;
const WBEM_FLAG_ONLY_IF_IDENTICAL: u64 = 3;

const ERROR_TDH_NO_MATCH_GUID: u32 = 0xc007_ff00;
const ERROR_TDH_NO_MATCH_VERSION: u32 = 0xc007_ff01;
const ERROR_WMI_DP_FAILED: u32 = 0x1072;

const MAX_GUID_CHARS: usize = 0x7f;
const MAX_UNBRACED_GUID_CHARS: usize = 0x7d;
const MAX_NAME_CHARS: usize = 0x3ff;
const MAX_ENUM_ITEMS: usize = 4096;

const VARIANT_SIZE: usize = 24;
const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_SAFEARRAY: u16 = 27;
const VT_RECORD: u16 = 36;
const VT_TYPEMASK: u16 = 0x0fff;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;

const SAFEARRAY_HIDDEN_SIZE: usize = 16;
const SAFEARRAY_DESC_SIZE: usize = 32;
const FADF_AUTO: u16 = 0x0001;
const FADF_STATIC: u16 = 0x0002;
const FADF_EMBEDDED: u16 = 0x0004;
const FADF_FIXEDSIZE: u16 = 0x0010;
const FADF_HAVEVARTYPE: u16 = 0x0080;
const FADF_BSTR: u16 = 0x0100;
const FADF_DATADELETED: u16 = 0x1000;
const FADF_CREATEVECTOR: u16 = 0x2000;
const FADF_UNOWNED_STORAGE: u16 = FADF_AUTO | FADF_STATIC | FADF_EMBEDDED;
const ALLOWED_SAFEARRAY_FEATURES: u16 =
    FADF_CREATEVECTOR | FADF_HAVEVARTYPE | FADF_FIXEDSIZE | FADF_BSTR | FADF_DATADELETED;

struct GuardedCom<const N: usize> {
    ptr: *mut c_void,
    watch: MethodWatch<N>,
}

impl<const N: usize> GuardedCom<N> {
    unsafe fn adopt(ptr: *mut c_void, slots: [usize; N]) -> Result<Self, u32> {
        if ptr.is_null() {
            return Err(ERROR_NOT_FOUND);
        }
        match MethodWatch::capture(ptr, slots) {
            Ok(watch) => Ok(Self { ptr, watch }),
            Err(_) => {
                release_checked_com(ptr);
                Err(ERROR_NOT_FOUND)
            }
        }
    }

    unsafe fn call(&self, slot: usize, args: [u64; 7]) -> Result<HRESULT, u32> {
        let target = self.watch.target(slot).map_err(|_| ERROR_NOT_FOUND)?;
        let raw = crate::call_guest8(
            target,
            self.ptr as u64,
            args[0],
            args[1],
            args[2],
            args[3],
            args[4],
            args[5],
            args[6],
        );
        Ok(raw as u32 as HRESULT)
    }
}

impl<const N: usize> Drop for GuardedCom<N> {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = self.watch.target(SLOT_RELEASE) {
                let _ = crate::call_guest8(release, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

unsafe fn release_checked_com(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    if let Ok(watch) = MethodWatch::capture(ptr, [SLOT_RELEASE]) {
        if let Ok(release) = watch.target(SLOT_RELEASE) {
            let _ = crate::call_guest8(release, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    let a_end = a_start.saturating_add(a_len);
    let b_end = b_start.saturating_add(b_len);
    a_start < b_end && b_start < a_end
}

unsafe fn process_block_size(base: *mut c_void) -> Option<usize> {
    if crate::shadow::heap_on() || base.is_null() || heap::borrowed(base) {
        return None;
    }
    if heap::user_info(heap::process_heap(), 0, base, None, None) != Ok((None, 0)) {
        return None;
    }
    heap::size_in(heap::process_heap(), 0, base)
}

struct CheckedBstr {
    base: *mut c_void,
    alloc_size: usize,
    byte_len: usize,
    input: RecordInput,
}

unsafe fn checked_bstr(ptr: *mut u16) -> Option<CheckedBstr> {
    let addr = ptr as usize;
    if addr < 4 {
        return None;
    }
    let base = (addr - 4) as *mut c_void;
    let alloc_size = process_block_size(base)?;
    if alloc_size < 6 {
        return None;
    }
    let input = RecordInput::new(base as usize, alloc_size)?;
    let mut len_bytes = [0u8; 4];
    if !input.copy(base.cast(), &mut len_bytes) {
        return None;
    }
    let byte_len = u32::from_le_bytes(len_bytes) as usize;
    let padding = 2 + (byte_len & 1);
    let expected_size = byte_len.checked_add(4)?.checked_add(padding)?;
    if alloc_size != expected_size {
        return None;
    }
    let mut term = [0u8; 3];
    if !input.copy(base.cast::<u8>().add(4 + byte_len), &mut term[..padding]) {
        return None;
    }
    if term[..padding].iter().any(|&b| b != 0) {
        return None;
    }
    Some(CheckedBstr {
        base,
        alloc_size,
        byte_len,
        input,
    })
}

unsafe fn free_checked_bstr(ptr: *mut u16) -> bool {
    let Some(checked) = checked_bstr(ptr) else {
        return false;
    };
    let base = checked.base;
    drop(checked);
    heap::free_in(heap::process_heap(), 0, base)
}

// The callee borrows this BSTR. Keep both the length and characters in
// one view so a reentrant SysFreeString can't retire the allocation.
struct OwnedBstr(ProcessView);

impl OwnedBstr {
    unsafe fn from_utf16(units: &[u16]) -> Result<Self, u32> {
        if units.len() > MAX_NAME_CHARS {
            return Err(ERROR_NOT_FOUND);
        }
        let bytes = units.len() * 2;
        let view = ProcessView::new(bytes + 6).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        view.as_ptr().cast::<u32>().write_unaligned(bytes as u32);
        core::ptr::copy_nonoverlapping(
            units.as_ptr().cast(),
            view.as_ptr().cast::<u8>().add(4),
            bytes,
        );
        Ok(Self(view))
    }

    unsafe fn from_str(text: &str) -> Result<Self, u32> {
        let units: Vec<u16> = text.encode_utf16().collect();
        Self::from_utf16(&units)
    }

    fn as_u64(&self) -> u64 {
        self.0.as_ptr() as u64 + 4
    }
}

struct CheckedSafeArrayDesc {
    alloc_base: *mut c_void,
    alloc_size: usize,
    hidden_vt: u32,
    raw_block: [u8; SAFEARRAY_HIDDEN_SIZE + SAFEARRAY_DESC_SIZE],
    dims: usize,
    features: u16,
    elem_sz: usize,
    locks: u32,
    data: *mut u8,
    count: usize,
    lbound: i32,
    input: RecordInput,
}

unsafe fn read_safearray_desc(psa: *mut u8) -> Option<CheckedSafeArrayDesc> {
    let addr = psa as usize;
    if addr < SAFEARRAY_HIDDEN_SIZE {
        return None;
    }
    let alloc_base = (addr - SAFEARRAY_HIDDEN_SIZE) as *mut c_void;
    let alloc_size = process_block_size(alloc_base)?;
    if alloc_size < SAFEARRAY_HIDDEN_SIZE + SAFEARRAY_DESC_SIZE {
        return None;
    }
    let input = RecordInput::new(alloc_base as usize, alloc_size)?;
    let mut raw = [0u8; SAFEARRAY_HIDDEN_SIZE + SAFEARRAY_DESC_SIZE];
    if !input.copy(alloc_base.cast(), &mut raw) {
        return None;
    }
    let hidden_vt = u32::from_le_bytes(raw[12..16].try_into().unwrap());
    let raw_desc = &raw[SAFEARRAY_HIDDEN_SIZE..];
    let dims = u16::from_le_bytes(raw_desc[0..2].try_into().unwrap()) as usize;
    let features = u16::from_le_bytes(raw_desc[2..4].try_into().unwrap());
    let elem_sz = u32::from_le_bytes(raw_desc[4..8].try_into().unwrap()) as usize;
    let locks = u32::from_le_bytes(raw_desc[8..12].try_into().unwrap());
    let data = usize::from_le_bytes(raw_desc[16..24].try_into().unwrap()) as *mut u8;
    let count = u32::from_le_bytes(raw_desc[24..28].try_into().unwrap()) as usize;
    let lbound = i32::from_le_bytes(raw_desc[28..32].try_into().unwrap());
    Some(CheckedSafeArrayDesc {
        alloc_base,
        alloc_size,
        hidden_vt,
        raw_block: raw,
        dims,
        features,
        elem_sz,
        locks,
        data,
        count,
        lbound,
        input,
    })
}

fn validate_safearray_desc(desc: &CheckedSafeArrayDesc) -> bool {
    if desc.locks > 0
        || desc.dims != 1
        || desc.alloc_size != SAFEARRAY_HIDDEN_SIZE + SAFEARRAY_DESC_SIZE
        || (desc.features & FADF_UNOWNED_STORAGE) != 0
        || (desc.features & !ALLOWED_SAFEARRAY_FEATURES) != 0
        || !matches!(desc.elem_sz, 1 | 2 | 4 | 8)
        || (desc.features & FADF_BSTR != 0 && desc.elem_sz != size_of::<*mut u16>())
    {
        return false;
    }
    if desc.features & FADF_HAVEVARTYPE != 0 {
        if desc.features & FADF_BSTR != 0 {
            if desc.hidden_vt != u32::from(VT_BSTR) {
                return false;
            }
        } else if desc.hidden_vt > u32::from(u16::MAX)
            || matches!(
                desc.hidden_vt as u16,
                VT_BSTR | VT_DISPATCH | VT_UNKNOWN | VT_RECORD | VT_VARIANT
            )
        {
            return false;
        }
    }
    true
}

// Only own simple Automation arrays. Never walk nested VARIANTs or
// dispatch arbitrary COM calls through guest-edited descriptor flags.
unsafe fn destroy_checked_safearray(psa: *mut u8) {
    let Some(desc) = read_safearray_desc(psa) else {
        return;
    };
    if !validate_safearray_desc(&desc) {
        return;
    }

    let alloc_base = desc.alloc_base;
    let alloc_size = desc.alloc_size;
    let data = desc.data;
    let data_deleted = (desc.features & FADF_DATADELETED) != 0;
    let mut bstr_bases = Vec::new();
    let mut raw_ptrs = Vec::new();
    let mut data_input_opt = None;

    // FADF_DATADELETED marks descriptor-only cleanup: never read or free pvData/elements.
    if !data_deleted && !data.is_null() {
        let Some(data_bytes) = desc.count.checked_mul(desc.elem_sz) else {
            return;
        };
        if desc.count == 0
            || desc.count > MAX_ENUM_ITEMS
            || data.cast::<c_void>() == alloc_base
            || ranges_overlap(data as usize, data_bytes, alloc_base as usize, alloc_size)
            || process_block_size(data.cast()) != Some(data_bytes)
        {
            return;
        }
        let Some(data_input) = RecordInput::new(data as usize, data_bytes) else {
            return;
        };
        if desc.features & FADF_BSTR != 0 {
            raw_ptrs.resize(data_bytes, 0);
            if !data_input.copy(data, &mut raw_ptrs) {
                return;
            }
            let mut seen = BTreeSet::from([alloc_base as usize, data as usize]);
            for slot in raw_ptrs.chunks_exact(size_of::<*mut u16>()) {
                let ptr = usize::from_le_bytes(slot.try_into().unwrap()) as *mut u16;
                if ptr.is_null() {
                    continue;
                }
                let Some(checked) = checked_bstr(ptr) else {
                    return;
                };
                let bstr_base = checked.base;
                let bstr_size = checked.alloc_size;
                if !seen.insert(bstr_base as usize)
                    || ranges_overlap(
                        bstr_base as usize,
                        bstr_size,
                        alloc_base as usize,
                        alloc_size,
                    )
                    || ranges_overlap(bstr_base as usize, bstr_size, data as usize, data_bytes)
                {
                    return;
                }
                bstr_bases.push(bstr_base);
            }
        }
        data_input_opt = Some((data_input, data_bytes));
    }

    let mut block_check = [0u8; SAFEARRAY_HIDDEN_SIZE + SAFEARRAY_DESC_SIZE];
    if !desc.input.copy(alloc_base.cast(), &mut block_check) || block_check != desc.raw_block {
        return;
    }
    if let Some((data_input, data_bytes)) = data_input_opt {
        if desc.features & FADF_BSTR != 0 {
            let mut data_check = vec![0u8; data_bytes];
            if !data_input.copy(data, &mut data_check) || data_check != raw_ptrs {
                return;
            }
        } else {
            let mut probe = [0u8; 1];
            if !data_input.copy(data, &mut probe) {
                return;
            }
        }
        drop(data_input);
    }
    drop(desc);

    for base in bstr_bases {
        if !heap::free_in(heap::process_heap(), 0, base) {
            return;
        }
    }
    if !data_deleted && !data.is_null() && !heap::free_in(heap::process_heap(), 0, data.cast()) {
        return;
    }
    let _ = heap::free_in(heap::process_heap(), 0, alloc_base);
}

struct CheckedSafeArray(*mut u8);

impl Drop for CheckedSafeArray {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                destroy_checked_safearray(self.0);
            }
        }
    }
}

unsafe fn clear_variant_at(base: *mut u8) {
    let vt = base.cast::<u16>().read_unaligned();
    let payload = base.add(8).cast::<usize>().read_unaligned();
    let extra = base.add(16).cast::<usize>().read_unaligned();
    core::ptr::write_bytes(base, 0, VARIANT_SIZE);

    if (vt & VT_BYREF) != 0 || (vt & !(VT_TYPEMASK | VT_ARRAY)) != 0 {
        return;
    }
    if (vt & VT_ARRAY) != 0 || vt == VT_SAFEARRAY {
        destroy_checked_safearray(payload as *mut u8);
        return;
    }
    match vt {
        VT_BSTR => {
            let _ = free_checked_bstr(payload as *mut u16);
        }
        VT_UNKNOWN | VT_DISPATCH => release_checked_com(payload as *mut c_void),
        VT_RECORD => release_checked_com(extra as *mut c_void),
        _ => {}
    }
}

struct StagedVariant {
    view: ProcessView,
}

impl StagedVariant {
    fn new() -> Result<Self, u32> {
        let view = ProcessView::new(VARIANT_SIZE).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        Ok(Self { view })
    }

    fn as_u64(&self) -> u64 {
        self.view.as_ptr() as u64
    }

    unsafe fn vt(&self) -> u16 {
        self.view.as_ptr().cast::<u16>().read_unaligned()
    }

    unsafe fn read_bstr(&self, max_units: usize) -> Result<Option<(Vec<u16>, String)>, u32> {
        if self.vt() != VT_BSTR {
            return Err(ERROR_NOT_FOUND);
        }
        let bstr = self
            .view
            .as_ptr()
            .cast::<u8>()
            .add(8)
            .cast::<*mut u16>()
            .read_unaligned();
        if bstr.is_null() {
            return Ok(None);
        }
        let checked = checked_bstr(bstr).ok_or(ERROR_NOT_FOUND)?;
        if (checked.byte_len & 1) != 0 {
            return Err(ERROR_NOT_FOUND);
        }
        let unit_len = checked.byte_len / 2;
        if unit_len > max_units {
            return Err(ERROR_NOT_FOUND);
        }
        let mut raw = vec![0u8; checked.byte_len];
        if !checked.input.copy(bstr.cast(), &mut raw) {
            return Err(ERROR_NOT_FOUND);
        }
        let mut units = Vec::with_capacity(unit_len);
        for pair in raw.chunks_exact(2) {
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            if unit == 0 {
                return Err(ERROR_NOT_FOUND);
            }
            units.push(unit);
        }
        let text = String::from_utf16(&units).map_err(|_| ERROR_NOT_FOUND)?;
        Ok(Some((units, text)))
    }

    unsafe fn read_scalar_i16(&self) -> Result<i16, u32> {
        let vt = self.vt();
        if (vt & (VT_ARRAY | VT_BYREF)) != 0 {
            return Err(ERROR_NOT_FOUND);
        }
        let data = self.view.as_ptr().cast::<u8>().add(8);
        match vt {
            VT_EMPTY => Ok(0),
            VT_BSTR => {
                // Win11 23f05 and 24980 use VariantChangeType(VT_I2).
                // Convert the private copy, never hand OLE Automation a
                // provider-owned pointer that can be retired concurrently.
                let (mut units, _) = self.read_bstr(MAX_NAME_CHARS)?.ok_or(ERROR_NOT_FOUND)?;
                units.push(0);
                let mut value = 0;
                if crate::misc::oleaut32::VarI2FromStr(units.as_ptr(), 0, 0, &mut value) != S_OK {
                    return Err(ERROR_NOT_FOUND);
                }
                Ok(value)
            }
            VT_I1 => Ok(i16::from(data.cast::<i8>().read_unaligned())),
            VT_UI1 => Ok(i16::from(data.read_unaligned())),
            VT_I2 => Ok(data.cast::<i16>().read_unaligned()),
            VT_UI2 => {
                i16::try_from(data.cast::<u16>().read_unaligned()).map_err(|_| ERROR_NOT_FOUND)
            }
            VT_I4 | VT_INT => {
                i16::try_from(data.cast::<i32>().read_unaligned()).map_err(|_| ERROR_NOT_FOUND)
            }
            VT_UI4 | VT_UINT => {
                i16::try_from(data.cast::<u32>().read_unaligned()).map_err(|_| ERROR_NOT_FOUND)
            }
            VT_I8 => {
                i16::try_from(data.cast::<i64>().read_unaligned()).map_err(|_| ERROR_NOT_FOUND)
            }
            VT_UI8 => {
                i16::try_from(data.cast::<u64>().read_unaligned()).map_err(|_| ERROR_NOT_FOUND)
            }
            _ => Err(ERROR_NOT_FOUND),
        }
    }

    unsafe fn read_scalar_event_type(&self) -> Result<u8, u32> {
        let vt = self.vt();
        if (vt & VT_ARRAY) != 0 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        if (vt & VT_BYREF) != 0 {
            return Err(ERROR_NOT_FOUND);
        }
        // EventDescriptor.Opcode takes the low byte of the converted VT_I2.
        Ok(self.read_scalar_i16()? as u8)
    }
}

impl Drop for StagedVariant {
    fn drop(&mut self) {
        unsafe {
            clear_variant_at(self.view.as_ptr().cast::<u8>());
        }
    }
}

fn wide_view(text: &str) -> Result<ProcessView, u32> {
    let units: Vec<u16> = text.encode_utf16().collect();
    ProcessView::wide(&units).ok_or(ERROR_NOT_ENOUGH_MEMORY)
}

fn format_braced_guid(g: [u8; 16]) -> String {
    format!(
        "{{{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g[3], g[2], g[1], g[0],
        g[5], g[4],
        g[7], g[6],
        g[8], g[9],
        g[10], g[11], g[12], g[13], g[14], g[15],
    )
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_byte(slice: &[u8], offset: usize) -> Option<u8> {
    let hi = hex_nibble(*slice.get(offset)?)?;
    let lo = hex_nibble(*slice.get(offset + 1)?)?;
    Some((hi << 4) | lo)
}

/// Parses a Windows GUID string matching `tdh.dll` (`0x18002250c`):
/// optional `{...}` or `(...)` delimiters, with `8-4-4-4-12` hyphens or 32 hex digits.
fn parse_guid(text: &str) -> Option<[u8; 16]> {
    if !text.is_ascii() {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.len() < 32 {
        return None;
    }
    let (closing, rest) = if bytes.len() > 32 && bytes[0] == b'{' {
        (Some(b'}'), &bytes[1..])
    } else if bytes.len() > 32 && bytes[0] == b'(' {
        (Some(b')'), &bytes[1..])
    } else {
        (None, bytes)
    };
    let (hyphenated, body_len) = if rest.len() >= 24 && rest[8] == b'-' {
        if rest[13] != b'-' || rest[18] != b'-' || rest[23] != b'-' {
            return None;
        }
        (true, 36usize)
    } else {
        (false, 32usize)
    };
    let expected_len = body_len + usize::from(closing.is_some());
    if rest.len() != expected_len {
        return None;
    }
    if let Some(close) = closing {
        if rest[body_len] != close {
            return None;
        }
    }

    let step = usize::from(hyphenated);
    let p0 = 0;
    let p1 = 8 + step;
    let p2 = p1 + 4 + step;
    let p3 = p2 + 4 + step;
    let p4 = p3 + 4 + step;

    Some([
        hex_byte(rest, p0 + 6)?,
        hex_byte(rest, p0 + 4)?,
        hex_byte(rest, p0 + 2)?,
        hex_byte(rest, p0)?,
        hex_byte(rest, p1 + 2)?,
        hex_byte(rest, p1)?,
        hex_byte(rest, p2 + 2)?,
        hex_byte(rest, p2)?,
        hex_byte(rest, p3)?,
        hex_byte(rest, p3 + 2)?,
        hex_byte(rest, p4)?,
        hex_byte(rest, p4 + 2)?,
        hex_byte(rest, p4 + 4)?,
        hex_byte(rest, p4 + 6)?,
        hex_byte(rest, p4 + 8)?,
        hex_byte(rest, p4 + 10)?,
    ])
}

fn category_guid_matches(raw: &str, target_braced: &str) -> Result<bool, u32> {
    if raw.starts_with('{') {
        Ok(raw.eq_ignore_ascii_case(target_braced))
    } else {
        if raw.encode_utf16().count() > MAX_UNBRACED_GUID_CHARS {
            return Err(ERROR_NOT_FOUND);
        }
        let wrapped = format!("{{{raw}}}");
        Ok(wrapped.eq_ignore_ascii_case(target_braced))
    }
}

unsafe fn create_class_enum(
    svc: *mut c_void,
    svc_watch: &MethodWatch<1>,
    superclass: Option<&OwnedBstr>,
) -> Result<GuardedCom<2>, u32> {
    let target = svc_watch
        .target(SLOT_SVC_CREATE_CLASS_ENUM)
        .map_err(|_| ERROR_NOT_FOUND)?;
    let out_enum = ProcessView::new(size_of::<*mut c_void>()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let bstr_arg = superclass.map_or(0u64, |b| b.as_u64());
    let hr = crate::call_guest8(
        target,
        svc as u64,
        bstr_arg,
        WBEM_ENUM_FLAGS,
        0,
        out_enum.as_ptr() as u64,
        0,
        0,
        0,
    ) as u32 as HRESULT;
    let raw = out_enum.as_ptr().cast::<*mut c_void>().read_unaligned();
    if hr < 0 {
        release_checked_com(raw);
        return Err(ERROR_NOT_FOUND);
    }
    GuardedCom::adopt(raw, [SLOT_RELEASE, SLOT_ENUM_NEXT])
}

unsafe fn enum_next_raw(enum_obj: &GuardedCom<2>) -> Result<Option<*mut c_void>, u32> {
    let out_obj = ProcessView::new(size_of::<*mut c_void>()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let out_ret = ProcessView::new(size_of::<u32>()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    out_ret.as_ptr().cast::<u32>().write_unaligned(1);

    let hr = enum_obj.call(
        SLOT_ENUM_NEXT,
        [
            WBEM_INFINITE,
            1,
            out_obj.as_ptr() as u64,
            out_ret.as_ptr() as u64,
            0,
            0,
            0,
        ],
    )?;
    let obj = out_obj.as_ptr().cast::<*mut c_void>().read_unaligned();
    let returned = out_ret.as_ptr().cast::<u32>().read_unaligned();
    if hr < 0 {
        release_checked_com(obj);
        return Err(ERROR_NOT_FOUND);
    }
    if returned == 0 {
        release_checked_com(obj);
        return Ok(None);
    }
    if returned != 1 || obj.is_null() {
        release_checked_com(obj);
        return Err(ERROR_NOT_FOUND);
    }
    Ok(Some(obj))
}

unsafe fn class_get_qualifier_set<const N: usize>(
    cls: &GuardedCom<N>,
) -> Result<GuardedCom<2>, u32> {
    let out_qs = ProcessView::new(size_of::<*mut c_void>()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let hr = cls.call(
        SLOT_CLASS_GET_QUALIFIER_SET,
        [out_qs.as_ptr() as u64, 0, 0, 0, 0, 0, 0],
    )?;
    let raw = out_qs.as_ptr().cast::<*mut c_void>().read_unaligned();
    if hr < 0 {
        release_checked_com(raw);
        return Err(ERROR_NOT_FOUND);
    }
    GuardedCom::adopt(raw, [SLOT_RELEASE, SLOT_QUALIFIER_GET])
}

unsafe fn qualifier_get(qs: &GuardedCom<2>, name: &str) -> Result<(HRESULT, StagedVariant), u32> {
    let wname = wide_view(name)?;
    let var = StagedVariant::new()?;
    let hr = qs.call(
        SLOT_QUALIFIER_GET,
        [wname.as_ptr() as u64, 0, var.as_u64(), 0, 0, 0, 0],
    )?;
    Ok((hr, var))
}

unsafe fn class_get_class_name<const N: usize>(
    cls: &GuardedCom<N>,
) -> Result<Option<(Vec<u16>, String)>, u32> {
    let wname = wide_view("__CLASS")?;
    let var = StagedVariant::new()?;
    let hr = cls.call(
        SLOT_CLASS_GET,
        [wname.as_ptr() as u64, 0, var.as_u64(), 0, 0, 0, 0],
    )?;
    if hr < 0 {
        return Err(ERROR_NOT_FOUND);
    }
    var.read_bstr(MAX_NAME_CHARS)
}

unsafe fn class_clone(evt_cls: &GuardedCom<3>) -> Result<GuardedCom<2>, u32> {
    let out_copy = ProcessView::new(size_of::<*mut c_void>()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let hr = evt_cls.call(
        SLOT_CLASS_CLONE,
        [out_copy.as_ptr() as u64, 0, 0, 0, 0, 0, 0],
    )?;
    let raw = out_copy.as_ptr().cast::<*mut c_void>().read_unaligned();
    if hr < 0 {
        release_checked_com(raw);
        return Err(ERROR_NOT_FOUND);
    }
    GuardedCom::adopt(raw, [SLOT_RELEASE, SLOT_CLASS_GET_NAMES])
}

unsafe fn verify_no_properties(cloned_cls: &GuardedCom<2>) -> Result<(), u32> {
    let wname = wide_view("WmiDataId")?;
    let qual_val = ProcessView::new(VARIANT_SIZE).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let qual_ptr = qual_val.as_ptr().cast::<u8>();
    qual_ptr.cast::<u16>().write_unaligned(VT_I4);
    qual_ptr.add(8).cast::<i32>().write_unaligned(1);

    let out_psa = ProcessView::new(size_of::<*mut u8>()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let hr = cloned_cls.call(
        SLOT_CLASS_GET_NAMES,
        [
            wname.as_ptr() as u64,
            WBEM_FLAG_ONLY_IF_IDENTICAL,
            qual_val.as_ptr() as u64,
            out_psa.as_ptr() as u64,
            0,
            0,
            0,
        ],
    )?;
    let psa = out_psa.as_ptr().cast::<*mut u8>().read_unaligned();
    let _psa_guard = CheckedSafeArray(psa);
    if hr != S_OK {
        return Ok(());
    }
    if psa.is_null() {
        return Err(ERROR_WMI_DP_FAILED);
    }
    let Some(desc) = read_safearray_desc(psa) else {
        return Err(ERROR_WMI_DP_FAILED);
    };
    if !validate_safearray_desc(&desc) || (desc.features & FADF_BSTR) == 0 {
        return Err(ERROR_WMI_DP_FAILED);
    }
    let data_deleted = (desc.features & FADF_DATADELETED) != 0;
    let count = desc.count as u32;
    let ubound = desc.lbound.wrapping_add(count as i32).wrapping_sub(1);
    if count == 0 && ubound < 0 {
        if !data_deleted && !desc.data.is_null() {
            return Err(ERROR_WMI_DP_FAILED);
        }
        return Ok(());
    }
    if count == 1 && !data_deleted && !desc.data.is_null() {
        return Err(ERROR_NOT_SUPPORTED);
    }
    Err(ERROR_WMI_DP_FAILED)
}

unsafe fn query_matched_category(
    svc: *mut c_void,
    svc_watch: &MethodWatch<1>,
    provider_guid_str: &str,
    provider_name: String,
    cat_cls: &GuardedCom<3>,
    cat_qs: GuardedCom<2>,
) -> Result<super::Event, u32> {
    let task = {
        let (hr, var) = qualifier_get(&cat_qs, "DisplayName")?;
        if hr == S_OK && !matches!(var.vt(), VT_EMPTY | VT_NULL) {
            match var.read_bstr(MAX_NAME_CHARS)? {
                Some((_, s)) if !s.is_empty() => Some(s),
                _ => None,
            }
        } else {
            None
        }
    };
    drop(cat_qs);

    let cat_class_bstr = match class_get_class_name(cat_cls)? {
        Some((units, _)) => Some(OwnedBstr::from_utf16(&units)?),
        None => None,
    };

    let evt_enum = create_class_enum(svc, svc_watch, cat_class_bstr.as_ref())?;
    drop(cat_class_bstr);

    let mut matched: Option<(GuardedCom<2>, u8, Option<String>)> = None;
    loop {
        let Some(raw_evt) = enum_next_raw(&evt_enum)? else {
            break;
        };
        if matched.is_some() {
            release_checked_com(raw_evt);
            return Err(ERROR_NOT_SUPPORTED);
        }
        let evt_cls = GuardedCom::adopt(
            raw_evt,
            [SLOT_RELEASE, SLOT_CLASS_GET_QUALIFIER_SET, SLOT_CLASS_CLONE],
        )?;
        let evt_qs = class_get_qualifier_set(&evt_cls)?;

        let opcode = {
            let (hr, var) = qualifier_get(&evt_qs, "EventType")?;
            if hr < 0 {
                return Err(ERROR_NOT_FOUND);
            }
            var.read_scalar_event_type()?
        };
        let opcode_name = {
            let (hr, var) = qualifier_get(&evt_qs, "EventTypeName")?;
            if hr < 0 || matches!(var.vt(), VT_EMPTY | VT_NULL) {
                None
            } else {
                match var.read_bstr(MAX_NAME_CHARS)? {
                    Some((_, s)) if !s.is_empty() => Some(s),
                    _ => None,
                }
            }
        };
        drop(evt_qs);

        let cloned_cls = class_clone(&evt_cls)?;
        drop(evt_cls);
        matched = Some((cloned_cls, opcode, opcode_name));
    }
    drop(evt_enum);

    let Some((cloned_cls, opcode, opcode_name)) = matched else {
        return Err(ERROR_NOT_FOUND);
    };
    verify_no_properties(&cloned_cls)?;
    drop(cloned_cls);

    let provider = parse_guid(provider_guid_str).unwrap_or([0u8; 16]);
    Ok(super::Event {
        provider,
        provider_name,
        task,
        opcode,
        opcode_name,
    })
}

pub(super) unsafe fn query(
    svc: *mut c_void,
    event: [u8; 16],
    version: u8,
) -> Result<super::Event, u32> {
    if svc.is_null() {
        return Err(ERROR_NOT_FOUND);
    }
    let svc_watch =
        MethodWatch::capture(svc, [SLOT_SVC_CREATE_CLASS_ENUM]).map_err(|_| ERROR_NOT_FOUND)?;
    let target_braced = format_braced_guid(event);

    let bstr_event_trace = OwnedBstr::from_str("EventTrace")?;
    let prov_enum = create_class_enum(svc, &svc_watch, Some(&bstr_event_trace))?;
    drop(bstr_event_trace);

    let mut found_guid = false;
    let mut remaining = MAX_ENUM_ITEMS;
    while remaining > 0 {
        remaining -= 1;
        let Some(raw_prov) = enum_next_raw(&prov_enum)? else {
            return Err(if found_guid {
                ERROR_TDH_NO_MATCH_VERSION
            } else {
                ERROR_TDH_NO_MATCH_GUID
            });
        };
        let prov_cls = GuardedCom::adopt(
            raw_prov,
            [SLOT_RELEASE, SLOT_CLASS_GET_QUALIFIER_SET, SLOT_CLASS_GET],
        )?;

        let provider_guid_str = {
            let prov_qs = class_get_qualifier_set(&prov_cls)?;
            let (hr, var) = qualifier_get(&prov_qs, "Guid")?;
            if hr < 0 {
                return Err(ERROR_NOT_FOUND);
            }
            let Some((_, guid_text)) = var.read_bstr(MAX_GUID_CHARS)? else {
                return Err(ERROR_NOT_FOUND);
            };
            guid_text
        };

        let (provider_name, prov_class_bstr) = match class_get_class_name(&prov_cls)? {
            Some((units, name)) => (name, Some(OwnedBstr::from_utf16(&units)?)),
            None => (String::new(), None),
        };

        let cat_enum = create_class_enum(svc, &svc_watch, prov_class_bstr.as_ref())?;
        drop(prov_class_bstr);

        let mut cat_done = false;
        while remaining > 0 {
            remaining -= 1;
            let Some(raw_cat) = enum_next_raw(&cat_enum)? else {
                cat_done = true;
                break;
            };
            let cat_cls = GuardedCom::adopt(
                raw_cat,
                [SLOT_RELEASE, SLOT_CLASS_GET_QUALIFIER_SET, SLOT_CLASS_GET],
            )?;
            let cat_qs = class_get_qualifier_set(&cat_cls)?;

            let cat_guid_str = {
                let (hr, var) = qualifier_get(&cat_qs, "Guid")?;
                if hr < 0 {
                    return Err(ERROR_NOT_FOUND);
                }
                let Some((_, guid_text)) = var.read_bstr(MAX_GUID_CHARS)? else {
                    return Err(ERROR_NOT_FOUND);
                };
                guid_text
            };
            if !category_guid_matches(&cat_guid_str, &target_braced)? {
                continue;
            }
            found_guid = true;

            let version_matches = {
                let (hr, var) = qualifier_get(&cat_qs, "EventVersion")?;
                if hr < 0 {
                    true
                } else {
                    matches!(
                        var.read_scalar_i16(),
                        Ok(qual_ver) if (qual_ver as u16) == u16::from(version)
                    )
                }
            };
            if !version_matches {
                continue;
            }

            return query_matched_category(
                svc,
                &svc_watch,
                &provider_guid_str,
                provider_name,
                &cat_cls,
                cat_qs,
            );
        }
        if !cat_done {
            return Err(ERROR_NOT_FOUND);
        }
    }

    Err(ERROR_NOT_FOUND)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::register_vtable;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS,
        PAGE_READWRITE,
    };
    use crate::misc::oleaut32::{
        SafeArrayCreateVector, SafeArrayDestroyData, SysAllocString, SysAllocStringByteLen,
    };
    use crate::types::{E_FAIL, S_FALSE};
    use std::ptr::null_mut;

    unsafe fn alloc_bstr_str(text: &str) -> *mut u16 {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.push(0);
        let bstr = SysAllocString(units.as_ptr());
        assert!(!bstr.is_null());
        bstr
    }

    unsafe fn bstr_base(bstr: *mut u16) -> *mut c_void {
        bstr.cast::<u8>().sub(4).cast()
    }

    #[test]
    fn destroy_checked_safearray_frees_unique_and_rejects_duplicate_or_aliased_bstrs() {
        unsafe {
            let ph = heap::process_heap();

            // 1. Legitimate BSTR array with distinct BSTR + NULL slot is released cleanly.
            let psa = SafeArrayCreateVector(VT_BSTR, 0, 2);
            assert!(!psa.is_null());
            let desc_base = psa.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let data = psa.add(16).cast::<*mut u8>().read_unaligned();
            assert!(!data.is_null());
            let b1 = alloc_bstr_str("Alpha");
            let b1_base = bstr_base(b1);
            data.cast::<*mut u16>().write_unaligned(b1);
            data.add(8).cast::<*mut u16>().write_unaligned(null_mut());
            destroy_checked_safearray(psa);
            assert_eq!(heap::size_in(ph, 0, b1_base), None);
            assert_eq!(heap::size_in(ph, 0, data.cast()), None);
            assert_eq!(heap::size_in(ph, 0, desc_base), None);

            // 2. Duplicate BSTR in two slots is rejected without freeing any block.
            let psa_dup = SafeArrayCreateVector(VT_BSTR, 0, 2);
            assert!(!psa_dup.is_null());
            let dup_desc = psa_dup.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let dup_data = psa_dup.add(16).cast::<*mut u8>().read_unaligned();
            let b_dup = alloc_bstr_str("Dup");
            let b_dup_base = bstr_base(b_dup);
            dup_data.cast::<*mut u16>().write_unaligned(b_dup);
            dup_data.add(8).cast::<*mut u16>().write_unaligned(b_dup);
            destroy_checked_safearray(psa_dup);
            assert!(heap::size_in(ph, 0, b_dup_base).is_some());
            assert!(heap::size_in(ph, 0, dup_data.cast()).is_some());
            assert!(heap::size_in(ph, 0, dup_desc).is_some());
            assert!(heap::free_in(ph, 0, b_dup_base));
            assert!(heap::free_in(ph, 0, dup_data.cast()));
            assert!(heap::free_in(ph, 0, dup_desc));

            // 3. BSTR element aliasing descriptor (even with forged byte_len=42 & zero tail)
            //    is rejected without freeing descriptor or data.
            let psa_desc_alias = SafeArrayCreateVector(VT_BSTR, 0, 1);
            assert!(!psa_desc_alias.is_null());
            let alias_desc = psa_desc_alias.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let alias_data = psa_desc_alias.add(16).cast::<*mut u8>().read_unaligned();
            alias_desc.cast::<u32>().write_unaligned(42);
            let forged_desc_bstr = alias_desc.cast::<u8>().add(4).cast::<u16>();
            assert!(checked_bstr(forged_desc_bstr).is_some());
            alias_data
                .cast::<*mut u16>()
                .write_unaligned(forged_desc_bstr);
            destroy_checked_safearray(psa_desc_alias);
            assert!(heap::size_in(ph, 0, alias_data.cast()).is_some());
            assert!(heap::size_in(ph, 0, alias_desc).is_some());
            assert!(heap::free_in(ph, 0, alias_data.cast()));
            assert!(heap::free_in(ph, 0, alias_desc));

            // 4. BSTR element aliasing data allocation is rejected without freeing.
            let psa_data_alias = SafeArrayCreateVector(VT_BSTR, 0, 1);
            assert!(!psa_data_alias.is_null());
            let d_desc = psa_data_alias.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let d_data = psa_data_alias.add(16).cast::<*mut u8>().read_unaligned();
            d_data
                .cast::<*mut u16>()
                .write_unaligned(d_data.add(4).cast::<u16>());
            destroy_checked_safearray(psa_data_alias);
            assert!(heap::size_in(ph, 0, d_data.cast()).is_some());
            assert!(heap::size_in(ph, 0, d_desc).is_some());
            assert!(heap::free_in(ph, 0, d_data.cast()));
            assert!(heap::free_in(ph, 0, d_desc));
        }
    }

    #[test]
    fn ownership_validation_and_record_input_reject_unowned_or_inaccessible_blocks() {
        unsafe {
            let ph = heap::process_heap();

            // 1. Borrowed ProcessView (OwnedBstr) must never be treated as freeable BSTR.
            let borrowed = OwnedBstr::from_str("EventTrace").unwrap();
            let borrowed_ptr = borrowed.as_u64() as *mut u16;
            assert!(checked_bstr(borrowed_ptr).is_none());
            assert!(!free_checked_bstr(borrowed_ptr));
            drop(borrowed);

            // 2. Private-heap block formatted like a BSTR is rejected.
            let priv_heap = heap::create_heap();
            assert!(!priv_heap.is_null());
            let priv_blk = heap::alloc_in(priv_heap, 10, true).cast::<u8>();
            assert!(!priv_blk.is_null());
            priv_blk.cast::<u32>().write_unaligned(4);
            priv_blk.add(4).cast::<u16>().write_unaligned(b'A' as u16);
            priv_blk.add(6).cast::<u16>().write_unaligned(b'B' as u16);
            assert!(checked_bstr(priv_blk.add(4).cast()).is_none());
            assert!(!free_checked_bstr(priv_blk.add(4).cast()));
            assert!(heap::size_in(priv_heap, 0, priv_blk.cast()).is_some());
            assert!(heap::free_in(priv_heap, 0, priv_blk.cast()));
            assert!(heap::destroy_heap(priv_heap));

            // 3. Process-heap block with HEAP_ADD_USER_INFO tail is rejected.
            let tagged = heap::alloc_with_flags(ph, 10, heap::HEAP_ADD_USER_INFO)
                .unwrap()
                .cast::<u8>();
            tagged.cast::<u32>().write_unaligned(4);
            tagged.add(4).cast::<u16>().write_unaligned(b'X' as u16);
            tagged.add(6).cast::<u16>().write_unaligned(b'Y' as u16);
            tagged.add(8).cast::<u16>().write_unaligned(0);
            assert!(checked_bstr(tagged.add(4).cast()).is_none());
            assert!(!free_checked_bstr(tagged.add(4).cast()));
            assert!(heap::size_in(ph, 0, tagged.cast()).is_some());
            assert!(heap::free_in(ph, 0, tagged.cast()));

            // 4. Plain oversized zeroed process-heap allocation is not freed as an empty BSTR.
            let raw_buf = heap::alloc(64, true).cast::<u8>();
            assert!(!raw_buf.is_null());
            assert!(checked_bstr(raw_buf.add(4).cast()).is_none());
            assert!(!free_checked_bstr(raw_buf.add(4).cast()));
            assert!(heap::size_in(ph, 0, raw_buf.cast()).is_some());
            assert!(heap::free_in(ph, 0, raw_buf.cast()));

            // 5. VirtualAlloc (both PAGE_READWRITE and PAGE_NOACCESS) is rejected cleanly.
            let vm_rw = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                .cast::<u8>();
            assert!(!vm_rw.is_null());
            vm_rw.cast::<u32>().write_unaligned(0);
            assert!(checked_bstr(vm_rw.add(4).cast()).is_none());
            assert!(!free_checked_bstr(vm_rw.add(4).cast()));
            assert!(read_safearray_desc(vm_rw.add(SAFEARRAY_HIDDEN_SIZE)).is_none());
            assert_ne!(VirtualFree(vm_rw.cast(), 0, MEM_RELEASE), 0);

            let vm_na = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS)
                .cast::<u8>();
            assert!(!vm_na.is_null());
            assert!(checked_bstr(vm_na.add(4).cast()).is_none());
            assert!(!free_checked_bstr(vm_na.add(4).cast()));
            assert!(read_safearray_desc(vm_na.add(SAFEARRAY_HIDDEN_SIZE)).is_none());
            assert_ne!(VirtualFree(vm_na.cast(), 0, MEM_RELEASE), 0);

            // 6. Odd byte-length BSTR fails read_bstr but is still freed via free_in on Drop.
            let odd = SysAllocStringByteLen(b"abc".as_ptr(), 3);
            assert!(!odd.is_null());
            let odd_base = bstr_base(odd);
            {
                let var = StagedVariant::new().unwrap();
                let vp = var.view.as_ptr().cast::<u8>();
                vp.cast::<u16>().write_unaligned(VT_BSTR);
                vp.add(8).cast::<*mut u16>().write_unaligned(odd);
                assert_eq!(var.read_bstr(MAX_NAME_CHARS), Err(ERROR_NOT_FOUND));
            }
            assert_eq!(heap::size_in(ph, 0, odd_base), None);

            // 7. Valid UTF-16 BSTR reads through RecordInput and frees on Drop.
            let ok_bstr = alloc_bstr_str("ProvName");
            let ok_base = bstr_base(ok_bstr);
            {
                let var = StagedVariant::new().unwrap();
                let vp = var.view.as_ptr().cast::<u8>();
                vp.cast::<u16>().write_unaligned(VT_BSTR);
                vp.add(8).cast::<*mut u16>().write_unaligned(ok_bstr);
                let (_, text) = var.read_bstr(MAX_NAME_CHARS).unwrap().unwrap();
                assert_eq!(text, "ProvName");
            }
            assert_eq!(heap::size_in(ph, 0, ok_base), None);
        }
    }

    #[test]
    fn category_slot_class_get_pinned_at_adoption_catches_tamper() {
        #[repr(C)]
        struct MockSvc {
            vtbl: *const usize,
            create_calls: u32,
        }

        #[repr(C)]
        struct MockCatCls {
            vtbl: *mut usize,
            release_calls: u32,
            orig_get_calls: u32,
            alt_get_calls: u32,
        }

        #[repr(C)]
        struct MockCatQs {
            vtbl: *const usize,
            cat_cls: *mut MockCatCls,
            alt_get_fn: usize,
            release_calls: u32,
        }

        unsafe extern "win64" fn stub_ret_fail(_this: *mut c_void) -> HRESULT {
            E_FAIL
        }

        unsafe extern "win64" fn svc_create_class_enum(
            this: *mut MockSvc,
            _superclass: *mut u16,
            _flags: i32,
            _ctx: *mut c_void,
            _out: *mut *mut c_void,
        ) -> HRESULT {
            (*this).create_calls += 1;
            E_FAIL
        }

        unsafe extern "win64" fn cat_release(this: *mut MockCatCls) -> u32 {
            (*this).release_calls += 1;
            0
        }

        unsafe extern "win64" fn cat_get_orig(
            this: *mut MockCatCls,
            _name: *const u16,
            _flags: i32,
            _val: *mut u8,
            _type_out: *mut i32,
            _flavor_out: *mut i32,
        ) -> HRESULT {
            (*this).orig_get_calls += 1;
            E_FAIL
        }

        unsafe extern "win64" fn cat_get_alt(
            this: *mut MockCatCls,
            _name: *const u16,
            _flags: i32,
            _val: *mut u8,
            _type_out: *mut i32,
            _flavor_out: *mut i32,
        ) -> HRESULT {
            (*this).alt_get_calls += 1;
            E_FAIL
        }

        unsafe extern "win64" fn qs_release(this: *mut MockCatQs) -> u32 {
            (*this).release_calls += 1;
            0
        }

        unsafe extern "win64" fn qs_get_tamper(
            this: *mut MockCatQs,
            _name: *const u16,
            _flags: i32,
            val: *mut u8,
            _flavor: *mut i32,
        ) -> HRESULT {
            // Return S_OK + VT_EMPTY while tampering cat_cls->lpVtbl[SLOT_CLASS_GET].
            core::ptr::write_bytes(val, 0, VARIANT_SIZE);
            let cls = (*this).cat_cls;
            (*cls).vtbl.add(SLOT_CLASS_GET).write((*this).alt_get_fn);
            S_OK
        }

        unsafe {
            let mut svc_vtbl = register_vtable(
                [stub_ret_fail as *const () as usize; SLOT_SVC_CREATE_CLASS_ENUM + 1],
            );
            svc_vtbl[SLOT_SVC_CREATE_CLASS_ENUM] =
                register_vtable([svc_create_class_enum as *const () as usize])[0];
            let mut svc = MockSvc {
                vtbl: svc_vtbl.as_ptr(),
                create_calls: 0,
            };
            let svc_ptr = (&raw mut svc).cast::<c_void>();
            let svc_watch = MethodWatch::capture(svc_ptr, [SLOT_SVC_CREATE_CLASS_ENUM]).unwrap();

            let alt_fn = register_vtable([cat_get_alt as *const () as usize])[0];
            let mut cat_vtbl = register_vtable([
                stub_ret_fail as *const () as usize,
                stub_ret_fail as *const () as usize,
                cat_release as *const () as usize,
                stub_ret_fail as *const () as usize,
                cat_get_orig as *const () as usize,
            ]);
            let mut cat_obj = MockCatCls {
                vtbl: cat_vtbl.as_mut_ptr(),
                release_calls: 0,
                orig_get_calls: 0,
                alt_get_calls: 0,
            };
            let cat_cls = GuardedCom::adopt(
                (&raw mut cat_obj).cast::<c_void>(),
                [SLOT_RELEASE, SLOT_CLASS_GET_QUALIFIER_SET, SLOT_CLASS_GET],
            )
            .unwrap();

            let qs_vtbl = register_vtable([
                stub_ret_fail as *const () as usize,
                stub_ret_fail as *const () as usize,
                qs_release as *const () as usize,
                qs_get_tamper as *const () as usize,
            ]);
            let mut qs_obj = MockCatQs {
                vtbl: qs_vtbl.as_ptr(),
                cat_cls: &raw mut cat_obj,
                alt_get_fn: alt_fn,
                release_calls: 0,
            };
            let cat_qs = GuardedCom::adopt(
                (&raw mut qs_obj).cast::<c_void>(),
                [SLOT_RELEASE, SLOT_QUALIFIER_GET],
            )
            .unwrap();

            let res = query_matched_category(
                svc_ptr,
                &svc_watch,
                "{11111111-2222-3333-4444-555555555555}",
                "Prov".to_string(),
                &cat_cls,
                cat_qs,
            );
            assert!(matches!(res, Err(ERROR_NOT_FOUND)));
            assert_eq!(cat_obj.orig_get_calls, 0);
            assert_eq!(cat_obj.alt_get_calls, 0);
            assert_eq!(svc.create_calls, 0);
            assert_eq!(qs_obj.release_calls, 1);

            drop(cat_cls);
            assert_eq!(cat_obj.release_calls, 1);
        }
    }

    #[test]
    fn destroy_checked_safearray_fadf_datadeleted_frees_only_verified_descriptor() {
        unsafe {
            let ph = heap::process_heap();

            // 1. SafeArrayDestroyData marks FADF_DATADELETED with pvData=NULL;
            //    destroy_checked_safearray frees the descriptor cleanly even when count > 0.
            let psa = SafeArrayCreateVector(VT_BSTR, 0, 2);
            assert!(!psa.is_null());
            let desc_base = psa.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let data = psa.add(16).cast::<*mut u8>().read_unaligned();
            let b1 = alloc_bstr_str("Deleted");
            let b1_base = bstr_base(b1);
            data.cast::<*mut u16>().write_unaligned(b1);
            assert_eq!(SafeArrayDestroyData(psa), S_OK);
            assert_eq!(heap::size_in(ph, 0, b1_base), None);
            assert_eq!(heap::size_in(ph, 0, data.cast()), None);
            assert_ne!(psa.add(2).cast::<u16>().read_unaligned() & FADF_DATADELETED, 0);
            destroy_checked_safearray(psa);
            assert_eq!(heap::size_in(ph, 0, desc_base), None);

            // 2. FADF_DATADELETED with non-NULL pvData pointing to live heap storage + BSTR
            //    must perform descriptor-only cleanup and NEVER free pvData or its elements.
            let psa_live = SafeArrayCreateVector(VT_BSTR, 0, 1);
            assert!(!psa_live.is_null());
            let live_desc = psa_live.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let live_data = psa_live.add(16).cast::<*mut u8>().read_unaligned();
            let b_live = alloc_bstr_str("StillOwned");
            let b_live_base = bstr_base(b_live);
            live_data.cast::<*mut u16>().write_unaligned(b_live);
            let feat = psa_live.add(2).cast::<u16>().read_unaligned();
            psa_live
                .add(2)
                .cast::<u16>()
                .write_unaligned(feat | FADF_DATADELETED);
            destroy_checked_safearray(psa_live);
            assert_eq!(heap::size_in(ph, 0, live_desc), None);
            assert!(heap::size_in(ph, 0, live_data.cast()).is_some());
            assert!(heap::size_in(ph, 0, b_live_base).is_some());
            assert!(heap::free_in(ph, 0, b_live_base));
            assert!(heap::free_in(ph, 0, live_data.cast()));

            // 3. FADF_DATADELETED with pvData pointing to PAGE_NOACCESS frees only the
            //    verified descriptor without touching pvData.
            let vm_na = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS)
                .cast::<u8>();
            assert!(!vm_na.is_null());
            let psa_na = SafeArrayCreateVector(VT_BSTR, 0, 0);
            assert!(!psa_na.is_null());
            let na_desc = psa_na.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let na_feat = psa_na.add(2).cast::<u16>().read_unaligned();
            psa_na
                .add(2)
                .cast::<u16>()
                .write_unaligned(na_feat | FADF_DATADELETED);
            psa_na.add(16).cast::<*mut u8>().write_unaligned(vm_na);
            destroy_checked_safearray(psa_na);
            assert_eq!(heap::size_in(ph, 0, na_desc), None);
            assert_ne!(VirtualFree(vm_na.cast(), 0, MEM_RELEASE), 0);

            // 4. FADF_DATADELETED combined with FADF_AUTO/STATIC/EMBEDDED must never free
            //    even the descriptor.
            for unowned in [FADF_AUTO, FADF_STATIC, FADF_EMBEDDED] {
                let psa_u = SafeArrayCreateVector(VT_BSTR, 0, 0);
                assert!(!psa_u.is_null());
                let u_desc = psa_u.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
                let u_feat = psa_u.add(2).cast::<u16>().read_unaligned();
                psa_u
                    .add(2)
                    .cast::<u16>()
                    .write_unaligned(u_feat | FADF_DATADELETED | unowned);
                destroy_checked_safearray(psa_u);
                assert!(heap::size_in(ph, 0, u_desc).is_some());
                assert!(heap::free_in(ph, 0, u_desc));
            }

            // 5. Non-deleted count=0 with non-NULL pvData has unverifiable storage size
            //    and must not free either block.
            let psa_zero = SafeArrayCreateVector(VT_BSTR, 0, 0);
            assert!(!psa_zero.is_null());
            let zero_desc = psa_zero.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let raw_data = heap::alloc(16, true).cast::<u8>();
            assert!(!raw_data.is_null());
            psa_zero.add(16).cast::<*mut u8>().write_unaligned(raw_data);
            destroy_checked_safearray(psa_zero);
            assert!(heap::size_in(ph, 0, raw_data.cast()).is_some());
            assert!(heap::size_in(ph, 0, zero_desc).is_some());
            assert!(heap::free_in(ph, 0, raw_data.cast()));
            assert!(heap::free_in(ph, 0, zero_desc));
        }
    }

    #[test]
    fn verify_no_properties_matches_destroy_checked_safearray() {
        #[repr(C)]
        struct MockCloneCls {
            vtbl: *const usize,
            psa: *mut u8,
            hr: HRESULT,
            release_calls: u32,
        }

        unsafe extern "win64" fn stub_fail(_this: *mut c_void) -> HRESULT {
            E_FAIL
        }

        unsafe extern "win64" fn mock_release(this: *mut MockCloneCls) -> u32 {
            (*this).release_calls += 1;
            0
        }

        unsafe extern "win64" fn mock_get_names(
            this: *mut MockCloneCls,
            _qual: *const u16,
            _flags: i32,
            _qual_val: *mut u8,
            out_psa: *mut *mut u8,
        ) -> HRESULT {
            out_psa.write_unaligned((*this).psa);
            (*this).hr
        }

        unsafe {
            let ph = heap::process_heap();
            let mut vtbl = [stub_fail as *const () as usize; SLOT_CLASS_GET_NAMES + 1];
            vtbl[SLOT_RELEASE] = mock_release as *const () as usize;
            vtbl[SLOT_CLASS_GET_NAMES] = mock_get_names as *const () as usize;
            let vtbl = register_vtable(vtbl);

            let run = |psa: *mut u8, hr: HRESULT| -> Result<(), u32> {
                let mut obj = MockCloneCls {
                    vtbl: vtbl.as_ptr(),
                    psa,
                    hr,
                    release_calls: 0,
                };
                let cls = GuardedCom::adopt(
                    (&raw mut obj).cast::<c_void>(),
                    [SLOT_RELEASE, SLOT_CLASS_GET_NAMES],
                )
                .unwrap();
                let res = verify_no_properties(&cls);
                drop(cls);
                assert_eq!(obj.release_calls, 1);
                res
            };

            // 1. Standard empty BSTR vector -> Ok(()) and descriptor freed.
            let psa_empty = SafeArrayCreateVector(VT_BSTR, 0, 0);
            let empty_desc = psa_empty.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            assert_eq!(run(psa_empty, S_OK), Ok(()));
            assert_eq!(heap::size_in(ph, 0, empty_desc), None);

            // 2. FADF_DATADELETED empty BSTR vector -> Ok(()) and descriptor freed.
            let psa_del_empty = SafeArrayCreateVector(VT_BSTR, 0, 0);
            assert_eq!(SafeArrayDestroyData(psa_del_empty), S_OK);
            let del_empty_desc = psa_del_empty.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            assert_eq!(run(psa_del_empty, S_OK), Ok(()));
            assert_eq!(heap::size_in(ph, 0, del_empty_desc), None);

            // 3. FADF_DATADELETED empty BSTR vector with non-NULL pvData -> Ok(()),
            //    descriptor freed while pvData stays intact.
            let psa_del_ptr = SafeArrayCreateVector(VT_BSTR, 0, 0);
            assert_eq!(SafeArrayDestroyData(psa_del_ptr), S_OK);
            let del_ptr_desc = psa_del_ptr.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let keep_buf = heap::alloc(16, true).cast::<u8>();
            psa_del_ptr.add(16).cast::<*mut u8>().write_unaligned(keep_buf);
            assert_eq!(run(psa_del_ptr, S_OK), Ok(()));
            assert_eq!(heap::size_in(ph, 0, del_ptr_desc), None);
            assert!(heap::size_in(ph, 0, keep_buf.cast()).is_some());
            assert!(heap::free_in(ph, 0, keep_buf.cast()));

            // 4. Mismatched hidden_vt (FADF_HAVEVARTYPE | FADF_BSTR with VT_I4) ->
            //    rejected by BOTH verify_no_properties and destroy_checked_safearray.
            let psa_bad_vt = SafeArrayCreateVector(VT_BSTR, 0, 0);
            let bad_vt_desc = psa_bad_vt.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            psa_bad_vt.sub(4).cast::<u32>().write_unaligned(u32::from(VT_I4));
            assert_eq!(run(psa_bad_vt, S_OK), Err(ERROR_WMI_DP_FAILED));
            assert!(heap::size_in(ph, 0, bad_vt_desc).is_some());
            assert!(heap::free_in(ph, 0, bad_vt_desc));

            // 5. Unsupported feature bit (FADF_VARIANT = 0x0800) -> rejected by both.
            let psa_bad_feat = SafeArrayCreateVector(VT_BSTR, 0, 0);
            let bad_feat_desc = psa_bad_feat.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let f = psa_bad_feat.add(2).cast::<u16>().read_unaligned();
            psa_bad_feat.add(2).cast::<u16>().write_unaligned(f | 0x0800);
            assert_eq!(run(psa_bad_feat, S_OK), Err(ERROR_WMI_DP_FAILED));
            assert!(heap::size_in(ph, 0, bad_feat_desc).is_some());
            assert!(heap::free_in(ph, 0, bad_feat_desc));

            // 6. Non-deleted count=0 with non-NULL pvData -> rejected by both.
            let psa_nz = SafeArrayCreateVector(VT_BSTR, 0, 0);
            let nz_desc = psa_nz.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let nz_buf = heap::alloc(16, true).cast::<u8>();
            psa_nz.add(16).cast::<*mut u8>().write_unaligned(nz_buf);
            assert_eq!(run(psa_nz, S_OK), Err(ERROR_WMI_DP_FAILED));
            assert!(heap::size_in(ph, 0, nz_buf.cast()).is_some());
            assert!(heap::size_in(ph, 0, nz_desc).is_some());
            assert!(heap::free_in(ph, 0, nz_buf.cast()));
            assert!(heap::free_in(ph, 0, nz_desc));

            // 7. FADF_DATADELETED with count=1 -> ERROR_WMI_DP_FAILED and descriptor freed.
            let psa_del_one = SafeArrayCreateVector(VT_BSTR, 0, 1);
            assert_eq!(SafeArrayDestroyData(psa_del_one), S_OK);
            let del_one_desc = psa_del_one.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            assert_eq!(run(psa_del_one, S_OK), Err(ERROR_WMI_DP_FAILED));
            assert_eq!(heap::size_in(ph, 0, del_one_desc), None);

            // 8. Valid 1-property BSTR array -> ERROR_NOT_SUPPORTED and full cleanup.
            let psa_one = SafeArrayCreateVector(VT_BSTR, 0, 1);
            let one_desc = psa_one.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            let one_data = psa_one.add(16).cast::<*mut u8>().read_unaligned();
            let b_prop = alloc_bstr_str("Prop0");
            let b_prop_base = bstr_base(b_prop);
            one_data.cast::<*mut u16>().write_unaligned(b_prop);
            assert_eq!(run(psa_one, S_OK), Err(ERROR_NOT_SUPPORTED));
            assert_eq!(heap::size_in(ph, 0, b_prop_base), None);
            assert_eq!(heap::size_in(ph, 0, one_data.cast()), None);
            assert_eq!(heap::size_in(ph, 0, one_desc), None);

            // 9. Existing bounds preserved: count=0 with lbound=1 (ubound=0 >= 0) ->
            //    ERROR_WMI_DP_FAILED and descriptor freed.
            let psa_lb1 = SafeArrayCreateVector(VT_BSTR, 1, 0);
            let lb1_desc = psa_lb1.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            assert_eq!(run(psa_lb1, S_OK), Err(ERROR_WMI_DP_FAILED));
            assert_eq!(heap::size_in(ph, 0, lb1_desc), None);

            // 10. Non-S_OK GetNames still destroys a returned FADF_DATADELETED descriptor.
            let psa_err = SafeArrayCreateVector(VT_BSTR, 0, 1);
            assert_eq!(SafeArrayDestroyData(psa_err), S_OK);
            let err_desc = psa_err.sub(SAFEARRAY_HIDDEN_SIZE).cast::<c_void>();
            assert_eq!(run(psa_err, E_FAIL), Ok(()));
            assert_eq!(heap::size_in(ph, 0, err_desc), None);
        }
    }

    #[test]
    fn optional_name_vt_null_and_mismatched_event_version_categories() {
        const WBEM_E_NOT_FOUND: HRESULT = 0x8004_1002u32 as i32;

        #[derive(Clone, Copy)]
        enum VerSpec {
            Missing,
            Empty,
            Null,
            I2(i16),
            I4(i32),
            Ui2(u16),
            BadBstr,
            I4Array,
        }

        #[derive(Clone, Copy)]
        struct CatSpec {
            guid: &'static str,
            ver: VerSpec,
            display_null: bool,
            opcode_name_null: bool,
        }

        struct MockState {
            cats: Vec<CatSpec>,
            live_objs: usize,
            tracked_blocks: Vec<*mut c_void>,
            enum_vtbl: *const usize,
            cls_vtbl: *const usize,
            qs_vtbl: *const usize,
        }

        #[repr(C)]
        struct MockSvc {
            vtbl: *const usize,
            state: *mut MockState,
        }

        #[derive(Clone, Copy)]
        enum EnumKind {
            Providers,
            Categories,
            Events(CatSpec),
        }

        #[repr(C)]
        struct MockEnum {
            vtbl: *const usize,
            state: *mut MockState,
            kind: EnumKind,
            idx: usize,
        }

        #[derive(Clone, Copy)]
        enum ClsKind {
            Provider,
            Category(CatSpec),
            Event(CatSpec),
        }

        #[repr(C)]
        struct MockCls {
            vtbl: *const usize,
            state: *mut MockState,
            kind: ClsKind,
        }

        #[repr(C)]
        struct MockQs {
            vtbl: *const usize,
            state: *mut MockState,
            kind: ClsKind,
        }

        unsafe fn wstr_eq(mut p: *const u16, expected: &str) -> bool {
            if p.is_null() {
                return false;
            }
            for ch in expected.encode_utf16() {
                if p.read_unaligned() != ch {
                    return false;
                }
                p = p.add(1);
            }
            p.read_unaligned() == 0
        }

        unsafe extern "win64" fn stub_fail(_this: *mut c_void) -> HRESULT {
            E_FAIL
        }

        unsafe extern "win64" fn enum_release(this: *mut MockEnum) -> u32 {
            (*(*this).state).live_objs -= 1;
            drop(Box::from_raw(this));
            0
        }

        unsafe extern "win64" fn cls_release(this: *mut MockCls) -> u32 {
            (*(*this).state).live_objs -= 1;
            drop(Box::from_raw(this));
            0
        }

        unsafe extern "win64" fn qs_release(this: *mut MockQs) -> u32 {
            (*(*this).state).live_objs -= 1;
            drop(Box::from_raw(this));
            0
        }

        unsafe extern "win64" fn svc_create_class_enum(
            this: *mut MockSvc,
            superclass: *mut u16,
            _flags: i32,
            _ctx: *mut c_void,
            out_enum: *mut *mut c_void,
        ) -> HRESULT {
            let st = (*this).state;
            let kind = if wstr_eq(superclass, "EventTrace") {
                EnumKind::Providers
            } else if wstr_eq(superclass, "TestProv") {
                EnumKind::Categories
            } else if wstr_eq(superclass, "MatchedCat") {
                let Some(&cat) = (*st).cats.last() else {
                    return E_FAIL;
                };
                EnumKind::Events(cat)
            } else {
                return E_FAIL;
            };
            (*st).live_objs += 1;
            let en = Box::into_raw(Box::new(MockEnum {
                vtbl: (*st).enum_vtbl,
                state: st,
                kind,
                idx: 0,
            }));
            out_enum.write_unaligned(en.cast());
            S_OK
        }

        unsafe extern "win64" fn enum_next(
            this: *mut MockEnum,
            _timeout: i32,
            _count: u32,
            out_obj: *mut *mut c_void,
            out_ret: *mut u32,
        ) -> HRESULT {
            let st = (*this).state;
            let cls_kind = match (*this).kind {
                EnumKind::Providers => {
                    if (*this).idx == 0 {
                        (*this).idx = 1;
                        Some(ClsKind::Provider)
                    } else {
                        None
                    }
                }
                EnumKind::Categories => {
                    let i = (*this).idx;
                    if i < (*st).cats.len() {
                        (*this).idx = i + 1;
                        Some(ClsKind::Category((&(*st).cats)[i]))
                    } else {
                        None
                    }
                }
                EnumKind::Events(cat) => {
                    if (*this).idx == 0 {
                        (*this).idx = 1;
                        Some(ClsKind::Event(cat))
                    } else {
                        None
                    }
                }
            };
            let Some(kind) = cls_kind else {
                out_obj.write_unaligned(null_mut());
                out_ret.write_unaligned(0);
                return S_FALSE;
            };
            (*st).live_objs += 1;
            let cls = Box::into_raw(Box::new(MockCls {
                vtbl: (*st).cls_vtbl,
                state: st,
                kind,
            }));
            out_obj.write_unaligned(cls.cast());
            out_ret.write_unaligned(1);
            S_OK
        }

        unsafe extern "win64" fn cls_get_qs(
            this: *mut MockCls,
            out_qs: *mut *mut c_void,
        ) -> HRESULT {
            let st = (*this).state;
            (*st).live_objs += 1;
            let qs = Box::into_raw(Box::new(MockQs {
                vtbl: (*st).qs_vtbl,
                state: st,
                kind: (*this).kind,
            }));
            out_qs.write_unaligned(qs.cast());
            S_OK
        }

        unsafe extern "win64" fn cls_get(
            this: *mut MockCls,
            name: *const u16,
            _flags: i32,
            val: *mut u8,
            _ty: *mut i32,
            _flav: *mut i32,
        ) -> HRESULT {
            core::ptr::write_bytes(val, 0, VARIANT_SIZE);
            if !wstr_eq(name, "__CLASS") {
                return WBEM_E_NOT_FOUND;
            }
            let text = match (*this).kind {
                ClsKind::Provider => "TestProv",
                ClsKind::Category(_) => "MatchedCat",
                ClsKind::Event(_) => "MatchedEvt",
            };
            val.cast::<u16>().write_unaligned(VT_BSTR);
            val.add(8)
                .cast::<*mut u16>()
                .write_unaligned(alloc_bstr_str(text));
            S_OK
        }

        unsafe extern "win64" fn cls_get_names(
            _this: *mut MockCls,
            _qual: *const u16,
            _flags: i32,
            _qual_val: *mut u8,
            out_psa: *mut *mut u8,
        ) -> HRESULT {
            out_psa.write_unaligned(SafeArrayCreateVector(VT_BSTR, 0, 0));
            S_OK
        }

        unsafe extern "win64" fn cls_clone(
            this: *mut MockCls,
            out_copy: *mut *mut c_void,
        ) -> HRESULT {
            let st = (*this).state;
            (*st).live_objs += 1;
            let copy = Box::into_raw(Box::new(MockCls {
                vtbl: (*st).cls_vtbl,
                state: st,
                kind: (*this).kind,
            }));
            out_copy.write_unaligned(copy.cast());
            S_OK
        }

        unsafe extern "win64" fn qs_get(
            this: *mut MockQs,
            name: *const u16,
            _flags: i32,
            val: *mut u8,
            _flav: *mut i32,
        ) -> HRESULT {
            let st = (*this).state;
            core::ptr::write_bytes(val, 0, VARIANT_SIZE);
            match (*this).kind {
                ClsKind::Provider => {
                    if wstr_eq(name, "Guid") {
                        val.cast::<u16>().write_unaligned(VT_BSTR);
                        val.add(8)
                            .cast::<*mut u16>()
                            .write_unaligned(alloc_bstr_str("{11111111-2222-3333-4444-555555555555}"));
                        S_OK
                    } else {
                        WBEM_E_NOT_FOUND
                    }
                }
                ClsKind::Category(cat) => {
                    if wstr_eq(name, "Guid") {
                        val.cast::<u16>().write_unaligned(VT_BSTR);
                        val.add(8)
                            .cast::<*mut u16>()
                            .write_unaligned(alloc_bstr_str(cat.guid));
                        S_OK
                    } else if wstr_eq(name, "EventVersion") {
                        match cat.ver {
                            VerSpec::Missing => WBEM_E_NOT_FOUND,
                            VerSpec::Empty => {
                                val.cast::<u16>().write_unaligned(VT_EMPTY);
                                S_OK
                            }
                            VerSpec::Null => {
                                val.cast::<u16>().write_unaligned(VT_NULL);
                                S_OK
                            }
                            VerSpec::I2(v) => {
                                val.cast::<u16>().write_unaligned(VT_I2);
                                val.add(8).cast::<i16>().write_unaligned(v);
                                S_OK
                            }
                            VerSpec::I4(v) => {
                                val.cast::<u16>().write_unaligned(VT_I4);
                                val.add(8).cast::<i32>().write_unaligned(v);
                                S_OK
                            }
                            VerSpec::Ui2(v) => {
                                val.cast::<u16>().write_unaligned(VT_UI2);
                                val.add(8).cast::<u16>().write_unaligned(v);
                                S_OK
                            }
                            VerSpec::BadBstr => {
                                let b = alloc_bstr_str("not-a-version");
                                (*st).tracked_blocks.push(bstr_base(b));
                                val.cast::<u16>().write_unaligned(VT_BSTR);
                                val.add(8).cast::<*mut u16>().write_unaligned(b);
                                S_OK
                            }
                            VerSpec::I4Array => {
                                let psa = SafeArrayCreateVector(VT_I4, 0, 2);
                                (*st)
                                    .tracked_blocks
                                    .push(psa.sub(SAFEARRAY_HIDDEN_SIZE).cast());
                                (*st)
                                    .tracked_blocks
                                    .push(psa.add(16).cast::<*mut c_void>().read_unaligned());
                                val.cast::<u16>().write_unaligned(VT_ARRAY | VT_I4);
                                val.add(8).cast::<*mut u8>().write_unaligned(psa);
                                S_OK
                            }
                        }
                    } else if wstr_eq(name, "DisplayName") {
                        if cat.display_null {
                            // Non-zero garbage payload must never be dereferenced for VT_NULL.
                            val.cast::<u16>().write_unaligned(VT_NULL);
                            val.add(8).cast::<usize>().write_unaligned(0xdead_beefusize);
                            S_OK
                        } else {
                            val.cast::<u16>().write_unaligned(VT_BSTR);
                            val.add(8)
                                .cast::<*mut u16>()
                                .write_unaligned(alloc_bstr_str("TaskOk"));
                            S_OK
                        }
                    } else {
                        WBEM_E_NOT_FOUND
                    }
                }
                ClsKind::Event(cat) => {
                    if wstr_eq(name, "EventType") {
                        val.cast::<u16>().write_unaligned(VT_I2);
                        val.add(8).cast::<i16>().write_unaligned(42);
                        S_OK
                    } else if wstr_eq(name, "EventTypeName") {
                        if cat.opcode_name_null {
                            val.cast::<u16>().write_unaligned(VT_NULL);
                            val.add(8).cast::<usize>().write_unaligned(0xbaad_f00dusize);
                            S_OK
                        } else {
                            val.cast::<u16>().write_unaligned(VT_BSTR);
                            val.add(8)
                                .cast::<*mut u16>()
                                .write_unaligned(alloc_bstr_str("OpOk"));
                            S_OK
                        }
                    } else {
                        WBEM_E_NOT_FOUND
                    }
                }
            }
        }

        unsafe {
            let ph = heap::process_heap();
            let mut svc_vtbl = [stub_fail as *const () as usize; SLOT_SVC_CREATE_CLASS_ENUM + 1];
            svc_vtbl[SLOT_SVC_CREATE_CLASS_ENUM] = svc_create_class_enum as *const () as usize;
            let svc_vtbl = register_vtable(svc_vtbl);

            let mut enum_vtbl = [stub_fail as *const () as usize; SLOT_ENUM_NEXT + 1];
            enum_vtbl[SLOT_RELEASE] = enum_release as *const () as usize;
            enum_vtbl[SLOT_ENUM_NEXT] = enum_next as *const () as usize;
            let enum_vtbl = register_vtable(enum_vtbl);

            let mut cls_vtbl = [stub_fail as *const () as usize; SLOT_CLASS_CLONE + 1];
            cls_vtbl[SLOT_RELEASE] = cls_release as *const () as usize;
            cls_vtbl[SLOT_CLASS_GET_QUALIFIER_SET] = cls_get_qs as *const () as usize;
            cls_vtbl[SLOT_CLASS_GET] = cls_get as *const () as usize;
            cls_vtbl[SLOT_CLASS_GET_NAMES] = cls_get_names as *const () as usize;
            cls_vtbl[SLOT_CLASS_CLONE] = cls_clone as *const () as usize;
            let cls_vtbl = register_vtable(cls_vtbl);

            let mut qs_vtbl = [stub_fail as *const () as usize; SLOT_QUALIFIER_GET + 1];
            qs_vtbl[SLOT_RELEASE] = qs_release as *const () as usize;
            qs_vtbl[SLOT_QUALIFIER_GET] = qs_get as *const () as usize;
            let qs_vtbl = register_vtable(qs_vtbl);

            let target_str = "{57401122-3344-5566-7788-99aabbccddee}";
            let target_guid = parse_guid(target_str).unwrap();

            let run_query = |cats: Vec<CatSpec>, ver: u8| {
                let mut state = MockState {
                    cats,
                    live_objs: 0,
                    tracked_blocks: Vec::new(),
                    enum_vtbl: enum_vtbl.as_ptr(),
                    cls_vtbl: cls_vtbl.as_ptr(),
                    qs_vtbl: qs_vtbl.as_ptr(),
                };
                let mut svc = MockSvc {
                    vtbl: svc_vtbl.as_ptr(),
                    state: &raw mut state,
                };
                let res = query((&raw mut svc).cast::<c_void>(), target_guid, ver);
                assert_eq!(state.live_objs, 0);
                for blk in state.tracked_blocks {
                    assert_eq!(heap::size_in(ph, 0, blk), None);
                }
                res
            };

            // 1. Mismatched EventVersion categories (overflowing I4/UI2, VT_NULL, non-numeric
            //    BSTR, SAFEARRAY) are skipped and cleaned up, reaching the matching category;
            //    optional DisplayName/EventTypeName VT_NULL become None without failing.
            let ev = run_query(
                vec![
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::I4(70_000),
                        display_null: false,
                        opcode_name_null: false,
                    },
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::Ui2(40_000),
                        display_null: false,
                        opcode_name_null: false,
                    },
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::Null,
                        display_null: false,
                        opcode_name_null: false,
                    },
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::BadBstr,
                        display_null: false,
                        opcode_name_null: false,
                    },
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::I4Array,
                        display_null: false,
                        opcode_name_null: false,
                    },
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::I2(3),
                        display_null: true,
                        opcode_name_null: true,
                    },
                ],
                3,
            )
            .unwrap();
            assert_eq!(ev.provider_name, "TestProv");
            assert_eq!(ev.task, None);
            assert_eq!(ev.opcode, 42);
            assert_eq!(ev.opcode_name, None);

            // 2. When every matching-GUID category has an unconvertible/mismatched EventVersion,
            //    query returns ERROR_TDH_NO_MATCH_VERSION (0xC007FF01), not ERROR_NOT_FOUND.
            let miss = run_query(
                vec![
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::I4(70_000),
                        display_null: false,
                        opcode_name_null: false,
                    },
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::Null,
                        display_null: false,
                        opcode_name_null: false,
                    },
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::BadBstr,
                        display_null: false,
                        opcode_name_null: false,
                    },
                    CatSpec {
                        guid: target_str,
                        ver: VerSpec::I4Array,
                        display_null: false,
                        opcode_name_null: false,
                    },
                ],
                3,
            );
            assert!(matches!(miss, Err(ERROR_TDH_NO_MATCH_VERSION)));

            // 3. VT_EMPTY EventVersion coerces to 0 (matching version 0, mismatching version 3).
            let ev0 = run_query(
                vec![CatSpec {
                    guid: target_str,
                    ver: VerSpec::Empty,
                    display_null: true,
                    opcode_name_null: false,
                }],
                0,
            )
            .unwrap();
            assert_eq!(ev0.task, None);
            assert_eq!(ev0.opcode_name.as_deref(), Some("OpOk"));

            let miss_empty = run_query(
                vec![CatSpec {
                    guid: target_str,
                    ver: VerSpec::Empty,
                    display_null: false,
                    opcode_name_null: false,
                }],
                3,
            );
            assert!(matches!(miss_empty, Err(ERROR_TDH_NO_MATCH_VERSION)));

            // 4. Absent EventVersion qualifier matches any requested version.
            let ev_any = run_query(
                vec![CatSpec {
                    guid: target_str,
                    ver: VerSpec::Missing,
                    display_null: false,
                    opcode_name_null: true,
                }],
                7,
            )
            .unwrap();
            assert_eq!(ev_any.task.as_deref(), Some("TaskOk"));
            assert_eq!(ev_any.opcode_name, None);
        }
    }
}
