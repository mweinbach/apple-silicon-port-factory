//! Automation records. Adapted from Wine 12.0-rc2 dlls/oleaut32/recinfo.c,
//! tests/vartype.c and include/oaidl.idl. Copyright 2005 Jacek Caban and
//! the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod fixed;

use super::super::{
    VariantChangeTypeEx, VariantClear, VariantCopy, VariantCopyInd, DISP_E_TYPEMISMATCH, VT_ARRAY,
    VT_BOOL, VT_BSTR, VT_BYREF, VT_CY, VT_DATE, VT_DECIMAL, VT_DISPATCH, VT_ERROR, VT_I1, VT_I2,
    VT_I4, VT_I8, VT_INT, VT_INT_PTR, VT_R4, VT_R8, VT_RECORD, VT_SAFEARRAY, VT_UI1, VT_UI2,
    VT_UI4, VT_UI8, VT_UINT, VT_UINT_PTR, VT_UNKNOWN, VT_VARIANT,
};
use super::*;
use crate::kernel32::memory::inaccessible;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use std::ptr::addr_of;

const IID_RECORD_INFO: Guid = guid("0000002F-0000-0000-C000-000000000046");
const TYPE_E_FIELDNOTFOUND: HRESULT = 0x8002_8017u32 as i32;

type Object = ComObj<Record>;

struct Record {
    info: ComPtr,
    guid: Guid,
    name: String,
    size: usize,
    lcid: u32,
    fields: Vec<Field>,
}

struct Field {
    name: String,
    offset: usize,
    layout: Layout,
}

struct Layout {
    vt: u16,
    size: usize,
    // Only records built here are stored in this field. It owns one
    // reference to the nested IRecordInfo, independent of the source type.
    nested: Option<ComPtr>,
    fixed: Option<Box<fixed::Fixed>>,
}

struct Build {
    fields_left: usize,
    descriptors_left: usize,
    names_left: usize,
}

unsafe fn referenced(info: &ComPtr, href: u32) -> Result<ComPtr, HRESULT> {
    let mut target = null_mut();
    call_hr(info.as_ptr(), 14, &[href as u64, &raw mut target as u64])?;
    metadata_ptr(target, false)
}

// Each descriptor belongs to the type info that returned it. Keep it alive
// while reading nested TYPEDESC pointers and release it on every exit path.
unsafe fn read_descriptor<T, R>(
    info: &ComPtr,
    index: Option<u32>,
    read: impl FnOnce(*const T) -> Result<R, HRESULT>,
) -> Result<R, HRESULT> {
    let mut desc: *const T = null();
    let out = &raw mut desc as u64;
    let release = if let Some(i) = index {
        call_hr(info.as_ptr(), 6, &[i as u64, out])?;
        21 // ReleaseVarDesc
    } else {
        call_hr(info.as_ptr(), 3, &[out])?;
        19 // ReleaseTypeAttr
    };
    if desc.is_null() {
        return Err(E_FAIL);
    }
    let result = if inaccessible(desc as usize, size_of::<T>(), false).is_none() {
        read(desc)
    } else {
        Err(E_INVALIDARG)
    };
    call_metadata(info.as_ptr(), release, &[desc as u64])?;
    result
}

impl Build {
    unsafe fn name(&mut self, info: &ComPtr, id: i32) -> Result<String, HRESULT> {
        let mut value: *mut u16 = null_mut();
        let hr = call_hr(
            info.as_ptr(),
            12,
            &[id as u32 as u64, &raw mut value as u64, 0, 0, 0],
        );
        let name = (!value.is_null()).then(|| guest_text(value)).transpose();
        SysFreeString(value);
        hr?;
        let name = name?.ok_or(TYPE_E_ELEMENTNOTFOUND)?;
        self.names_left = self
            .names_left
            .checked_sub(name.len())
            .ok_or(E_OUTOFMEMORY)?;
        Ok(name)
    }

