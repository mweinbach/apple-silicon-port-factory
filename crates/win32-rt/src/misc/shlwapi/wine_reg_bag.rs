//! Registry-backed IPropertyBag. Wine 12.0-rc2 dlls/shlwapi/ordinal.c
//! (Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied, 2001-2003
//! Jon Griffiths) supplies the SHLWAPI.471 ABI and subkey contract only.
//! Registry mappings adapted from dlls/devenum/mediacatenum.c, Copyright
//! 2002 Robert Shearman. IPropertyBag ABI from include/oaidl.idl,
//! Copyright 2002 Ove Kaaven.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_com::{valid_buffer, valid_table};
use super::wine_shell_key::registry_status;
use crate::advapi32 as reg;
use crate::com::{self, guid, ComObj, Guid};
use crate::kernel32::memory::{inaccessible, IsBadStringPtrW};
use crate::misc::{oleaut32 as automation, propsys};
use crate::types::{
    err, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE, HRESULT, LPCWSTR,
    LPVOID, S_OK,
};
use std::ptr::null_mut;
use std::sync::OnceLock;

const IID_BAG: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
const STGM_READ: u32 = 0;
const STGM_WRITE: u32 = 1;
const STGM_READWRITE: u32 = 2;
const STGM_SHARE_DENY_NONE: u32 = 0x40;
const STGM_CREATE: u32 = 0x1000;
const STG_E_INVALIDFLAG: HRESULT = 0x8003_00ffu32 as _;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as _;
const DISP_E_BADVARTYPE: HRESULT = 0x8002_0008u32 as _;
const DISP_E_TYPEMISMATCH: HRESULT = 0x8002_0005u32 as _;
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_UI4: u16 = 19;
const VT_BYTES: u16 = 0x2011; // VT_ARRAY | VT_UI1
const VARIANT_SIZE: usize = 24;

struct Bag {
    key: HANDLE,
    mode: u32,
}

impl Drop for Bag {
    fn drop(&mut self) {
        unsafe { reg::RegCloseKey(self.key) };
    }
}

type Object = *mut ComObj<Bag>;

unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    if !valid_buffer(out, size_of::<LPVOID>(), true) {
        return E_POINTER;
    }
    if !valid_buffer(iid, size_of::<Guid>(), false) {
        out.write_unaligned(null_mut());
        return E_POINTER;
    }
    com::qi_helper(this, iid, out, &[IID_BAG])
}

pub(super) unsafe extern "win64" fn SHCreatePropertyBagOnRegKey(
    root: HANDLE,
    sub: LPCWSTR,
    mode: u32,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if !valid_buffer(out, size_of::<LPVOID>(), true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !valid_buffer(iid, size_of::<Guid>(), false)
        || (!sub.is_null() && IsBadStringPtrW(sub, usize::MAX) != FALSE)
    {
        return E_POINTER;
    }
    let requested = iid.read_unaligned();
    if requested != IID_BAG && requested != com::IID_IUnknown {
        return E_NOINTERFACE;
    }
    // A direct bag operates on the live virtual registry. It cannot
    // provide COM storage transactions or exclusive access to a key.
    let create = mode & STGM_CREATE != 0;
    let mode = mode & !(STGM_SHARE_DENY_NONE | STGM_CREATE);
    let rights = match mode {
        STGM_READ => 1,  // KEY_QUERY_VALUE
        STGM_WRITE => 2, // KEY_SET_VALUE
        STGM_READWRITE => 3,
        _ => {
            log::warn!("SHCreatePropertyBagOnRegKey: unsupported storage mode {mode:#x}");
            return STG_E_INVALIDFLAG;
        }
    };
    let mut key = null_mut();
    let rc = if !create && (mode == STGM_READ || sub.is_null()) {
        reg::RegOpenKeyExW(root, sub, 0, rights, &mut key)
    } else {
        // A bag has no lifetime option. A newly created subkey must
        // inherit its parent's volatility, including for nested paths.
        reg::registry_create_inheriting(root, sub, rights, &mut key)
    };
    if rc != err::ERROR_SUCCESS {
        return registry_status(rc);
    }
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vtable = com::register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com::com_add_ref::<Bag> as *const () as usize,
            com::com_release::<Bag> as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
        ]
    });
    out.write_unaligned(ComObj::new(vtable, Bag { key, mode }).cast());
    S_OK
}

