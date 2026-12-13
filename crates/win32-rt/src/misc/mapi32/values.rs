//! Owned, single-valued properties shared by in-memory MAPI tables,
//! messages and TNEF. Byte storage contains payloads only. Never serialize
//! an SPropValue union or retain a pointer embedded in a guest structure.
use super::validation::{readable, writable};
use super::*;
use crate::com::ComPtr;
use crate::kernel32::memory::read_terminated_bytes;
use crate::misc::combase::interface::method;
use std::sync::Arc;

pub(super) type Result<T> = std::result::Result<T, HRESULT>;
pub(super) const CORRUPT: HRESULT = 0x8004_011bu32 as i32;
pub(super) const DISK_FULL: HRESULT = 0x8004_010du32 as i32;
pub(super) const LIMIT: usize = 64 * 1024 * 1024;

pub(super) unsafe fn call(object: LPVOID, slot: usize, args: &[u64]) -> Result<HRESULT> {
    let target = method(object, slot)?;
    let a = |i| args.get(i).copied().unwrap_or(0);
    let hr = crate::call_guest8(
        target,
        object as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ) as i32;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(hr)
    }
}

pub(super) unsafe fn retain(object: LPVOID) -> Result<ComPtr> {
    method(object, 1)?;
    method(object, 2)?;
    ComPtr::retain(object).ok_or(E_INVALIDARG)
}

pub(super) unsafe fn seek(stream: LPVOID, offset: i64, origin: u32) -> Result<u64> {
    let mut position = 0u64;
    call(
        stream,
        5,
        &[
            offset as u64,
            origin as u64,
            ptr::addr_of_mut!(position) as u64,
        ],
    )?;
    Ok(position)
}

pub(super) unsafe fn read_stream(stream: LPVOID) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let mut n = 0u32;
        let hr = call(
            stream,
            3,
            &[
                chunk.as_mut_ptr() as u64,
                chunk.len() as u64,
                ptr::addr_of_mut!(n) as u64,
            ],
        )?;
        if n as usize > chunk.len() {
            return Err(CORRUPT);
        }
        if data.len() + n as usize > LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        data.try_reserve(n as usize).map_err(|_| E_OUTOFMEMORY)?;
        data.extend_from_slice(&chunk[..n as usize]);
        if n == 0 || hr == S_FALSE {
            break;
        }
    }
    Ok(data)
}

pub(super) unsafe fn write_stream(stream: LPVOID, data: &[u8]) -> Result<()> {
    let n = u32::try_from(data.len()).map_err(|_| E_OUTOFMEMORY)?;
    let mut written = 0u32;
    call(
        stream,
        4,
        &[
            data.as_ptr() as u64,
            n as u64,
            ptr::addr_of_mut!(written) as u64,
        ],
    )?;
    if written != n {
        return Err(DISK_FULL);
    }
    Ok(())
}

pub(super) unsafe fn tags(p: *const SPropTagArray) -> Result<Vec<u32>> {
    let p = p.cast::<u32>();
    if !readable(p as usize, 4) {
        return Err(E_INVALIDARG);
    }
    let n = ptr::read_unaligned(p) as usize;
    if n > 65535 || !readable(p as usize, 4 * (n + 1)) {
        return Err(E_INVALIDARG);
    }
    Ok((1..=n).map(|i| ptr::read_unaligned(p.add(i))).collect())
}

