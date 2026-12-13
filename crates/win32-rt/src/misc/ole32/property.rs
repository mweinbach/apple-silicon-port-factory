//! Caller-allocated SERIALIZEDPROPERTYVALUE conversions. Adapted from Wine
//! 12.0-rc2 dlls/ole32/stg_prop.c and tests/propvariant.c, MS-OLEPS §2.15,
//! and the Windows SDK propidl.h IMemoryAllocator contract.
//! Copyright 1999 Francis Beaudet, Sylvain St-Germain and Thuy Nguyen,
//! 2005-06 Mike McCormack and 2005 Juan Lang. LGPL-2.1-or-later.

use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::string::{GetACP, MultiByteToWideChar, WideCharToMultiByte};
use crate::misc::{combase, oleaut32, propsys};
use crate::types::{E_NOTIMPL, E_OUTOFMEMORY};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const INVALID_PARAMETER: u32 = 0xc000000d;
const NO_MEMORY: u32 = 0xc0000017;
const NOT_SUPPORTED: u32 = 0xc00000bb;
const UNICODE: u32 = 1200;
const UTF8: u32 = 65001;
const VT_NULL: u16 = 1;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_DECIMAL: u16 = 14;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_BLOB: u16 = 65;
const VT_BLOB_OBJECT: u16 = 70;
const VT_CF: u16 = 71;
const VT_CLSID: u16 = 72;
const VT_VECTOR: u16 = 0x1000;
const MAX_DEPTH: usize = 16;
const MAX_LEN: usize = u32::MAX as usize;
type Result<T> = std::result::Result<T, u32>;

fn unsupported(vt: u16) -> u32 {
    log::warn!("StgConvert property conversion does not support VARTYPE {vt:#06x} in flat storage");
    NOT_SUPPORTED
}

fn span(ptr: *const u8, len: usize, write: bool) -> Result<()> {
    if len != 0
        && (ptr.is_null()
            || len > MAX_LEN
            || (ptr as usize).checked_add(len).is_none()
            || inaccessible(ptr as usize, len, write).is_some())
    {
        return Err(INVALID_PARAMETER);
    }
    Ok(())
}

fn product(a: usize, b: usize) -> Result<usize> {
    a.checked_mul(b)
        .filter(|&v| v <= MAX_LEN)
        .ok_or(INVALID_PARAMETER)
}

fn width(t: u16) -> Result<usize> {
    match t {
        16 | 17 => Ok(1),
        2 | 18 | VT_BOOL => Ok(2),
        3 | 4 | 10 | 19 | 22 | 23 => Ok(4),
        5 | 6 | 7 | 20 | 21 | 64 => Ok(8),
        VT_CLSID => Ok(16),
        _ => Err(unsupported(t)),
    }
}

fn zeros<T: Default + Clone>(n: usize) -> Result<Vec<T>> {
    product(n, size_of::<T>())?;
    let mut value = Vec::new();
    value.try_reserve_exact(n).map_err(|_| NO_MEMORY)?;
    value.resize(n, T::default());
    Ok(value)
}

fn append(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_LEN - out.len() {
        return Err(INVALID_PARAMETER);
    }
    out.try_reserve(bytes.len()).map_err(|_| NO_MEMORY)?;
    out.extend_from_slice(bytes);
    Ok(())
}

unsafe fn to_wide(cp: u32, bytes: &[u8]) -> Result<Vec<u16>> {
    if cp == UNICODE {
        if bytes.len() % 2 != 0 {
            return Err(INVALID_PARAMETER);
        }
        let mut out = zeros::<u16>(bytes.len() / 2)?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.as_mut_ptr().cast(), bytes.len());
        return Ok(out);
    }
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let n = i32::try_from(bytes.len()).map_err(|_| INVALID_PARAMETER)?;
    let flags = if cp == UTF8 { 8 } else { 0 };
    let call = |out, cap| MultiByteToWideChar(cp, flags, bytes.as_ptr(), n, out, cap);
    let count = call(null_mut(), 0);
    if count <= 0 {
        return Err(INVALID_PARAMETER);
    }
    let mut units = zeros(count as usize)?;
    if call(units.as_mut_ptr(), count) != count {
        return Err(INVALID_PARAMETER);
    }
    Ok(units)
}

