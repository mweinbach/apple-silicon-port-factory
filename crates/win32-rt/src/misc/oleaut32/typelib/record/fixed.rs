//! Inline ARRAYDESC fields in Automation records.
//! Uses the same SAFEARRAY and VARIANT ownership operations as ordinary
//! fields. Layouts follow Wine 12.0-rc2 include/oaidl.idl and
//! dlls/oleaut32/typelib.c (Wine project authors).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::super::{
    SafeArrayAccessData, SafeArrayCreateEx, SafeArrayDestroy, SafeArrayGetDim,
    SafeArrayGetElemsize, SafeArrayGetLBound, SafeArrayGetRecordInfo, SafeArrayGetUBound,
    SafeArrayGetVartype, SafeArrayUnaccessData,
};
use super::*;

pub(super) struct Fixed {
    element: Layout,
    count: usize,
    bounds: Vec<[u32; 2]>,
}

impl Build {
    pub(super) unsafe fn fixed(
        &mut self,
        info: &ComPtr,
        ptr: usize,
        depth: usize,
    ) -> Result<Layout, HRESULT> {
        if ptr == 0 || inaccessible(ptr, 20, false).is_some() {
            return Err(TYPE_E_INVDATAREAD);
        }
        let array = ptr as *const u8;
        let dims = array.add(16).cast::<u16>().read_unaligned() as usize;
        if dims == 0 {
            return Err(TYPE_E_INVDATAREAD);
        }
        if dims > 64 {
            log::warn!(
                "GetRecordInfoFromTypeInfo fixed array exceeds the SAFEARRAY rank limit ({dims})"
            );
            return Err(TYPE_E_UNSUPFORMAT);
        }
        if inaccessible(ptr, 20 + dims * 8, false).is_some() {
            return Err(TYPE_E_INVDATAREAD);
        }
        let child = array.cast::<TypeDesc>().read_unaligned();
        let element = self.layout(info, child, depth + 1)?;
        if element.vt == VT_CARRAY || element.vt & VT_ARRAY != 0 {
            log::warn!(
                "GetRecordInfoFromTypeInfo requires a single ARRAYDESC for multidimensional fields"
            );
            return Err(TYPE_E_UNSUPFORMAT);
        }
        let mut count = 1usize;
        let mut bounds = Vec::with_capacity(dims);
        for i in 0..dims {
            let bound = array.add(20 + 8 * i).cast::<[u32; 2]>().read_unaligned();
            if bound[0] == 0
                || i32::try_from(i64::from(bound[1] as i32) + i64::from(bound[0]) - 1).is_err()
            {
                return Err(TYPE_E_INVDATAREAD);
            }
            count = count
                .checked_mul(bound[0] as usize)
                .ok_or(TYPE_E_INVDATAREAD)?;
            bounds.push(bound);
        }
        let size = count.checked_mul(element.size).ok_or(TYPE_E_INVDATAREAD)?;
        if size > 256 * 1024 * 1024 {
            return Err(TYPE_E_INVDATAREAD);
        }
        Ok(Layout {
            vt: VT_CARRAY,
            size,
            nested: None,
            fixed: Some(Box::new(Fixed {
                element,
                count,
                bounds,
            })),
        })
    }
}

impl Fixed {
    fn size(&self) -> usize {
        self.count * self.element.size
    }

    pub(super) fn owns_data(&self) -> bool {
        self.element.owns_data()
    }

    pub(super) unsafe fn clear(&self, field: *mut u8) -> HRESULT {
        if self.owns_data() {
            for i in 0..self.count {
                let hr = self.element.clear(field.add(i * self.element.size));
                if hr < 0 {
                    return hr;
                }
            }
        }
        S_OK
    }

    pub(super) unsafe fn copy_to_empty(&self, src: *const u8, dst: *mut u8) -> HRESULT {
        if !self.owns_data() {
            dst.copy_from_nonoverlapping(src, self.size());
            return S_OK;
        }
        // The destination is initialized to zero. The owner of that buffer
        // clears it on failure, including any partially constructed element.
        for i in 0..self.count {
            let offset = i * self.element.size;
            let hr = self.element.copy_to_empty(src.add(offset), dst.add(offset));
            if hr < 0 {
                return hr;
            }
        }
        S_OK
    }