    unsafe fn record(
        &mut self,
        info: &ComPtr,
        alias: Option<Guid>,
        depth: usize,
    ) -> Result<Record, HRESULT> {
        if depth > 32 {
            return Err(TYPE_E_INVDATAREAD);
        }
        self.descriptors_left = self.descriptors_left.checked_sub(1).ok_or(E_OUTOFMEMORY)?;
        read_descriptor(info, None, |desc: *const TypeAttr| {
            let guid = alias.unwrap_or_else(|| addr_of!((*desc).guid).read_unaligned());
            match addr_of!((*desc).kind).read_unaligned() {
                TKIND_RECORD => (),
                TKIND_ALIAS => {
                    let target = addr_of!((*desc).alias).read_unaligned();
                    if target.vt != VT_USERDEFINED {
                        return Err(E_INVALIDARG);
                    }
                    let actual = referenced(info, target.value as u32)?;
                    return self.record(&actual, Some(guid), depth + 1);
                }
                _ => return Err(E_INVALIDARG),
            }
            let count = addr_of!((*desc).vars).read_unaligned() as usize;
            let size = addr_of!((*desc).instance_size).read_unaligned() as usize;
            let lcid = addr_of!((*desc).lcid).read_unaligned();
            if size == 0 || size > 256 * 1024 * 1024 {
                return Err(TYPE_E_INVDATAREAD);
            }
            self.fields_left = self.fields_left.checked_sub(count).ok_or(E_OUTOFMEMORY)?;
            let name = self.name(info, -1)?;
            let mut fields = Vec::with_capacity(count);
            let mut intervals = Vec::with_capacity(count);
            for index in 0..count {
                let field = read_descriptor(info, Some(index as u32), |var: *const VarDesc| {
                    let kind = addr_of!((*var).kind).read_unaligned();
                    if kind != 0 {
                        // A non-instance VARDESC's union does not describe
                        // a byte offset. Never use its pointer as an offset.
                        log::warn!("GetRecordInfoFromTypeInfo record member {index} has non-instance VARKIND {kind}");
                        return Err(TYPE_E_INVDATAREAD);
                    }
                    let id = addr_of!((*var).id).read_unaligned();
                    let name = self.name(info, id)?;
                    let offset = addr_of!((*var).value).cast::<u32>().read_unaligned() as usize;
                    let ty = addr_of!((*var).element.ty).read_unaligned();
                    let layout = self.layout(info, ty, depth + 1)?;
                    Ok(Field {
                        name,
                        offset,
                        layout,
                    })
                })?;
                let end = field
                    .offset
                    .checked_add(field.layout.size)
                    .ok_or(TYPE_E_INVDATAREAD)?;
                if end > size {
                    return Err(TYPE_E_INVDATAREAD);
                }
                intervals.push((field.offset, end));
                fields.push(field);
            }
            // A TKIND_RECORD is not a union. In particular, overlapping
            // owned fields could otherwise release the same pointer twice.
            intervals.sort_unstable();
            if intervals.windows(2).any(|pair| pair[0].1 > pair[1].0) {
                return Err(TYPE_E_INVDATAREAD);
            }
            Ok(Record {
                info: info.clone(),
                guid,
                name,
                size,
                lcid,
                fields,
            })
        })
    }