unsafe fn from_wide(cp: u32, units: &[u16]) -> Result<Vec<u8>> {
    if cp == UNICODE {
        let mut out = zeros(product(units.len(), 2)?)?;
        std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), out.as_mut_ptr(), out.len());
        return Ok(out);
    }
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let n = i32::try_from(units.len()).map_err(|_| INVALID_PARAMETER)?;
    let flags = if cp == UTF8 { 0x80 } else { 0 };
    let call =
        |out, cap| WideCharToMultiByte(cp, flags, units.as_ptr(), n, out, cap, null(), null_mut());
    let count = call(null_mut(), 0);
    if count <= 0 {
        return Err(INVALID_PARAMETER);
    }
    let mut bytes = zeros(count as usize)?;
    if call(bytes.as_mut_ptr(), count) != count {
        return Err(INVALID_PARAMETER);
    }
    Ok(bytes)
}

// The simple-property layout is identical to propsys. Preflight every
// nested guest span before using its encoder. BSTR, LPSTR and mixed vector
// packets use this API's explicit code page.
unsafe fn encode(value: *const u8, cp: u32, depth: usize) -> Result<Vec<u8>> {
    if depth > MAX_DEPTH {
        return Err(INVALID_PARAMETER);
    }
    span(value, 24, false)?;
    let vt = value.cast::<u16>().read_unaligned();
    let field = value.add(8);
    let vector = vt & VT_VECTOR != 0;
    let t = vt & !VT_VECTOR;
    let (count, data) = if vector {
        (
            field.cast::<u32>().read_unaligned() as usize,
            value.add(16).cast::<*const u8>().read_unaligned(),
        )
    } else if matches!(t, VT_CLSID | VT_CF) {
        (1, field.cast::<*const u8>().read_unaligned())
    } else {
        (1, field)
    };
    match t {
        0 | VT_NULL | VT_DECIMAL if !vector => {}
        VT_BLOB | VT_BLOB_OBJECT if !vector => {
            let len = field.cast::<u32>().read_unaligned() as usize;
            span(
                value.add(16).cast::<*const u8>().read_unaligned(),
                len,
                false,
            )?;
        }
        VT_CF => {
            span(data, product(count, 16)?, false)?;
            for i in 0..count {
                let clip = data.add(16 * i);
                let len = clip
                    .cast::<u32>()
                    .read_unaligned()
                    .checked_sub(4)
                    .ok_or(INVALID_PARAMETER)?;
                span(
                    clip.add(8).cast::<*const u8>().read_unaligned(),
                    len as usize,
                    false,
                )?;
            }
        }
        VT_BSTR | VT_LPSTR | VT_LPWSTR | VT_VARIANT => {
            if !vector && t == VT_VARIANT {
                return Err(INVALID_PARAMETER);
            }
            let stride = if t == VT_VARIANT { 24 } else { 8 };
            span(data, product(count, stride)?, false)?;
            let mut out = (vt as u32).to_le_bytes().to_vec();
            if vector {
                append(&mut out, &(count as u32).to_le_bytes())?;
            }
            for i in 0..count {
                let entry = data.add(stride * i);
                if t == VT_VARIANT {
                    append(&mut out, &encode(entry, cp, depth + 1)?)?;
                    continue;
                }
                let ptr = entry.cast::<*const u8>().read_unaligned();
                if ptr.is_null() {
                    append(&mut out, &0u32.to_le_bytes())?;
                    continue;
                }
                let mut units = match t {
                    VT_BSTR => {
                        let prefix = ptr.wrapping_sub(4);
                        span(prefix, 4, false)?;
                        let len = prefix.cast::<u32>().read_unaligned() as usize;
                        span(ptr, len, false)?;
                        to_wide(UNICODE, std::slice::from_raw_parts(ptr, len))?
                    }
                    VT_LPSTR => {
                        let bytes = read_terminated_bytes::<1>(ptr as usize, MAX_LEN)
                            .map_err(|_| INVALID_PARAMETER)?;
                        to_wide(GetACP(), &bytes)?
                    }
                    _ => {
                        let bytes = read_terminated_bytes::<2>(ptr as usize, MAX_LEN / 2)
                            .map_err(|_| INVALID_PARAMETER)?;
                        to_wide(UNICODE, &bytes)?
                    }
                };
                units.push(0);
                let data = from_wide(if t == VT_LPWSTR { UNICODE } else { cp }, &units)?;
                let len = if t == VT_LPWSTR {
                    units.len()
                } else {
                    data.len()
                };
                append(&mut out, &(len as u32).to_le_bytes())?;
                append(&mut out, &data)?;
                append(&mut out, &[0; 3][..(4 - data.len() % 4) % 4])?;
            }
            return Ok(out);
        }
        22 | 23 if vector => return Err(INVALID_PARAMETER),
        _ => span(data, product(count, width(t)?)?, false)?,
    }
    propsys::encode_property(value).map_err(|hr| match hr {
        E_OUTOFMEMORY => NO_MEMORY,
        E_NOTIMPL => NOT_SUPPORTED,
        _ => INVALID_PARAMETER,
    })
}

