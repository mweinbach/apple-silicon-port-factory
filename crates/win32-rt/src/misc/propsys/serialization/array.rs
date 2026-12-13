// Microsoft [MS-OLEPS] §§2.14.3–2.15 ArrayDimension, ArrayHeader and
// TypedPropertyValue. SAFEARRAY ABI checked against Wine 12.0-rc2
// include/oaidl.idl (Copyright 2002 Ove Kaaven).
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::oleaut32::{SafeArrayCreate, SafeArrayGetElemsize, SafeArrayGetVartype};

const MAX_DIMS: usize = 31;

// Only the array element types specified by MS-OLEPS have packet forms.
// For instance VT_I8 is serializable as a scalar and as a vector, but
// VT_ARRAY | VT_I8 has no entry in the TypedPropertyValue table.
pub(super) fn stride(t: u16) -> Result<usize> {
    match t {
        VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_BOOL | VT_I4 | VT_UI4 | VT_R4 | VT_R8 | VT_CY
        | VT_DATE | VT_ERROR | VT_INT | VT_UINT => width(t),
        VT_BSTR => Ok(8),
        VT_DECIMAL => Ok(16),
        VT_VARIANT => Ok(24),
        _ => Err(DISP_E_BADVARTYPE),
    }
}

fn dimension(count: usize, elements: u32, lower: i32) -> Result<usize> {
    if elements > 0 && i64::from(lower) + i64::from(elements) - 1 > i64::from(i32::MAX) {
        return Err(INVALID_DATA);
    }
    size(count, elements as usize)
}

fn automation_type(vt: u16) -> bool {
    vt != VT_VARIANT
        && vt & !VT_TYPEMASK != VT_VECTOR
        && vt & VT_TYPEMASK != VT_CLSID
        && validate_variant_type(vt) == S_OK
}

impl Packet {
    pub(super) unsafe fn array(&mut self, t: u16, psa: *mut u8, depth: u8) -> Result<()> {
        let width = stride(t)?;
        if psa.is_null() || SafeArrayGetElemsize(psa) as usize != width {
            return Err(E_INVALIDARG);
        }
        let mut actual = 0u16;
        if SafeArrayGetVartype(psa, &mut actual) == S_OK && t != actual {
            return Err(E_INVALIDARG);
        }
        let dims = SafeArrayGetDim(psa.cast()) as usize;
        if !(1..=MAX_DIMS).contains(&dims) {
            return Err(E_INVALIDARG);
        }
        self.dword(t.into())?;
        self.dword(dims as u32)?;
        let mut count = 1;
        for i in 0..dims {
            // The leftmost dimension is rgsabound[0]. The rightmost
            // subscript changes fastest in contiguous SAFEARRAY data.
            let bound = psa.add(24 + 8 * i);
            let elements = bound.cast::<u32>().read_unaligned();
            let lower = bound.add(4).cast::<i32>().read_unaligned();
            count = dimension(count, elements, lower)?;
            self.dword(elements)?;
            self.dword(lower as u32)?;
        }
        let bytes = size(count, width)?;
        if bytes == 0 {
            return Ok(());
        }
        let mut ptr = null_mut();
        let hr = SafeArrayAccessData(psa, &mut ptr);
        if hr < 0 {
            return Err(hr);
        }
        let result = self.array_items(t, ptr.cast(), bytes, depth);
        let unlock = SafeArrayUnaccessData(psa);
        result?;
        if unlock < 0 {
            return Err(unlock);
        }
        Ok(())
    }

    unsafe fn array_items(
        &mut self,
        t: u16,
        data: *const u8,
        bytes: usize,
        depth: u8,
    ) -> Result<()> {
        if data.is_null() {
            return Err(E_INVALIDARG);
        }
        match t {
            VT_BSTR => {
                for i in (0..bytes).step_by(8) {
                    self.string(VT_BSTR, data.add(i).cast::<*const u8>().read_unaligned())?;
                }
            }
            VT_VARIANT => {
                for i in (0..bytes).step_by(24) {
                    if !automation_type(pv_vt(data.add(i))) {
                        return Err(DISP_E_BADVARTYPE);
                    }
                    self.value(data.add(i), depth + 1)?;
                }
            }
            _ => {
                let start = self.0.len();
                self.raw(data, bytes)?;
                check_fixed(t, &self.0[start..])?;
                self.padding(bytes)?;
            }
        }
        Ok(())
    }
}