fn buffer(size: u32) -> Result<Vec<u8>, HRESULT> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size as usize)
        .map_err(|_| E_OUTOFMEMORY)?;
    bytes.resize(size as usize, 0);
    Ok(bytes)
}

unsafe fn lookup(key: HANDLE, name: LPCWSTR) -> Result<(u32, Vec<u8>), HRESULT> {
    let mut size = 0;
    let rc = reg::RegQueryValueExW(key, name, null_mut(), null_mut(), null_mut(), &mut size);
    if rc != err::ERROR_SUCCESS {
        return Err(registry_status(rc));
    }
    // Use the type and size from the same successful read, even if a
    // writer changed the value after the initial size query.
    let mut ty = 0;
    let mut bytes = buffer(size)?;
    let rc = reg::RegQueryValueExW(
        key,
        name,
        null_mut(),
        &mut ty,
        bytes.as_mut_ptr(),
        &mut size,
    );
    if rc != err::ERROR_SUCCESS {
        return Err(registry_status(rc));
    }
    bytes.truncate(size as usize);
    Ok((ty, bytes))
}

unsafe fn read_value(bag: &Bag, name: LPCWSTR, out: *mut u8) -> HRESULT {
    if bag.mode == STGM_WRITE {
        return STG_E_ACCESSDENIED;
    }
    let requested = out.cast::<u16>().read_unaligned();
    if requested & 0xd000 != 0 {
        // VT_VECTOR, VT_BYREF, VT_RESERVED
        return DISP_E_BADVARTYPE;
    }
    let (ty, bytes) = match lookup(bag.key, name) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let mut temporary = [0u64; 3];
    let value = temporary.as_mut_ptr().cast::<u8>();
    match ty {
        REG_DWORD if bytes.len() == 4 => {
            temporary[0] = u64::from(if requested == VT_UI4 { VT_UI4 } else { VT_I4 });
            temporary[1] = u64::from(bytes.as_ptr().cast::<u32>().read_unaligned());
        }
        REG_SZ if bytes.len() % 2 == 0 => {
            // Some registry strings lack a terminator. Exclude exactly
            // one trailing NUL when present and preserve embedded NULs.
            let data = bytes.strip_suffix(&[0, 0]).unwrap_or(&bytes);
            let text = automation::SysAllocStringLen(data.as_ptr().cast(), (data.len() / 2) as u32);
            if text.is_null() {
                return E_OUTOFMEMORY;
            }
            temporary[0] = u64::from(VT_BSTR);
            temporary[1] = text as u64;
        }
        REG_BINARY => {
            let hr =
                propsys::InitVariantFromBuffer(bytes.as_ptr().cast(), bytes.len() as u32, value);
            if hr < 0 {
                return hr;
            }
        }
        REG_DWORD | REG_SZ => return registry_status(err::ERROR_INVALID_DATA),
        _ => return DISP_E_TYPEMISMATCH,
    }
    let hr = if requested == VT_EMPTY || requested == temporary[0] as u16 {
        automation::VariantCopy(out, value)
    } else {
        automation::VariantChangeType(out, value, 0, requested)
    };
    automation::VariantClear(value);
    hr
}

unsafe extern "win64" fn read(
    this: Object,
    name: LPCWSTR,
    out: *mut u8,
    errors: LPVOID,
) -> HRESULT {
    if this.is_null()
        || IsBadStringPtrW(name, usize::MAX) != FALSE
        || !valid_buffer(out, VARIANT_SIZE, true)
    {
        return E_POINTER;
    }
    let hr = read_value(ComObj::inner(this), name, out);
    if hr < 0 && !errors.is_null() {
        if !valid_table(errors, 3) {
            return E_POINTER;
        }
        // EXCEPINFO.scode is at offset 56 on Win64. No registry or
        // SAFEARRAY locks are held across the caller's IErrorLog callback.
        let mut ex = [0u64; 8];
        ex[7] = u64::from(hr as u32);
        com::com_call_slot(errors, 3, name as u64, ex.as_mut_ptr() as u64, 0);
    }
    hr
}

