//! MFSerializePresentationDescriptor and MFDeserializePresentationDescriptor.
//!
//! The SDK (mfidl.h) specifies a CoTaskMemFree-owned byte array and the
//! inverse operation, without a public wire format. PD01 is local to this
//! runtime. Length-prefixed MF attribute blobs omit IUnknown values. Stream
//! records preserve order, selection, identifiers, available types, and the
//! optional current media type. No process addresses go into the byte array.
use super::{
    attributes::{load_descriptor_values, AttributeBlob},
    MFCreateMediaType, MFCreatePresentationDescriptor, MFCreateStreamDescriptor,
    MF_E_NOT_INITIALIZED,
};
use crate::com::{com_call_slot, ComPtr};
use crate::kernel32::memory::inaccessible;
use crate::misc::mf::{check_hr, receive_com};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;

type Object = *mut c_void;
const VERSION: u32 = u32::from_le_bytes(*b"PD01");
const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_OBJECTS: u32 = 65_536;

fn charge(remaining: &mut u32, count: u32) -> Result<(), HRESULT> {
    *remaining = remaining.checked_sub(count).ok_or(E_INVALIDARG)?;
    Ok(())
}

unsafe fn get_dword(obj: Object, slot: usize) -> Result<u32, HRESULT> {
    let mut value = 0u32;
    check_hr(com_call_slot(obj, slot, &mut value as *mut _ as _, 0, 0))?;
    Ok(value)
}

unsafe fn stream_at(pd: Object, index: u32) -> Result<(bool, ComPtr), HRESULT> {
    let mut selected = 0i32;
    let sd = receive_com(|out| {
        com_call_slot(pd, 34, index.into(), &mut selected as *mut _ as _, out as _)
    })?;
    Ok((selected != 0, sd))
}

unsafe fn handler(sd: &ComPtr) -> Result<ComPtr, HRESULT> {
    receive_com(|out| com_call_slot(sd.as_ptr(), 34, out as _, 0, 0))
}

unsafe fn type_at(handler: &ComPtr, index: u32) -> Result<ComPtr, HRESULT> {
    receive_com(|out| com_call_slot(handler.as_ptr(), 5, index.into(), out as _, 0))
}