    pub(super) unsafe fn get(&self, field: *const u8, out: *mut u8) -> HRESULT {
        let vt = self.element.variant_type();
        let info = self
            .element
            .nested
            .as_ref()
            .map_or(null_mut(), ComPtr::as_ptr);
        let array = SafeArrayCreateEx(
            vt,
            self.bounds.len() as u32,
            self.bounds.as_ptr().cast(),
            info,
        );
        if array.is_null() {
            return E_OUTOFMEMORY;
        }
        if SafeArrayGetElemsize(array) as usize != self.element.size {
            SafeArrayDestroy(array);
            return TYPE_E_TYPEMISMATCH;
        }
        let mut data = null_mut();
        let mut hr = SafeArrayAccessData(array, &mut data);
        if hr >= 0 {
            hr = if data.is_null() {
                E_OUTOFMEMORY
            } else {
                self.copy_to_empty(field, data.cast())
            };
            let unlock = SafeArrayUnaccessData(array);
            if hr >= 0 {
                hr = unlock;
            }
        }
        if hr >= 0 {
            hr = VariantClear(out);
        }
        if hr < 0 {
            SafeArrayDestroy(array);
            return hr;
        }
        out.cast::<[u64; 3]>()
            .write_unaligned([(VT_ARRAY | vt) as u64, array as u64, 0]);
        S_OK
    }

    unsafe fn check_shape(&self, array: *mut u8) -> bool {
        if array.is_null()
            || inaccessible(array as usize, 24 + 8 * self.bounds.len(), false).is_some()
            || inaccessible(array.wrapping_sub(16) as usize, 16, false).is_some()
            || inaccessible(array.add(8) as usize, 4, true).is_some()
            || SafeArrayGetDim(array.cast()) as usize != self.bounds.len()
            || SafeArrayGetElemsize(array) as usize != self.element.size
        {
            return false;
        }
        let mut vt = 0;
        if SafeArrayGetVartype(array, &mut vt) < 0 || vt != self.element.variant_type() {
            return false;
        }
        for (i, &[n, base]) in self.bounds.iter().enumerate() {
            let mut lower = 0i32;
            let mut upper = 0i32;
            let dim = (i + 1) as u32;
            if SafeArrayGetLBound(array, dim, &mut lower) < 0
                || SafeArrayGetUBound(array, dim, &mut upper) < 0
                || lower != base as i32
                || i64::from(upper) - i64::from(lower) + 1 != i64::from(n)
            {
                return false;
            }
        }
        if let Some(target) = self.element.nested_record() {
            let mut info = null_mut();
            if SafeArrayGetRecordInfo(array, &mut info) < 0 {
                return false;
            }
            let Some(info) = ComPtr::from_raw(info) else {
                return false;
            };
            if !target.matches(info.as_ptr()) {
                return false;
            }
        }
        true
    }

    pub(super) unsafe fn put(&self, field: *mut u8, input: *const u8) -> HRESULT {
        let vt = input.cast::<u16>().read_unaligned();
        if vt & !VT_BYREF != VT_ARRAY | self.element.variant_type() {
            return DISP_E_TYPEMISMATCH;
        }
        let mut array = input.add(8).cast::<*mut u8>().read_unaligned();
        if vt & VT_BYREF != 0 {
            if array.is_null() || inaccessible(array as usize, 8, false).is_some() {
                return E_INVALIDARG;
            }
            array = array.cast::<*mut u8>().read_unaligned();
        }
        if !self.check_shape(array) {
            return DISP_E_TYPEMISMATCH;
        }
        // The source can point at storage owned by the old field. Finish
        // acquiring the copy, including all references, before clearing it.
        let mut staged = Vec::new();
        if staged.try_reserve_exact(self.size()).is_err() {
            return E_OUTOFMEMORY;
        }
        staged.resize(self.size(), 0);
        let mut data = null_mut();
        let mut hr = SafeArrayAccessData(array, &mut data);
        if hr < 0 {
            return hr;
        }
        hr = if data.is_null() || inaccessible(data as usize, self.size(), false).is_some() {
            E_INVALIDARG
        } else {
            self.copy_to_empty(data.cast(), staged.as_mut_ptr())
        };
        let unlock = SafeArrayUnaccessData(array);
        if hr >= 0 {
            hr = unlock;
        }
        if hr >= 0 {
            hr = self.clear(field);
        }
        if hr < 0 {
            self.clear(staged.as_mut_ptr());
            return hr;
        }
        field.copy_from_nonoverlapping(staged.as_ptr(), self.size());
        S_OK
    }
}