unsafe fn serialize(
    value: *const u8,
    cp: u32,
    buffer: *mut u8,
    pcb: *mut u32,
    reserved: u8,
) -> Result<*mut u8> {
    span(pcb.cast(), 4, true)?;
    if reserved != 0 {
        return Err(INVALID_PARAMETER);
    }
    let bytes = encode(value, cp, 0)?;
    let capacity = if buffer.is_null() {
        0
    } else {
        pcb.read_unaligned() as usize
    };
    pcb.write_unaligned(bytes.len() as u32);
    if buffer.is_null() || bytes.len() > capacity {
        return Ok(null_mut());
    }
    span(buffer, bytes.len(), true)?;
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
    Ok(buffer)
}

pub unsafe extern "win64" fn StgConvertVariantToProperty(
    value: *const u8,
    codepage: u16,
    buffer: *mut u8,
    pcb: *mut u32,
    _property_id: u32,
    reserved: u8,
    _indirect_count: *mut u32,
) -> *mut u8 {
    // Only indirect storage entries consume a property ID or increment
    // pcIndirect. Flat values leave the caller's running count intact.
    match serialize(value, codepage as u32, buffer, pcb, reserved) {
        Ok(p) => p,
        Err(code) => {
            crate::unwind::raise_export_exception(
                StgConvertVariantToProperty as *const () as usize,
                "ole32.dll",
                "StgConvertVariantToProperty",
                code,
                &[],
            );
            null_mut()
        }
    }
}

// Decode to a native snapshot before the first IMemoryAllocator callback.
// The input API has no length argument. Prefer the exact tracked block size
// when available, otherwise check each mapping as the cursor advances.
struct Reader {
    base: *const u8,
    offset: usize,
    limit: usize,
    cp: u32,
}

enum Field {
    Data(Node),
    String(Vec<u16>),
}

#[derive(Default)]
struct Node {
    bytes: Vec<u8>,
    fields: Vec<(usize, Field)>,
}

impl Node {
    fn sized(n: usize) -> Result<Self> {
        Ok(Self {
            bytes: zeros(n)?,
            fields: Vec::new(),
        })
    }

    fn set(&mut self, offset: usize, data: &[u8]) {
        self.bytes[offset..offset + data.len()].copy_from_slice(data);
    }

    fn data(&mut self, offset: usize, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.fields.push((
                offset,
                Field::Data(Node {
                    bytes,
                    fields: Vec::new(),
                }),
            ));
        }
    }

    fn inline(&mut self, offset: usize, other: Node) {
        self.set(offset, &other.bytes);
        self.fields
            .extend(other.fields.into_iter().map(|(i, f)| (i + offset, f)));
    }
}

impl Reader {
    fn check(&self, n: usize) -> Result<()> {
        if n > self.limit.saturating_sub(self.offset) {
            return Err(INVALID_PARAMETER);
        }
        span(self.base.wrapping_add(self.offset), n, false)
    }

    unsafe fn dword(&mut self) -> Result<u32> {
        self.check(4)?;
        let value = self.base.add(self.offset).cast::<u32>().read_unaligned();
        self.offset += 4;
        Ok(value)
    }

    unsafe fn payload(&mut self, n: usize) -> Result<Vec<u8>> {
        let padded = (n + 3) & !3;
        self.check(padded)?;
        let mut data = zeros(n)?;
        std::ptr::copy_nonoverlapping(self.base.add(self.offset), data.as_mut_ptr(), n);
        self.offset += padded;
        Ok(data)
    }