unsafe fn write_string(key: HANDLE, name: LPCWSTR, text: *const u8) -> HRESULT {
    if text.is_null() {
        return registry_status(reg::RegSetValueExW(
            key,
            name,
            0,
            REG_SZ,
            [0u8; 2].as_ptr(),
            2,
        ));
    }
    let prefix = text.wrapping_sub(4);
    if inaccessible(prefix as usize, 4, false).is_some() {
        return E_POINTER;
    }
    let len = automation::SysStringByteLen(text.cast());
    let Some(size) = len.checked_add(2).filter(|n| n % 2 == 0) else {
        return E_INVALIDARG;
    };
    if inaccessible(text as usize, size as usize, false).is_some()
        || crate::heap::size(prefix.cast_mut().cast()).is_some_and(|n| n < size as usize + 4)
    {
        return E_POINTER;
    }
    if text.add(len as usize).cast::<u16>().read_unaligned() != 0 {
        return E_INVALIDARG;
    }
    registry_status(reg::RegSetValueExW(key, name, 0, REG_SZ, text, size))
}

unsafe fn write_array(key: HANDLE, name: LPCWSTR, value: *const u8) -> HRESULT {
    let array = value.add(8).cast::<*mut u8>().read_unaligned();
    // The one-dimensional Win64 SAFEARRAY descriptor has 32 bytes.
    // VariantToBuffer locks it and checks the declared element type.
    if !valid_buffer(array, 32, true) {
        return E_POINTER;
    }
    if array.add(2).cast::<u16>().read_unaligned() & 0x80 != 0
        && inaccessible(array.wrapping_sub(4) as usize, 4, false).is_some()
    {
        return E_POINTER;
    }
    let count = propsys::VariantGetElementCount(value);
    let data = array.add(16).cast::<*const u8>().read_unaligned();
    if !valid_buffer(data, count as usize, false) {
        return E_POINTER;
    }
    let mut bytes = match buffer(count) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let hr = propsys::VariantToBuffer(value, bytes.as_mut_ptr().cast(), count);
    if hr < 0 {
        return hr;
    }
    registry_status(reg::RegSetValueExW(
        key,
        name,
        0,
        REG_BINARY,
        bytes.as_ptr(),
        count,
    ))
}