    unsafe fn layout(
        &mut self,
        info: &ComPtr,
        ty: TypeDesc,
        depth: usize,
    ) -> Result<Layout, HRESULT> {
        if depth > 32 {
            return Err(TYPE_E_INVDATAREAD);
        }
        self.descriptors_left = self.descriptors_left.checked_sub(1).ok_or(E_OUTOFMEMORY)?;
        let mut vt = ty.vt;
        let size = match vt {
            VT_I1 | VT_UI1 => 1,
            VT_I2 | VT_UI2 | VT_BOOL => 2,
            VT_I4 | VT_UI4 | VT_R4 | VT_INT | VT_UINT | VT_ERROR | VT_HRESULT => 4,
            VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_INT_PTR | VT_UINT_PTR | VT_BSTR
            | VT_DISPATCH | VT_UNKNOWN => 8,
            VT_DECIMAL => 16,
            VT_VARIANT => 24,
            VT_CARRAY => return self.fixed(info, ty.value, depth),
            VT_SAFEARRAY | VT_PTR => {
                if ty.value == 0 || inaccessible(ty.value, size_of::<TypeDesc>(), false).is_some() {
                    return Err(TYPE_E_INVDATAREAD);
                }
                let item = (ty.value as *const TypeDesc).read_unaligned();
                if vt == VT_SAFEARRAY {
                    let base = self.layout(info, item, depth + 1)?.variant_type();
                    if base & VT_ARRAY != 0 || base == VT_CARRAY {
                        return Err(TYPE_E_INVDATAREAD);
                    }
                    vt = VT_ARRAY | base;
                } else if item.vt == VT_USERDEFINED {
                    let target = referenced(info, item.value as u32)?;
                    vt = read_descriptor(&target, None, |t: *const TypeAttr| {
                        match addr_of!((*t).kind).read_unaligned() {
                            TKIND_DISPATCH => Ok(VT_DISPATCH),
                            TKIND_INTERFACE => Ok(VT_UNKNOWN),
                            kind => {
                                log::warn!("GetRecordInfoFromTypeInfo cannot manage a pointer to TYPEKIND {kind}");
                                Err(TYPE_E_UNSUPFORMAT)
                            }
                        }
                    })?;
                } else {
                    log::warn!(
                        "GetRecordInfoFromTypeInfo cannot manage a raw pointer to VARTYPE {:#06x}",
                        item.vt
                    );
                    return Err(TYPE_E_UNSUPFORMAT);
                }
                8
            }
            VT_USERDEFINED => {
                let target = referenced(info, ty.value as u32)?;
                return read_descriptor(&target, None, |desc: *const TypeAttr| {
                    match addr_of!((*desc).kind).read_unaligned() {
                        TKIND_ENUM => Ok(Layout {
                            vt: VT_I4,
                            size: 4,
                            nested: None,
                            fixed: None,
                        }),
                        TKIND_ALIAS => self.layout(
                            &target,
                            addr_of!((*desc).alias).read_unaligned(),
                            depth + 1,
                        ),
                        TKIND_RECORD => {
                            let nested = self.record(&target, None, depth + 1)?;
                            let size = nested.size;
                            let object = ComObj::new(vtable(), nested);
                            Ok(Layout {
                                vt: VT_RECORD,
                                size,
                                nested: ComPtr::from_raw(object.cast()),
                                fixed: None,
                            })
                        }
                        kind => {
                            log::warn!("GetRecordInfoFromTypeInfo cannot embed TYPEKIND {kind} in a record");
                            Err(TYPE_E_UNSUPFORMAT)
                        }
                    }
                });
            }
            _ => {
                log::warn!(
                    "GetRecordInfoFromTypeInfo has no Automation layout for VARTYPE {vt:#06x}"
                );
                return Err(TYPE_E_UNSUPFORMAT);
            }
        };
        Ok(Layout {
            vt,
            size,
            nested: None,
            fixed: None,
        })
    }
}