    unsafe fn string(&mut self, t: u16, out: &mut Node, offset: usize) -> Result<()> {
        let n = self.dword()? as usize;
        if n == 0 {
            return Ok(());
        }
        let wide = t == VT_LPWSTR;
        let bytes = self.payload(if wide { product(n, 2)? } else { n })?;
        let mut units = to_wide(if wide { UNICODE } else { self.cp }, &bytes)?;
        if units.pop() != Some(0) {
            return Err(INVALID_PARAMETER);
        }
        if t == VT_BSTR {
            out.fields.push((offset, Field::String(units)));
        } else {
            if units.contains(&0) {
                return Err(INVALID_PARAMETER);
            }
            units.push(0);
            out.data(
                offset,
                from_wide(if wide { UNICODE } else { GetACP() }, &units)?,
            );
        }
        Ok(())
    }

    unsafe fn value(&mut self, depth: usize) -> Result<Node> {
        if depth > MAX_DEPTH {
            return Err(INVALID_PARAMETER);
        }
        let vt = u16::try_from(self.dword()?).map_err(|_| INVALID_PARAMETER)?;
        let mut result = Node::sized(24)?;
        result.set(0, &vt.to_le_bytes());
        match vt {
            0 | VT_NULL => return Ok(result),
            VT_DECIMAL => {
                let data = self.payload(16)?;
                if data[..2] != [0; 2] || data[2] > 28 || !matches!(data[3], 0 | 128) {
                    return Err(INVALID_PARAMETER);
                }
                result.set(2, &data[2..]);
                return Ok(result);
            }
            VT_BLOB | VT_BLOB_OBJECT => {
                let size = self.dword()?;
                result.set(8, &size.to_le_bytes());
                result.data(16, self.payload(size as usize)?);
                return Ok(result);
            }
            VT_CLSID => {
                result.data(8, self.payload(16)?);
                return Ok(result);
            }
            VT_VARIANT => return Err(INVALID_PARAMETER),
            _ => {}
        }
        let vector = vt & VT_VECTOR != 0;
        let t = vt & !VT_VECTOR;
        let count = if vector {
            let n = self.dword()?;
            result.set(8, &n.to_le_bytes());
            n as usize
        } else {
            1
        };
        match t {
            VT_LPSTR | VT_LPWSTR | VT_BSTR | VT_VARIANT | VT_CF => {
                // A variable-size member carries at least one DWORD. Avoid
                // allocating the count-sized pointer table for a short input.
                self.check(product(count, if t == VT_CF { 8 } else { 4 })?)?;
                let stride = match t {
                    VT_VARIANT => 24,
                    VT_CF => 16,
                    _ => 8,
                };
                let mut data = Node::sized(product(count, stride)?)?;
                for i in 0..count {
                    let offset = i * stride;
                    match t {
                        VT_CF => {
                            let n = self.dword()?;
                            let payload = n.checked_sub(4).ok_or(INVALID_PARAMETER)?;
                            data.set(offset, &n.to_le_bytes());
                            data.set(offset + 4, &self.dword()?.to_le_bytes());
                            data.data(offset + 8, self.payload(payload as usize)?);
                        }
                        VT_VARIANT => data.inline(offset, self.value(depth + 1)?),
                        _ => self.string(t, &mut data, offset)?,
                    }
                }
                if vector || t == VT_CF {
                    if count != 0 {
                        result
                            .fields
                            .push((if vector { 16 } else { 8 }, Field::Data(data)));
                    }
                } else {
                    result.inline(8, data);
                }
            }
            22 | 23 if vector => return Err(INVALID_PARAMETER),
            _ => {
                let bytes = self.payload(product(width(t)?, count)?)?;
                if t == VT_BOOL
                    && bytes
                        .chunks_exact(2)
                        .any(|b| b != [0, 0] && b != [255, 255])
                {
                    return Err(INVALID_PARAMETER);
                }
                if vector {
                    result.data(16, bytes);
                } else {
                    result.set(8, &bytes);
                }
            }
        }
        Ok(result)
    }
}

enum Allocation {
    Bytes(*mut u8, usize, Vec<u8>),
    Bstr(*mut u16),
}

struct Publication {
    allocator: *mut c_void,
    pending: Vec<Allocation>,
    ranges: BTreeMap<usize, usize>,
    committed: bool,
}