unsafe extern "win64" fn write(this: Object, name: LPCWSTR, value: *const u8) -> HRESULT {
    if this.is_null()
        || IsBadStringPtrW(name, usize::MAX) != FALSE
        || !valid_buffer(value, VARIANT_SIZE, false)
    {
        return E_POINTER;
    }
    let bag = ComObj::inner(this);
    if bag.mode == STGM_READ {
        return STG_E_ACCESSDENIED;
    }
    let payload = value.add(8);
    match value.cast::<u16>().read_unaligned() {
        VT_I4 | VT_UI4 => {
            registry_status(reg::RegSetValueExW(bag.key, name, 0, REG_DWORD, payload, 4))
        }
        VT_BSTR => write_string(bag.key, name, payload.cast::<*const u8>().read_unaligned()),
        VT_BYTES => write_array(bag.key, name, value),
        _ => E_INVALIDARG,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot, ComPtr};
    use crate::strings::to_wide_z;
    use std::ptr::null;

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;

    struct Key {
        raw: HANDLE,
        name: Vec<u16>,
    }

    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                if !self.raw.is_null() {
                    reg::RegCloseKey(self.raw);
                }
                reg::RegDeleteTreeW(HKCU, self.name.as_ptr());
            }
        }
    }

    impl Key {
        unsafe fn new() -> Self {
            let id = crate::misc::guid_string(crate::misc::new_guid().as_ptr());
            let name = to_wide_z(&format!("SHLWAPI-RegBag-{id}"));
            let mut raw = null_mut();
            let mut new = 0;
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKCU,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    0xf003f,
                    null_mut(),
                    &mut raw,
                    &mut new
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(new, 1);
            Self { raw, name }
        }

        unsafe fn bag(&self, name: LPCWSTR, mode: u32) -> ComPtr {
            let mut out = [0xccu8; 10];
            let slot = out.as_mut_ptr().add(1).cast::<LPVOID>();
            let mut id = [0u8; 17];
            let iid = id.as_mut_ptr().add(1).cast::<Guid>();
            iid.write_unaligned(IID_BAG);
            assert_eq!(
                SHCreatePropertyBagOnRegKey(self.raw, name, mode, iid, slot),
                S_OK
            );
            assert_eq!([out[0], out[9]], [0xcc; 2]);
            ComPtr::from_raw(slot.read_unaligned()).unwrap()
        }
    }

    #[test]
    fn registry_bag_is_private_to_the_five_argument_ordinal() {
        let entry: unsafe extern "win64" fn(
            HANDLE,
            LPCWSTR,
            u32,
            *const Guid,
            *mut LPVOID,
        ) -> HRESULT = SHCreatePropertyBagOnRegKey;
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 471),
            Some(entry as *const ())
        );
        assert!(crate::lookup("shlwapi.dll", "SHCreatePropertyBagOnRegKey").is_none());
    }

    #[test]
    fn invalid_modes_and_interfaces_cannot_create_a_subkey() {
        unsafe {
            let root = Key::new();
            let name = to_wide_z("missing");
            for (mode, iid, expected) in [
                (STGM_READWRITE, Guid::ZERO, E_NOINTERFACE),
                (0x10002, IID_BAG, STG_E_INVALIDFLAG),
                (3, IID_BAG, STG_E_INVALIDFLAG),
                (
                    STGM_READ,
                    IID_BAG,
                    registry_status(err::ERROR_FILE_NOT_FOUND),
                ),
            ] {
                let mut out = root.raw;
                assert_eq!(
                    SHCreatePropertyBagOnRegKey(root.raw, name.as_ptr(), mode, &iid, &mut out),
                    expected
                );
                assert!(out.is_null());
            }
            let mut raw = root.raw;
            assert_eq!(
                SHCreatePropertyBagOnRegKey(root.raw, null(), 0, null(), &mut raw),
                E_POINTER
            );
            assert!(raw.is_null());
            assert_eq!(
                SHCreatePropertyBagOnRegKey(root.raw, null(), 0, &IID_BAG, null_mut()),
                E_POINTER
            );
            assert_eq!(
                SHCreatePropertyBagOnRegKey(root.raw, null(), 0, &com::IID_IUnknown, &mut raw),
                S_OK
            );
            let unknown = ComPtr::from_raw(raw).unwrap();
            let bag = unknown.query_interface(&IID_BAG).unwrap();
            assert_eq!(unknown.as_ptr(), bag.as_ptr());
            assert_eq!(
                bag.query_interface(&com::IID_IStream).err(),
                Some(E_NOINTERFACE)
            );
        }
    }

    #[test]
    fn registry_bag_preserves_key_lifetime_and_shares_changes_between_readers_and_writers() {
        unsafe {
            let mut root = Key::new();
            let sub = to_wide_z("sub");
            let writer = root.bag(sub.as_ptr(), STGM_WRITE);
            let reader = root.bag(sub.as_ptr(), STGM_READ | STGM_SHARE_DENY_NONE);
            let name = to_wide_z("Value");
            let mut value = [u64::from(VT_I4), (-42i32) as u32 as u64, 0];
            let p = value.as_mut_ptr() as u64;
            let n = name.as_ptr() as u64;
            assert_eq!(
                com_call_slot(reader.as_ptr(), 4, n, p, 0),
                STG_E_ACCESSDENIED
            );
            assert_eq!(
                com_call_slot(writer.as_ptr(), 3, n, p, 0),
                STG_E_ACCESSDENIED
            );
            assert_eq!(com_call_slot(writer.as_ptr(), 4, n, p, 0), S_OK);
            let mut child = null_mut();
            assert_eq!(
                reg::RegOpenKeyExW(root.raw, sub.as_ptr(), 0, 3, &mut child),
                0
            );
            let key = Bag {
                key: child,
                mode: STGM_READWRITE,
            };
            assert_eq!(
                lookup(key.key, name.as_ptr()).unwrap(),
                (REG_DWORD, (-42i32).to_le_bytes().to_vec())
            );
            assert_eq!(
                reg::RegSetValueExW(
                    key.key,
                    name.as_ptr(),
                    0,
                    REG_DWORD,
                    57u32.to_le_bytes().as_ptr(),
                    4
                ),
                0
            );
            drop(key);
            assert_eq!(reg::RegCloseKey(root.raw), 0);
            root.raw = null_mut();
            let mut result = 0i32;
            assert_eq!(
                super::super::wine_com::SHPropertyBag_ReadLONG(
                    reader.as_ptr(),
                    name.as_ptr(),
                    &mut result
                ),
                S_OK
            );
            assert_eq!(result, 57);
            value[0] = u64::from(VT_UI4);
            value[1] = u64::from(u32::MAX);
            assert_eq!(com_call_slot(writer.as_ptr(), 4, n, p, 0), S_OK);
            value[1] = 0;
            assert_eq!(com_call_slot(reader.as_ptr(), 3, n, p, 0), S_OK);
            assert_eq!(
                (value[0], value[1]),
                (u64::from(VT_UI4), u64::from(u32::MAX))
            );
        }
    }

    #[test]
    fn unaligned_variants_copy_utf16_and_byte_arrays_to_the_live_registry() {
        unsafe {
            let root = Key::new();
            let bag = root.bag(null(), STGM_READWRITE);
            let name = to_wide_z("payload");
            let n = name.as_ptr() as u64;
            let mut bytes = [0xccu8; 26];
            let v = bytes.as_mut_ptr().add(1);
            automation::VariantInit(v);
            let text = [0x0061u16, 0, 0x03b2];
            let string = automation::SysAllocStringLen(text.as_ptr(), 3);
            assert!(!string.is_null());
            v.cast::<u16>().write_unaligned(VT_BSTR);
            v.add(8).cast::<*mut u16>().write_unaligned(string);
            assert_eq!(com_call_slot(bag.as_ptr(), 4, n, v as u64, 0), S_OK);
            assert_eq!(automation::VariantClear(v), S_OK);
            assert_eq!(
                lookup(root.raw, name.as_ptr()).unwrap(),
                (REG_SZ, vec![0x61, 0, 0, 0, 0xb2, 3, 0, 0])
            );
            assert_eq!(com_call_slot(bag.as_ptr(), 3, n, v as u64, 0), S_OK);
            assert_eq!(v.cast::<u16>().read_unaligned(), VT_BSTR);
            let data = v.add(8).cast::<*mut u16>().read_unaligned();
            assert_eq!(automation::SysStringLen(data), 3);
            assert_eq!(data.cast::<[u16; 3]>().read_unaligned(), text);
            assert_eq!(automation::VariantClear(v), S_OK);
            for payload in [&[13u8, 0, 42, 0xff][..], &[][..]] {
                let count = payload.len() as u32;
                assert_eq!(
                    propsys::InitVariantFromBuffer(payload.as_ptr().cast(), count, v),
                    S_OK
                );
                assert_eq!(com_call_slot(bag.as_ptr(), 4, n, v as u64, 0), S_OK);
                assert_eq!(automation::VariantClear(v), S_OK);
                assert_eq!(
                    lookup(root.raw, name.as_ptr()).unwrap(),
                    (REG_BINARY, payload.to_vec())
                );
                assert_eq!(com_call_slot(bag.as_ptr(), 3, n, v as u64, 0), S_OK);
                assert_eq!(v.cast::<u16>().read_unaligned(), VT_BYTES);
                assert_eq!(propsys::VariantGetElementCount(v), count);
                let mut copy = vec![0u8; payload.len()];
                assert_eq!(
                    propsys::VariantToBuffer(v, copy.as_mut_ptr().cast(), count),
                    S_OK
                );
                assert_eq!(copy, payload);
                assert_eq!(automation::VariantClear(v), S_OK);
            }
            assert_eq!([bytes[0], bytes[25]], [0xcc; 2]);
        }
    }

    #[test]
    fn bad_variant_buffers_do_not_create_or_replace_registry_values() {
        unsafe {
            let key = Key::new();
            let bag = key.bag(null(), STGM_READWRITE);
            let name = to_wide_z("truncated");
            let n = name.as_ptr() as u64;
            let short = crate::heap::alloc(VARIANT_SIZE - 1, true);
            assert!(!short.is_null());
            let p = short as u64;
            assert_eq!(com_call_slot(bag.as_ptr(), 3, n, p, 0), E_POINTER);
            assert_eq!(com_call_slot(bag.as_ptr(), 4, n, p, 0), E_POINTER);
            for (ty, payload) in [(VT_BSTR, 1u64), (VT_BYTES, p)] {
                let item = [u64::from(ty), payload, 0];
                assert_eq!(
                    com_call_slot(bag.as_ptr(), 4, n, item.as_ptr() as u64, 0),
                    E_POINTER
                );
            }
            assert!(crate::heap::free(short));
            let mut value = [0u64; 3];
            assert_eq!(
                com_call_slot(bag.as_ptr(), 3, n, value.as_mut_ptr() as u64, 1),
                E_POINTER
            );
            assert_eq!(
                lookup(key.raw, name.as_ptr()).err(),
                Some(registry_status(err::ERROR_FILE_NOT_FOUND))
            );
        }
    }

    #[test]
    fn failed_reads_report_scode_to_the_error_log_and_do_not_replace_the_variant() {
        #[repr(C)]
        struct ErrorLog {
            table: *const usize,
            name: LPCWSTR,
            scode: HRESULT,
        }
        unsafe extern "win64" fn add_error(
            this: *mut ErrorLog,
            name: LPCWSTR,
            ex: *const u8,
        ) -> HRESULT {
            std::ptr::addr_of_mut!((*this).name).write_unaligned(name);
            std::ptr::addr_of_mut!((*this).scode)
                .write_unaligned(ex.add(56).cast::<HRESULT>().read_unaligned());
            S_OK
        }
        unsafe {
            let root = Key::new();
            let bag = root.bag(null(), STGM_READWRITE);
            let table = com::register_vtable([0, 0, 0, add_error as *const () as usize]);
            let mut log = ErrorLog {
                table: table.as_ptr(),
                name: null(),
                scode: 0,
            };
            let name = to_wide_z("n");
            let n = name.as_ptr() as u64;
            let mut result = [u64::from(VT_I4), 99u64, 0];
            let v = result.as_mut_ptr() as u64;
            let errors = &mut log as *mut ErrorLog as u64;
            let missing = registry_status(err::ERROR_FILE_NOT_FOUND);
            assert_eq!(com_call_slot(bag.as_ptr(), 3, n, v, errors), missing);
            assert_eq!(
                (log.name, log.scode, result[1]),
                (name.as_ptr(), missing, 99)
            );
            for (ty, hr) in [
                (REG_DWORD, registry_status(err::ERROR_INVALID_DATA)),
                (REG_SZ, registry_status(err::ERROR_INVALID_DATA)),
                (99, DISP_E_TYPEMISMATCH),
            ] {
                assert_eq!(
                    reg::RegSetValueExW(root.raw, name.as_ptr(), 0, ty, [0u8; 3].as_ptr(), 3),
                    0
                );
                assert_eq!(com_call_slot(bag.as_ptr(), 3, n, v, errors), hr);
                assert_eq!((log.scode, result[1]), (hr, 99));
            }
            let text = to_wide_z("17");
            assert_eq!(
                reg::RegSetValueExW(root.raw, name.as_ptr(), 0, REG_SZ, text.as_ptr().cast(), 4),
                0
            );
            assert_eq!(com_call_slot(bag.as_ptr(), 3, n, v, errors), S_OK);
            assert_eq!((result[0], result[1]), (u64::from(VT_I4), 17));
            assert_eq!(com_call_slot(bag.as_ptr(), 3, 0, v, 0), E_POINTER);
            assert_eq!(com_call_slot(bag.as_ptr(), 4, n, 0, 0), E_POINTER);
            let invalid = [0x4003u64, 0, 0];
            assert_eq!(
                com_call_slot(bag.as_ptr(), 4, n, invalid.as_ptr() as u64, 0),
                E_INVALIDARG
            );
        }
    }
}
