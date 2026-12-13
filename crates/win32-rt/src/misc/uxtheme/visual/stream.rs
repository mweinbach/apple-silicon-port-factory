//! Borrowed PE STREAM resources. GetThemeStream and the TMT_DISKSTREAM
//! distinction follow Microsoft Learn's UxTheme GetThemeStream and
//! Property Identifiers contracts. The existing v3 TEXTFILE reader accepts
//! a resource name or decimal ID as a stream reference. It does not parse
//! later binary VARIANT property tables.

use super::*;
use crate::kernel32::module;
use crate::user32::resources::Name;
use std::ffi::c_void;
use std::mem::size_of;

fn key(raw: &str) -> Result<Name<'_>, HRESULT> {
    let digits = raw.strip_prefix('#').unwrap_or(raw);
    if raw.is_empty() || digits.is_empty() {
        return Err(BAD_FORMAT);
    }
    if raw.starts_with('#') || digits.bytes().all(|b| b.is_ascii_digit()) {
        return digits
            .parse::<u16>()
            .ok()
            .filter(|n| *n != 0)
            .map(Id)
            .ok_or(BAD_FORMAT);
    }
    Ok(Text(raw))
}

unsafe fn verify_style(instance: HMODULE, name: Name<'_>, payload: &[u8]) -> bool {
    // Disk streams require an actual loaded style or a data-file mapping.
    // Pin each lookup through the resource provider. Check the v3 marker
    // and bytes before returning a pointer into the class-owned style.
    let handle = instance as usize;
    if !crate::try_loader()
        .is_some_and(|l| l.datafile_mapping(handle).is_some() || l.is_module_live(handle))
    {
        return false;
    }
    let read = |kind: &str, name, max| {
        module::resource_bytes(instance, to_wide_z(kind).as_ptr() as usize, name, true, max)
    };
    let wide;
    let resource = match name {
        Id(n) => n as usize,
        Text(s) => {
            wide = to_wide_z(s);
            wide.as_ptr() as usize
        }
    };
    read("PACKTHEM_VERSION", 1, 2).as_deref() == Some(&[3, 0][..])
        && read("STREAM", resource, payload.len()).as_deref() == Some(payload)
}

pub unsafe extern "win64" fn GetThemeStream(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    stream: *mut *const c_void,
    len: *mut DWORD,
    instance: HMODULE,
) -> HRESULT {
    let Ok(class) = class(theme) else {
        return E_HANDLE;
    };
    if part < 0 || state < 0 {
        return E_INVALIDARG;
    }
    let Some((property, _)) = class.lookup(part, state, id) else {
        return E_PROP_ID_UNSUPPORTED;
    };
    match property.kind {
        Kind::Stream if instance.is_null() => (),
        Kind::DiskStream if !instance.is_null() => (),
        Kind::Stream | Kind::DiskStream => return E_INVALIDARG,
        _ => return E_PROP_ID_UNSUPPORTED,
    }
    let valid = |p: *mut c_void, bytes| {
        guest_io_accessible(p as usize, bytes, true)
            && !crate::heap::size(p).is_some_and(|limit| limit < bytes)
    };
    if !valid(stream.cast(), size_of::<usize>()) || !valid(len.cast(), size_of::<DWORD>()) {
        return E_POINTER;
    }
    if (stream as usize) < (len as usize) + size_of::<DWORD>()
        && (len as usize) < (stream as usize) + size_of::<usize>()
    {
        return E_INVALIDARG;
    }
    let name = match key(&property.raw) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let Some(bytes) = class.style.resources.get(Text("STREAM"), name) else {
        return E_PROP_ID_UNSUPPORTED;
    };
    if !instance.is_null() && !verify_style(instance, name, bytes) {
        return E_HANDLE;
    }
    // The HTHEME keeps the unmodified resource tree alive. No separate
    // guest allocation to release. The borrow ends at CloseThemeData.
    if buffered::output(stream, bytes.as_ptr().cast()) && buffered::output(len, bytes.len() as u32)
    {
        S_OK
    } else {
        E_POINTER
    }
}