impl Drop for Publication {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        unsafe {
            for allocation in self.pending.drain(..).rev() {
                match allocation {
                    Allocation::Bstr(p) => oleaut32::SysFreeString(p),
                    Allocation::Bytes(p, free, _) => {
                        crate::call_guest8(free, self.allocator as u64, p as u64, 0, 0, 0, 0, 0, 0);
                    }
                }
            }
        }
    }
}

impl Publication {
    unsafe fn materialize(&mut self, node: Node) -> Result<Vec<u8>> {
        let mut bytes = node.bytes;
        for (offset, field) in node.fields {
            self.pending.try_reserve(1).map_err(|_| NO_MEMORY)?;
            let pointer = match field {
                Field::String(units) => {
                    let p = oleaut32::SysAllocStringLen(units.as_ptr(), units.len() as u32);
                    if p.is_null() {
                        return Err(NO_MEMORY);
                    }
                    self.pending.push(Allocation::Bstr(p));
                    p as usize
                }
                Field::Data(data) => {
                    let data = self.materialize(data)?;
                    // IMemoryAllocator is a C++ interface with Allocate and
                    // Free at slots zero and one. There is no IUnknown prefix.
                    let alloc = combase::interface::method(self.allocator, 0)
                        .map_err(|_| INVALID_PARAMETER)?;
                    let free = combase::interface::method(self.allocator, 1)
                        .map_err(|_| INVALID_PARAMETER)?;
                    let p = crate::call_guest8(
                        alloc,
                        self.allocator as u64,
                        data.len() as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ) as *mut u8;
                    if p.is_null() {
                        return Err(NO_MEMORY);
                    }
                    // Allocate must return independent storage. A second
                    // claim on the same block cannot be freed twice or
                    // published as two independently owned PROPVARIANTs.
                    // The caller's root variant is also reserved.
                    let start = p as usize;
                    let end = start.checked_add(data.len()).ok_or(INVALID_PARAMETER)?;
                    if self
                        .ranges
                        .range(..end)
                        .next_back()
                        .is_some_and(|(_, &prior_end)| prior_end > start)
                    {
                        return Err(INVALID_PARAMETER);
                    }
                    self.ranges.insert(start, end);
                    self.pending.push(Allocation::Bytes(p, free, data));
                    p as usize
                }
            };
            bytes[offset..offset + 8].copy_from_slice(&pointer.to_le_bytes());
        }
        Ok(bytes)
    }

    unsafe fn publish(&mut self, root: Node, out: *mut u8) -> Result<()> {
        let bytes = self.materialize(root)?;
        // No guest callbacks between final output validation and commit.
        span(out, 24, true)?;
        for allocation in &self.pending {
            if let Allocation::Bytes(p, _, data) = allocation {
                span(*p, data.len(), true)?;
            }
        }
        for allocation in &self.pending {
            if let Allocation::Bytes(p, _, data) = allocation {
                std::ptr::copy_nonoverlapping(data.as_ptr(), *p, data.len());
            }
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
        self.committed = true;
        Ok(())
    }
}

unsafe fn deserialize(
    source: *const u8,
    cp: u32,
    out: *mut u8,
    allocator: *mut c_void,
) -> Result<()> {
    span(source, 4, false)?;
    span(out, 24, true)?;
    let limit = combase::malloc::extent(source.cast_mut().cast())
        .unwrap_or(MAX_LEN)
        .min(MAX_LEN);
    let mut reader = Reader {
        base: source,
        offset: 0,
        limit,
        cp,
    };
    let root = reader.value(0)?;
    let mut publication = Publication {
        allocator,
        pending: Vec::new(),
        ranges: BTreeMap::from([(out as usize, out as usize + 24)]),
        committed: false,
    };
    publication.publish(root, out)
}

pub unsafe extern "win64" fn StgConvertPropertyToVariant(
    source: *const u8,
    codepage: u16,
    out: *mut u8,
    allocator: *mut c_void,
) -> u8 {
    if let Err(code) = deserialize(source, codepage as u32, out, allocator) {
        if span(out, 24, true).is_ok() {
            std::ptr::write_bytes(out, 0, 24);
        }
        crate::unwind::raise_export_exception(
            StgConvertPropertyToVariant as *const () as usize,
            "ole32.dll",
            "StgConvertPropertyToVariant",
            code,
            &[],
        );
    }
    // BOOLEAN identifies an indirect property. All supported flat records,
    // including strings and vectors, return FALSE on success.
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree, PropVariantClear};
    use crate::types::S_OK;
    use std::sync::OnceLock;

