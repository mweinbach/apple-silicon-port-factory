// SERIALIZEDPROPERTYVALUE. MS-OLEPS §2.15 and propvarutil.h, with the
// CP_WINUNICODE code page used by StgSerializePropVariant. Cross-checked
// against Wine 12.0-rc2 dlls/ole32/stg_prop.c (Copyright 1999 Francis Beaudet,
// Sylvain St-Germain and Thuy Nguyen, 2005-2006 Mike McCormack, 2005 Juan Lang).
// SPDX-License-Identifier: LGPL-2.1-or-later

mod array;

use super::*;
use std::ptr::{copy_nonoverlapping, null_mut};

const VT_CY: u16 = 6;
const VT_ERROR: u16 = 10;
const VT_DECIMAL: u16 = 14;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_BLOB_OBJECT: u16 = 70;
pub(super) const VT_CF: u16 = 71;
const MAX_NESTING: u8 = 16;
pub(super) const INVALID_DATA: HRESULT = 0x8007_000du32 as i32;

type Result<T> = std::result::Result<T, HRESULT>;

// A packet and every enclosing property store are DWORD-sized. Check the
// product before allocating or dereferencing a guest vector.
fn size(count: usize, stride: usize) -> Result<usize> {
    count
        .checked_mul(stride)
        .filter(|&n| n <= u32::MAX as usize)
        .ok_or(HRESULT_ARITHMETIC_OVERFLOW)
}

fn width(t: u16) -> Result<usize> {
    match t {
        VT_I1 | VT_UI1 => Ok(1),
        VT_I2 | VT_UI2 | VT_BOOL => Ok(2),
        VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => Ok(4),
        VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_FILETIME => Ok(8),
        VT_CLSID => Ok(16),
        _ => Err(DISP_E_BADVARTYPE),
    }
}

fn check_type(vt: u16) -> Result<()> {
    match vt {
        VT_EMPTY | VT_NULL | VT_DECIMAL | VT_INT | VT_UINT | VT_BLOB | VT_BLOB_OBJECT => {
            return Ok(())
        }
        VT_VARIANT | VT_VOID => return Err(DISP_E_BADVARTYPE),
        _ if vt & !VT_TYPEMASK == VT_ARRAY => return array::stride(vt & VT_TYPEMASK).map(|_| ()),
        _ if vt & !(VT_VECTOR | VT_TYPEMASK) != 0 => return Err(DISP_E_BADVARTYPE),
        _ => {}
    }
    match vt & VT_TYPEMASK {
        VT_INT | VT_UINT => Err(DISP_E_BADVARTYPE),
        VT_LPWSTR | VT_BSTR | VT_LPSTR | VT_VARIANT | VT_CF => Ok(()),
        66..=69 | 73 if vt & VT_VECTOR == 0 => {
            // IndirectPropertyName and VersionedStream require a storage
            // element in an enclosing nonsimple property set. These APIs
            // have only a flat SERIALIZEDPROPERTYVALUE buffer.
            log::warn!(
                "StgSerializePropVariant/StgDeserializePropVariant require compound storage for indirect VARTYPE {vt:#06x}"
            );
            Err(E_NOTIMPL)
        }
        t => width(t).map(|_| ()),
    }
}