pub unsafe extern "win64" fn GetRecordInfoFromTypeInfo(
    info: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out, 1) || !readable(info.cast::<usize>(), 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let Ok(source) = metadata_ptr(info, true) else {
        return E_INVALIDARG;
    };
    let mut build = Build {
        fields_left: 1 << 18,
        descriptors_left: 1 << 19,
        names_left: 1 << 24,
    };
    match build.record(&source, None, 0) {
        Ok(record) => {
            out.write_unaligned(ComObj::new(vtable(), record).cast());
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn GetRecordInfoFromGuids(
    library: *const Guid,
    major: u32,
    minor: u32,
    lcid: u32,
    record: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !readable(library, 1) || !readable(record, 1) || !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let mut lib = null_mut();
    let hr = LoadRegTypeLib(library, major as u16, minor as u16, lcid, &mut lib);
    if hr < 0 {
        return hr;
    }
    let Some(lib) = ComPtr::from_raw(lib) else {
        return E_FAIL;
    };
    let mut info = null_mut();
    if let Err(hr) = call_hr(lib.as_ptr(), 6, &[record as u64, &raw mut info as u64]) {
        return hr;
    }
    let Some(info) = ComPtr::from_raw(info) else {
        return E_FAIL;
    };
    GetRecordInfoFromTypeInfo(info.as_ptr(), out)
}

impl Layout {
    fn nested_record(&self) -> Option<&Record> {
        self.nested
            .as_ref()
            .map(|object| unsafe { ComObj::inner(object.as_ptr().cast()) })
    }

    fn owns_data(&self) -> bool {
        if let Some(fixed) = &self.fixed {
            return fixed.owns_data();
        }
        matches!(
            self.vt,
            VT_BSTR | VT_DISPATCH | VT_UNKNOWN | VT_VARIANT | VT_RECORD
        ) || self.vt & VT_ARRAY != 0
    }

    // These TYPEDESC types have no standalone VARIANT representation.
    // Use a signed HRESULT and the full width of a Win64 pointer.
    fn variant_type(&self) -> u16 {
        match self.vt {
            VT_HRESULT => VT_ERROR,
            VT_INT_PTR => VT_I8,
            VT_UINT_PTR => VT_UI8,
            vt => vt,
        }
    }

    unsafe fn clear(&self, field: *mut u8) -> HRESULT {
        if let Some(fixed) = &self.fixed {
            return fixed.clear(field);
        }
        if let Some(nested) = self.nested_record() {
            return nested.clear(field);
        }
        if !self.owns_data() {
            if matches!(self.vt, VT_INT_PTR | VT_UINT_PTR) {
                field.cast::<usize>().write_unaligned(0);
            }
            return S_OK;
        }
        // Detach before releasing interface references, which can reenter.
        // A locked SAFEARRAY cannot be cleared and must remain attached.
        let mut value = [0u64; 3];
        let dst = if self.vt == VT_VARIANT {
            value.as_mut_ptr().cast::<u8>()
        } else {
            value[0] = self.vt as u64;
            value.as_mut_ptr().add(1).cast::<u8>()
        };
        dst.copy_from_nonoverlapping(field, self.size);
        field.write_bytes(0, self.size);
        let hr = VariantClear(value.as_mut_ptr().cast());
        if hr < 0 {
            field.copy_from_nonoverlapping(dst, self.size);
        }
        hr
    }

    unsafe fn get(&self, field: *const u8, out: *mut u8) -> HRESULT {
        if let Some(fixed) = &self.fixed {
            return fixed.get(field, out);
        }
        if self.vt == VT_VARIANT {
            return VariantCopy(out, field);
        }
        let mut value = [0u64; 3];
        if let Some(nested) = self.nested.as_ref() {
            value[1] = field as u64;
            value[2] = nested.as_ptr() as u64;
        } else {
            // DECIMAL occupies the first 16 bytes of a VARIANT. Its
            // wReserved overlaps vt, unlike the payload of other types.
            let start = usize::from(self.vt != VT_DECIMAL);
            value
                .as_mut_ptr()
                .add(start)
                .cast::<u8>()
                .copy_from_nonoverlapping(field, self.size);
        }
        value[0] = (value[0] & !0xffff) | self.variant_type() as u64;
        VariantCopy(out, value.as_ptr().cast())
    }

    unsafe fn get_ref(&self, field: *mut u8, out: *mut u8, array: *mut *mut c_void) -> HRESULT {
        if self.fixed.is_some() {
            if !array.is_null() {
                array.write_unaligned(null_mut());
            }
            log::warn!("IRecordInfo::GetFieldNoCopy cannot lend a SAFEARRAY descriptor for an inline C array");
            return E_NOTIMPL;
        }
        let hr = VariantClear(out);
        if hr < 0 {
            return hr;
        }
        let info = self
            .nested
            .as_ref()
            .map_or(0, |nested| nested.as_ptr() as u64);
        out.cast::<[u64; 3]>().write_unaligned([
            (self.variant_type() | VT_BYREF) as u64,
            field as u64,
            info,
        ]);
        if !array.is_null() {
            array.write_unaligned(null_mut());
        }
        S_OK
    }

    unsafe fn store(&self, field: *mut u8, value: *const u8) {
        match self.vt {
            VT_VARIANT => field.copy_from_nonoverlapping(value, self.size),
            VT_DECIMAL => {
                field.copy_from_nonoverlapping(value, self.size);
                field.cast::<u16>().write_unaligned(0);
            }
            _ => field.copy_from_nonoverlapping(value.add(8), self.size),
        }
    }

    unsafe fn put(
        &self,
        field: *mut u8,
        input: *const u8,
        flags: u32,
        lcid: u32,
        no_copy: bool,
    ) -> HRESULT {
        let from = input.cast::<u16>().read_unaligned();
        let to = self.variant_type();
        if flags == 8 && !matches!(to, VT_UNKNOWN | VT_DISPATCH) {
            return DISP_E_TYPEMISMATCH;
        }
        if let Some(fixed) = &self.fixed {
            if no_copy {
                log::warn!("IRecordInfo::PutFieldNoCopy cannot replace inline C array storage");
                return E_NOTIMPL;
            }
            return fixed.put(field, input);
        }
        if no_copy {
            // NoCopy cannot coerce its source. A scalar in a VARIANT field
            // also fits inline and replaces any previous owned payload.
            if to != VT_VARIANT && from != to {
                return DISP_E_TYPEMISMATCH;
            }
            if !matches!(from,0..=7|VT_ERROR|VT_BOOL|VT_DECIMAL|VT_I1..=VT_UINT) {
                log::warn!(
                    "IRecordInfo::PutFieldNoCopy cannot transfer ownership of VARTYPE {from:#06x}"
                );
                return E_NOTIMPL;
            }
            let mut value = [0u8; 24];
            value.as_mut_ptr().copy_from_nonoverlapping(input, 24);
            let hr = self.clear(field);
            if hr < 0 {
                return hr;
            }
            self.store(field, value.as_ptr());
            return S_OK;
        }
        if let Some(record) = self.nested_record() {
            if from & !VT_BYREF != VT_RECORD {
                return DISP_E_TYPEMISMATCH;
            }
            let info = input.add(16).cast::<*mut c_void>().read_unaligned();
            let src = input.add(8).cast::<*const u8>().read_unaligned();
            let mut size = 0u32;
            if !record.matches(info)
                || call_hr(info, 8, &[&raw mut size as u64]).is_err()
                || size as usize != record.size
            {
                return DISP_E_TYPEMISMATCH;
            }
            return record.assign(src, field);
        }
        let mut value = [0u8; 24];
        let hr = if to == VT_VARIANT || from & !VT_BYREF == to {
            VariantCopyInd(value.as_mut_ptr(), input)
        } else if to & VT_ARRAY != 0 || flags == 8 {
            return DISP_E_TYPEMISMATCH;
        } else {
            VariantChangeTypeEx(value.as_mut_ptr(), input, lcid, 0, to)
        };
        if hr < 0 {
            return hr;
        }
        let hr = self.clear(field);
        if hr < 0 {
            VariantClear(value.as_mut_ptr());
            return hr;
        }
        // Ownership of the converted value moves into this instance.
        self.store(field, value.as_ptr());
        S_OK
    }

    unsafe fn copy_to_empty(&self, src: *const u8, dst: *mut u8) -> HRESULT {
        if let Some(fixed) = &self.fixed {
            return fixed.copy_to_empty(src, dst);
        }
        if let Some(nested) = self.nested_record() {
            nested.copy_to_empty(src, dst)
        } else if self.vt == VT_VARIANT {
            VariantCopy(dst, src)
        } else if self.owns_data() {
            let mut value = [0u8; 24];
            let hr = self.get(src, value.as_mut_ptr());
            if hr >= 0 {
                self.store(dst, value.as_ptr());
            }
            hr
        } else {
            dst.copy_from_nonoverlapping(src, self.size);
            S_OK
        }
    }
}

impl Record {
    unsafe fn matches(&self, other: *mut c_void) -> bool {
        let mut guid = Guid::ZERO;
        !other.is_null() && call_hr(other, 6, &[&raw mut guid as u64]).is_ok() && guid == self.guid
    }

    fn valid(&self, data: *const u8, write: bool) -> bool {
        !data.is_null() && inaccessible(data as usize, self.size, write).is_none()
    }

    unsafe fn field(&self, name: *const u16) -> Result<&Field, HRESULT> {
        let name = guest_text(name)?;
        self.fields
            .iter()
            .find(|field| field.name == name)
            .ok_or(TYPE_E_FIELDNOTFOUND)
    }

    unsafe fn clear(&self, data: *mut u8) -> HRESULT {
        for field in &self.fields {
            let hr = field.layout.clear(data.add(field.offset));
            if hr < 0 {
                return hr;
            }
        }
        S_OK
    }

    unsafe fn copy_to_empty(&self, src: *const u8, dst: *mut u8) -> HRESULT {
        for field in &self.fields {
            let hr = field
                .layout
                .copy_to_empty(src.add(field.offset), dst.add(field.offset));
            if hr < 0 {
                return hr;
            }
        }
        S_OK
    }

    unsafe fn assign(&self, src: *const u8, dst: *mut u8) -> HRESULT {
        if !self.valid(src, false) || !self.valid(dst, true) {
            return E_INVALIDARG;
        }
        if std::ptr::eq(src, dst) {
            return S_OK;
        }
        if (src as usize).abs_diff(dst as usize) < self.size {
            return E_INVALIDARG;
        }
        // Stage all allocations and AddRefs before releasing the old data.
        let mut copy = Vec::<u8>::new();
        if copy.try_reserve_exact(self.size).is_err() {
            return E_OUTOFMEMORY;
        }
        copy.resize(self.size, 0);
        let hr = self.copy_to_empty(src, copy.as_mut_ptr());
        let hr = if hr < 0 { hr } else { self.clear(dst) };
        if hr < 0 {
            self.clear(copy.as_mut_ptr());
            return hr;
        }
        dst.copy_from_nonoverlapping(copy.as_ptr(), self.size);
        S_OK
    }

    unsafe fn put(
        &self,
        flags: u32,
        data: *mut u8,
        name: *const u16,
        value: *const u8,
        no_copy: bool,
    ) -> HRESULT {
        if !matches!(flags, 4 | 8) || !self.valid(data, true) || !readable(value, 24) {
            return E_INVALIDARG;
        }
        let field = match self.field(name) {
            Ok(f) => f,
            Err(hr) => return hr,
        };
        field
            .layout
            .put(data.add(field.offset), value, flags, self.lcid, no_copy)
    }
}

fn vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            crate::com::com_add_ref::<Record> as *const () as usize,
            crate::com::com_release::<Record> as *const () as usize,
            init as *const () as usize,
            clear as *const () as usize,
            copy as *const () as usize,
            get_guid as *const () as usize,
            get_name as *const () as usize,
            get_size as *const () as usize,
            get_type_info as *const () as usize,
            get_field as *const () as usize,
            get_field_ref as *const () as usize,
            put_field as *const () as usize,
            put_field_ref as *const () as usize,
            get_field_names as *const () as usize,
            is_matching as *const () as usize,
            create as *const () as usize,
            create_copy as *const () as usize,
            destroy as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn query(
    this: *mut Object,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let iid = match query_iid(iid, out) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    crate::com::qi_helper(this, &iid, out, &[IID_RECORD_INFO])
}

unsafe extern "win64" fn init(this: *mut Object, data: *mut u8) -> HRESULT {
    let record = ComObj::inner(this);
    if !record.valid(data, true) {
        return E_INVALIDARG;
    }
    data.write_bytes(0, record.size);
    S_OK
}

unsafe extern "win64" fn clear(this: *mut Object, data: *mut u8) -> HRESULT {
    let record = ComObj::inner(this);
    if !record.valid(data, true) {
        return E_INVALIDARG;
    }
    record.clear(data)
}

unsafe extern "win64" fn copy(this: *mut Object, src: *const u8, dst: *mut u8) -> HRESULT {
    ComObj::inner(this).assign(src, dst)
}

unsafe extern "win64" fn get_guid(this: *mut Object, out: *mut Guid) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ComObj::inner(this).guid);
    S_OK
}

unsafe extern "win64" fn get_name(this: *mut Object, out: *mut *mut u16) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    write_texts(&[(out, Some(&ComObj::inner(this).name))])
}