    #[repr(C)]
    struct Allocator {
        table: *const usize,
        allocs: u32,
        releases: u32,
        fail_at: u32,
    }

    unsafe extern "win64" fn alloc(this: *mut Allocator, size: u32) -> *mut c_void {
        (*this).allocs += 1;
        if (*this).allocs == (*this).fail_at {
            null_mut()
        } else {
            CoTaskMemAlloc(size as usize)
        }
    }
    unsafe extern "win64" fn free(this: *mut Allocator, p: *mut c_void) {
        (*this).releases += 1;
        CoTaskMemFree(p)
    }
    impl Allocator {
        fn new(fail_at: u32) -> Self {
            static TABLE: OnceLock<[usize; 2]> = OnceLock::new();
            let table = crate::com::register_vtable_once(&TABLE, || {
                [alloc as *const () as usize, free as *const () as usize]
            });
            Self {
                table,
                allocs: 0,
                releases: 0,
                fail_at,
            }
        }
        fn ptr(&mut self) -> *mut c_void {
            std::ptr::from_mut(self).cast()
        }
    }

    #[test]
    fn unaligned_codepage_packets_and_size_queries() {
        unsafe {
            let mut storage = [0xa5u8; 26];
            let pv = storage.as_mut_ptr().add(1);
            let mut scratch = [0x5au8; 34];
            let buffer = scratch.as_mut_ptr().add(1);
            let mut count = [0xccu8; 6];
            let pcb = count.as_mut_ptr().add(1).cast::<u32>();
            let mut indirect = 21u32;
            let mut allocator = Allocator::new(0);
            let unicode = [
                8u8, 0, 0, 0, 10, 0, 0, 0, 116, 0, 101, 0, 115, 0, 116, 0, 0, 0, 0, 0,
            ];
            let utf8 = [8u8, 0, 0, 0, 5, 0, 0, 0, 116, 101, 115, 116, 0, 0, 0, 0];
            let scalar = [3u8, 0, 0, 0, 0xef, 0xcd, 0xab, 0xfe];
            for (cp, packet) in [
                (1200u16, unicode.as_slice()),
                (65001, utf8.as_slice()),
                (1200, scalar.as_slice()),
            ] {
                assert_eq!(
                    StgConvertPropertyToVariant(packet.as_ptr(), cp, pv, allocator.ptr()),
                    0
                );
                assert_eq!(pv.cast::<u16>().read_unaligned(), packet[0] as u16);
                assert_eq!(
                    StgConvertVariantToProperty(pv, cp, null_mut(), pcb, 0, 0, &mut indirect),
                    null_mut()
                );
                assert_eq!(pcb.read_unaligned() as usize, packet.len());
                assert_eq!(
                    StgConvertVariantToProperty(pv, cp, buffer, pcb, 0, 0, &mut indirect),
                    buffer
                );
                assert_eq!(&scratch[1..1 + packet.len()], packet);
                assert_eq!(
                    (
                        storage[0],
                        storage[25],
                        count[0],
                        count[5],
                        scratch[0],
                        scratch[33]
                    ),
                    (0xa5, 0xa5, 0xcc, 0xcc, 0x5a, 0x5a)
                );
                assert_eq!(indirect, 21);
                assert_eq!(PropVariantClear(pv), S_OK);
            }
            assert_eq!(allocator.allocs, 0);
        }
    }