impl Reader<'_> {
    pub(super) unsafe fn array(&mut self, t: u16, out: *mut u8, depth: u8) -> Result<()> {
        if self.dword()? != u32::from(t) {
            return Err(INVALID_DATA);
        }
        let dims = self.dword()? as usize;
        if !(1..=MAX_DIMS).contains(&dims) {
            return Err(INVALID_DATA);
        }
        let mut bounds = [[0u32; 2]; MAX_DIMS];
        let mut count = 1;
        for bound in bounds[..dims].iter_mut().rev() {
            let elements = self.dword()?;
            let lower = self.dword()?;
            count = dimension(count, elements, lower as i32)?;
            // SafeArrayCreate accepts bounds in subscript order and
            // reverses them when constructing the SAFEARRAY descriptor.
            *bound = [elements, lower];
        }
        let bytes = size(count, stride(t)?)?;
        let minimum = if matches!(t, VT_VARIANT | VT_BSTR) {
            size(count, 4)?
        } else {
            bytes
        };
        if minimum > self.0.len() {
            return Err(INVALID_DATA);
        }
        let psa = SafeArrayCreate(t, dims as u32, bounds.as_ptr().cast());
        let hr = conversion::initialize_array(psa, t, out, |ptr| {
            match self.array_items(t, ptr, bytes, depth) {
                Ok(()) => S_OK,
                Err(hr) => hr,
            }
        });
        if hr < 0 {
            return Err(hr);
        }
        Ok(())
    }

    unsafe fn array_items(&mut self, t: u16, data: *mut u8, bytes: usize, depth: u8) -> Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        if data.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        match t {
            VT_BSTR => {
                for i in (0..bytes).step_by(8) {
                    data.add(i)
                        .cast::<*mut u8>()
                        .write_unaligned(self.string(VT_BSTR)?);
                }
            }
            VT_VARIANT => {
                for i in (0..bytes).step_by(24) {
                    let value = self.value(depth + 1)?;
                    if !automation_type(pv_vt(value.raw.as_ptr())) {
                        return Err(INVALID_DATA);
                    }
                    transfer(value, data.add(i));
                }
            }
            _ => {
                let input = self.padded(bytes)?;
                check_fixed(t, input)?;
                copy_nonoverlapping(input.as_ptr(), data, bytes);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::SafeArrayGetElement;

    #[test]
    fn rectangular_bytes_preserve_offsets_orientation_and_padding() {
        unsafe {
            let packet: &[u8] = &[
                17, 32, 0, 0, 17, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 255,
                255, 255, 255, 10, 20, 30, 40, 50, 60, 0, 0,
            ];
            let value = Reader(packet).property().unwrap();
            let array = value.raw.as_ptr().add(8).cast::<*mut u8>().read_unaligned();
            assert_eq!(SafeArrayGetDim(array.cast()), 2);
            let mut n = 0u8;
            for (index, want) in [([-1, 1], 10u8), ([0, 2], 50), ([1, 2], 60)] {
                assert_eq!(
                    SafeArrayGetElement(array, index.as_ptr(), (&raw mut n).cast()),
                    S_OK
                );
                assert_eq!(n, want);
            }
            let mut result = Packet::default();
            result.property(value.raw.as_ptr()).unwrap();
            assert_eq!(result.0, packet);
            assert_eq!(array.add(8).cast::<u32>().read_unaligned(), 0);
        }
    }

    #[test]
    fn invalid_array_dimensions_payloads_and_element_types_are_rejected() {
        unsafe {
            for words in [
                &[0x2003u32, 3, 0][..],
                &[0x2003, 3, 32],
                &[0x2003, 4, 1, 1, 0, 0],
                &[0x2003, 3, 2, 0x10000, 0, 0x10000, 0],
                &[0x2003, 3, 1, 2, 0x7fff_ffff, 0, 0],
                &[0x200b, 11, 1, 1, 0, 1],
                &[0x200c, 12, 1, 1, 0, 31, 0],
                &[0x200e, 14, 1, 1, 0, 0x001d_0000, 0, 0, 0],
            ] {
                let bytes = std::slice::from_raw_parts(
                    words.as_ptr().cast::<u8>(),
                    std::mem::size_of_val(words),
                );
                assert!(Reader(bytes).property().is_err());
            }
        }
    }
}
