//! ATL property maps and IPropertyBag persistence.
//!
//! Win64 layouts and COM contracts from Wine 12.0-rc2, include/{atlbase.h,
//! atlcom.h,oaidl.idl,ocidl.idl,oleauto.h}. Copyright 2004 Aric Stewart and
//! 2014 Qian Hong for CodeWeavers, 2002 Ove Kaaven, 1999 Paul Quinn and
//! Francis Beaudet, 2003 Alexandre Julliard, and the Wine project authors.
//! Missing-property handling follows dlls/oleaut32/olefont.c, Copyright
//! 1999 Francis Beaudet and 2006 Google (Benjamin Arai).
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The persistence entry points in Wine's dlls/atl/atl.c are placeholders.
//! The property bag path below uses the actual IPropertyBag and IDispatch
//! methods. The private ATL stream format remains unsupported.

use crate::com::{com_call_qi, com_call_release, ComPtr, Guid, IID_IDispatch};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface::method;
use crate::misc::oleaut32::{
    SafeArrayDestroy, SysFreeString, VariantChangeType, VariantClear, VariantCopyInd,
};
use crate::types::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};

const ATL_VER_100: u32 = 0x0a00;
const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
const VT_RECORD: u16 = 36;
const VT_ARRAY: u16 = 0x2000;
const DISP_E_BADVARTYPE: i32 = 0x8002_0008u32 as i32;
const DISP_E_TYPEMISMATCH: i32 = 0x8002_0005u32 as i32;
const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;
const VT_BYREF: u16 = 0x4000;
const DISPATCH_PROPERTYGET: u64 = 2;
const DISPATCH_PROPERTYPUT: u64 = 4;
const DISPATCH_PROPERTYPUTREF: u64 = 8;
const DISPID_PROPERTYPUT: i32 = -3;
const LOCALE_USER_DEFAULT: u64 = 0x0400;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Entry {
    name: *const u16,
    dispid: i32,
    page: *const Guid,
    iid: *const Guid,
    offset: u32,
    size: u32,
    vt: u16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Entry100 {
    name: *const u16,
    page: *const Guid,
    iid: *const Guid,
    classes: *const c_void,
    class_count: u32,
    dispid: i32,
    offset: u32,
    size: u32,
    vt: u16,
}

const _: () = assert!(size_of::<Entry>() == 48 && size_of::<Entry100>() == 56);

fn check(addr: usize, bytes: usize, write: bool) -> Result<(), i32> {
    if addr == 0 || inaccessible(addr, bytes, write).is_some() {
        Err(E_POINTER)
    } else {
        Ok(())
    }
}

unsafe fn read_entry(version: u32, cursor: &mut usize) -> Result<Entry, i32> {
    let addr = *cursor;
    let width = if version < ATL_VER_100 {
        size_of::<Entry>()
    } else {
        size_of::<Entry100>()
    };
    check(addr, width, false)?;
    *cursor = addr.checked_add(width).ok_or(E_POINTER)?;
    if version < ATL_VER_100 {
        return Ok((addr as *const Entry).read_unaligned());
    }
    let entry = (addr as *const Entry100).read_unaligned();
    if !entry.name.is_null() && (!entry.classes.is_null() || entry.class_count != 0) {
        if entry.classes.is_null() || !matches!(entry.vt, VT_DISPATCH | VT_UNKNOWN) {
            return Err(E_INVALIDARG);
        }
        // Modern ATL permits either an array of CLSIDs or a caller-supplied
        // validator. The public layout types both as void*. An IPropertyBag
        // may activate the object during Read, so rejecting it afterwards
        // would be too late to enforce the control's policy.
        log::warn!("ATL property persistence denied DISPID {} with an unverifiable CLSID policy (count {})", entry.dispid, entry.class_count);
        return Err(E_ACCESSDENIED);
    }
    Ok(Entry {
        name: entry.name,
        page: entry.page,
        iid: entry.iid,
        dispid: entry.dispid,
        offset: entry.offset,
        size: entry.size,
        vt: entry.vt,
    })
}

fn succeeded(hr: i32) -> Result<(), i32> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

fn field_size(vt: u16) -> Result<usize, i32> {
    match vt {
        16 | 17 => Ok(1),                   // I1, UI1
        2 | VT_BOOL | 18 => Ok(2),          // I2, VARIANT_BOOL, UI2
        3 | 4 | 10 | 19 | 22 | 23 => Ok(4), // I4, R4, ERROR, UI4, INT, UINT
        5 | 6 | 7 | VT_BSTR | VT_DISPATCH | VT_UNKNOWN | 20 | 21 => Ok(8),
        VT_DECIMAL => Ok(16),
        VT_VARIANT => Ok(24),
        VT_RECORD => {
            // A raw member has no associated IRecordInfo. A VT_RECORD
            // carried in a VARIANT or a dispatch property does have one.
            log::warn!("ATL property persistence requires IRecordInfo for a raw VT_RECORD member");
            Err(DISP_E_TYPEMISMATCH)
        }
        tag if tag & VT_ARRAY != 0 && matches!(tag & !VT_ARRAY, 2..=14 | 16..=23 | VT_RECORD) => {
            Ok(8)
        }
        _ => Err(DISP_E_BADVARTYPE),
    }
}

#[repr(C, align(8))]
struct Variant([u8; 24]);

impl Variant {
    fn new(vt: u16) -> Self {
        let mut v = Self([0; 24]);
        v.0[..2].copy_from_slice(&vt.to_le_bytes());
        v
    }

    fn tag(&self) -> u16 {
        u16::from_le_bytes([self.0[0], self.0[1]])
    }

    // A bag may supply a different scalar type. Never expose a borrowed
    // BYREF value to a field, and finish coercion before replacing any data.
    unsafe fn coerce(&mut self, expected: u16) -> Result<(), i32> {
        if self.tag() & VT_BYREF != 0 {
            let mut owned = Self::new(VT_EMPTY);
            succeeded(VariantCopyInd(owned.0.as_mut_ptr(), self.0.as_ptr()))?;
            *self = owned;
        }
        if !matches!(self.tag(), VT_EMPTY | VT_NULL | VT_RECORD) {
            field_size(self.tag())?;
        }
        if matches!(self.tag(), VT_DISPATCH | VT_UNKNOWN) {
            let object = self
                .0
                .as_ptr()
                .add(8)
                .cast::<*mut c_void>()
                .read_unaligned();
            if !object.is_null() {
                method(object, 2)?;
            }
        }
        if !matches!(expected, VT_VARIANT | VT_EMPTY) && self.tag() != expected {
            let mut converted = Self::new(VT_EMPTY);
            succeeded(VariantChangeType(
                converted.0.as_mut_ptr(),
                self.0.as_ptr(),
                0,
                expected,
            ))?;
            *self = converted;
        }
        Ok(())
    }
}

impl Drop for Variant {
    fn drop(&mut self) {
        unsafe {
            if matches!(self.tag(), VT_DISPATCH | VT_UNKNOWN) {
                let object = self
                    .0
                    .as_ptr()
                    .add(8)
                    .cast::<*mut c_void>()
                    .read_unaligned();
                if !object.is_null() && method(object, 2).is_err() {
                    log::warn!(
                        "ATL property persistence rejected an invalid returned COM interface"
                    );
                    return;
                }
            }
            VariantClear(self.0.as_mut_ptr());
        }
    }
}

struct Member {
    data: *mut u8,
    size: usize,
    vt: u16,
}

impl Member {
    fn new(entry: &Entry, this: *mut c_void, load: bool) -> Result<Self, i32> {
        if this.is_null() {
            return Err(E_POINTER);
        }
        let size = entry.size as usize;
        let vt = entry.vt;
        if field_size(vt)? != size && !(vt == VT_BOOL && matches!(size, 1 | 4)) {
            return Err(E_INVALIDARG);
        }
        entry.offset.checked_add(entry.size).ok_or(E_INVALIDARG)?;
        let addr = (this as usize)
            .checked_add(entry.offset as usize)
            .ok_or(E_POINTER)?;
        check(addr, size, false)?;
        if load {
            check(addr, size, true)?;
        }
        Ok(Self {
            data: addr as *mut u8,
            size,
            vt,
        })
    }

    unsafe fn get(&self) -> Result<Variant, i32> {
        check(self.data as usize, self.size, false)?;
        if matches!(self.vt, VT_DISPATCH | VT_UNKNOWN) {
            let object = self.data.cast::<*mut c_void>().read_unaligned();
            if !object.is_null() {
                method(object, 1)?;
                method(object, 2)?;
            }
        }
        if self.vt == VT_BOOL && self.size != 2 {
            // ATL data members may be a one-byte bool or a four-byte BOOL.
            let nonzero = if self.size == 1 {
                self.data.read_unaligned() != 0
            } else {
                self.data.cast::<i32>().read_unaligned() != 0
            };
            let mut value = Variant::new(VT_BOOL);
            if nonzero {
                value.0[8..10].fill(0xff);
            }
            return Ok(value);
        }
        // VariantCopyInd also duplicates BSTRs by byte length and handles
        // a VARIANT member whose value itself needs to be dereferenced.
        let mut byref = Variant::new(VT_BYREF | self.vt);
        byref.0[8..16].copy_from_slice(&(self.data as usize).to_le_bytes());
        let mut value = Variant::new(VT_EMPTY);
        succeeded(VariantCopyInd(value.0.as_mut_ptr(), byref.0.as_ptr()))?;
        Ok(value)
    }

    unsafe fn put(&self, value: &mut Variant) -> Result<(), i32> {
        // A Read callback can re-enter the runtime. Check the destination
        // again after it returns, before changing the owning control.
        check(self.data as usize, self.size, true)?;
        let payload = value.0.as_ptr().add(8);
        match self.vt {
            VT_DISPATCH | VT_UNKNOWN => {
                let field = self.data.cast::<*mut c_void>();
                let old = field.read_unaligned();
                if !old.is_null() {
                    method(old, 2)?;
                }
                field.write_unaligned(payload.cast::<*mut c_void>().read_unaligned());
                value.0.fill(0);
                // Read transfers a new reference even when the object
                // identity has not changed. Release after publishing it.
                if !old.is_null() {
                    com_call_release(old);
                }
            }
            vt if vt & VT_ARRAY != 0 => {
                let field = self.data.cast::<*mut u8>();
                let old = field.read_unaligned();
                let new = payload.cast::<*mut u8>().read_unaligned();
                if !old.is_null() && old != new {
                    succeeded(SafeArrayDestroy(old))?;
                }
                field.write_unaligned(new);
                value.0.fill(0);
            }
            VT_BSTR => {
                let old = self.data.cast::<*mut u16>().read_unaligned();
                let new = payload.cast::<*mut u16>().read_unaligned();
                self.data.cast::<*mut u16>().write_unaligned(new);
                value.0.fill(0); // The member now owns the returned BSTR.
                if old != new {
                    SysFreeString(old);
                }
            }
            VT_VARIANT => {
                succeeded(VariantClear(self.data))?;
                copy_nonoverlapping(value.0.as_ptr(), self.data, self.size);
                value.0.fill(0);
            }
            VT_DECIMAL => {
                // The standalone DECIMAL's reserved WORD overlaps vt.
                self.data.cast::<u16>().write_unaligned(0);
                copy_nonoverlapping(value.0.as_ptr().add(2), self.data.add(2), 14);
            }
            VT_BOOL if self.size == 1 || self.size == 4 => {
                let enabled = payload.cast::<i16>().read_unaligned() != 0;
                if self.size == 1 {
                    self.data.write_unaligned(u8::from(enabled));
                } else {
                    self.data.cast::<i32>().write_unaligned(i32::from(enabled));
                }
            }
            _ => copy_nonoverlapping(payload, self.data, self.size),
        }
        Ok(())
    }
}

unsafe fn dispatch(unk: *mut c_void, requested: &Guid) -> Result<ComPtr, i32> {
    let mut result: *mut c_void = null_mut();
    method(unk, 0)?;
    succeeded(com_call_qi(unk, requested, &mut result))?;
    if result.is_null() {
        return Err(E_NOINTERFACE);
    }
    method(result, 2)?; // The owned interface must be releasable.
    ComPtr::from_raw(result).ok_or(E_NOINTERFACE)
}

#[repr(C)]
#[derive(Default)]
struct DispParams {
    args: *mut u8,
    names: *mut i32,
    count: u32,
    named: u32,
}

unsafe fn invoke(obj: &ComPtr, dispid: i32, value: &mut Variant, put: bool) -> Result<(), i32> {
    let mut params = DispParams::default();
    let mut put_id = DISPID_PROPERTYPUT;
    let mut result = value.0.as_mut_ptr();
    let flags = if put {
        params = DispParams {
            args: result,
            names: &mut put_id,
            count: 1,
            named: 1,
        };
        result = null_mut();
        if matches!(value.tag(), VT_UNKNOWN | VT_DISPATCH) {
            DISPATCH_PROPERTYPUTREF
        } else {
            DISPATCH_PROPERTYPUT
        }
    } else {
        DISPATCH_PROPERTYGET
    };
    let iid_null = Guid::default();
    let args = [
        obj.as_usize() as u64,
        dispid as u32 as u64,
        &iid_null as *const _ as u64,
        LOCALE_USER_DEFAULT,
        flags,
        &mut params as *mut _ as u64,
        result as u64,
        0,
        0,
    ];
    let invoke = method(obj.as_ptr(), 6)?;
    let hr = crate::call_guest9(invoke, args).ok_or(E_NOTIMPL)?;
    succeeded(hr as i32)
}

enum Target {
    Member(Member),
    Dispatch(ComPtr, i32),
}

impl Target {
    unsafe fn get(&self) -> Result<Variant, i32> {
        match self {
            Self::Member(member) => member.get(),
            Self::Dispatch(obj, id) => {
                let mut value = Variant::new(VT_EMPTY);
                invoke(obj, *id, &mut value, false)?;
                Ok(value)
            }
        }
    }

    unsafe fn put(&self, value: &mut Variant) -> Result<(), i32> {
        match self {
            Self::Member(member) => member.put(value),
            Self::Dispatch(obj, id) => invoke(obj, *id, value, true),
        }
    }
}

enum Location {
    Member(Member),
    Dispatch(Guid, i32),
}

struct Property {
    name: Vec<u16>,
    vt: u16,
    location: Location,
}

unsafe fn property_name(name: *const u16) -> Result<Vec<u16>, i32> {
    let mut result = Vec::new();
    let limit = crate::strings::DEFAULT_MAX_STR_LEN;
    while result.len() < limit {
        let p = name.wrapping_add(result.len());
        let count = ((4096 - (p as usize & 4095)) / 2).clamp(1, limit - result.len());
        check(p as usize, count * 2, false)?;
        for i in 0..count {
            let unit = p.add(i).read_unaligned();
            result.push(unit);
            if unit == 0 {
                return Ok(result);
            }
        }
    }
    Err(E_INVALIDARG)
}

// Validate every policy before allowing a bag to create nested objects.
// Snapshot names, type tags and IIDs too, since getters and setters can
// re-enter the control and invalidate the guest's original map.
unsafe fn properties(
    version: u32,
    map: *const c_void,
    this: *mut c_void,
    unk: *mut c_void,
    load: bool,
) -> Result<Vec<Property>, i32> {
    let mut cursor = map as usize;
    let mut properties = Vec::new();
    loop {
        let entry = read_entry(version, &mut cursor)?;
        if entry.name.is_null() {
            if entry.page.is_null() {
                return Ok(properties);
            }
            continue;
        }
        let location = if entry.size != 0 {
            Location::Member(Member::new(&entry, this, load)?)
        } else {
            if !matches!(entry.vt, VT_EMPTY | VT_RECORD) {
                field_size(entry.vt)?;
            }
            method(unk, 0)?;
            let iid = if entry.iid.is_null() {
                IID_IDispatch
            } else {
                check(entry.iid as usize, size_of::<Guid>(), false)?;
                entry.iid.read_unaligned()
            };
            Location::Dispatch(iid, entry.dispid)
        };
        properties.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        properties.push(Property {
            name: property_name(entry.name)?,
            vt: entry.vt,
            location,
        });
    }
}

unsafe fn persist(
    version: u32,
    bag: *mut c_void,
    log: *mut c_void,
    map: *const c_void,
    this: *mut c_void,
    unk: *mut c_void,
    load: bool,
) -> Result<(), i32> {
    if bag.is_null() || map.is_null() {
        return Err(E_POINTER);
    }
    for entry in properties(version, map, this, unk, load)? {
        let target = match entry.location {
            Location::Member(member) => Target::Member(member),
            Location::Dispatch(iid, id) => Target::Dispatch(dispatch(unk, &iid)?, id),
        };
        if load {
            // An untyped dispatch property gets its type from its getter.
            // Never pass the property's existing allocation as an out pointer.
            let expected = if entry.vt == VT_EMPTY {
                let mut current = target.get()?;
                current.coerce(VT_EMPTY)?;
                current.tag()
            } else {
                entry.vt
            };
            let mut value = Variant::new(if expected == VT_VARIANT {
                VT_EMPTY
            } else {
                expected
            });
            let read = method(bag, 3)?;
            let hr = crate::call_guest8(
                read,
                bag as u64,
                entry.name.as_ptr() as u64,
                value.0.as_mut_ptr() as u64,
                log as u64,
                0,
                0,
                0,
                0,
            ) as i32;
            // Missing properties retain the control's defaults. Propagate
            // other failures, including those from conversion and setters.
            if matches!(hr, E_INVALIDARG | S_FALSE) {
                continue;
            }
            succeeded(hr)?;
            value.coerce(expected)?;
            target.put(&mut value)?;
        } else {
            let mut value = target.get()?;
            value.coerce(entry.vt)?;
            let write = method(bag, 4)?;
            succeeded(crate::call_guest8(
                write,
                bag as u64,
                entry.name.as_ptr() as u64,
                value.0.as_mut_ptr() as u64,
                0,
                0,
                0,
                0,
                0,
            ) as i32)?;
        }
    }
    Ok(())
}

pub(in crate::misc) unsafe fn bag_load(
    version: u32,
    bag: *mut c_void,
    log: *mut c_void,
    map: *const c_void,
    this: *mut c_void,
    unk: *mut c_void,
) -> i32 {
    persist(version, bag, log, map, this, unk, true).map_or_else(|hr| hr, |()| S_OK)
}

pub(in crate::misc) unsafe fn bag_save(
    version: u32,
    bag: *mut c_void,
    _clear_dirty: i32,
    _save_all: i32,
    map: *const c_void,
    this: *mut c_void,
    unk: *mut c_void,
) -> i32 {
    // The static property map has no per-member dirty bits or default
    // values. The owning IPersistPropertyBag implementation tracks dirtiness.
    persist(version, bag, null_mut(), map, this, unk, false).map_or_else(|hr| hr, |()| S_OK)
}

// Wine's AtlIPersistStreamInit helpers return S_OK without touching the
// stream. ATL documents serialization of a single CComVariant but omits the
// enclosing property-map format. Validate both input structures without
// consuming bytes, invoking a control, or emitting an incompatible stream.
unsafe fn stream(
    version: u32,
    stm: *mut c_void,
    map: *const c_void,
    this: *mut c_void,
    unk: *mut c_void,
    load: bool,
) -> Result<(), i32> {
    if stm.is_null() || map.is_null() {
        return Err(E_POINTER);
    }
    method(stm, if load { 3 } else { 4 })?;
    let fields = properties(version, map, this, unk, load)?;
    let operation = if load { "Load" } else { "Save" };
    log::warn!(
        "AtlIPersistStreamInit_{operation} cannot process the private ATL {version:#x} stream format ({} properties)",
        fields.len()
    );
    Err(E_NOTIMPL)
}

pub(in crate::misc) unsafe fn stream_load(
    version: u32,
    stm: *mut c_void,
    map: *const c_void,
    this: *mut c_void,
    unk: *mut c_void,
) -> i32 {
    stream(version, stm, map, this, unk, true).map_or_else(|hr| hr, |()| S_OK)
}

pub(in crate::misc) unsafe fn stream_save(
    version: u32,
    stm: *mut c_void,
    _clear_dirty: i32,
    map: *const c_void,
    this: *mut c_void,
    unk: *mut c_void,
) -> i32 {
    stream(version, stm, map, this, unk, false).map_or_else(|hr| hr, |()| S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_slot, register_vtable_once};
    use crate::misc::oleaut32::{SysAllocStringLen, SysStringLen};
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::E_FAIL;
    use std::ptr::null;
    use std::sync::OnceLock;

    const VT_I4: u16 = 3;

    #[repr(C)]
    #[derive(Default)]
    struct TestBag {
        table: *const usize,
        reads: Vec<(String, u16)>,
        writes: Vec<(String, Variant)>,
        log: usize,
        failure: i32,
        child: *mut c_void,
        array: *mut u8,
    }

    unsafe extern "win64" fn read(
        this: *mut TestBag,
        name: *const u16,
        value: *mut u8,
        log: *mut c_void,
    ) -> i32 {
        let bag = &mut *this;
        let key = from_wide(name);
        bag.log = log as usize;
        bag.reads
            .push((key.clone(), value.cast::<u16>().read_unaligned()));
        if bag.failure < 0 {
            return bag.failure;
        }
        match key.as_str() {
            "Count" => {
                value.cast::<u16>().write_unaligned(2); // A coercible VT_I2.
                value.add(8).cast::<i16>().write_unaligned(-123);
            }
            "Title" => {
                let text = [b'a' as u16, 0, b'z' as u16];
                let bstr = SysAllocStringLen(text.as_ptr(), 3);
                if bstr.is_null() {
                    return E_OUTOFMEMORY;
                }
                value.cast::<u16>().write_unaligned(VT_BSTR);
                value.add(8).cast::<*mut u16>().write_unaligned(bstr);
            }
            "Enabled" => {
                value.cast::<u16>().write_unaligned(VT_BOOL);
                value.add(8).cast::<i16>().write_unaligned(-1);
            }
            "Child" => {
                if !matches!(
                    value.cast::<u16>().read_unaligned(),
                    VT_UNKNOWN | VT_DISPATCH
                ) {
                    return E_FAIL;
                }
                if !bag.child.is_null() {
                    com_call_add_ref(bag.child);
                }
                value
                    .add(8)
                    .cast::<*mut c_void>()
                    .write_unaligned(bag.child);
            }
            "Numbers" => {
                let array = std::mem::replace(&mut bag.array, null_mut());
                value.add(8).cast::<*mut u8>().write_unaligned(array);
            }
            "Missing" => return E_INVALIDARG,
            _ => return E_FAIL,
        }
        S_OK
    }

    unsafe extern "win64" fn write(this: *mut TestBag, name: *const u16, value: *const u8) -> i32 {
        let bag = &mut *this;
        if bag.failure < 0 {
            return bag.failure;
        }
        let mut saved = Variant::new(VT_EMPTY);
        let hr = VariantCopyInd(saved.0.as_mut_ptr(), value);
        if hr >= 0 {
            bag.writes.push((from_wide(name), saved));
        }
        hr
    }

    impl TestBag {
        fn ptr(&mut self) -> *mut c_void {
            static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
            self.table = register_vtable_once(&VTABLE, || {
                [
                    0,
                    0,
                    0,
                    read as *const () as usize,
                    write as *const () as usize,
                ]
            });
            (self as *mut Self).cast()
        }
    }

    fn unaligned<T: Copy>(entries: &[T]) -> Vec<u8> {
        let mut map = vec![0u8; std::mem::size_of_val(entries) + 1];
        for (i, entry) in entries.iter().enumerate() {
            unsafe {
                map.as_mut_ptr()
                    .add(1 + i * size_of::<T>())
                    .cast::<T>()
                    .write_unaligned(*entry);
            }
        }
        map
    }

    #[test]
    fn legacy_map_round_trips_unaligned_fields_and_owned_strings() {
        unsafe {
            let (count, title, missing, enabled) = (
                to_wide_z("Count"),
                to_wide_z("Title"),
                to_wide_z("Missing"),
                to_wide_z("Enabled"),
            );
            let page = Guid::default();
            let member = |name: &[u16], offset, size, vt| Entry {
                name: name.as_ptr(),
                page: &page,
                offset,
                size,
                vt,
                ..Entry::default()
            };
            let bytes = unaligned(&[
                Entry {
                    page: &page,
                    ..Entry::default()
                },
                member(&count, 1, 4, VT_I4),
                member(&title, 5, 8, VT_BSTR),
                member(&missing, 13, 4, VT_I4),
                member(&enabled, 17, 4, VT_BOOL),
                Entry::default(),
            ]);
            let map = bytes.as_ptr().add(1).cast();
            let mut object = [0xa5u8; 22];
            let base = object.as_mut_ptr();
            let name = base.add(5).cast::<*mut u16>();
            name.write_unaligned(SysAllocStringLen(title.as_ptr(), 5));
            let mut bag = TestBag::default();
            let mut log = 0usize;
            let log_ptr = (&raw mut log).cast::<c_void>();
            assert_eq!(
                bag_load(0x900, bag.ptr(), log_ptr, map, base.cast(), null_mut()),
                S_OK
            );
            assert_eq!(bag.log, log_ptr as usize);
            assert_eq!(
                bag.reads,
                [
                    ("Count".into(), VT_I4),
                    ("Title".into(), VT_BSTR),
                    ("Missing".into(), VT_I4),
                    ("Enabled".into(), VT_BOOL),
                ]
            );
            assert_eq!(base.add(1).cast::<i32>().read_unaligned(), -123);
            assert_eq!(base.add(13).cast::<u32>().read_unaligned(), 0xa5a5a5a5);
            assert_eq!(base.add(17).cast::<u32>().read_unaligned(), 1);
            assert_eq!(SysStringLen(name.read_unaligned()), 3);
            assert_eq!(
                bag_save(0x800, bag.ptr(), 1, 1, map, base.cast(), null_mut()),
                S_OK
            );
            assert_eq!(bag.writes.len(), 4);
            assert_eq!(&bag.writes[0].1 .0[8..12], &(-123i32).to_le_bytes());
            let copy = bag.writes[1]
                .1
                 .0
                .as_ptr()
                .add(8)
                .cast::<*mut u16>()
                .read_unaligned();
            assert_ne!(copy, name.read_unaligned());
            SysFreeString(name.read_unaligned());
            assert_eq!(SysStringLen(copy), 3);
            assert_eq!(copy.cast::<[u16; 3]>().read_unaligned(), [97, 0, 122]);
            assert_eq!(&bag.writes[3].1 .0[8..10], &[0xff, 0xff]);
            assert_eq!((object[0], object[21]), (0xa5, 0xa5));
        }
    }

    #[repr(C)]
    #[derive(Default)]
    struct Control {
        table: *const usize,
        refs: u32,
        gets: u32,
        puts: u32,
        value: i32,
        fail_put: bool,
        child: *mut c_void,
    }

    unsafe extern "win64" fn query(
        this: *mut Control,
        iid: *const Guid,
        out: *mut *mut Control,
    ) -> i32 {
        if iid.read_unaligned() != IID_IDispatch {
            return E_NOINTERFACE;
        }
        (*this).refs += 1;
        out.write_unaligned(this);
        S_OK
    }

    unsafe extern "win64" fn add_ref(this: *mut Control) -> u32 {
        (*this).refs += 1;
        (*this).refs
    }

    unsafe extern "win64" fn release(this: *mut Control) -> u32 {
        (*this).refs -= 1;
        (*this).refs
    }

    unsafe extern "win64" fn invoke_property(
        this: *mut Control,
        dispid: i32,
        iid: *const Guid,
        lcid: u32,
        flags: u32,
        params: *const DispParams,
        result: *mut u8,
        exception: *mut c_void,
        arg_err: *mut u32,
    ) -> i32 {
        if dispid != 77
            || iid.read_unaligned() != Guid::default()
            || lcid != 0x400
            || params.is_null()
            || !exception.is_null()
            || !arg_err.is_null()
        {
            return E_INVALIDARG;
        }
        let dp = params.read_unaligned();
        let obj = &mut *this;
        match flags as u64 {
            DISPATCH_PROPERTYGET if dp.count == 0 && dp.named == 0 && !result.is_null() => {
                obj.gets += 1;
                result.cast::<u16>().write_unaligned(VT_I4);
                result.add(8).cast::<i32>().write_unaligned(obj.value);
            }
            DISPATCH_PROPERTYPUTREF
                if dp.count == 1
                    && dp.named == 1
                    && result.is_null()
                    && !dp.names.is_null()
                    && dp.names.read_unaligned() == DISPID_PROPERTYPUT
                    && !dp.args.is_null()
                    && dp.args.cast::<u16>().read_unaligned() == VT_DISPATCH =>
            {
                obj.puts += 1;
                let new = dp.args.add(8).cast::<*mut c_void>().read_unaligned();
                if !new.is_null() {
                    com_call_add_ref(new);
                }
                let old = std::mem::replace(&mut obj.child, new);
                if !old.is_null() {
                    com_call_release(old);
                }
            }
            DISPATCH_PROPERTYPUT
                if dp.count == 1
                    && dp.named == 1
                    && result.is_null()
                    && !dp.names.is_null()
                    && dp.names.read_unaligned() == DISPID_PROPERTYPUT
                    && !dp.args.is_null()
                    && dp.args.cast::<u16>().read_unaligned() == VT_I4 =>
            {
                obj.puts += 1;
                if obj.fail_put {
                    return E_FAIL;
                }
                obj.value = dp.args.add(8).cast::<i32>().read_unaligned();
            }
            _ => return E_INVALIDARG,
        }
        S_OK
    }

    fn control() -> Control {
        static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
        Control {
            table: register_vtable_once(&VTABLE, || {
                [
                    query as *const () as usize,
                    add_ref as *const () as usize,
                    release as *const () as usize,
                    0,
                    0,
                    0,
                    invoke_property as *const () as usize,
                ]
            }),
            refs: 1,
            value: 42,
            ..Control::default()
        }
    }

    #[test]
    fn modern_map_dispatch_get_put_and_balanced_releases() {
        let mut control = control();
        let mut bag = TestBag::default();
        let count = to_wide_z("Count");
        let row = Entry100 {
            name: count.as_ptr(),
            iid: &IID_IDispatch,
            dispid: 77,
            page: &IID_IDispatch,
            ..Entry100::default()
        };
        let bytes = unaligned(&[row, Entry100::default()]);
        let map = bytes.as_ptr().wrapping_add(1).cast();
        let unk = (&raw mut control).cast::<c_void>();
        unsafe {
            assert_eq!(bag_save(0xb00, bag.ptr(), 0, 1, map, null_mut(), unk), S_OK);
            assert_eq!(&bag.writes[0].1 .0[8..12], &42i32.to_le_bytes());
            assert_eq!((control.gets, control.puts, control.refs), (1, 0, 1));
            assert_eq!(
                bag_load(0xa00, bag.ptr(), null_mut(), map, null_mut(), unk),
                S_OK
            );
            assert_eq!(bag.reads, [("Count".into(), VT_I4)]);
            assert_eq!(
                (control.gets, control.puts, control.refs, control.value),
                (2, 1, 1, -123)
            );
            control.fail_put = true;
            assert_eq!(
                bag_load(0xb00, bag.ptr(), null_mut(), map, null_mut(), unk),
                E_FAIL
            );
            assert_eq!((control.gets, control.puts, control.refs), (3, 2, 1));
            bag.failure = E_FAIL;
            assert_eq!(
                bag_save(0xb00, bag.ptr(), 0, 0, map, null_mut(), unk),
                E_FAIL
            );
            assert_eq!(control.refs, 1);
        }
    }

    #[test]
    fn interface_members_and_dispatch_putref_transfer_exactly_one_reference() {
        let mut child = control();
        let child_ptr = (&raw mut child).cast();
        let mut owner = control();
        let unk = (&raw mut owner).cast();
        let mut bag = TestBag {
            child: child_ptr,
            ..TestBag::default()
        };
        let name = to_wide_z("Child");
        let mut bytes = [0u8; 9];
        let this = bytes.as_mut_ptr().cast();
        let first = Entry100 {
            name: name.as_ptr(),
            offset: 1,
            size: 8,
            vt: VT_UNKNOWN,
            ..Entry100::default()
        };
        let direct = [first, Entry100::default()];
        let both = [
            first,
            Entry100 {
                name: name.as_ptr(),
                dispid: 77,
                vt: VT_DISPATCH,
                ..Entry100::default()
            },
            Entry100::default(),
        ];
        unsafe {
            for _ in 0..2 {
                assert_eq!(
                    bag_load(
                        0xb00,
                        bag.ptr(),
                        null_mut(),
                        both.as_ptr().cast(),
                        this,
                        unk
                    ),
                    S_OK
                );
                assert_eq!(child.refs, 3);
                assert_eq!(owner.child, child_ptr);
                assert_eq!(
                    bytes.as_ptr().add(1).cast::<*mut c_void>().read_unaligned(),
                    child_ptr
                );
                assert_eq!(owner.refs, 1);
            }
            assert_eq!(owner.puts, 2);
            assert_eq!(
                bag_save(0xb00, bag.ptr(), 0, 1, direct.as_ptr().cast(), this, unk),
                S_OK
            );
            assert_eq!(bag.writes[0].1.tag(), VT_UNKNOWN);
            assert_eq!(child.refs, 4);
            bag.child = null_mut();
            assert_eq!(
                bag_load(
                    0xb00,
                    bag.ptr(),
                    null_mut(),
                    both.as_ptr().cast(),
                    this,
                    unk
                ),
                S_OK
            );
            assert!(owner.child.is_null());
            assert_eq!(child.refs, 2);
            bag.writes.clear();
            assert_eq!(child.refs, 1);
        }
    }

    #[test]
    fn malformed_maps_and_unverifiable_class_policies_fail_before_callbacks() {
        let name = to_wide_z("Count");
        let mut rows = [
            Entry100 {
                name: name.as_ptr(),
                size: 4,
                vt: VT_I4,
                ..Entry100::default()
            },
            Entry100::default(),
            Entry100::default(),
        ];
        let mut bag = TestBag {
            failure: E_FAIL,
            ..TestBag::default()
        };
        let mut value = 45i32;
        let obj = (&raw mut value).cast();
        unsafe {
            let load = |bag: *mut c_void, rows: &[Entry100]| {
                bag_load(
                    0xa00,
                    bag,
                    null_mut(),
                    rows.as_ptr().cast(),
                    obj,
                    null_mut(),
                )
            };
            assert_eq!(load(null_mut(), &rows), E_POINTER);
            assert_eq!(load(bag.ptr(), &rows), E_FAIL);
            rows[0].size = 8;
            assert_eq!(load(bag.ptr(), &rows), E_INVALIDARG);
            rows[0].size = 4;
            rows[0].vt = 15;
            assert_eq!(load(bag.ptr(), &rows), DISP_E_BADVARTYPE);
            rows[0].vt = VT_RECORD;
            assert_eq!(load(bag.ptr(), &rows), DISP_E_TYPEMISMATCH);
            rows[0].vt = VT_I4;
            rows[1] = Entry100 {
                name: name.as_ptr(),
                vt: VT_DISPATCH,
                class_count: 1,
                ..Entry100::default()
            };
            assert_eq!(load(bag.ptr(), &rows), E_INVALIDARG);
            let clsid = Guid::default();
            rows[1].classes = (&raw const clsid).cast();
            for count in [0, 1, u32::MAX] {
                rows[1].class_count = count;
                assert_eq!(load(bag.ptr(), &rows), E_ACCESSDENIED);
                assert_eq!(
                    bag_save(
                        0xb00,
                        bag.ptr(),
                        0,
                        1,
                        rows.as_ptr().cast(),
                        obj,
                        null_mut()
                    ),
                    E_ACCESSDENIED
                );
            }
            assert_eq!(bag.reads.len(), 1);
            assert!(bag.writes.is_empty());
            assert_eq!(value, 45);
        }
    }

    #[test]
    fn array_member_ownership_and_locked_destination() {
        use crate::misc::oleaut32::{
            SafeArrayCreateVector, SafeArrayGetElement, SafeArrayLock, SafeArrayPutElement,
            SafeArrayUnlock,
        };
        let name = to_wide_z("Numbers");
        let rows = [
            Entry {
                name: name.as_ptr(),
                size: 8,
                vt: VT_ARRAY | VT_I4,
                ..Entry::default()
            },
            Entry::default(),
        ];
        let map = rows.as_ptr().cast();
        unsafe {
            let original = SafeArrayCreateVector(VT_I4, -2, 3);
            assert!(!original.is_null());
            let mut current = original;
            let obj = (&raw mut current).cast();
            let mut bag = TestBag::default();
            assert_eq!(SafeArrayLock(original), S_OK);
            bag.array = SafeArrayCreateVector(VT_I4, 0, 1);
            assert!(!bag.array.is_null());
            assert_eq!(
                bag_load(0x900, bag.ptr(), null_mut(), map, obj, null_mut()),
                0x8002_000du32 as i32
            );
            assert_eq!(current, original);
            assert_eq!(SafeArrayUnlock(original), S_OK);

            let new = SafeArrayCreateVector(VT_I4, -1, 1);
            assert!(!new.is_null());
            let payload = 12345i32;
            assert_eq!(
                SafeArrayPutElement(new, &-1, (&raw const payload).cast()),
                S_OK
            );
            bag.array = new;
            assert_eq!(
                bag_load(0x900, bag.ptr(), null_mut(), map, obj, null_mut()),
                S_OK
            );
            assert_eq!(current, new);
            assert_eq!(bag_save(0x900, bag.ptr(), 1, 1, map, obj, null_mut()), S_OK);
            let copy = bag.writes[0]
                .1
                 .0
                .as_ptr()
                .add(8)
                .cast::<*mut u8>()
                .read_unaligned();
            assert_ne!(copy, current);
            assert_eq!(SafeArrayDestroy(current), S_OK);
            let mut read = 0i32;
            assert_eq!(SafeArrayGetElement(copy, &-1, (&raw mut read).cast()), S_OK);
            assert_eq!(read, payload);
        }
    }

    #[test]
    fn private_stream_encoding_fails_without_consuming_or_writing_bytes() {
        let name = to_wide_z("Count");
        let rows = [
            Entry100 {
                name: name.as_ptr(),
                size: 4,
                vt: VT_I4,
                ..Entry100::default()
            },
            Entry100::default(),
        ];
        let map = rows.as_ptr().cast();
        let mut value = 45i32;
        let obj = (&raw mut value).cast();
        unsafe {
            let mut stm = null_mut();
            assert_eq!(
                crate::misc::ole32::CreateStreamOnHGlobal(null_mut(), 1, &mut stm),
                S_OK
            );
            let _stream = ComPtr::from_raw(stm).unwrap();
            let payload = [0xa5u8, 5, 6, 0x5a];
            assert_eq!(com_call_slot(stm, 4, payload.as_ptr() as u64, 4, 0), S_OK);
            assert_eq!(com_call_slot(stm, 5, 0, 0, 0), S_OK);
            assert_eq!(
                stream_load(0xa00, null_mut(), map, obj, null_mut()),
                E_POINTER
            );
            assert_eq!(
                stream_save(0xa00, stm, 1, null(), obj, null_mut()),
                E_POINTER
            );
            assert_eq!(stream_load(0xa00, stm, map, obj, null_mut()), E_NOTIMPL);
            assert_eq!(stream_save(0xa00, stm, 1, map, obj, null_mut()), E_NOTIMPL);
            let mut read = [0u8; 4];
            assert_eq!(com_call_slot(stm, 3, read.as_mut_ptr() as u64, 4, 0), S_OK);
            assert_eq!(read, payload);
            assert_eq!(value, 45);
        }
    }
}