    #[test]
    fn allocator_alias_is_never_published_or_freed_twice() {
        #[repr(C)]
        struct Shared {
            table: *const usize,
            storage: *mut u8,
            releases: u32,
        }
        unsafe extern "win64" fn repeated(this: *mut Shared, _size: u32) -> *mut u8 {
            (*this).storage
        }
        unsafe extern "win64" fn release(this: *mut Shared, _buffer: *mut u8) {
            (*this).releases += 1;
        }
        unsafe {
            static TABLE: OnceLock<[usize; 2]> = OnceLock::new();
            let table = crate::com::register_vtable_once(&TABLE, || {
                [
                    repeated as *const () as usize,
                    release as *const () as usize,
                ]
            });
            let words = [0x101fu32, 2, 2, 0x61, 2, 0x62];
            let mut output = [0x5au8; 24];
            let mut scratch = [0xa5u8; 32];
            for (storage, releases) in [(scratch.as_mut_ptr(), 1), (output.as_mut_ptr(), 0)] {
                let mut allocator = Shared {
                    table,
                    storage,
                    releases: 0,
                };
                assert_eq!(
                    deserialize(
                        words.as_ptr().cast(),
                        UNICODE,
                        output.as_mut_ptr(),
                        std::ptr::from_mut(&mut allocator).cast()
                    ),
                    Err(INVALID_PARAMETER)
                );
                assert_eq!(allocator.releases, releases);
                assert_eq!(output, [0x5a; 24]);
                assert_eq!(scratch, [0xa5; 32]);
            }
        }
    }

    #[test]
    fn nested_allocator_rollback_and_owned_reencoding() {
        unsafe {
            let input: [u32; 10] = [0x100c, 2, 3, 23, 0x101f, 2, 2, 0x61, 2, 0x62];
            let mut out = [0xa5u8; 24];
            let mut allocator = Allocator::new(3);
            assert_eq!(
                deserialize(
                    input.as_ptr().cast(),
                    UNICODE,
                    out.as_mut_ptr(),
                    allocator.ptr()
                ),
                Err(NO_MEMORY)
            );
            assert_eq!((allocator.allocs, allocator.releases), (3, 2));
            assert_eq!(out, [0xa5; 24]);
            let mut allocator = Allocator::new(0);
            assert_eq!(
                deserialize(
                    input.as_ptr().cast(),
                    UNICODE,
                    out.as_mut_ptr(),
                    allocator.ptr()
                ),
                Ok(())
            );
            assert_eq!((allocator.allocs, allocator.releases), (4, 0));
            assert_eq!(
                encode(out.as_ptr(), UNICODE, 0).unwrap().as_slice(),
                std::slice::from_raw_parts(input.as_ptr().cast::<u8>(), 40)
            );
            assert_eq!(PropVariantClear(out.as_mut_ptr()), S_OK);
        }
    }

    #[test]
    fn truncated_and_unsupported_storage_do_not_publish() {
        unsafe {
            let truncated = CoTaskMemAlloc(8).cast::<u8>();
            assert!(!truncated.is_null());
            truncated.cast::<[u32; 2]>().write_unaligned([0x1010, 4]);
            let mut allocator = Allocator::new(0);
            let mut out = [0xa5u8; 24];
            assert_eq!(
                deserialize(truncated, UNICODE, out.as_mut_ptr(), allocator.ptr()),
                Err(INVALID_PARAMETER)
            );
            CoTaskMemFree(truncated.cast());
            let invalid = [66u32];
            assert_eq!(
                deserialize(
                    invalid.as_ptr().cast(),
                    UNICODE,
                    out.as_mut_ptr(),
                    allocator.ptr()
                ),
                Err(NOT_SUPPORTED)
            );
            let invalid = [0x1013u32, u32::MAX];
            assert_eq!(
                deserialize(
                    invalid.as_ptr().cast(),
                    UNICODE,
                    out.as_mut_ptr(),
                    allocator.ptr()
                ),
                Err(INVALID_PARAMETER)
            );
            let invalid = [VT_BSTR as u32, 3, 0];
            assert_eq!(
                deserialize(
                    invalid.as_ptr().cast(),
                    UNICODE,
                    out.as_mut_ptr(),
                    allocator.ptr()
                ),
                Err(INVALID_PARAMETER)
            );
            assert_eq!(allocator.allocs, 0);
            assert_eq!(out, [0xa5; 24]);
            let mut pv = [0u8; 24];
            pv[0] = 3;
            let mut cap = 7;
            assert_eq!(
                serialize(pv.as_ptr(), UNICODE, out.as_mut_ptr(), &mut cap, 0),
                Ok(null_mut())
            );
            assert_eq!(cap, 8);
            assert_eq!(out, [0xa5; 24]);
            assert_eq!(
                serialize(pv.as_ptr(), UNICODE, out.as_mut_ptr(), &mut cap, 1),
                Err(INVALID_PARAMETER)
            );
        }
    }
}
