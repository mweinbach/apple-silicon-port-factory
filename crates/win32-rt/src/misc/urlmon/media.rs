// URLMON media type registration, lookup and class selection.
//
// ABI from Wine 12.0-rc2 dlls/urlmon/urlmon.spec and Microsoft WinSDK
// generation/WinSDK/RecompiledIdlHeaders/um/urlmon.h in win32metadata.
// Wine stubs this family. The guest registry lookup is adapted from
// dlls/urlmon/binding.c (Copyright 2005-2007 Jacek Caban),
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//
// Microsoft URL Moniker API contracts include the outputs (WORD CLIPFORMAT)
// and bind context lifetime of class mappings.
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms775118(v=vs.85)
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms775105(v=vs.85)
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms775117(v=vs.85)
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms775106(v=vs.85)
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms775108(v=vs.85)

use super::*;
use std::ptr::{null_mut, read_unaligned, write_unaligned};

const DV_E_CLIPFORMAT: HRESULT = 0x8004_006au32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const MIME_ROOT: &str = r"MIME\Database\Content Type";
const REGISTERED_FORMAT_COUNT: u32 = 0x4000;
const MAX_FORMAT_NAME: usize = 255;

fn token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_\x60|~".contains(&b))
}

// MIME type and subtype names are case insensitive. Never splice arbitrary
// caller text, parameters or additional registry components into a key.
pub(super) fn canonical(name: &str) -> Result<String, HRESULT> {
    let (kind, subtype) = name.split_once('/').ok_or(E_INVALIDARG)?;
    if name.len() > MAX_FORMAT_NAME || !token(kind) || !token(subtype) {
        return Err(E_INVALIDARG);
    }
    Ok(name.to_ascii_lowercase())
}

unsafe fn read_name(ptr: LPCSTR) -> Result<String, HRESULT> {
    let name = strings::read_ansi_z_opt(ptr, MAX_FORMAT_NAME + 1).ok_or(E_INVALIDARG)?;
    canonical(&name)
}

unsafe fn names(count: u32, input: *const LPCSTR) -> Result<Vec<String>, HRESULT> {
    if count == 0 || input.is_null() || count > REGISTERED_FORMAT_COUNT {
        return Err(E_INVALIDARG);
    }
    // Validate the entire vector first. A null or invalid final name must
    // not alter earlier output entries or publish a partial class override.
    (0..count as usize)
        .map(|i| read_name(read_unaligned(input.add(i))))
        .collect()
}

pub unsafe extern "win64" fn RegisterMediaTypes(
    count: u32,
    input: *const LPCSTR,
    out: *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let list = match names(count, input) {
        Ok(list) => list,
        Err(hr) => return hr,
    };
    let mut formats = Vec::with_capacity(list.len());
    for name in list {
        let units = strings::to_wide_z(&name);
        // The runtime uses the global atom table for registered clipboard
        // formats. Reuse an existing ID without growing its reference count.
        let mut format = crate::kernel32::process::GlobalFindAtomW(units.as_ptr());
        if format == 0 {
            let value = crate::user32::misc::RegisterClipboardFormatW(units.as_ptr());
            if !(0xc000..=0xffff).contains(&value) {
                return E_OUTOFMEMORY;
            }
            format = value as u16;
        }
        formats.push(format);
    }
    for (index, format) in formats.into_iter().enumerate() {
        write_unaligned(out.add(index), format);
    }
    S_OK
}

pub unsafe extern "win64" fn FindMediaType(input: LPCSTR, out: *mut u16) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let name = match read_name(input) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let format = crate::kernel32::process::GlobalFindAtomW(strings::to_wide_z(&name).as_ptr());
    if format < 0xc000 {
        return DV_E_CLIPFORMAT;
    }
    write_unaligned(out, format);
    S_OK
}