unsafe fn current_type(handler: &ComPtr) -> Result<Option<ComPtr>, HRESULT> {
    match receive_com(|out| com_call_slot(handler.as_ptr(), 7, out as _, 0, 0)) {
        Err(MF_E_NOT_INITIALIZED) => Ok(None),
        result => result.map(Some),
    }
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn append(&mut self, count: usize) -> Result<&mut [u8], HRESULT> {
        let start = self.0.len();
        if count > MAX_BYTES - start {
            return Err(E_OUTOFMEMORY);
        }
        self.0.try_reserve(count).map_err(|_| E_OUTOFMEMORY)?;
        self.0.resize(start + count, 0);
        Ok(&mut self.0[start..])
    }

    fn dword(&mut self, value: u32) -> Result<(), HRESULT> {
        self.append(4)?.copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    unsafe fn attributes(&mut self, object: Object) -> Result<(), HRESULT> {
        let blob = AttributeBlob::snapshot(object)?;
        self.dword(blob.size)?;
        let dest = self.append(blob.size as usize)?;
        check_hr(blob.write(dest.as_mut_ptr(), blob.size))
    }

    unsafe fn encode(mut self, pd: Object) -> Result<Vec<u8>, HRESULT> {
        let mut remaining = MAX_OBJECTS;
        let count = get_dword(pd, 33)?;
        charge(&mut remaining, count)?;
        self.dword(VERSION)?;
        self.dword(count)?;
        self.attributes(pd)?;
        for index in 0..count {
            let (selected, sd) = stream_at(pd, index)?;
            self.dword(get_dword(sd.as_ptr(), 33)?)?;
            self.dword(selected.into())?;
            self.attributes(sd.as_ptr())?;
            let handler = handler(&sd)?;
            let types = get_dword(handler.as_ptr(), 4)?;
            if types == 0 {
                return Err(E_INVALIDARG);
            }
            charge(&mut remaining, types)?;
            self.dword(types)?;
            let current = current_type(&handler)?;
            let mut active = 0;
            for i in 0..types {
                let mt = type_at(&handler, i)?;
                if current.as_ref().is_some_and(|c| c.as_ptr() == mt.as_ptr()) {
                    active = i + 1;
                }
                self.attributes(mt.as_ptr())?;
            }
            // 0 = unset, 1..types = index+1. Handlers also accept a
            // compatible current media type with separate user data.
            if let Some(extra) = current.filter(|_| active == 0) {
                charge(&mut remaining, 1)?;
                self.dword(types + 1)?;
                self.attributes(extra.as_ptr())?;
            } else {
                self.dword(active)?;
            }
        }
        Ok(self.0)
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], HRESULT> {
        let (next, rest) = self.0.split_at_checked(len).ok_or(E_INVALIDARG)?;
        self.0 = rest;
        Ok(next)
    }

    fn dword(&mut self) -> Result<u32, HRESULT> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn values(&mut self) -> Result<&'a [u8], HRESULT> {
        let size = self.dword()?;
        self.take(size as usize)
    }

    unsafe fn media_type(&mut self) -> Result<ComPtr, HRESULT> {
        let values = self.values()?;
        let mt = receive_com(|out| MFCreateMediaType(out))?;
        load_descriptor_values(&mt, values)?;
        Ok(mt)
    }

    unsafe fn stream(&mut self, remaining: &mut u32) -> Result<(ComPtr, bool), HRESULT> {
        let id = self.dword()?;
        let selected = match self.dword()? {
            0 => false,
            1 => true,
            _ => return Err(E_INVALIDARG),
        };
        let values = self.values()?;
        let count = self.dword()?;
        charge(remaining, count)?;
        if count == 0 || count as usize > self.0.len() / 12 {
            return Err(E_INVALIDARG);
        }
        let mut types = Vec::with_capacity(count as usize);
        for _ in 0..count {
            types.push(self.media_type()?);
        }
        let raw: Vec<_> = types.iter().map(ComPtr::as_ptr).collect();
        let sd = receive_com(|out| MFCreateStreamDescriptor(id, count, raw.as_ptr(), out))?;
        load_descriptor_values(&sd, values)?;
        let active = self.dword()?;
        if active != 0 {
            let extra;
            let mt = if active == count + 1 {
                charge(remaining, 1)?;
                extra = self.media_type()?;
                &extra
            } else {
                types.get(active as usize - 1).ok_or(E_INVALIDARG)?
            };
            let handler = handler(&sd)?;
            check_hr(com_call_slot(handler.as_ptr(), 6, mt.as_usize() as _, 0, 0))?;
        }
        Ok((sd, selected))
    }

    unsafe fn decode(mut self) -> Result<ComPtr, HRESULT> {
        if self.dword()? != VERSION {
            return Err(E_INVALIDARG);
        }
        let mut remaining = MAX_OBJECTS;
        let count = self.dword()?;
        charge(&mut remaining, count)?;
        let values = self.values()?;
        // Identifier, selection, two minimum-sized blobs, type count and current.
        if count as usize > self.0.len() / 40 {
            return Err(E_INVALIDARG);
        }
        let mut streams = Vec::with_capacity(count as usize);
        for _ in 0..count {
            streams.push(self.stream(&mut remaining)?);
        }
        if !self.0.is_empty() {
            return Err(E_INVALIDARG);
        }
        let raw: Vec<_> = streams.iter().map(|(sd, _)| sd.as_ptr()).collect();
        let pd = receive_com(|out| MFCreatePresentationDescriptor(count, raw.as_ptr(), out))?;
        load_descriptor_values(&pd, values)?;
        for (index, (_, selected)) in streams.iter().enumerate() {
            if *selected {
                check_hr(com_call_slot(pd.as_ptr(), 35, index as _, 0, 0))?;
            }
        }
        Ok(pd)
    }
}

fn writable<T>(out: *mut T) -> bool {
    !out.is_null() && inaccessible(out as usize, std::mem::size_of::<T>(), true).is_none()
}

pub unsafe extern "win64" fn MFSerializePresentationDescriptor(
    pd: Object,
    size: *mut u32,
    data: *mut *mut u8,
) -> HRESULT {
    if !writable(size)
        || !writable(data)
        || pd.is_null()
        || inaccessible(pd as usize, 8, false).is_some()
    {
        return E_POINTER;
    }
    let bytes = match Writer::default().encode(pd) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let buffer = CoTaskMemAlloc(bytes.len()).cast::<u8>();
    if buffer.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
    size.write_unaligned(bytes.len() as u32);
    data.write_unaligned(buffer);
    S_OK
}

pub unsafe extern "win64" fn MFDeserializePresentationDescriptor(
    size: u32,
    data: *const u8,
    out: *mut Object,
) -> HRESULT {
    if !writable(out) || data.is_null() {
        return E_POINTER;
    }
    let size = size as usize;
    if !(20..=MAX_BYTES).contains(&size) {
        return E_INVALIDARG;
    }
    if inaccessible(data as usize, size, false).is_some() {
        return E_POINTER;
    }
    match Reader(std::slice::from_raw_parts(data, size)).decode() {
        Ok(pd) => {
            out.write_unaligned(pd.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests;
