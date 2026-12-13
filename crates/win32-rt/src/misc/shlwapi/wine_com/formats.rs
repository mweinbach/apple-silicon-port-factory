//! SHLWAPI.13 adapted from Wine 12.0-rc2 dlls/shlwapi/ordinal.c,
//! Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied and 2001-2003
//! Jon Griffiths. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! ABI references: include/exdisp.idl, objidl.idl and shlwapi.spec.
//! Only format names are registered. No clipboard data, network requests,
//! browser activation or host registry access are involved.

use super::{
    checked_slot, guid, query_interface, returned_interface, valid_table, ComPtr, Guid,
    WEB_BROWSER_APP,
};
use crate::advapi32;
use crate::misc::{oleaut32, urlmon};
use crate::strings::to_wide_z;
use crate::types::*;
use std::ptr::null_mut;

const SERVICE_PROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
const ENUM_FORMAT: Guid = guid("00000103-0000-0000-c000-000000000046");
const PROPERTY: &str = "{D0FCA420-D3F5-11CF-B211-00AA004AE837}";
const ACCEPTED: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Accepted Documents";
const VT_UNKNOWN: u16 = 13;
const PUT: usize = 34;
const GET: usize = 35;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;

type Format = [u8; 32]; // Win64 FORMATETC, including pointer-alignment padding

// Only register names after validating the entire snapshot. The pinned
// reference inverts two registry success tests. On Windows zero is success,
// and a key whose open failed must never be enumerated or closed.
unsafe fn registry_formats(root: HANDLE, key: &str) -> Result<ComPtr, HRESULT> {
    let mut docs = null_mut();
    let status = advapi32::RegOpenKeyExW(root, to_wide_z(key).as_ptr(), 0, 1, &mut docs);
    if status != 0 {
        return Err(E_FAIL);
    }
    let records = advapi32::registry_values_snapshot(docs, None, 1024, 256 * 1024);
    advapi32::RegCloseKey(docs);
    let records = records.map_err(|status| match status {
        err::ERROR_NOT_ENOUGH_MEMORY => E_OUTOFMEMORY,
        _ => E_FAIL,
    })?;
    let mut names = Vec::new();
    for (_, ty, bytes) in records {
        if ty != 1 || bytes.len() % 2 != 0 || bytes.len() > 512 {
            return Err(E_INVALIDARG);
        }
        let mut units: Vec<_> = bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        if units.last() == Some(&0) {
            units.pop();
        }
        if units.is_empty()
            || units.len() > 255
            || units.contains(&0)
            || String::from_utf16(&units).is_err()
        {
            return Err(E_INVALIDARG);
        }
        units.push(0);
        names.push(units);
    }
    if names.is_empty() {
        return Err(E_FAIL);
    }
    let mut formats = Vec::<Format>::new();
    for name in names {
        let atom = crate::user32::misc::RegisterClipboardFormatW(name.as_ptr());
        let format = u16::try_from(atom).ok().filter(|&f| f != 0).ok_or(E_FAIL)?;
        let mut record = [0; 32];
        record[..2].copy_from_slice(&format.to_le_bytes());
        record[16..20].copy_from_slice(&1u32.to_le_bytes()); // DVASPECT_CONTENT

        // ordinal.c uses unusual lindex and tymed values for this property.
        record[20..24].copy_from_slice(&4i32.to_le_bytes()); // lindex
        record[24..28].copy_from_slice(&u32::MAX.to_le_bytes()); // tymed
        formats.push(record);
    }
    let mut out = null_mut();
    let hr =
        urlmon::CreateFormatEnumerator(formats.len() as u32, formats.as_ptr().cast(), &mut out);
    returned_interface(hr, out, true)
}

struct Property(*mut u16);
impl Drop for Property {
    fn drop(&mut self) {
        unsafe { oleaut32::SysFreeString(self.0) }
    }
}

// The Win64 VARIANT is 24 bytes. PutProperty receives a by-value copy
// indirectly, with the caller's temporary aligned on a 16-byte boundary.
#[repr(C, align(16))]
struct Argument([u64; 3]);