unsafe extern "win64" fn get_size(this: *mut Object, out: *mut u32) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ComObj::inner(this).size as u32);
    S_OK
}

unsafe extern "win64" fn get_type_info(this: *mut Object, out: *mut *mut c_void) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ComObj::inner(this).info.clone().into_raw());
    S_OK
}

unsafe extern "win64" fn get_field(
    this: *mut Object,
    data: *const u8,
    name: *const u16,
    out: *mut u8,
) -> HRESULT {
    let record = ComObj::inner(this);
    if !record.valid(data, false) || !writable(out, 24) || !readable(out, 24) {
        return E_INVALIDARG;
    }
    match record.field(name) {
        Ok(field) => field.layout.get(data.add(field.offset), out),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn get_field_ref(
    this: *mut Object,
    data: *mut u8,
    name: *const u16,
    out: *mut u8,
    array: *mut *mut c_void,
) -> HRESULT {
    let record = ComObj::inner(this);
    if !record.valid(data, false)
        || !writable(out, 24)
        || !readable(out, 24)
        || (!array.is_null() && !writable(array, 1))
    {
        return E_INVALIDARG;
    }
    match record.field(name) {
        Ok(field) => field.layout.get_ref(data.add(field.offset), out, array),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn put_field(
    this: *mut Object,
    flags: u32,
    data: *mut u8,
    name: *const u16,
    value: *const u8,
) -> HRESULT {
    ComObj::inner(this).put(flags, data, name, value, false)
}

unsafe extern "win64" fn put_field_ref(
    this: *mut Object,
    flags: u32,
    data: *mut u8,
    name: *const u16,
    value: *const u8,
) -> HRESULT {
    ComObj::inner(this).put(flags, data, name, value, true)
}

unsafe extern "win64" fn get_field_names(
    this: *mut Object,
    count: *mut u32,
    names: *mut *mut u16,
) -> HRESULT {
    if !writable(count, 1) || !readable(count, 1) {
        return E_INVALIDARG;
    }
    let fields = &ComObj::inner(this).fields;
    let n = fields.len().min(count.read_unaligned() as usize);
    if !names.is_null() {
        if !writable(names, n) {
            return E_INVALIDARG;
        }
        let values: Vec<_> = fields[..n]
            .iter()
            .enumerate()
            .map(|(i, field)| (names.add(i), Some(field.name.as_str())))
            .collect();
        let hr = write_texts(&values);
        if hr < 0 {
            return hr;
        }
    }
    count.write_unaligned(n as u32);
    S_OK
}

unsafe extern "win64" fn is_matching(this: *mut Object, other: *mut c_void) -> i32 {
    ComObj::inner(this).matches(other) as i32
}

unsafe extern "win64" fn create(this: *mut Object) -> *mut u8 {
    let size = ComObj::inner(this).size;
    let data = CoTaskMemAlloc(size).cast::<u8>();
    if !data.is_null() {
        data.write_bytes(0, size);
    }
    data
}

unsafe extern "win64" fn create_copy(
    this: *mut Object,
    src: *const u8,
    out: *mut *mut u8,
) -> HRESULT {
    let record = ComObj::inner(this);
    if !writable(out, 1) || !record.valid(src, false) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let data = create(this);
    if data.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = record.copy_to_empty(src, data);
    if hr < 0 {
        record.clear(data);
        CoTaskMemFree(data.cast());
        return hr;
    }
    out.write_unaligned(data);
    S_OK
}

unsafe extern "win64" fn destroy(this: *mut Object, data: *mut u8) -> HRESULT {
    let hr = clear(this, data);
    if hr >= 0 {
        CoTaskMemFree(data.cast());
    }
    hr
}

// A VAR_PERINSTANCE description addresses a field in the caller's record.
// Use the record ownership rules for getters and setters so BSTRs and
// embedded VARIANTs have exactly the same lifetime as IRecordInfo fields.
pub(super) unsafe fn invoke_variable(
    entry: imports::Entry<'_>,
    member: &Member,
    instance: *mut c_void,
    flags: u16,
    params: *mut u8,
    result: *mut u8,
    arg_error: *mut u32,
) -> HRESULT {
    const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;
    const DISP_E_PARAMNOTFOUND: HRESULT = 0x8002_0004u32 as i32;
    const DISP_E_BADPARAMCOUNT: HRESULT = 0x8002_000eu32 as i32;
    let Detail::Variable { kind, .. } = member.detail else {
        return DISP_E_MEMBERNOTFOUND;
    };
    let get = flags & 2 != 0;
    let set = matches!(flags, 4 | 8);
    if !get && !set || (set && (kind == 2 || member.flags & 1 != 0)) {
        return DISP_E_MEMBERNOTFOUND;
    }
    let count = params.add(16).cast::<u32>().read_unaligned();
    if (get && count != 0) || (set && count != 1) {
        return DISP_E_BADPARAMCOUNT;
    }
    if set && !arg_error.is_null() && !writable(arg_error, 1) {
        return E_INVALIDARG;
    }
    if get && !result.is_null() && inaccessible(result as usize, 24, true).is_some() {
        return E_INVALIDARG;
    }
    if kind == 2 {
        // VAR_CONST values, including BSTRs, must be independent copies.
        let description = match member.variable(entry.library) {
            Ok(desc) => desc,
            Err(hr) => return hr,
        };
        if result.is_null() {
            return S_OK;
        }
        return VariantCopy(result, description.value.value as *const u8);
    }
    if kind != 0 || entry.ty().attr.kind != TKIND_RECORD {
        log::warn!(
            "ITypeInfo::Invoke has no instance record storage for VARKIND {kind} in TYPEKIND {}",
            entry.ty().attr.kind
        );
        return E_NOTIMPL;
    }
    if instance.is_null() {
        return E_INVALIDARG;
    }
    let Some(name) = member.doc.name.as_deref() else {
        return DISP_E_MEMBERNOTFOUND;
    };
    let name = to_wide_z(name);
    let value = if set {
        let named = params.add(20).cast::<u32>().read_unaligned();
        let ids = params.add(8).cast::<*const i32>().read_unaligned();
        if named != 1
            || ids.is_null()
            || inaccessible(ids as usize, 4, false).is_some()
            || ids.read_unaligned() != -3
        {
            return DISP_E_PARAMNOTFOUND;
        }
        let input = params.cast::<*const u8>().read_unaligned();
        if input.is_null() || inaccessible(input as usize, 24, false).is_some() {
            return E_INVALIDARG;
        }
        input
    } else {
        null()
    };
    let info = info_at(entry.object, entry.index, false);
    let mut object = null_mut();
    let hr = GetRecordInfoFromTypeInfo(info.cast(), &mut object);
    info_release(info);
    if hr < 0 {
        return hr;
    }
    let Some(record) = ComPtr::from_raw(object) else {
        return E_FAIL;
    };
    if get {
        let mut unused = [0u8; 24];
        let out = if result.is_null() {
            unused.as_mut_ptr()
        } else {
            result
        };
        let hr = get_field(record.as_ptr().cast(), instance.cast(), name.as_ptr(), out);
        if result.is_null() {
            VariantClear(unused.as_mut_ptr());
        }
        hr
    } else {
        let hr = put_field(
            record.as_ptr().cast(),
            flags as u32,
            instance.cast(),
            name.as_ptr(),
            value,
        );
        if hr == DISP_E_TYPEMISMATCH && !arg_error.is_null() {
            arg_error.write_unaligned(0);
        }
        hr
    }
}