pub(super) fn fixed(ty: u32) -> Result<Option<usize>> {
    Ok(match ty {
        PT_I2 | PT_BOOLEAN => Some(2),
        PT_LONG | PT_R4 | PT_ERROR => Some(4),
        PT_I8 | PT_DOUBLE | PT_APPTIME | PT_SYSTIME | PT_CURRENCY => Some(8),
        PT_CLSID => Some(16),
        PT_STRING8 | PT_UNICODE | PT_BINARY => None,
        _ => return Err(MAPI_E_NO_SUPPORT),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Property {
    pub tag: u32,
    pub data: Arc<[u8]>,
}

impl Property {
    pub fn new(tag: u32, data: impl Into<Arc<[u8]>>) -> Result<Self> {
        let data = data.into();
        if matches!(prop_id(tag), 0 | 0xffff) {
            return Err(E_INVALIDARG);
        }
        if data.len() > LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        match prop_type(tag) {
            PT_STRING8 if !data.ends_with(&[0]) => return Err(CORRUPT),
            PT_UNICODE if data.len() % 2 != 0 || !data.ends_with(&[0, 0]) => return Err(CORRUPT),
            ty if fixed(ty)?.is_some_and(|n| data.len() != n) => return Err(CORRUPT),
            _ => (),
        }
        Ok(Self { tag, data })
    }

    pub unsafe fn capture(p: SPropValue) -> Result<Self> {
        let data = |src: *const u8, n: usize| -> Result<Vec<u8>> {
            if n == 0 {
                return Ok(Vec::new());
            }
            if n > LIMIT || !readable(src as usize, n) {
                return Err(E_INVALIDARG);
            }
            Ok(std::slice::from_raw_parts(src, n).to_vec())
        };
        let raw = match prop_type(p.ulPropTag) {
            PT_BINARY => data(p.bin().lpb, p.bin().cb as usize)?,
            PT_CLSID => data(p.ptr0().cast(), 16)?,
            PT_UNICODE | PT_STRING8 => {
                let wide = prop_type(p.ulPropTag) == PT_UNICODE;
                if p.ptr0().is_null() {
                    return Err(E_INVALIDARG);
                }
                let mut bytes = if wide {
                    read_terminated_bytes::<2>(p.ptr0() as usize, LIMIT / 2)
                } else {
                    read_terminated_bytes::<1>(p.ptr0() as usize, LIMIT)
                }
                .map_err(|_| E_INVALIDARG)?;
                bytes.push(0);
                if wide {
                    bytes.push(0);
                }
                bytes
            }
            ty => p.value[..fixed(ty)?.ok_or(MAPI_E_NO_SUPPORT)?].to_vec(),
        };
        Self::new(p.ulPropTag, raw)
    }

    pub unsafe fn array(p: *const SPropValue, n: u32) -> Result<Vec<Self>> {
        if n > 65535 || !readable(p as usize, n as usize * size_of::<SPropValue>()) {
            return Err(E_INVALIDARG);
        }
        let mut size = 0;
        let mut properties = Vec::with_capacity(n as usize);
        for i in 0..n as usize {
            let prop = Self::capture(ptr::read_unaligned(p.add(i)))?;
            size += prop.data.len();
            if size > LIMIT {
                return Err(E_OUTOFMEMORY);
            }
            properties.push(prop);
        }
        Ok(properties)
    }

    /// The result can be borrowed only for as long as this property lives.
    pub fn borrowed(&self) -> SPropValue {
        let mut value = SPropValue {
            ulPropTag: self.tag,
            dwAlignPad: 0,
            value: [0; 16],
        };
        let p = self.data.as_ptr().cast_mut();
        match prop_type(self.tag) {
            PT_STRING8 | PT_UNICODE | PT_CLSID => value.set_ptr0(p.cast()),
            PT_BINARY => value.set_bin(self.data.len() as u32, p),
            _ => value.value[..self.data.len()].copy_from_slice(&self.data),
        }
        value
    }

    pub fn matches(&self, tag: u32) -> bool {
        self.tag == tag || prop_type(tag) == PT_UNSPECIFIED && prop_id(self.tag) == prop_id(tag)
    }
}

pub(super) unsafe fn read_prop(message: LPVOID, tag: u32) -> Result<Property> {
    let requested = SPropTagArray {
        cValues: 1,
        aulPropTag: [tag],
    };
    let mut count = 0u32;
    let mut value: *mut SPropValue = ptr::null_mut();
    let hr = call(
        message,
        5,
        &[
            ptr::addr_of!(requested) as u64,
            0,
            ptr::addr_of_mut!(count) as u64,
            ptr::addr_of_mut!(value) as u64,
        ],
    )?;
    let result = if hr == MAPI_W_ERRORS_RETURNED || count != 1 {
        Err(MAPI_E_NOT_FOUND)
    } else if !readable(value as usize, size_of::<SPropValue>()) {
        Err(E_INVALIDARG)
    } else {
        let v = ptr::read_unaligned(value);
        if prop_type(v.ulPropTag) == PT_ERROR {
            Err(MAPI_E_NOT_FOUND)
        } else {
            Property::capture(v)
        }
    };
    MAPIFreeBuffer(value.cast());
    result
}

pub(super) unsafe fn read_tags(message: LPVOID) -> Result<Vec<u32>> {
    let mut list: *mut SPropTagArray = ptr::null_mut();
    call(message, 6, &[0, ptr::addr_of_mut!(list) as u64])?;
    let result = tags(list);
    MAPIFreeBuffer(list.cast());
    result
}

pub(super) unsafe fn set_props(message: LPVOID, properties: &[Property]) -> Result<()> {
    if properties.is_empty() {
        return Ok(());
    }
    let values: Vec<_> = properties.iter().map(Property::borrowed).collect();
    let mut problems: *mut SPropProblemArray = ptr::null_mut();
    let hr = call(
        message,
        8,
        &[
            values.len() as u64,
            values.as_ptr() as u64,
            ptr::addr_of_mut!(problems) as u64,
        ],
    )?;
    if !problems.is_null() {
        let failed =
            !readable(problems as usize, 4) || ptr::read_unaligned(problems.cast::<u32>()) != 0;
        MAPIFreeBuffer(problems.cast());
        if failed {
            return Err(MAPI_E_CALL_FAILED);
        }
    }
    if hr == S_OK {
        Ok(())
    } else {
        Err(hr)
    }
}

pub(super) fn out<T>(p: *mut T) -> bool {
    writable(p as usize, size_of::<T>())
}

/// Guest-provided MAPI allocator triplet. Keep release outside the caller's
/// state lock; these callbacks can themselves call the provider.
#[derive(Clone, Copy)]
pub(super) struct Allocators {
    alloc: usize,
    more: usize,
    free: usize,
}

fn callback(p: usize, builtin: *const ()) -> Result<()> {
    if p != builtin as usize {
        crate::misc::combase::interface::validate_function(p).map_err(|_| E_INVALIDARG)?;
    }
    Ok(())
}

impl Allocators {
    pub fn new(alloc: LPVOID, more: LPVOID, free: LPVOID) -> Result<Self> {
        let a = Self {
            alloc: alloc as usize,
            more: more as usize,
            free: free as usize,
        };
        callback(a.alloc, MAPIAllocateBuffer as *const ())?;
        callback(a.more, MAPIAllocateMore as *const ())?;
        callback(a.free, MAPIFreeBuffer as *const ())?;
        Ok(a)
    }

    pub unsafe fn allocate(&self, len: usize) -> Result<Allocation> {
        if len > LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        callback(self.alloc, MAPIAllocateBuffer as *const ())?;
        let mut p = ptr::null_mut();
        let hr = call_allocate_buffer(self.alloc as LPVOID, len.max(1) as u32, &mut p);
        if hr < 0 {
            return Err(hr);
        }
        if p.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let owned = Allocation { alloc: *self, p };
        if !writable(p as usize, len) {
            return Err(E_POINTER);
        }
        ptr::write_bytes(p.cast::<u8>(), 0, len);
        Ok(owned)
    }

    pub unsafe fn tag_array(&self, tags: &[u32]) -> Result<Allocation> {
        let buf = self.allocate(4 + 4 * tags.len())?;
        let p = buf.p.cast::<u32>();
        ptr::write_unaligned(p, tags.len() as u32);
        for (i, tag) in tags.iter().enumerate() {
            ptr::write_unaligned(p.add(1 + i), *tag);
        }
        Ok(buf)
    }

    pub unsafe fn finish_problems(
        &self,
        problems: &[SPropProblem],
        result: *mut *mut SPropProblemArray,
    ) -> HRESULT {
        if problems.is_empty() || result.is_null() {
            return S_OK;
        }
        let buf = match self.allocate(4 + std::mem::size_of_val(problems)) {
            Ok(b) => b,
            Err(e) => return e,
        };
        ptr::write_unaligned(buf.p.cast::<u32>(), problems.len() as u32);
        copy_bytes(
            problems.as_ptr().cast(),
            buf.p.cast::<u8>().add(4),
            std::mem::size_of_val(problems),
        );
        ptr::write_unaligned(result, buf.into_raw().cast());
        S_OK
    }
}

pub(super) struct Allocation {
    alloc: Allocators,
    pub p: LPVOID,
}

impl Allocation {
    pub fn into_raw(self) -> LPVOID {
        let p = self.p;
        std::mem::forget(self);
        p
    }
    pub unsafe fn more(&self, len: usize) -> Result<LPVOID> {
        if len > LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        callback(self.alloc.more, MAPIAllocateMore as *const ())?;
        let mut p = ptr::null_mut();
        let hr = call_allocate_more(self.alloc.more as LPVOID, len.max(1) as u32, self.p, &mut p);
        if hr < 0 {
            return Err(hr);
        }
        if p.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        if !writable(p as usize, len) {
            return Err(E_POINTER);
        }
        Ok(p)
    }
    pub unsafe fn copy(&self, p: &Property) -> Result<SPropValue> {
        let mut value = p.borrowed();
        match prop_type(p.tag) {
            PT_BINARY | PT_UNICODE | PT_STRING8 | PT_CLSID => {
                let dst = self.more(p.data.len())?;
                copy_bytes(p.data.as_ptr(), dst.cast(), p.data.len());
                if prop_type(p.tag) == PT_BINARY {
                    value.set_bin(p.data.len() as u32, dst.cast());
                } else {
                    value.set_ptr0(dst);
                }
            }
            _ => (),
        }
        Ok(value)
    }
}

impl Drop for Allocation {
    fn drop(&mut self) {
        if callback(self.alloc.free, MAPIFreeBuffer as *const ()).is_ok() {
            unsafe {
                call_free_buffer(self.alloc.free as LPVOID, self.p);
            }
        }
    }
}

pub(super) fn error_value(tag: u32, hr: HRESULT) -> SPropValue {
    let mut value = SPropValue {
        ulPropTag: change_prop_type(tag, PT_ERROR),
        dwAlignPad: 0,
        value: [0; 16],
    };
    value.value[..4].copy_from_slice(&hr.to_le_bytes());
    value
}