unsafe fn formats(
    source: LPVOID,
    defaults: impl FnOnce() -> Result<ComPtr, HRESULT>,
) -> Result<ComPtr, HRESULT> {
    let provider = query_interface(source, &SERVICE_PROVIDER, true)?;
    let mut browser = null_mut();
    let app = &WEB_BROWSER_APP as *const Guid as u64;
    let hr = checked_slot(
        provider.as_ptr(),
        3,
        app,
        app,
        &mut browser as *mut LPVOID as u64,
    );
    let browser = returned_interface(hr, browser, true)?;
    drop(provider);
    let property = Property(oleaut32::SysAllocString(to_wide_z(PROPERTY).as_ptr()));
    if property.0.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let mut value = Argument([0; 3]);
    let hr = checked_slot(
        browser.as_ptr(),
        GET,
        property.0 as u64,
        value.0.as_mut_ptr() as u64,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    let holder = match value.0[0] as u16 {
        0 => {
            let created = defaults()?;
            let mut argument = Argument([VT_UNKNOWN as u64, created.as_ptr() as u64, 0]);
            let hr = checked_slot(
                browser.as_ptr(),
                PUT,
                property.0 as u64,
                argument.0.as_mut_ptr() as u64,
                0,
            );
            if hr < 0 {
                return Err(hr);
            }
            created
        }
        VT_UNKNOWN => returned_interface(S_OK, value.0[1] as LPVOID, true)?,
        // A failed IDispatch result must not dispatch Release through a
        // truncated vtable when VariantClear drops the unwanted value.
        9 if value.0[1] != 0 && !valid_table(value.0[1] as LPVOID, 2) => return Err(E_POINTER),
        _ => {
            oleaut32::VariantClear(value.0.as_mut_ptr().cast());
            return Err(E_NOINTERFACE);
        }
    };
    let enumerator = query_interface(holder.as_ptr(), &ENUM_FORMAT, true)?;
    let mut clone = null_mut();
    let hr = checked_slot(
        enumerator.as_ptr(),
        6,
        &mut clone as *mut LPVOID as u64,
        0,
        0,
    );
    returned_interface(hr, clone, true)
}

pub(in crate::misc::shlwapi) unsafe extern "win64" fn RegisterDefaultAcceptHeaders(
    context: LPVOID,
    source: LPVOID,
) -> HRESULT {
    if context.is_null() || source.is_null() {
        return E_INVALIDARG;
    }
    if !valid_table(context, 9) {
        return E_POINTER;
    }
    let clone = match formats(source, || registry_formats(HKLM, ACCEPTED)) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    // QueryService, GetProperty and Clone can reenter a guest bind context.
    if !valid_table(context, 9) || !valid_table(clone.as_ptr(), 6) {
        return E_POINTER;
    }
    urlmon::RegisterFormatEnumerator(context, clone.as_ptr(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{self, ComObj};
    use std::cell::RefCell;
    use std::sync::OnceLock;

    struct Browser {
        cached: RefCell<Option<ComPtr>>,
        reject: bool,
    }
    type Object = ComObj<Browser>;

    unsafe extern "win64" fn qi(this: *mut Object, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
        com::qi_helper(this, iid, out, &[SERVICE_PROVIDER])
    }
    unsafe extern "win64" fn serve(
        this: *mut Object,
        sid: *const Guid,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        if sid.read_unaligned() != WEB_BROWSER_APP {
            return E_NOINTERFACE;
        }
        com::qi_helper(this, iid, out, &[WEB_BROWSER_APP])
    }
    unsafe extern "win64" fn get(this: *mut Object, property: LPCWSTR, out: *mut u64) -> HRESULT {
        if crate::strings::from_wide(property) != PROPERTY || oleaut32::SysStringLen(property) != 38
        {
            return E_INVALIDARG;
        }
        if let Some(obj) = ComObj::inner(this).cached.borrow().as_ref() {
            com::com_call_add_ref(obj.as_ptr());
            out.cast::<[u64; 3]>()
                .write_unaligned([VT_UNKNOWN as u64, obj.as_ptr() as u64, 0]);
        }
        S_OK
    }
    unsafe extern "win64" fn put(
        this: *mut Object,
        property: LPCWSTR,
        value: *const u64,
    ) -> HRESULT {
        let arg = value.cast::<[u64; 3]>().read_unaligned();
        if value as usize % 16 != 0
            || arg[0] != VT_UNKNOWN as u64
            || crate::strings::from_wide(property) != PROPERTY
        {
            return E_INVALIDARG;
        }
        let state = ComObj::inner(this);
        if state.reject {
            return E_FAIL;
        }
        state.cached.replace(ComPtr::retain(arg[1] as LPVOID));
        S_OK
    }

    unsafe fn browser(reject: bool) -> ComPtr {
        static TABLE: OnceLock<[usize; 36]> = OnceLock::new();
        let vt = com::register_vtable_once(&TABLE, || {
            let mut methods = [0; 36];
            methods[0] = qi as *const () as usize;
            methods[1] = com::com_add_ref::<Browser> as *const () as usize;
            methods[2] = com::com_release::<Browser> as *const () as usize;
            methods[3] = serve as *const () as usize;
            methods[PUT] = put as *const () as usize;
            methods[GET] = get as *const () as usize;
            methods
        });
        ComPtr::from_raw(
            ComObj::new(
                vt,
                Browser {
                    cached: RefCell::new(None),
                    reject,
                },
            )
            .cast(),
        )
        .unwrap()
    }

    unsafe fn one(source: &ComPtr) -> Format {
        let mut record = [0xffu8; 34];
        let mut count = 0u32;
        assert_eq!(
            checked_slot(
                source.as_ptr(),
                3,
                1,
                record.as_mut_ptr().add(1) as u64,
                &mut count as *mut _ as u64
            ),
            S_OK
        );
        assert_eq!(count, 1);
        assert_eq!((record[0], record[33]), (0xff, 0xff));
        record[1..33].try_into().unwrap()
    }

    #[test]
    fn register_accept_headers_caches_one_property_and_publishes_separate_clones() {
        let entry: unsafe extern "win64" fn(LPVOID, LPVOID) -> HRESULT =
            RegisterDefaultAcceptHeaders;
        assert_eq!(
            crate::lookup_ordinal("shlwapi", 13),
            Some(entry as *const ())
        );
        assert!(crate::lookup("shlwapi", "#13").is_none());
        assert!(crate::lookup("shlwapi", "RegisterDefaultAcceptHeaders").is_none());
        unsafe {
            let source = browser(false);
            let raw = source.as_ptr();
            let mut expected = [0u8; 32];
            expected[0] = 13;
            expected[16] = 1;
            expected[20..24].fill(0xff);
            expected[24] = 1;
            let create = || {
                let mut p = null_mut();
                let hr = urlmon::CreateFormatEnumerator(1, expected.as_ptr(), &mut p);
                returned_interface(hr, p, true)
            };
            let reject = browser(true);
            assert_eq!(formats(reject.as_ptr(), create).err(), Some(E_FAIL));
            assert_eq!(ComObj::ref_count(reject.as_ptr().cast::<Object>()), 1);
            let first = formats(raw, create).unwrap();
            assert_eq!(one(&first), expected);
            let mut ctx = null_mut();
            assert_eq!(crate::misc::ole32::CreateBindCtx(0, &mut ctx), S_OK);
            let ctx = ComPtr::from_raw(ctx).unwrap();
            assert_eq!(entry(null_mut(), raw), E_INVALIDARG);
            assert_eq!(entry(ctx.as_ptr(), null_mut()), E_INVALIDARG);
            assert_eq!(entry(1usize as LPVOID, raw), E_POINTER);
            assert_eq!(entry(ctx.as_ptr(), 1usize as LPVOID), E_POINTER);
            assert_eq!(entry(ctx.as_ptr(), raw), S_OK);
            let mut saved = null_mut();
            let key = to_wide_z("_EnumFORMATETC_");
            assert_eq!(
                checked_slot(
                    ctx.as_ptr(),
                    10,
                    key.as_ptr() as u64,
                    &mut saved as *mut LPVOID as u64,
                    0
                ),
                S_OK
            );
            let saved = ComPtr::from_raw(saved).unwrap();
            assert_ne!(first.as_ptr(), saved.as_ptr());
            assert_eq!(ComObj::ref_count(raw.cast::<Object>()), 1);
            drop(ctx);
            drop(source);
            assert_eq!(one(&saved), expected);
        }
    }

    #[test]
    fn only_valid_accepted_document_names_reach_the_clipboard_format_table() {
        const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
        unsafe {
            let key = format!(r"Software\Port.Accepted.{}", std::process::id());
            let path = to_wide_z(&key);
            let mut owned = null_mut();
            let mut created = 0;
            assert_eq!(
                advapi32::RegCreateKeyExW(
                    HKCU,
                    path.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    3,
                    null_mut(),
                    &mut owned,
                    &mut created
                ),
                0
            );
            assert_eq!(created, 1);
            assert_eq!(registry_formats(HKCU, &key).err(), Some(E_FAIL));
            let name = to_wide_z("Item");
            let mime = to_wide_z("application/x-port-accepted");
            let write = |ty| {
                assert_eq!(
                    advapi32::RegSetValueExW(
                        owned,
                        name.as_ptr(),
                        0,
                        ty,
                        mime.as_ptr().cast(),
                        (mime.len() * 2) as u32
                    ),
                    0
                );
            };
            write(3);
            assert_eq!(registry_formats(HKCU, &key).err(), Some(E_INVALIDARG));
            write(1);
            let result = registry_formats(HKCU, &key);
            assert_eq!(advapi32::RegCloseKey(owned), 0);
            assert_eq!(advapi32::RegDeleteKeyW(HKCU, path.as_ptr()), 0);
            let record = one(&result.unwrap());
            let id = u16::from_le_bytes(record[..2].try_into().unwrap()) as u32;
            assert_eq!(
                id,
                crate::user32::misc::RegisterClipboardFormatW(mime.as_ptr())
            );
            assert_eq!(&record[2..16], &[0; 14]);
            assert_eq!(&record[16..20], &1u32.to_le_bytes());
            assert_eq!(&record[20..24], &4i32.to_le_bytes());
            assert_eq!(&record[24..28], &u32::MAX.to_le_bytes());
        }
    }
}