fn check_fixed(t: u16, bytes: &[u8]) -> Result<()> {
    if t == VT_DECIMAL
        && bytes
            .chunks_exact(16)
            .any(|v| v[..2] != [0; 2] || v[2] > 28 || !matches!(v[3], 0 | 128))
    {
        return Err(INVALID_DATA);
    }
    if t == VT_BOOL
        && bytes
            .chunks_exact(2)
            .any(|v| v != [0, 0] && v != [255, 255])
    {
        return Err(INVALID_DATA);
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Packet(pub(super) Vec<u8>);

impl Packet {
    pub(super) fn put(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > u32::MAX as usize - self.0.len() {
            return Err(HRESULT_ARITHMETIC_OVERFLOW);
        }
        self.0.try_reserve(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
        self.0.extend_from_slice(bytes);
        Ok(())
    }

    pub(super) fn dword(&mut self, n: u32) -> Result<()> {
        self.put(&n.to_le_bytes())
    }

    unsafe fn raw(&mut self, at: *const u8, len: usize) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        if at.is_null() {
            return Err(E_INVALIDARG);
        }
        if len > u32::MAX as usize - self.0.len() {
            return Err(HRESULT_ARITHMETIC_OVERFLOW);
        }
        self.put(std::slice::from_raw_parts(at, len))
    }

    fn padding(&mut self, len: usize) -> Result<()> {
        self.put(&[0; 3][..(4 - len % 4) % 4])
    }

    unsafe fn string(&mut self, t: u16, s: *const u8) -> Result<()> {
        if s.is_null() {
            return self.dword(0);
        }
        // VT_LPSTR is in the runtime's UTF-8 ACP in memory, UTF-16 on disk.
        // BSTR is counted, so embedded NULs are data.
        let converted;
        let (src, units) = match t {
            VT_BSTR => {
                let n = crate::misc::oleaut32::SysStringByteLen(s.cast()) as usize;
                if n % 2 != 0 {
                    return Err(E_INVALIDARG);
                }
                (s, n / 2)
            }
            VT_LPSTR => {
                let utf8 = std::str::from_utf8(strings::cstr_slice(s)).map_err(|_| E_INVALIDARG)?;
                converted = strings::to_wide(utf8);
                (converted.as_ptr().cast(), converted.len())
            }
            _ => (s, strings::wcslen(s.cast())),
        };
        let bytes = size(units + 1, 2)?;
        self.dword(if t == VT_LPWSTR {
            (units + 1) as u32
        } else {
            bytes as u32
        })?;
        self.raw(src, bytes - 2)?;
        self.put(&[0; 2])?;
        self.padding(bytes)
    }

    // MS-OLEPS ClipboardData: cbSize includes the format DWORD and
    // excludes the leading size field and the trailing zero padding.
    pub(super) unsafe fn clipboard(&mut self, clip: *const u8) -> Result<()> {
        let size = clip.cast::<u32>().read_unaligned();
        let n = size.checked_sub(4).ok_or(E_INVALIDARG)? as usize;
        self.raw(clip, 8)?;
        self.raw(clip.add(8).cast::<*const u8>().read_unaligned(), n)?;
        self.padding(n)
    }

    pub(super) unsafe fn property(&mut self, pv: *const u8) -> Result<()> {
        self.value(pv, 0)
    }

    unsafe fn value(&mut self, pv: *const u8, depth: u8) -> Result<()> {
        if depth > MAX_NESTING || pv.is_null() {
            return Err(E_INVALIDARG);
        }
        let vt = pv_vt(pv);
        check_type(vt)?;
        self.dword(vt.into())?;
        let value = pv.add(8);
        match vt {
            VT_EMPTY | VT_NULL => return Ok(()),
            VT_DECIMAL => {
                // DECIMAL overlaps the VARTYPE in memory. Its packet starts
                // with a reserved zero WORD instead.
                if *pv.add(2) > 28 || !matches!(*pv.add(3), 0 | 128) {
                    return Err(E_INVALIDARG);
                }
                self.put(&[0; 2])?;
                return self.raw(pv.add(2), 14);
            }
            VT_BLOB | VT_BLOB_OBJECT => {
                let len = value.cast::<u32>().read_unaligned();
                self.dword(len)?;
                self.raw(
                    pv.add(16).cast::<*const u8>().read_unaligned(),
                    len as usize,
                )?;
                return self.padding(len as usize);
            }
            _ => {}
        }
        let t = vt & VT_TYPEMASK;
        if vt & VT_ARRAY != 0 {
            return self.array(t, value.cast::<*mut u8>().read_unaligned(), depth);
        }
        let (count, data) = if vt & VT_VECTOR != 0 {
            let len = value.cast::<u32>().read_unaligned();
            self.dword(len)?;
            (
                len as usize,
                pv.add(16).cast::<*const u8>().read_unaligned(),
            )
        } else if matches!(t, VT_CLSID | VT_CF) {
            (1, value.cast::<*const u8>().read_unaligned())
        } else {
            (1, value)
        };
        if count == 0 {
            return Ok(());
        }
        if data.is_null() {
            return Err(E_INVALIDARG);
        }
        match t {
            VT_CF => {
                size(count, 16)?;
                for i in 0..count {
                    self.clipboard(data.add(i * 16))?;
                }
            }
            VT_LPWSTR | VT_BSTR | VT_LPSTR => {
                size(count, 8)?;
                for i in 0..count {
                    self.string(t, data.add(8 * i).cast::<*const u8>().read_unaligned())?;
                }
            }
            VT_VARIANT => {
                size(count, 24)?;
                for i in 0..count {
                    self.value(data.add(24 * i), depth + 1)?;
                }
            }
            _ => {
                let len = size(count, width(t)?)?;
                let start = self.0.len();
                self.raw(data, len)?;
                check_fixed(t, &self.0[start..])?;
                self.padding(len)?;
            }
        }
        Ok(())
    }
}

pub(super) struct Reader<'a>(pub(super) &'a [u8]);

unsafe fn alloc(n: usize) -> Result<*mut u8> {
    if n == 0 {
        return Ok(null_mut());
    }
    let p = CoTaskMemAlloc(n).cast::<u8>();
    if p.is_null() {
        Err(E_OUTOFMEMORY)
    } else {
        Ok(p)
    }
}

unsafe fn duplicate(bytes: &[u8]) -> Result<*mut u8> {
    let p = alloc(bytes.len())?;
    if !bytes.is_empty() {
        copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    }
    Ok(p)
}

impl<'a> Reader<'a> {
    pub(super) fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (s, tail) = self.0.split_at_checked(n).ok_or(INVALID_DATA)?;
        self.0 = tail;
        Ok(s)
    }

    pub(super) fn dword(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn padded(&mut self, len: usize) -> Result<&'a [u8]> {
        let bytes = self.take(len)?;
        if self.take((4 - len % 4) % 4)?.iter().any(|&b| b != 0) {
            return Err(INVALID_DATA);
        }
        Ok(bytes)
    }

    unsafe fn string(&mut self, t: u16) -> Result<*mut u8> {
        let n = self.dword()? as usize;
        if n == 0 {
            return Ok(null_mut());
        }
        let len = if t == VT_LPWSTR { size(n, 2)? } else { n };
        let bytes = self.padded(len)?;
        if len % 2 != 0 || !bytes.ends_with(&[0, 0]) {
            return Err(INVALID_DATA);
        }
        match t {
            VT_BSTR => {
                let s = SysAllocStringLen(bytes.as_ptr().cast(), (len / 2 - 1) as u32);
                if s.is_null() {
                    Err(E_OUTOFMEMORY)
                } else {
                    Ok(s.cast())
                }
            }
            VT_LPSTR => {
                let units = strings::read_wide_slice(bytes.as_ptr().cast(), len / 2);
                let s = String::from_utf16(&units).map_err(|_| INVALID_DATA)?;
                duplicate(s.as_bytes())
            }
            _ => duplicate(bytes),
        }
    }

    pub(super) unsafe fn property(&mut self) -> Result<OwnedPropVariant> {
        self.value(0)
    }

    unsafe fn value(&mut self, depth: u8) -> Result<OwnedPropVariant> {
        if depth > MAX_NESTING {
            return Err(INVALID_DATA);
        }
        let vt = u16::try_from(self.dword()?).map_err(|_| INVALID_DATA)?;
        check_type(vt)?;
        // Publish only fully initialized elements to PropVariantClear. On
        // truncation or OOM this drops the prefix, including nested vectors.
        let mut result = OwnedPropVariant { raw: [0; 24] };
        let out = result.raw.as_mut_ptr();
        pv_set_vt(out, vt);
        let value = out.add(8);
        let pointer = out.add(16).cast::<*mut u8>();
        match vt {
            VT_EMPTY | VT_NULL => return Ok(result),
            VT_DECIMAL => {
                let bytes = self.take(16)?;
                if bytes[..2] != [0; 2] || bytes[2] > 28 || !matches!(bytes[3], 0 | 128) {
                    return Err(INVALID_DATA);
                }
                result.raw[2..16].copy_from_slice(&bytes[2..]);
                return Ok(result);
            }
            VT_BLOB | VT_BLOB_OBJECT => {
                let n = self.dword()?;
                pointer.write_unaligned(duplicate(self.padded(n as usize)?)?);
                value.cast::<u32>().write_unaligned(n);
                return Ok(result);
            }
            VT_CLSID => {
                value
                    .cast::<*mut u8>()
                    .write_unaligned(duplicate(self.take(16)?)?);
                return Ok(result);
            }
            _ => {}
        }
        let t = vt & VT_TYPEMASK;
        if vt & VT_ARRAY != 0 {
            self.array(t, out, depth)?;
            return Ok(result);
        }
        let vector = vt & VT_VECTOR != 0;
        let count = if vector { self.dword()? as usize } else { 1 };
        match t {
            VT_CF => {
                if count > self.0.len() / 8 {
                    return Err(INVALID_DATA);
                }
                let bytes = size(count, 16)?;
                let clips = alloc(bytes)?;
                if bytes != 0 {
                    std::ptr::write_bytes(clips, 0, bytes);
                }
                if vector {
                    pointer.write_unaligned(clips);
                } else {
                    value.cast::<*mut u8>().write_unaligned(clips);
                }
                for i in 0..count {
                    let n = self.dword()?;
                    let len = n.checked_sub(4).ok_or(INVALID_DATA)? as usize;
                    let fmt = self.dword()?;
                    let payload = duplicate(self.padded(len)?)?;
                    let clip = clips.add(i * 16);
                    clip.cast::<u32>().write_unaligned(n);
                    clip.add(4).cast::<u32>().write_unaligned(fmt);
                    clip.add(8).cast::<*mut u8>().write_unaligned(payload);
                    if vector {
                        value.cast::<u32>().write_unaligned((i + 1) as u32);
                    }
                }
            }
            VT_LPWSTR | VT_LPSTR | VT_BSTR | VT_VARIANT => {
                if count > self.0.len() / 4 {
                    return Err(INVALID_DATA);
                }
                let stride = if t == VT_VARIANT { 24 } else { 8 };
                let data = if vector {
                    let data = alloc(size(count, stride)?)?;
                    pointer.write_unaligned(data);
                    data
                } else {
                    value
                };
                for i in 0..count {
                    let dst = data.add(i * stride);
                    if t == VT_VARIANT {
                        transfer(self.value(depth + 1)?, dst);
                    } else {
                        dst.cast::<*mut u8>().write_unaligned(self.string(t)?);
                    }
                    if vector {
                        value.cast::<u32>().write_unaligned((i + 1) as u32);
                    }
                }
            }
            _ => {
                let bytes = self.padded(size(count, width(t)?)?)?;
                check_fixed(t, bytes)?;
                if vector {
                    pointer.write_unaligned(duplicate(bytes)?);
                    value.cast::<u32>().write_unaligned(count as u32);
                } else {
                    copy_nonoverlapping(bytes.as_ptr(), value, bytes.len());
                }
            }
        }
        Ok(result)
    }
}