pub unsafe extern "win64" fn RegisterMediaTypeClass(
    context: *mut c_void,
    count: u32,
    input: *const LPCSTR,
    classes: *const Guid,
    reserved: u32,
) -> HRESULT {
    if context.is_null() || classes.is_null() || reserved != 0 {
        return E_INVALIDARG;
    }
    let list = match names(count, input) {
        Ok(list) => list,
        Err(hr) => return hr,
    };
    let mappings: Vec<_> = list
        .into_iter()
        .enumerate()
        .map(|(i, name)| (name, read_unaligned(classes.add(i))))
        .collect();
    match binding::with_media_classes(context, |table| table.extend(mappings)) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

fn registry_class(name: &str) -> Result<Guid, HRESULT> {
    let key = strings::to_wide_z(&format!(r"{MIME_ROOT}\{name}"));
    let field = strings::to_wide_z("CLSID");
    let mut text = [0u16; 39];
    let mut bytes = std::mem::size_of_val(&text) as u32;
    let status = unsafe {
        crate::advapi32::RegGetValueW(
            HKCR,
            key.as_ptr(),
            field.as_ptr(),
            2,
            null_mut(),
            text.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if matches!(
        status,
        err::ERROR_PATH_NOT_FOUND | err::ERROR_FILE_NOT_FOUND
    ) {
        return Err(REGDB_E_CLASSNOTREG);
    }
    if status != 0 || bytes != 78 || text[38] != 0 {
        return Err(E_FAIL);
    }
    let value = String::from_utf16(&text[..38]).map_err(|_| E_FAIL)?;
    if !value.starts_with('{') || !value.ends_with('}') {
        return Err(E_FAIL);
    }
    // Only an explicit, braced CLSID. No ProgID lookup or activation.
    crate::misc::ole32::parse_guid_str(&value)
        .map(Guid::from_bytes)
        .ok_or(E_FAIL)
}

unsafe fn find_class(context: *mut c_void, name: &str, out: *mut Guid) -> HRESULT {
    let class = if context.is_null() {
        None
    } else {
        match binding::with_media_classes(context, |table| table.get(name).copied()) {
            Ok(found) => found,
            Err(hr) => return hr,
        }
    };
    let found = match class {
        Some(value) => value,
        None => match registry_class(name) {
            Ok(value) => value,
            Err(hr) => return hr,
        },
    };
    write_unaligned(out, found);
    S_OK
}

pub unsafe extern "win64" fn FindMediaTypeClass(
    context: *mut c_void,
    input: LPCSTR,
    out: *mut Guid,
    reserved: u32,
) -> HRESULT {
    if context.is_null() || out.is_null() || reserved != 0 {
        return E_INVALIDARG;
    }
    match read_name(input) {
        Ok(name) => find_class(context, &name, out),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn GetClassFileOrMime(
    context: *mut c_void,
    filename: LPCWSTR,
    buffer: *const c_void,
    size: u32,
    mime: LPCWSTR,
    reserved: u32,
    out: *mut Guid,
) -> HRESULT {
    if out.is_null()
        || reserved != 0
        || (buffer.is_null() && size != 0)
        || (filename.is_null() && mime.is_null() && size == 0)
    {
        return E_INVALIDARG;
    }
    let bytes = if size != 0 {
        std::slice::from_raw_parts(buffer.cast::<u8>(), size as usize)
    } else {
        &[]
    };
    if bytes.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
        // Structured storage CLSID discovery has separate zone and feature
        // policies. Never use bytes from such a document as a class ID.
        log::warn!("GetClassFileOrMime does not support structured storage sniffing");
        return E_NOTIMPL;
    }
    let filename = strings::from_wide_opt(filename);
    let proposed = strings::from_wide_opt(mime);
    let data = (!buffer.is_null()).then_some(bytes);
    let result = detected_mime(filename.as_deref(), data, proposed.as_deref())
        .and_then(|value| canonical(&value));
    match result {
        Ok(name) => find_class(context, &name, out),
        Err(hr) => hr,
    }
}

pub(super) const INET_E_CODE_INSTALL_SUPPRESSED: HRESULT = 0x800c_0400u32 as HRESULT;
const CLSCTX_INPROC_SERVER: u32 = 1;
const CLSID_NULL: Guid = Guid::from_bytes([0; 16]);

// URLMON's synchronous, already installed class branch. The guest must
// have registered an actual factory. This lookup never loads an in-process
// DLL, installs a component, starts a server, or contacts the code URL.
pub unsafe extern "win64" fn CoGetClassObjectFromURL(
    clsid: *const Guid,
    code_url: LPCWSTR,
    version_ms: u32,
    version_ls: u32,
    mime: LPCWSTR,
    context: *mut c_void,
    class_context: u32,
    reserved: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let (Some(mut class), Some(interface)) = (read_guid(clsid), read_guid(iid)) else {
        return E_INVALIDARG;
    };
    if !reserved.is_null() || context.is_null() || code_url.is_null() {
        return E_INVALIDARG;
    }
    if class_context != CLSCTX_INPROC_SERVER {
        log::warn!("CoGetClassObjectFromURL requires an offline in-process factory, context {class_context:#x}");
        return E_NOINTERFACE;
    }
    if version_ms != 0 || version_ls != 0 {
        log::warn!("CoGetClassObjectFromURL cannot verify or install component versions offline");
        return INET_E_CODE_INSTALL_SUPPRESSED;
    }
    let Ok(location) = ParsedUri::parse(&strings::from_wide(code_url), 0) else {
        return INET_E_INVALID_URL;
    };
    match location.scheme {
        URL_SCHEME_HTTP | URL_SCHEME_HTTPS
            if location.host.is_some() && location.user_info.is_none() => {}
        URL_SCHEME_FILE if local_file_path(&location).is_ok() => {}
        _ => return INET_E_INVALID_URL,
    }
    if class == CLSID_NULL {
        if mime.is_null() {
            return E_INVALIDARG;
        }
        let name = match canonical(&strings::from_wide(mime)) {
            Ok(name) => name,
            Err(hr) => return hr,
        };
        let hr = find_class(context, &name, &mut class);
        if hr < 0 || class == CLSID_NULL {
            return E_NOINTERFACE;
        }
    }
    // The registry snapshot owns an Arc. A guest can revoke its registration
    // inside QueryInterface without dropping the object being queried.
    let Some(factory) =
        crate::misc::ole32::find_registered_class_object(&class.to_bytes(), CLSCTX_INPROC_SERVER)
    else {
        log::warn!("CoGetClassObjectFromURL found no registered factory and suppresses offline installation");
        return INET_E_CODE_INSTALL_SUPPRESSED;
    };
    match factory.query_interface(&interface) {
        Ok(found) => {
            write_unaligned(out, found.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    unsafe fn context() -> OwnedComPtr {
        let mut raw = null_mut();
        assert_eq!(create_bind_context(0, &mut raw), S_OK);
        OwnedComPtr(raw)
    }

    const FIRST: Guid = guid("10234567-89ab-4cde-b012-3456789abcde");
    const SECOND: Guid = guid("260b33e1-f19a-47c3-b987-35555baa0512");

    #[test]
    fn media_formats_use_clipboard_ids_and_unaligned_word_outputs() {
        unsafe {
            let a = b"application/x-urlmon-test-a\0".as_ptr();
            let b = b"application/x-urlmon-test-b\0".as_ptr();
            let mut table = [0x39u8; 18];
            let input = table.as_mut_ptr().add(1).cast::<LPCSTR>();
            write_unaligned(input, a);
            write_unaligned(input.add(1), null());
            let mut output = [0x58u8; 6];
            let formats = output.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(RegisterMediaTypes(0, input, formats), E_INVALIDARG);
            assert_eq!(RegisterMediaTypes(2, input, formats), E_INVALIDARG);
            assert_eq!(FindMediaType(null(), formats), E_INVALIDARG);
            assert_eq!(
                FindMediaType(b"application/x-urlmon-not-registered\0".as_ptr(), formats),
                DV_E_CLIPFORMAT
            );
            assert_eq!(output, [0x58; 6]);
            write_unaligned(input.add(1), b);
            assert_eq!(RegisterMediaTypes(2, input, formats), S_OK);
            let first = read_unaligned(formats);
            let second = read_unaligned(formats.add(1));
            assert!(first >= 0xc000 && second >= 0xc000 && first != second);
            assert_eq!(
                FindMediaType(b"APPLICATION/X-URLMON-TEST-A\0".as_ptr(), formats.add(1)),
                S_OK
            );
            assert_eq!(read_unaligned(formats.add(1)), first);
            assert_eq!(RegisterMediaTypes(2, input, formats), S_OK);
            assert_eq!(read_unaligned(formats.add(1)), second);
            assert_eq!(
                (table[0], table[17], output[0], output[5]),
                (0x39, 0x39, 0x58, 0x58)
            );
        }
    }

    #[test]
    fn class_overrides_are_context_scoped_and_shared_with_async_wrapper() {
        unsafe {
            let base = context();
            let unrelated = context();
            let mut wrapper = null_mut();
            assert_eq!(
                CreateAsyncBindCtxEx(base.0, 0, null_mut(), null_mut(), &mut wrapper, 0),
                S_OK
            );
            let wrapper = OwnedComPtr(wrapper);
            let custom = b"application/x-urlmon-local\0".as_ptr();
            let png = b"image/png\0".as_ptr();
            let mut names = [custom, png];
            let mut classes = [0x55u8; 34];
            let ptr = classes.as_mut_ptr().add(1).cast::<Guid>();
            write_unaligned(ptr, FIRST);
            write_unaligned(ptr.add(1), SECOND);
            assert_eq!(
                RegisterMediaTypeClass(wrapper.0, 2, names.as_ptr(), ptr, 0),
                S_OK
            );
            let mut raw = [0xbbu8; 18];
            let out = raw.as_mut_ptr().add(1).cast::<Guid>();
            assert_eq!(
                FindMediaTypeClass(unrelated.0, custom, out, 0),
                REGDB_E_CLASSNOTREG
            );
            assert_eq!(FindMediaTypeClass(base.0, custom, out, 7), E_INVALIDARG);
            assert_eq!(raw, [0xbb; 18]);
            assert_eq!(FindMediaTypeClass(base.0, custom, out, 0), S_OK);
            assert!(read_unaligned(out) == FIRST);

            // Invalid later elements do not publish a partial replacement.
            names[1] = null();
            write_unaligned(ptr, SECOND);
            assert_eq!(
                RegisterMediaTypeClass(base.0, 2, names.as_ptr(), ptr, 0),
                E_INVALIDARG
            );
            assert_eq!(FindMediaTypeClass(wrapper.0, custom, out, 0), S_OK);
            assert!(read_unaligned(out) == FIRST);
            assert_eq!(
                RegisterMediaTypeClass(base.0, 1, names.as_ptr(), ptr, 0),
                S_OK
            );
            drop(base);
            assert_eq!(FindMediaTypeClass(wrapper.0, custom, out, 0), S_OK);
            assert!(read_unaligned(out) == SECOND);
            let mime = strings::to_wide_z("Application/X-Urlmon-Local");
            assert_eq!(
                GetClassFileOrMime(wrapper.0, null(), null(), 0, mime.as_ptr(), 0, out),
                S_OK
            );
            assert!(read_unaligned(out) == SECOND);
            let file = strings::to_wide_z("picture.PNG?ignore");
            assert_eq!(
                GetClassFileOrMime(wrapper.0, file.as_ptr(), null(), 0, null(), 0, out),
                S_OK
            );
            assert!(read_unaligned(out) == SECOND);
            // The Windows detector reports image/x-png for the byte
            // signature, independently of the image/png extension map.
            let detected_png = [b"image/x-png\0".as_ptr()];
            assert_eq!(
                RegisterMediaTypeClass(wrapper.0, 1, detected_png.as_ptr(), &FIRST, 0),
                S_OK
            );
            let png_bytes = b"\x89PNG\r\n\x1a\n\0";
            assert_eq!(
                GetClassFileOrMime(
                    wrapper.0,
                    null(),
                    png_bytes.as_ptr().cast(),
                    png_bytes.len() as u32,
                    null(),
                    0,
                    out
                ),
                S_OK
            );
            assert!(read_unaligned(out) == FIRST);
            let storage = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";
            assert_eq!(
                GetClassFileOrMime(
                    wrapper.0,
                    null(),
                    storage.as_ptr().cast(),
                    8,
                    mime.as_ptr(),
                    0,
                    out
                ),
                E_NOTIMPL
            );
            assert!(read_unaligned(out) == FIRST);
            assert_eq!(
                (raw[0], raw[17], classes[0], classes[33]),
                (0xbb, 0xbb, 0x55, 0x55)
            );
        }
    }

    #[test]
    fn registry_class_lookup_is_read_only_and_refuses_malformed_values() {
        unsafe {
            let mime = format!("application/x-urlmon-test-{}", std::process::id());
            let wide = strings::to_wide_z(&mime);
            let key = strings::to_wide_z(&format!(r"{MIME_ROOT}\{mime}"));
            let field = strings::to_wide_z("CLSID");
            let mut out = Guid::ZERO;
            let lookup = |output| {
                GetClassFileOrMime(null_mut(), null(), null(), 0, wide.as_ptr(), 0, output)
            };
            assert_eq!(lookup(&mut out), REGDB_E_CLASSNOTREG);
            let store = |value: &str| {
                let value = strings::to_wide_z(value);
                assert_eq!(
                    crate::advapi32::RegSetKeyValueW(
                        HKCR,
                        key.as_ptr(),
                        field.as_ptr(),
                        1,
                        value.as_ptr().cast(),
                        value.len() as u32 * 2
                    ),
                    0
                );
            };
            store("unknown.ProgID");
            assert_eq!(lookup(&mut out), E_FAIL);
            assert!(out == Guid::ZERO);
            store("{10234567-89AB-4CDE-B012-3456789ABCDE}");
            assert_eq!(lookup(&mut out), S_OK);
            assert!(out == FIRST);
            let local = context();
            let ansi = format!("{mime}\0");
            let list = [ansi.as_ptr()];
            assert_eq!(
                RegisterMediaTypeClass(local.0, 1, list.as_ptr(), &SECOND, 0),
                S_OK
            );
            assert_eq!(
                FindMediaTypeClass(local.0, ansi.as_ptr(), &mut out, 0),
                S_OK
            );
            assert!(out == SECOND);
            assert_eq!(lookup(&mut out), S_OK);
            assert!(out == FIRST);
            assert_eq!(
                crate::advapi32::RegDeleteKeyValueW(HKCR, key.as_ptr(), field.as_ptr()),
                0
            );
            assert_eq!(crate::advapi32::RegDeleteKeyW(HKCR, key.as_ptr()), 0);
            assert_eq!(lookup(&mut out), REGDB_E_CLASSNOTREG);
            let malformed = strings::to_wide_z(r"image/png\CLSID");
            assert_eq!(
                GetClassFileOrMime(
                    null_mut(),
                    null(),
                    null(),
                    0,
                    malformed.as_ptr(),
                    0,
                    &mut out
                ),
                E_INVALIDARG
            );
            assert!(out == FIRST);
        }
    }
    #[test]
    fn installed_factory_lookup_uses_guest_registration_and_never_installs() {
        use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
        struct Registration(u32);
        impl Drop for Registration {
            fn drop(&mut self) {
                unsafe {
                    CoRevokeClassObject(self.0);
                }
            }
        }
        unsafe {
            let context = context();
            let mut factory = null_mut();
            assert_eq!(
                DllGetClassObject(
                    (&CLSID_StdURLMoniker as *const Guid).cast(),
                    (&IID_IClassFactory as *const Guid).cast(),
                    &mut factory
                ),
                S_OK
            );
            let factory = OwnedComPtr(factory);
            assert!(!factory.0.is_null());
            let name = b"application/x-urlmon-registered-class\0".as_ptr();
            assert_eq!(RegisterMediaTypeClass(context.0, 1, &name, &FIRST, 0), S_OK);
            let mime = strings::to_wide_z("application/x-urlmon-registered-class");
            let code = strings::to_wide_z("https://components.invalid/unused.cab");
            let mut packed = [0xa5u8; 18];
            let clsid = packed.as_mut_ptr().add(1).cast::<Guid>();
            write_unaligned(clsid, FIRST);
            let mut output = [0xa5u8; 10];
            let out = output.as_mut_ptr().add(1).cast::<*mut c_void>();
            let call = |class: *const Guid,
                        requested: &Guid,
                        version: u32,
                        kind: u32,
                        reserved: *mut c_void| {
                write_unaligned(out, std::ptr::dangling_mut());
                CoGetClassObjectFromURL(
                    class,
                    code.as_ptr(),
                    version,
                    0,
                    mime.as_ptr(),
                    context.0,
                    kind,
                    reserved,
                    requested,
                    out,
                )
            };
            assert_eq!(
                call(clsid, &IID_IClassFactory, 0, 1, null_mut()),
                INET_E_CODE_INSTALL_SUPPRESSED
            );
            assert!(read_unaligned(out).is_null());
            let mut cookie = 0;
            assert_eq!(
                CoRegisterClassObject(
                    clsid.cast(),
                    factory.0,
                    CLSCTX_INPROC_SERVER,
                    1,
                    &mut cookie
                ),
                S_OK
            );
            let registered = Registration(cookie);
            assert_ne!(cookie, 0);
            let mut spec = [0u8; 42];
            let spec = spec.as_mut_ptr().add(1);
            spec.add(8).cast::<Guid>().write_unaligned(FIRST);
            let mut query = [0u8; 34];
            let query = query.as_mut_ptr().add(1).cast::<u32>();
            query.write_unaligned(CLSCTX_INPROC_SERVER);
            let installed = || CoInstall(null_mut(), 0, spec.cast(), query.cast(), null_mut());
            assert_eq!(installed(), S_OK);
            query.add(6).write_unaligned(1);
            assert_eq!(installed(), 0x8004_0164u32 as HRESULT);
            query.add(6).write_unaligned(0);
            spec.cast::<u32>().write_unaligned(2);
            assert_eq!(installed(), 0x8004_0164u32 as HRESULT);
            spec.cast::<u32>().write_unaligned(0);
            for class in [clsid.cast_const(), &CLSID_NULL] {
                assert_eq!(call(class, &IID_IClassFactory, 0, 1, null_mut()), S_OK);
                assert_eq!(read_unaligned(out), factory.0);
                com_call_release(read_unaligned(out));
            }
            for (iid, version, kind, reserved, error) in [
                (
                    &IID_IClassFactory,
                    0u32,
                    1u32,
                    std::ptr::dangling_mut(),
                    E_INVALIDARG,
                ),
                (
                    &IID_IClassFactory,
                    1,
                    1,
                    null_mut(),
                    INET_E_CODE_INSTALL_SUPPRESSED,
                ),
                (
                    &IID_IClassFactory,
                    u32::MAX,
                    1,
                    null_mut(),
                    INET_E_CODE_INSTALL_SUPPRESSED,
                ),
                (&IID_IClassFactory, 0, 4, null_mut(), E_NOINTERFACE),
                (&IID_IClassFactory, 0, 16, null_mut(), E_NOINTERFACE),
                (&IID_IUri, 0, 1, null_mut(), E_NOINTERFACE),
            ] {
                assert!(error < 0);
                assert_eq!(call(clsid, iid, version, kind, reserved), error);
                assert!(read_unaligned(out).is_null());
            }
            drop(registered);
            assert_eq!(installed(), 0x8004_0164u32 as HRESULT);
            assert_eq!(
                call(&CLSID_NULL, &IID_IClassFactory, 0, 1, null_mut()),
                INET_E_CODE_INSTALL_SUPPRESSED
            );
            assert!(read_unaligned(out).is_null());
            assert_eq!([packed[0], packed[17], output[0], output[9]], [0xa5; 4]);
            assert_eq!(com_call_release(factory.into_raw()), 0);
        }
    }
}