pub(super) unsafe fn transfer(mut v: OwnedPropVariant, out: *mut u8) {
    copy_nonoverlapping(v.raw.as_ptr(), out, 24);
    pv_set_vt(v.raw.as_mut_ptr(), VT_EMPTY);
}

pub(super) unsafe fn publish(packet: &Packet, out: *mut *mut u8, count: *mut u32) -> HRESULT {
    match duplicate(&packet.0) {
        Ok(p) => {
            out.write_unaligned(p);
            count.write_unaligned(packet.0.len() as u32);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn StgSerializePropVariant(
    value: *const u8,
    out: *mut *mut u8,
    count: *mut u32,
) -> HRESULT {
    if out.is_null() || count.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    count.write_unaligned(0);
    match encode_property(value) {
        Ok(bytes) => publish(&Packet(bytes), out, count),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn StgDeserializePropVariant(
    bytes: *const u8,
    capacity: u32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    pv_init(out);
    if bytes.is_null() {
        return E_POINTER;
    }
    let mut reader = Reader(std::slice::from_raw_parts(bytes, capacity as usize));
    match reader.property() {
        Ok(value) => {
            transfer(value, out);
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_property_packets_are_little_endian_padded_and_bounded() {
        unsafe {
            let encode: unsafe extern "win64" fn(*const u8, *mut *mut u8, *mut u32) -> HRESULT =
                StgSerializePropVariant;
            let decode: unsafe extern "win64" fn(*const u8, u32, *mut u8) -> HRESULT =
                StgDeserializePropVariant;
            let fixtures: &[&[u8]] = &[
                &[71, 0, 0, 0, 7, 0, 0, 0, 3, 0, 0, 0, 1, 2, 3, 0],
                &[
                    71, 16, 0, 0, 2, 0, 0, 0, 5, 0, 0, 0, 2, 0, 0, 0, 99, 0, 0, 0, 4, 0, 0, 0, 255,
                    255, 255, 255,
                ],
                &[
                    8, 0x20, 0, 0, 8, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 66,
                    0, 0, 0, 0, 0, 0, 0,
                ],
                &[
                    12, 0x20, 0, 0, 12, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0,
                    47, 0, 0, 0, 8, 0, 0, 0, 4, 0, 0, 0, 67, 0, 0, 0,
                ],
                &[0, 0, 0, 0],
                &[2, 0, 0, 0, 0x34, 0x12, 0, 0],
                &[0xb, 0, 0, 0, 0xff, 0xff, 0, 0],
                &[0x41, 0, 0, 0, 3, 0, 0, 0, 0x12, 0x34, 0x56, 0],
                &[0x1f, 0, 0, 0, 3, 0, 0, 0, 65, 0, 66, 0, 0, 0, 0, 0],
                // Counted BSTR with an embedded NUL.
                &[8, 0, 0, 0, 8, 0, 0, 0, 65, 0, 0, 0, 66, 0, 0, 0],
                &[
                    0x48, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
                ],
                &[0x12, 0x10, 0, 0, 3, 0, 0, 0, 1, 0, 2, 0, 3, 0, 0, 0],
                &[
                    0x1f, 0x10, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 65, 0, 0, 0, 3, 0, 0, 0, 66, 0, 67,
                    0, 0, 0, 0, 0,
                ],
                &[
                    0xc, 0x10, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0x1f, 0, 0, 0, 2, 0, 0, 0,
                    65, 0, 0, 0,
                ],
            ];
            let mut odd_val = [0u8; 25];
            let mut odd_ptr = [0u8; 9];
            let mut odd_size = [0u8; 5];
            let value = odd_val.as_mut_ptr().add(1);
            let out = odd_ptr.as_mut_ptr().add(1).cast::<*mut u8>();
            let count = odd_size.as_mut_ptr().add(1).cast::<u32>();
            for &packet in fixtures {
                let mut raw = vec![0xff];
                raw.extend_from_slice(packet);
                let start = raw.as_ptr().add(1);
                for n in 0..packet.len() {
                    assert!(decode(start, n as u32, value) < 0);
                    assert_eq!(pv_vt(value), VT_EMPTY);
                }
                assert_eq!(decode(start, packet.len() as u32, value), S_OK);
                raw.fill(0xff);
                assert_eq!(encode(value, out, count), S_OK);
                assert_eq!(PropVariantClear(value), S_OK);
                let result = out.read_unaligned();
                assert_eq!(count.read_unaligned() as usize, packet.len());
                assert_eq!(std::slice::from_raw_parts(result, packet.len()), packet);
                CoTaskMemFree(result.cast());
            }
        }
    }

    #[test]
    fn rejects_invalid_typed_property_headers_lengths_and_pointers() {
        unsafe {
            let mut raw = [0u8; 24];
            let pv = raw.as_mut_ptr();
            for packet in [
                &[3, 0, 1, 0, 1, 0, 0, 0][..],
                &[71, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0],
                &[71, 0, 0, 0, 5, 0, 0, 0, 2, 0, 0, 0, 42, 0, 0, 1],
                &[0x1f, 0, 0, 0, 2, 0, 0, 0, 65, 0, 66, 0],
                &[0x1f, 0x10, 0, 0, 0xff, 0xff, 0xff, 0xff],
                &[0x48, 0x10, 0, 0, 0xff, 0xff, 0xff, 0xff],
                &[0x0b, 0, 0, 0, 1, 0, 0, 0],
                &[0x10, 0, 0, 0, 1, 2, 0, 0],
            ] {
                assert!(StgDeserializePropVariant(packet.as_ptr(), packet.len() as u32, pv) < 0);
                assert_eq!(pv_vt(pv), VT_EMPTY);
            }
            let mut ptr = pv;
            let mut len = 4;
            // Indirect types cannot be resolved from a flat buffer.
            for t in [66u16, 67, 68, 69, 73] {
                pv_set_vt(pv, t);
                assert_eq!(StgSerializePropVariant(pv, &mut ptr, &mut len), E_NOTIMPL);
                assert!(ptr.is_null());
                assert_eq!(len, 0);
                let packet = u32::from(t).to_le_bytes();
                assert_eq!(StgDeserializePropVariant(packet.as_ptr(), 4, pv), E_NOTIMPL);
                assert_eq!(pv_vt(pv), VT_EMPTY);
            }
            pv_set_vt(pv, VT_BYREF | VT_UI4);
            assert_eq!(
                StgSerializePropVariant(pv, &mut ptr, &mut len),
                DISP_E_BADVARTYPE
            );
            assert!(ptr.is_null());
            assert_eq!(len, 0);
            pv_set_vt(pv, VT_VECTOR | VT_UI4);
            pv.add(8).cast::<u32>().write_unaligned(1);
            assert_eq!(
                StgSerializePropVariant(pv, &mut ptr, &mut len),
                E_INVALIDARG
            );
        }
    }
}
