//! OLE Automation name hashes and type libraries.
//!
//! Adapted to Rust from Wine 12.0-rc2, dlls/oleaut32/{hash.c,typelib.c,typelib.h}
//! and include/{oaidl.idl,oleauto.h}. Copyright 1999 Corel Corporation,
//! 2001-2003 Jon Griffiths, 1997 Marcus Meissner, 1999 Rein Klazes,
//! 2000 Francois Jacques, 2001 Huw D M Davies for CodeWeavers,
//! 2004 Alastair Bridgewater, 2005 Robert Shearman for CodeWeavers,
//! 2013 Andrew Eikum for CodeWeavers, and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod create;
mod dispinfo;
mod hash;
mod image;
mod imports;
mod invoke;
mod metadata;
mod msft;
mod record;
mod rpc;
pub(in crate::misc) use rpc::with_rpc_type_info;
mod sltg;
pub use record::{GetRecordInfoFromGuids, GetRecordInfoFromTypeInfo};

use metadata::{Attached, Metadata};

pub use create::{CreateTypeLib, CreateTypeLib2};
pub use dispinfo::CreateDispTypeInfo;
pub use hash::{LHashValOfNameSys, LHashValOfNameSysA};
use image::{read_library, split_resource};
use msft::INFO_SIZE;

use super::{SysAllocStringLen, SysFreeString};
use crate::advapi32 as reg;
use crate::com::{guid, register_vtable_once, ComObj, ComPtr, Guid};
use crate::kernel32::{module, string};
use crate::strings::to_wide_z;
use crate::strings::{le_u16 as word, le_u32 as dword};
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT,
    INVALID_HANDLE_VALUE, S_OK,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, size_of_val};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

fn slice(bytes: &[u8], offset: usize, len: usize) -> Option<&[u8]> {
    bytes.get(offset..offset.checked_add(len)?)
}

const TYPE_E_SIZETOOBIG: HRESULT = 0x8002_88c5u32 as i32;

const MAX_GUEST_WCHARS: usize = u16::MAX as usize + 1;

// Take a checked snapshot of caller-owned UTF-16. The kernel string reader
// handles unaligned WCHARs crossing a page and rejects an unterminated prefix.
fn guest_text(p: *const u16) -> Result<String, HRESULT> {
    crate::kernel32::memory::read_terminated_text(p as usize, true, MAX_GUEST_WCHARS).map_err(
        |error| match error {
            crate::types::err::ERROR_INSUFFICIENT_BUFFER => TYPE_E_SIZETOOBIG,
            crate::types::err::ERROR_NOT_ENOUGH_MEMORY => E_OUTOFMEMORY,
            _ => E_INVALIDARG,
        },
    )
}

fn readable<T>(p: *const T, n: usize) -> bool {
    !p.is_null()
        && n.checked_mul(size_of::<T>()).is_some_and(|bytes| {
            crate::kernel32::memory::inaccessible(p as usize, bytes, false).is_none()
        })
}

fn writable<T>(p: *mut T, n: usize) -> bool {
    !p.is_null()
        && n.checked_mul(size_of::<T>()).is_some_and(|bytes| {
            crate::kernel32::memory::inaccessible(p as usize, bytes, true).is_none()
        })
}

fn optional_output<T>(p: *mut T) -> bool {
    p.is_null() || writable(p, 1)
}

// QueryInterface must clear a valid output even when the IID is unusable.
// Read a single unaligned copy before dispatching to a different view.
unsafe fn query_iid(iid: *const Guid, out: *mut *mut c_void) -> Result<Guid, HRESULT> {
    if !writable(out, 1) {
        return Err(E_POINTER);
    }
    out.write_unaligned(null_mut());
    readable(iid, 1)
        .then(|| iid.read_unaligned())
        .ok_or(E_POINTER)
}

const SYS_WIN16: u32 = 0;
const SYS_WIN32: u32 = 1;
const SYS_MAC: u32 = 2;
const SYS_WIN64: u32 = 3;
const TYPE_E_REGISTRYACCESS: HRESULT = 0x8002_801cu32 as i32;
const TYPE_E_LIBNOTREGISTERED: HRESULT = 0x8002_801du32 as i32;
const TYPE_E_INVALIDSTATE: HRESULT = 0x8002_8029u32 as i32;
const TYPE_E_ELEMENTNOTFOUND: HRESULT = 0x8002_802bu32 as i32;
const TYPE_E_CANTLOADLIBRARY: HRESULT = 0x8002_9c4au32 as i32;
const TYPE_E_CIRCULARTYPE: HRESULT = 0x8002_9c84u32 as i32;

// The runtime's Advapi32 registry is process local. Emulate the merged classes
// view for type libraries while keeping per-user writes separate from HKCR.
#[derive(Clone, Copy)]
enum Classes {
    User,
    Default,
}

impl Classes {
    fn path(self, key: &str) -> (HANDLE, Vec<u16>) {
        match self {
            Self::User => (
                0x8000_0001usize as HANDLE,
                to_wide_z(&format!(r"Software\Classes\{key}")),
            ),
            Self::Default => (0x8000_0000usize as HANDLE, to_wide_z(key)),
        }
    }

    fn open(self, key: &str) -> Result<Key, HRESULT> {
        let (root, path) = self.path(key);
        let mut handle = null_mut();
        match unsafe { reg::RegOpenKeyExW(root, path.as_ptr(), 0, 0x20019, &mut handle) } {
            0 => Ok(Key(handle)),
            2 => Err(TYPE_E_LIBNOTREGISTERED),
            _ => Err(TYPE_E_REGISTRYACCESS),
        }
    }

    fn create(self, key: &str) -> Result<(Key, bool), HRESULT> {
        let (root, path) = self.path(key);
        let mut handle = null_mut();
        let mut disp = 0;
        let rc = unsafe {
            reg::RegCreateKeyExW(
                root,
                path.as_ptr(),
                0,
                null_mut(),
                0,
                0x20006,
                null_mut(),
                &mut handle,
                &mut disp,
            )
        };
        if rc != 0 {
            return Err(E_FAIL);
        }
        Ok((Key(handle), disp == 1))
    }

    fn set(self, key: &str, text: &str) -> Result<(), HRESULT> {
        self.create(key)?.0.set("", text)
    }

    fn get(self, key: &str, name: &str) -> Option<String> {
        let (root, path) = self.path(key);
        let name = to_wide_z(name);
        let read = |buf: &mut [u16]| {
            let mut size = size_of_val(buf) as u32;
            let rc = unsafe {
                reg::RegGetValueW(
                    root,
                    path.as_ptr(),
                    name.as_ptr(),
                    2, /* RRF_RT_REG_SZ */
                    null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            (rc, size as usize)
        };
        // Registration accepts extended paths. If the value grew or the
        // original MAX_PATH buffer was too small, retry once within the
        // same length bound as guest_text. Never use a truncated prefix.
        let mut short = [0u16; 260];
        let mut long;
        let (rc, size) = read(&mut short);
        let (buf, rc, size) = if rc == crate::types::err::ERROR_MORE_DATA
            && size % 2 == 0
            && size > size_of_val(&short)
            && size / 2 <= MAX_GUEST_WCHARS
        {
            long = vec![0u16; size / 2];
            let (rc, size) = read(&mut long);
            (long.as_slice(), rc, size)
        } else {
            (short.as_slice(), rc, size)
        };
        if rc != 0 || size % 2 != 0 {
            return None;
        }
        let len = buf.get(..size / 2)?.iter().position(|&c| c == 0)?;
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    // Non-recursive deletion deliberately leaves other versions and locales intact.
    fn delete(self, key: &str) -> bool {
        let (root, path) = self.path(key);
        unsafe { reg::RegDeleteKeyW(root, path.as_ptr()) == 0 }
    }
}

struct Key(HANDLE);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { reg::RegCloseKey(self.0) };
    }
}

impl Key {
    fn subkeys(&self) -> Result<Vec<String>, HRESULT> {
        let mut names = Vec::new();
        for i in 0..=u32::MAX {
            let mut buf = [0u16; 256];
            let mut size = buf.len() as u32;
            let rc = unsafe {
                reg::RegEnumKeyExW(
                    self.0,
                    i,
                    buf.as_mut_ptr(),
                    &mut size,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            match rc {
                0 => names.push(String::from_utf16_lossy(&buf[..size as usize])),
                259 => return Ok(names), // ERROR_NO_MORE_ITEMS
                _ => return Err(TYPE_E_REGISTRYACCESS),
            }
        }
        Err(TYPE_E_REGISTRYACCESS)
    }

    fn set(&self, name: &str, text: &str) -> Result<(), HRESULT> {
        let data = to_wide_z(text);
        let size = u32::try_from(size_of_val(&data[..])).map_err(|_| E_OUTOFMEMORY)?;
        let rc = unsafe {
            reg::RegSetValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                0,
                1,
                data.as_ptr().cast(),
                size,
            )
        };
        if rc != 0 {
            return Err(E_FAIL);
        }
        Ok(())
    }
}

fn platform(syskind: u32) -> Option<&'static str> {
    match syskind {
        SYS_WIN16 => Some("win16"),
        SYS_WIN32 => Some("win32"),
        SYS_WIN64 => Some("win64"),
        _ => None,
    }
}

fn version_key(id: Guid, major: u16, minor: u16) -> String {
    format!(r"TypeLib\{:?}\{major:x}.{minor:x}", id.to_win_guid())
}

fn find_path(id: Guid, major: u16, minor: u16, lcid: u32) -> Result<String, HRESULT> {
    let roots = [Classes::User, Classes::Default];
    let mut version = None;
    let wanted = (major, minor);
    for root in roots {
        let key = match root.open(&format!(r"TypeLib\{:?}", id.to_win_guid())) {
            Err(TYPE_E_LIBNOTREGISTERED) => continue,
            other => other?,
        };
        for entry in key.subkeys()? {
            let Some((hi, lo)) = entry.split_once('.') else {
                continue;
            };
            let (Ok(hi), Ok(lo)) = (u16::from_str_radix(hi, 16), u16::from_str_radix(lo, 16))
            else {
                continue;
            };
            let candidate = (hi, lo);
            // Prefer an exact match, then the highest compatible minor.
            // A pair of 0xffff values requests the highest installed version.
            if wanted != (0xffff, 0xffff) && (hi != major || lo < minor) {
                continue;
            }
            if version != Some(wanted) && (candidate == wanted || version < Some(candidate)) {
                version = Some(candidate);
            }
        }
    }
    let (major, minor) = version.ok_or(TYPE_E_LIBNOTREGISTERED)?;
    let key = version_key(id, major, minor);
    for arch in ["win64", "win32"] {
        for lang in [lcid, (lcid & 0xffff) >> 10, 0] {
            for root in roots {
                if let Some(path) = root.get(&format!(r"{key}\{lang:x}\{arch}"), "") {
                    return Ok(path);
                }
            }
            if lang == 0 {
                break;
            }
        }
    }
    Err(TYPE_E_LIBNOTREGISTERED)
}

unsafe fn alloc_text(text: &str) -> Result<*mut u16, HRESULT> {
    let wide: Vec<_> = text.encode_utf16().collect();
    let len = u32::try_from(wide.len()).map_err(|_| E_OUTOFMEMORY)?;
    let bstr = SysAllocStringLen(wide.as_ptr(), len);
    if bstr.is_null() {
        Err(E_OUTOFMEMORY)
    } else {
        Ok(bstr)
    }
}

pub unsafe extern "win64" fn QueryPathOfRegTypeLib(
    id: *const Guid,
    major: u16,
    minor: u16,
    lcid: u32,
    out: *mut *mut u16,
) -> HRESULT {
    if !readable(id, 1) || !writable(out, 1) {
        return E_INVALIDARG;
    }
    match find_path(id.read_unaligned(), major, minor, lcid).and_then(|p| alloc_text(&p)) {
        Ok(path) => {
            out.write_unaligned(path);
            S_OK
        }
        Err(hr) => hr,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LibAttr {
    guid: Guid,
    lcid: u32,
    syskind: u32,
    major: u16,
    minor: u16,
    flags: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TypeDesc {
    value: usize,
    vt: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TypeAttr {
    guid: Guid,
    lcid: u32,
    reserved: u32,
    constructor: i32,
    destructor: i32,
    schema: usize,
    instance_size: u32,
    kind: u32,
    funcs: u16,
    vars: u16,
    impl_types: u16,
    vtable_size: u16,
    alignment: u16,
    flags: u16,
    major: u16,
    minor: u16,
    alias: TypeDesc,
    idl: TypeDesc,
}

const _: () = {
    assert!(size_of::<LibAttr>() == 32);
    assert!(size_of::<TypeAttr>() == 96);
    assert!(std::mem::offset_of!(TypeAttr, flags) == 58);
};

const TKIND_ENUM: u32 = 0;
const TKIND_RECORD: u32 = 1;
const TKIND_MODULE: u32 = 2;
const TKIND_INTERFACE: u32 = 3;
const TKIND_DISPATCH: u32 = 4;
const TKIND_COCLASS: u32 = 5;
const TKIND_ALIAS: u32 = 6;
const TKIND_UNION: u32 = 7;

const TYPEFLAG_FAPPOBJECT: u16 = 1;
const TYPEFLAG_FDUAL: u16 = 0x40;
const TYPEFLAG_FOLEAUTOMATION: u16 = 0x100;
const TYPEFLAG_FDISPATCHABLE: u16 = 0x1000;

// TYPEDESC-only tags, separate from the legal Automation VARIANT tags.
const VT_HRESULT: u16 = 25;
const VT_PTR: u16 = 26;
const VT_CARRAY: u16 = 28;
const VT_USERDEFINED: u16 = 29;

fn is_automation_interface(kind: u32, flags: u16) -> bool {
    kind == TKIND_DISPATCH || (kind == TKIND_INTERFACE && flags & TYPEFLAG_FOLEAUTOMATION != 0)
}

struct Interface {
    id: Guid,
    name: Option<String>,
    proxy: &'static str,
}

struct Registration {
    attr: LibAttr,
    title: Option<String>,
    interfaces: Vec<Interface>,
}

// ITypeInfo, ITypeLib and IRecordInfo metadata can come from an arbitrary
// guest implementation. Read the requested slot once, with the same memory
// and callback-target checks as IDispatch delegation. Do not re-read it
// through a generic COM trampoline after the check.
unsafe fn call_metadata(obj: *mut c_void, slot: usize, args: &[u64]) -> Result<u64, HRESULT> {
    if args.len() > 7 {
        return Err(E_INVALIDARG);
    }
    let target = crate::misc::combase::interface::method(obj, slot)?;
    let mut slots = [0u64; 7];
    slots[..args.len()].copy_from_slice(args);
    Ok(crate::call_guest8(
        target, obj as u64, slots[0], slots[1], slots[2], slots[3], slots[4], slots[5], slots[6],
    ))
}

// ComPtr may AddRef the interface on clone and will Release it on drop.
// Verify both operations before allowing an external pointer to escape.
unsafe fn metadata_ptr(obj: *mut c_void, retain: bool) -> Result<ComPtr, HRESULT> {
    if obj.is_null() {
        return Err(E_FAIL);
    }
    crate::misc::combase::interface::method(obj, 2)?;
    if retain {
        call_metadata(obj, 1, &[])?;
    }
    let owned = ComPtr::from_raw(obj).ok_or(E_FAIL)?;
    if !retain {
        // If an object returned by GetRefTypeInfo lacks AddRef, its
        // otherwise valid Release must still run on the error path.
        crate::misc::combase::interface::method(obj, 1)?;
    }
    Ok(owned)
}

unsafe fn call_hr(obj: *mut c_void, slot: usize, args: &[u64]) -> Result<(), HRESULT> {
    let hr = call_metadata(obj, slot, args)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    Ok(())
}

// A foreign ITypeLib or ITypeInfo owns its attributes until the matching
// Release*Attr. Snapshot once, and release even when its output is unreadable.
unsafe fn read_attributes<T: Copy>(
    object: *mut c_void,
    get: usize,
    release: usize,
) -> Result<T, HRESULT> {
    let mut attributes: *const T = null();
    call_hr(object, get, &[&raw mut attributes as u64])?;
    if attributes.is_null() {
        return Err(E_FAIL);
    }
    let value = readable(attributes, 1).then(|| attributes.read_unaligned());
    call_metadata(object, release, &[attributes as u64])?;
    value.ok_or(E_FAIL)
}

unsafe fn lib_documentation(obj: *mut c_void, index: i32) -> Result<Option<String>, HRESULT> {
    let mut name: *mut u16 = null_mut();
    let mut doc: *mut u16 = null_mut();
    // ITypeLib::GetDocumentation. Registration uses the library documentation
    // in preference to its name, but always uses the name for interfaces.
    let doc_out = if index < 0 { &raw mut doc as u64 } else { 0 };
    call_hr(
        obj,
        9,
        &[index as u32 as u64, &raw mut name as u64, doc_out, 0, 0],
    )?;
    let selected = if !doc.is_null() { doc } else { name };
    let title = (!selected.is_null())
        .then(|| guest_text(selected))
        .transpose();
    SysFreeString(doc);
    SysFreeString(name);
    title
}

impl Registration {
    // Snapshot the caller's COM data before touching the registry. GetLibAttr
    // and GetTypeAttr have caller-specific release methods, not CoTaskMemFree.
    unsafe fn read(obj: *mut c_void) -> Result<Self, HRESULT> {
        let attr: LibAttr = read_attributes(obj, 7, 12)?;
        platform(attr.syskind).ok_or(E_FAIL)?;
        let title = lib_documentation(obj, -1)?;
        let count = call_metadata(obj, 3, &[])? as u32;
        if count > u16::MAX as u32 {
            return Err(E_FAIL);
        }
        let mut interfaces = Vec::new();
        for idx in 0..count {
            let mut kind = 0u32;
            call_hr(obj, 5, &[idx as u64, &raw mut kind as u64])?;
            if !matches!(kind, TKIND_INTERFACE | TKIND_DISPATCH) {
                continue;
            }
            let mut info = null_mut();
            call_hr(obj, 4, &[idx as u64, &raw mut info as u64])?;
            let info = metadata_ptr(info, false)?;
            let desc: TypeAttr = read_attributes(info.as_ptr(), 3, 19)?;
            if is_automation_interface(kind, desc.flags) {
                interfaces.push(Interface {
                    id: desc.guid,
                    name: lib_documentation(obj, idx as i32)?,
                    proxy: if desc.kind == TKIND_INTERFACE || desc.flags & TYPEFLAG_FDUAL != 0 {
                        "{00020424-0000-0000-C000-000000000046}"
                    } else {
                        "{00020420-0000-0000-C000-000000000046}"
                    },
                });
            }
        }
        Ok(Self {
            attr,
            title,
            interfaces,
        })
    }

    fn write(&self, root: Classes, path: &str, help: Option<&str>) -> Result<(), HRESULT> {
        let attr = self.attr;
        let platform = platform(attr.syskind).ok_or(E_FAIL)?;
        let key = version_key(attr.guid, attr.major, attr.minor);
        if let Some(title) = &self.title {
            root.set(&key, title)?;
        }
        root.set(&format!(r"{key}\{:x}\{platform}", attr.lcid), path)?;
        root.set(&format!(r"{key}\FLAGS"), &attr.flags.to_string())?;
        let (help_key, created) = root.create(&format!(r"{key}\HELPDIR"))?;
        if let Some(dir) = help {
            help_key.set("", dir)?;
        } else if created {
            let (file, _) = split_resource(path);
            help_key.set("", file.rsplit_once('\\').map_or(file, |(dir, _)| dir))?;
        }
        for interface in &self.interfaces {
            let name = format!(r"Interface\{:?}", interface.id.to_win_guid());
            if let Some(text) = &interface.name {
                root.set(&name, text)?;
            }
            root.set(&format!(r"{name}\ProxyStubClsid"), interface.proxy)?;
            root.set(&format!(r"{name}\ProxyStubClsid32"), interface.proxy)?;
            let (lib_key, _) = root.create(&format!(r"{name}\TypeLib"))?;
            lib_key.set("", &format!("{:?}", attr.guid.to_win_guid()))?;
            lib_key.set("Version", &format!("{:x}.{:x}", attr.major, attr.minor))?;
        }
        Ok(())
    }
}

unsafe fn register(root: Classes, obj: *mut c_void, path: *const u16, help: *const u16) -> HRESULT {
    if !readable(obj.cast::<usize>(), 1) || path.is_null() {
        return E_INVALIDARG;
    }
    let path = match guest_text(path) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let help = if help.is_null() {
        None
    } else {
        match guest_text(help) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    Registration::read(obj)
        .map_err(|_| E_FAIL)
        .and_then(|registration| registration.write(root, &path, help.as_deref()))
        .map_or_else(|hr| hr, |_| S_OK)
}

pub unsafe extern "win64" fn RegisterTypeLib(
    obj: *mut c_void,
    path: *const u16,
    help: *const u16,
) -> HRESULT {
    register(Classes::Default, obj, path, help)
}

pub unsafe extern "win64" fn RegisterTypeLibForUser(
    obj: *mut c_void,
    path: *const u16,
    help: *const u16,
) -> HRESULT {
    register(Classes::User, obj, path, help)
}

type Text = Option<Arc<str>>;
#[derive(Clone)]
struct Documentation {
    name: Text,
    description: Text,
    context: u32,
}

struct Library {
    attr: LibAttr,
    doc: Documentation,
    help_file: Text,
    metadata: Metadata,
    origin: Text,
    cache_key: Option<image::CacheKey>,
    ancestors: Vec<(Guid, u16, u16)>,
    imports: Vec<imports::Import>,
    dispatch_ref: u32,
    // File readers normalize method offsets to the Win64 guest. A live
    // authoring view continues exposing the SYSKIND chosen by its caller.
    method_pointer_size: u16,
    types: Vec<TypeInfo>,
    views: OnceLock<Vec<[Info; 2]>>,
    modules: Mutex<HashMap<Arc<str>, usize>>,
    // The offsets stored in type descriptions and constant values are relative
    // to these three segments. They never become pointers into the source file.
    descriptors: Vec<u8>,
    arrays: Vec<u8>,
    values: Vec<u8>,
}

#[derive(Clone)]
struct TypeInfo {
    attr: TypeAttr,
    doc: Documentation,
    href: u32,
    data: u32,
    dll: Text,
    implemented: Vec<(u32, i32)>,
    members: Vec<Member>,
}

#[derive(Clone)]
struct Member {
    id: i32,
    doc: Documentation,
    ty: u32,
    flags: u16,
    detail: Detail,
}

#[derive(Clone)]
enum Detail {
    Function {
        kind: u32,
        invoke: u32,
        convention: u32,
        vtable_offset: u16,
        optional: i16,
        params: Vec<Parameter>,
        entry: Text,
        ordinal: u16,
    },
    Variable {
        kind: u32,
        value: u32,
    },
}

#[derive(Clone)]
struct Parameter {
    name: Text,
    ty: u32,
    flags: u16,
    default: Option<u32>,
}

unsafe fn load(
    path: &str,
    register: bool,
    expected: Option<(u16, u16)>,
    out: *mut *mut c_void,
) -> HRESULT {
    let (full_path, object) = match image::acquire(path) {
        Ok(found) => found,
        Err(hr) => return hr,
    };
    if let Some((major, minor)) = expected {
        let attr = ComObj::inner(object).attr;
        if (major, minor) != (0xffff, 0xffff) && (attr.major != major || attr.minor < minor) {
            image::release(object);
            return TYPE_E_LIBNOTREGISTERED;
        }
    }
    if register {
        let hr = RegisterTypeLib(object.cast(), to_wide_z(&full_path).as_ptr(), null());
        if hr < 0 {
            image::release(object);
            return hr;
        }
    }
    out.write_unaligned(object.cast());
    S_OK
}

fn default_registration(path: &str) -> bool {
    !path.starts_with(r"\\") && path.as_bytes().get(1) != Some(&b':')
}

pub unsafe extern "win64" fn LoadTypeLib(path: *const u16, out: *mut *mut c_void) -> HRESULT {
    LoadTypeLibEx(path, 0, out)
}

pub unsafe extern "win64" fn LoadTypeLibEx(
    path: *const u16,
    kind: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if path.is_null() || !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let path = match guest_text(path) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let register = match kind {
        0 => default_registration(&path),
        1 => true,
        2 => false,
        _ => return E_INVALIDARG,
    };
    load(&path, register, None, out)
}

pub unsafe extern "win64" fn LoadRegTypeLib(
    id: *const Guid,
    major: u16,
    minor: u16,
    lcid: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out, 1) || !readable(id, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    match find_path(id.read_unaligned(), major, minor, lcid) {
        Ok(path) => load(
            &path,
            default_registration(&path),
            Some((major, minor)),
            out,
        ),
        Err(hr) => hr,
    }
}

unsafe fn unregister(
    root: Classes,
    id: *const Guid,
    major: u16,
    minor: u16,
    lcid: u32,
    syskind: u32,
) -> HRESULT {
    if !readable(id, 1) {
        return E_INVALIDARG;
    }
    let Some(id) = Guid::read(id) else {
        return E_INVALIDARG;
    };
    let Some(platform) = platform(syskind) else {
        return E_INVALIDARG;
    };
    let key = version_key(id, major, minor);
    let lang = format!(r"{key}\{lcid:x}");
    let reg_path = format!(r"{lang}\{platform}");
    let Some(path) = root.get(&reg_path, "") else {
        return E_INVALIDARG;
    };
    // Never delete a compatible higher version or a fallback locale. Confirm
    // the exact file still identifies this library before removing interfaces.
    let Ok((_, lib)) = read_library(&path) else {
        return TYPE_E_INVALIDSTATE;
    };
    if lib.attr.guid != id
        || (lib.attr.major, lib.attr.minor) != (major, minor)
        || lib.attr.lcid != lcid
        || lib.attr.syskind != syskind
    {
        return TYPE_E_INVALIDSTATE;
    }
    if !root.delete(&reg_path) {
        return TYPE_E_REGISTRYACCESS;
    }
    root.delete(&lang);
    let children = match root.open(&key).and_then(|k| k.subkeys()) {
        Ok(names) => names,
        Err(hr) => return hr,
    };
    if children
        .iter()
        .any(|s| !s.eq_ignore_ascii_case("FLAGS") && !s.eq_ignore_ascii_case("HELPDIR"))
    {
        return S_OK;
    }
    let label = format!("{:?}", id.to_win_guid());
    let version = format!("{major:x}.{minor:x}");
    for ty in &lib.types {
        if !is_automation_interface(ty.attr.kind, ty.attr.flags) {
            continue;
        }
        let interface = format!(r"Interface\{:?}", ty.attr.guid.to_win_guid());
        let link = format!(r"{interface}\TypeLib");
        if root
            .get(&link, "")
            .is_some_and(|s| s.eq_ignore_ascii_case(&label))
            && root
                .get(&link, "Version")
                .is_some_and(|s| s.eq_ignore_ascii_case(&version))
        {
            root.delete(&format!(r"{interface}\ProxyStubClsid"));
            root.delete(&format!(r"{interface}\ProxyStubClsid32"));
            root.delete(&link);
            root.delete(&interface);
        }
    }
    root.delete(&format!(r"{key}\FLAGS"));
    root.delete(&format!(r"{key}\HELPDIR"));
    if !root.delete(&key) {
        return TYPE_E_REGISTRYACCESS;
    }
    root.delete(&format!(r"TypeLib\{:?}", id.to_win_guid()));
    S_OK
}

pub unsafe extern "win64" fn UnRegisterTypeLib(
    id: *const Guid,
    major: u16,
    minor: u16,
    lcid: u32,
    syskind: u32,
) -> HRESULT {
    unregister(Classes::Default, id, major, minor, lcid, syskind)
}

pub unsafe extern "win64" fn UnRegisterTypeLibForUser(
    id: *const Guid,
    major: u16,
    minor: u16,
    lcid: u32,
    syskind: u32,
) -> HRESULT {
    unregister(Classes::User, id, major, minor, lcid, syskind)
}

const IID_TYPE_LIB: Guid = guid("00020402-0000-0000-C000-000000000046");
const IID_TYPE_INFO: Guid = guid("00020401-0000-0000-C000-000000000046");
const IID_TYPE_LIB2: Guid = guid("00020411-0000-0000-C000-000000000046");
const IID_TYPE_INFO2: Guid = guid("00020412-0000-0000-C000-000000000046");
const IID_TYPE_COMP: Guid = guid("00020403-0000-0000-C000-000000000046");
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const TYPE_E_BADMODULEKIND: HRESULT = 0x8002_88bdu32 as i32;
const TYPE_E_TYPEMISMATCH: HRESULT = 0x8002_8ca0u32 as i32;
const TYPE_E_INVDATAREAD: HRESULT = 0x8002_8018u32 as i32;
const TYPE_E_UNSUPFORMAT: HRESULT = 0x8002_8019u32 as i32;

type Lib = ComObj<Library>;

// ITypeInfo views have stable identity across lookups by name, index and GUID.
// The parent owns their storage. Every live interface reference keeps that parent
// alive, avoiding a cycle even when the caller releases ITypeLib first.
#[repr(C)]
struct Info {
    vtable: *const usize,
    refs: AtomicU32,
    parent: *mut Lib,
    index: usize,
    dual_view: bool,
}

impl Info {
    fn library(&self) -> &Library {
        unsafe { ComObj::inner(self.parent) }
    }

    fn ty(&self) -> &TypeInfo {
        &self.library().types[self.index]
    }

    fn kind(&self) -> u32 {
        let kind = self.ty().attr.kind;
        if !self.dual_view {
            kind
        } else if kind == TKIND_INTERFACE {
            TKIND_DISPATCH
        } else {
            TKIND_INTERFACE
        }
    }

    fn hierarchy(&self) -> impl Iterator<Item = &TypeInfo> {
        self.hierarchy_entries().map(imports::Entry::ty)
    }

    fn member(&self, id: i32) -> Option<(&Library, &Member)> {
        self.hierarchy_entries().find_map(|entry| {
            entry
                .ty()
                .members
                .iter()
                .find(|m| m.id == id)
                .map(|m| (entry.library, m))
        })
    }
}

impl Library {
    fn new(attr: LibAttr, doc: Documentation, types: Vec<TypeInfo>) -> Self {
        Self {
            attr,
            doc,
            types,
            help_file: None,
            metadata: Metadata::default(),
            origin: None,
            cache_key: None,
            ancestors: Vec::new(),
            imports: Vec::new(),
            dispatch_ref: u32::MAX,
            method_pointer_size: 8,
            views: OnceLock::new(),
            modules: Mutex::new(HashMap::new()),
            descriptors: Vec::new(),
            arrays: Vec::new(),
            values: Vec::new(),
        }
    }

    fn local_ref(&self, href: u32) -> Option<usize> {
        if href & 1 != 0 {
            return None;
        }
        let href = href & !3;
        let index = href as usize / INFO_SIZE;
        if self.types.get(index).is_some_and(|ty| ty.href == href) {
            return Some(index);
        }
        self.types.iter().position(|ty| ty.href == href)
    }
}

unsafe fn info_at(lib: *mut Lib, index: usize, dual_view: bool) -> *mut Info {
    let data = ComObj::inner(lib);
    let views = data.views.get_or_init(|| {
        (0..data.types.len())
            .map(|index| {
                [false, true].map(|dual_view| Info {
                    vtable: info_vtable(),
                    refs: AtomicU32::new(0),
                    parent: lib,
                    index,
                    dual_view,
                })
            })
            .collect()
    });
    let info = &views[index][dual_view as usize] as *const Info as *mut Info;
    rpc::publish(info, lib, index, dual_view);
    info
}

unsafe fn write_texts(values: &[(*mut *mut u16, Option<&str>)]) -> HRESULT {
    if values
        .iter()
        .any(|&(out, _)| !out.is_null() && !writable(out, 1))
    {
        return E_INVALIDARG;
    }
    let mut pending = Vec::new();
    for &(out, text) in values {
        if out.is_null() {
            continue;
        }
        let bstr = match text {
            None => null_mut(),
            Some(s) => match alloc_text(s) {
                Ok(b) => b,
                Err(hr) => {
                    for (_, b) in pending {
                        SysFreeString(b);
                    }
                    return hr;
                }
            },
        };
        pending.push((out, bstr));
    }
    for (out, bstr) in pending {
        out.write_unaligned(bstr);
    }
    S_OK
}

impl Documentation {
    unsafe fn write(
        &self,
        lib: &Library,
        name: *mut *mut u16,
        description: *mut *mut u16,
        context: *mut u32,
        file: *mut *mut u16,
    ) -> HRESULT {
        if !optional_output(context) {
            return E_INVALIDARG;
        }
        let hr = write_texts(&[
            (name, self.name.as_deref()),
            (description, self.description.as_deref()),
            (file, lib.help_file.as_deref()),
        ]);
        if hr >= 0 && !context.is_null() {
            context.write_unaligned(self.context);
        }
        hr
    }
}

fn matches_name(name: &Text, text: &str) -> bool {
    name.as_ref().is_some_and(|s| {
        s.eq_ignore_ascii_case(text) || (!s.is_ascii() && s.to_lowercase() == text.to_lowercase())
    })
}

impl TypeInfo {
    // Connection-point sources are outbound events, never the target of
    // an incoming member lookup or an interface argument's QueryInterface.
    fn default_interface(&self) -> Option<u32> {
        self.implemented
            .iter()
            .filter(|(_, flags)| flags & 2 == 0) // IMPLTYPEFLAG_FSOURCE
            .min_by_key(|(_, flags)| flags & 1 == 0) // prefer FDEFAULT
            .map(|(href, _)| *href)
    }

    fn find(&self, name: &str) -> Option<i32> {
        if self.doc.name.as_deref() == Some(name) {
            return Some(-1); // MEMBERID_NIL
        }
        self.members
            .iter()
            .find(|member| match member.detail {
                Detail::Variable { .. } => matches_name(&member.doc.name, name),
                Detail::Function { .. } => member.doc.name.as_deref() == Some(name),
            })
            .map(|member| member.id)
    }
}

fn library_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            lib_query as *const () as usize,
            crate::com::com_add_ref::<Library> as *const () as usize,
            image::release as *const () as usize,
            lib_count as *const () as usize,
            lib_info as *const () as usize,
            lib_kind as *const () as usize,
            lib_guid as *const () as usize,
            lib_attr as *const () as usize,
            lib_comp as *const () as usize,
            lib_doc as *const () as usize,
            lib_is_name as *const () as usize,
            lib_find_name as *const () as usize,
            lib_release_attr as *const () as usize,
            metadata::lib_custom as *const () as usize,
            metadata::lib_statistics as *const () as usize,
            metadata::lib_help as *const () as usize,
            metadata::lib_all as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn lib_query(
    this: *mut Lib,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let iid = match query_iid(iid, out) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    if iid == IID_TYPE_COMP {
        return lib_comp(this, out);
    }
    crate::com::qi_helper(this, &iid, out, &[IID_TYPE_LIB, IID_TYPE_LIB2])
}

unsafe extern "win64" fn lib_count(this: *mut Lib) -> u32 {
    ComObj::inner(this).types.len() as u32
}

unsafe extern "win64" fn lib_info(this: *mut Lib, index: u32, out: *mut *mut c_void) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    if index >= lib_count(this) {
        return TYPE_E_ELEMENTNOTFOUND;
    }
    out.write_unaligned(info_at(this, index as usize, false).cast());
    S_OK
}

unsafe extern "win64" fn lib_kind(this: *mut Lib, index: u32, out: *mut u32) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    let Some(ty) = ComObj::inner(this).types.get(index as usize) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    out.write_unaligned(ty.attr.kind);
    S_OK
}

unsafe extern "win64" fn lib_guid(
    this: *mut Lib,
    id: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out, 1) || !readable(id, 1) {
        return E_INVALIDARG;
    }
    let guid = id.read_unaligned();
    let Some(index) = ComObj::inner(this)
        .types
        .iter()
        .position(|t| t.attr.guid == guid)
    else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    lib_info(this, index as u32, out)
}

unsafe extern "win64" fn lib_attr(this: *mut Lib, out: *mut *mut LibAttr) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(Box::into_raw(Box::new(ComObj::inner(this).attr)));
    S_OK
}

unsafe extern "win64" fn lib_comp(this: *mut Lib, out: *mut *mut c_void) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    ComObj::add_ref(this);
    out.write_unaligned(ComObj::new(compiler_vtable(), Compiler::Library(this)).cast());
    S_OK
}

unsafe extern "win64" fn lib_doc(
    this: *mut Lib,
    index: i32,
    name: *mut *mut u16,
    description: *mut *mut u16,
    context: *mut u32,
    file: *mut *mut u16,
) -> HRESULT {
    let lib = ComObj::inner(this);
    let doc = if index < 0 {
        &lib.doc
    } else if let Some(ty) = lib.types.get(index as usize) {
        &ty.doc
    } else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    doc.write(lib, name, description, context, file)
}

unsafe extern "win64" fn lib_is_name(
    this: *mut Lib,
    name: *mut u16,
    _hash: u32,
    out: *mut i32,
) -> HRESULT {
    if !writable(out, 1) || name.is_null() {
        return E_INVALIDARG;
    }
    let name = match guest_text(name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let found = ComObj::inner(this).types.iter().any(|ty| {
        ty.doc.name.as_deref() == Some(&name)
            || ty.members.iter().any(|m| {
                m.doc.name.as_deref() == Some(&name)
                    || matches!(&m.detail, Detail::Function { params, .. } if params.iter().any(|p| p.name.as_deref() == Some(&name)))
            })
    });
    out.write_unaligned(found as i32);
    S_OK
}

unsafe extern "win64" fn lib_find_name(
    this: *mut Lib,
    name: *mut u16,
    _hash: u32,
    infos: *mut *mut c_void,
    ids: *mut i32,
    found: *mut u16,
) -> HRESULT {
    find_names(ComObj::inner(this), name, infos, ids, found, |index| {
        info_at(this, index, false).cast()
    })
}

// Publish each resolved owner exactly once. A mutable builder translates
// local identities before writing any interface pointer to caller memory.
unsafe fn find_names(
    lib: &Library,
    name: *const u16,
    infos: *mut *mut c_void,
    ids: *mut i32,
    found: *mut u16,
    mut publish: impl FnMut(usize) -> *mut c_void,
) -> HRESULT {
    if name.is_null() || !writable(found, 1) || !readable(found, 1) {
        return E_INVALIDARG;
    }
    let limit = found.read_unaligned() as usize;
    if !writable(infos, limit) || !writable(ids, limit) {
        return E_INVALIDARG;
    }
    let name = match guest_text(name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut n = 0;
    for (index, ty) in lib.types.iter().enumerate() {
        if n == limit {
            break;
        }
        if let Some(id) = ty.find(&name) {
            infos.add(n).write_unaligned(publish(index));
            ids.add(n).write_unaligned(id);
            n += 1;
        }
    }
    found.write_unaligned(n as u16);
    S_OK
}

unsafe extern "win64" fn lib_release_attr(_this: *mut Lib, attr: *mut LibAttr) {
    if !attr.is_null() {
        drop(Box::from_raw(attr));
    }
}

// A returned *DESC owns its nested type data, array bounds, parameter defaults
// and BSTRs until Release*Desc. The descriptor at offset zero is the only part
// of this allocation exposed to COM callers.
#[repr(C)]
struct Returned<T> {
    value: T,
    storage: DescriptorStorage,
}

#[derive(Default)]
struct DescriptorStorage {
    href_offset: u32,
    blocks: Vec<Box<[u64]>>,
    parameters: Vec<Element>,
    strings: Vec<*mut u16>,
    allocated: usize,
}

impl Drop for DescriptorStorage {
    fn drop(&mut self) {
        for b in self.strings.drain(..) {
            unsafe { SysFreeString(b) };
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct Element {
    ty: TypeDesc,
    default: usize,
    flags: u16,
}

#[repr(C)]
#[derive(Default)]
struct FuncDesc {
    id: i32,
    scodes: usize,
    params: usize,
    kind: u32,
    invoke: u32,
    convention: u32,
    count: i16,
    optional: i16,
    offset: u16,
    code_count: i16,
    result: Element,
    flags: u16,
}

#[repr(C)]
struct VarDesc {
    id: i32,
    schema: usize,
    value: usize,
    element: Element,
    flags: u16,
    kind: u32,
}

const _: () = {
    assert!(size_of::<TypeDesc>() == 16);
    assert!(size_of::<Element>() == 32);
    assert!(size_of::<FuncDesc>() == 88);
    assert!(std::mem::offset_of!(FuncDesc, result) == 48);
    assert!(std::mem::offset_of!(FuncDesc, flags) == 80);
    assert!(size_of::<VarDesc>() == 64);
    assert!(std::mem::offset_of!(VarDesc, element) == 24);
};

impl<T> Returned<T> {
    fn into_ptr(self) -> *mut T {
        Box::into_raw(Box::new(self)).cast()
    }

    unsafe fn release(value: *mut T) {
        if !value.is_null() {
            drop(Box::from_raw(value.cast::<Self>()));
        }
    }
}

impl DescriptorStorage {
    fn charge(&mut self, length: usize) -> Result<(), HRESULT> {
        self.allocated = self.allocated.checked_add(length).ok_or(E_OUTOFMEMORY)?;
        if self.allocated > 16 * 1024 * 1024 {
            return Err(E_OUTOFMEMORY);
        }
        Ok(())
    }

    fn block(&mut self, length: usize) -> Result<*mut u8, HRESULT> {
        self.charge(length)?;
        let mut data = vec![0u64; length.div_ceil(8)].into_boxed_slice();
        let ptr = data.as_mut_ptr().cast();
        self.blocks.push(data);
        Ok(ptr)
    }

    fn schema(&mut self, value: &Text) -> Result<usize, HRESULT> {
        let Some(value) = value else {
            return Ok(0);
        };
        let text = to_wide_z(value);
        let buf = self.block(size_of_val(text.as_slice()))?;
        unsafe {
            buf.cast::<u16>()
                .copy_from_nonoverlapping(text.as_ptr(), text.len());
        }
        Ok(buf as usize)
    }

    fn desc(&mut self, lib: &Library, code: u32, depth: u8) -> Result<TypeDesc, HRESULT> {
        // Inline scalar VARTYPEs use a negative code. Other codes refer to
        // eight-byte MSFT records, including recursive pointer descriptions.
        if depth > 32 {
            return Err(TYPE_E_INVDATAREAD);
        }
        if code & 0x8000_0000 != 0 {
            // CreateDispTypeInfo supplies full VARTYPEs including VT_BYREF.
            let vt = if code >> 16 == 0x8000 {
                code as u16
            } else {
                code as u16 & 0xfff
            };
            return Ok(TypeDesc { vt, value: 0 });
        }
        if code % 8 != 0 {
            return Err(TYPE_E_INVDATAREAD);
        }
        let record = slice(&lib.descriptors, code as usize, 8).ok_or(TYPE_E_INVDATAREAD)?;
        let vt = word(record, 0).ok_or(TYPE_E_INVDATAREAD)? & 0xfff;
        let payload = dword(record, 4).ok_or(TYPE_E_INVDATAREAD)?;
        let value = match vt {
            26 | 27 => {
                // VT_PTR or VT_SAFEARRAY
                let nested = self.desc(lib, payload, depth + 1)?;
                let ptr = self.block(size_of::<TypeDesc>())?;
                unsafe { ptr.cast::<TypeDesc>().write_unaligned(nested) };
                ptr as usize
            }
            28 => {
                // VT_CARRAY
                let array = lib
                    .arrays
                    .get(payload as usize..)
                    .ok_or(TYPE_E_INVDATAREAD)?;
                let dims = word(array, 4).ok_or(TYPE_E_INVDATAREAD)?;
                if dims == 0 {
                    return Err(TYPE_E_INVDATAREAD);
                }
                let bounds = slice(array, 8, dims as usize * 8).ok_or(TYPE_E_INVDATAREAD)?;
                let element =
                    self.desc(lib, dword(array, 0).ok_or(TYPE_E_INVDATAREAD)?, depth + 1)?;
                let ptr = self.block(20 + bounds.len())?;
                unsafe {
                    ptr.cast::<TypeDesc>().write_unaligned(element);
                    ptr.add(16).cast::<u16>().write_unaligned(dims);
                    ptr.add(20)
                        .copy_from_nonoverlapping(bounds.as_ptr(), bounds.len());
                }
                ptr as usize
            }
            29 => payload
                .checked_add(self.href_offset)
                .ok_or(TYPE_E_INVDATAREAD)? as usize, // VT_USERDEFINED
            _ => 0,
        };
        Ok(TypeDesc { vt, value })
    }

    fn constant(&mut self, lib: &Library, code: u32) -> Result<[u64; 3], HRESULT> {
        let (vt, bits) = if code & 0x8000_0000 != 0 {
            // Inline constants carry a five-bit tag and 26 payload bits. Do
            // not expose pointer-bearing variants assembled from file offsets.
            let vt = (code >> 26) & 31;
            let payload = code & 0x03ff_ffff;
            let scalar = matches!(vt,0..=4|10|11|16..=19|22..=25);
            if !scalar && !(matches!(vt, 9 | 13) && payload == 0) {
                return Err(TYPE_E_INVDATAREAD);
            }
            (vt as u16, payload as u64)
        } else {
            let raw = lib.values.get(code as usize..).ok_or(TYPE_E_INVDATAREAD)?;
            let vt = word(raw, 0).ok_or(TYPE_E_INVDATAREAD)?;
            let bits = match vt {
                0..=4 | 10 | 11 | 16..=19 | 22..=25 => {
                    dword(raw, 2).ok_or(TYPE_E_INVDATAREAD)? as u64
                }
                5..=7 | 20 | 21 | 64 => crate::strings::le_u64(raw, 2).ok_or(TYPE_E_INVDATAREAD)?,
                8 => {
                    let len = dword(raw, 2).ok_or(TYPE_E_INVDATAREAD)?;
                    if len == u32::MAX {
                        0
                    } else {
                        let src = slice(raw, 6, len as usize).ok_or(TYPE_E_INVDATAREAD)?;
                        self.charge(src.len() * 2)?;
                        let wide = unsafe { string::mb_to_wide(string::CP_ACP, 0, src) }
                            .map_err(|_| TYPE_E_INVDATAREAD)?;
                        let bstr = unsafe { SysAllocStringLen(wide.as_ptr(), wide.len() as u32) };
                        if bstr.is_null() {
                            return Err(E_OUTOFMEMORY);
                        }
                        self.strings.push(bstr);
                        bstr as u64
                    }
                }
                // A null interface default is representable without
                // reconstructing a process-local COM pointer from a file.
                9 | 13 if dword(raw, 2) == Some(0) => 0,
                _ => {
                    log::warn!("ITypeInfo MSFT constant uses a nonportable VARTYPE {vt:#06x}");
                    return Err(TYPE_E_UNSUPFORMAT);
                }
            };
            (vt, bits)
        };
        Ok([vt as u64, bits, 0])
    }
}

// WIDL encodes [defaultvalue(NULL)] VARIANT * as an inline VT_VARIANT
// with zero payload (e.g. IHTMLCSSStyleDeclaration::setProperty). It is
// metadata for a null pointer, not an ordinary standalone VARIANT value.
const MSFT_NULL_VARIANT_PTR: u32 = 0xb000_0000;

impl TypeDesc {
    unsafe fn is_variant_pointer(self) -> bool {
        let nested = self.value as *const TypeDesc;
        self.vt == 26 && readable(nested, 1) && nested.read_unaligned().vt == 12
    }
}

fn visible_params(params: &[Parameter], dispatch: bool) -> &[Parameter] {
    let mut params = params;
    if dispatch {
        // [retval] and [lcid] are supplied separately by IDispatch::Invoke.
        for flag in [8, 4] {
            if params.last().is_some_and(|p| p.flags & flag != 0) {
                params = &params[..params.len() - 1];
            }
        }
    }
    params
}

impl Returned<FuncDesc> {
    fn attach(mut self, data: Option<&Attached>) -> Result<Self, HRESULT> {
        if let Some(data) = data {
            self.value.result.flags = data.idl;
            if !data.scodes.is_empty() {
                let bytes = size_of_val(data.scodes.as_ref());
                let buf = self.storage.block(bytes)?;
                unsafe {
                    buf.copy_from_nonoverlapping(data.scodes.as_ptr().cast(), bytes);
                }
                self.value.scodes = buf as usize;
                self.value.code_count = data.scodes.len() as i16;
            }
        }
        Ok(self)
    }
}

impl Returned<VarDesc> {
    fn attach(mut self, data: Option<&Attached>) -> Result<Self, HRESULT> {
        if let Some(data) = data {
            self.value.schema = self.storage.schema(&data.schema)?;
            self.value.element.flags = data.idl;
        }
        Ok(self)
    }
}

impl Member {
    fn function(&self, lib: &Library, dispatch: bool) -> Result<Returned<FuncDesc>, HRESULT> {
        self.function_at(lib, dispatch, 0)
    }

    fn function_at(
        &self,
        lib: &Library,
        dispatch: bool,
        href_offset: u32,
    ) -> Result<Returned<FuncDesc>, HRESULT> {
        let Detail::Function {
            kind,
            invoke,
            convention,
            vtable_offset,
            optional,
            params,
            ..
        } = &self.detail
        else {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        };
        let mut storage = DescriptorStorage::default();
        storage.href_offset = href_offset;
        let mut result = storage.desc(lib, self.ty, 0)?;
        let project = dispatch && *kind != 4;
        if project {
            if let Some(last) = params.last().filter(|p| p.flags & 8 != 0) {
                let ty = storage.desc(lib, last.ty, 0)?;
                if ty.vt != 26 || ty.value == 0 {
                    return Err(TYPE_E_INVDATAREAD);
                }
                // desc() constructed the nested TYPEDESC inside storage.
                result = unsafe { (ty.value as *const TypeDesc).read_unaligned() };
            } else if result.vt == 25 {
                result.vt = 24; // VT_HRESULT becomes VT_VOID
            }
        }
        let params = visible_params(params, project);
        for p in params {
            let mut elem = Element {
                ty: storage.desc(lib, p.ty, 0)?,
                default: 0,
                flags: p.flags,
            };
            if let Some(code) = p.default {
                let value =
                    if code == MSFT_NULL_VARIANT_PTR && unsafe { elem.ty.is_variant_pointer() } {
                        [12, 0, 0]
                    } else {
                        storage.constant(lib, code)?
                    };
                let ptr = storage.block(32)?;
                unsafe {
                    ptr.cast::<u32>().write_unaligned(32);
                    ptr.add(8).cast::<[u64; 3]>().write_unaligned(value);
                }
                elem.default = ptr as usize;
            } else if p.flags & 0x20 != 0 {
                return Err(TYPE_E_INVDATAREAD);
            }
            storage.parameters.push(elem);
        }
        let value = FuncDesc {
            id: self.id,
            params: if params.is_empty() {
                0
            } else {
                storage.parameters.as_mut_ptr() as usize
            },
            kind: if dispatch { 4 } else { *kind },
            invoke: *invoke,
            convention: *convention,
            count: params.len() as i16,
            optional: *optional,
            offset: *vtable_offset & !3,
            result: Element {
                ty: result,
                ..Element::default()
            },
            flags: self.flags,
            ..FuncDesc::default()
        };
        Ok(Returned { value, storage })
    }

    fn variable(&self, lib: &Library) -> Result<Returned<VarDesc>, HRESULT> {
        let Detail::Variable { kind, value } = self.detail else {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        };
        let mut storage = DescriptorStorage::default();
        let element = Element {
            ty: storage.desc(lib, self.ty, 0)?,
            ..Element::default()
        };
        let value = if kind == 2 {
            // VAR_CONST
            let constant = storage.constant(lib, value)?;
            let ptr = storage.block(24)?;
            unsafe { ptr.cast::<[u64; 3]>().write_unaligned(constant) };
            ptr as usize
        } else {
            value as usize
        };
        Ok(Returned {
            value: VarDesc {
                id: self.id,
                schema: 0,
                value,
                element,
                flags: self.flags,
                kind,
            },
            storage,
        })
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        for (_, handle) in self
            .modules
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
        {
            unsafe { module::FreeLibrary(handle as HANDLE) };
        }
    }
}

impl Library {
    // Called only by AddressOfMember. Never hold the lock over LoadLibrary,
    // FreeLibrary, or guest code that could call back into this object.
    unsafe fn module(&self, dll: &Arc<str>) -> HANDLE {
        if let Some(&handle) = self
            .modules
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(dll)
        {
            return handle as HANDLE;
        }
        let loaded = module::LoadLibraryW(to_wide_z(dll).as_ptr());
        if loaded.is_null() {
            return null_mut();
        }
        let mut lock = self.modules.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&old) = lock.get(dll) {
            drop(lock);
            module::FreeLibrary(loaded);
            return old as HANDLE;
        }
        lock.insert(dll.clone(), loaded as usize);
        loaded
    }
}

fn info_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 37]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            info_query as *const () as usize,
            info_addref as *const () as usize,
            info_release as *const () as usize,
            info_attr as *const () as usize,
            info_comp as *const () as usize,
            info_func as *const () as usize,
            info_var as *const () as usize,
            info_names as *const () as usize,
            info_ref as *const () as usize,
            info_flags as *const () as usize,
            info_ids as *const () as usize,
            info_invoke as *const () as usize,
            info_doc as *const () as usize,
            info_entry as *const () as usize,
            info_ref_info as *const () as usize,
            info_address as *const () as usize,
            info_create as *const () as usize,
            info_mops as *const () as usize,
            info_parent as *const () as usize,
            info_release_attr as *const () as usize,
            info_release_func as *const () as usize,
            info_release_var as *const () as usize,
            metadata::info_kind as *const () as usize,
            metadata::info_type_flags as *const () as usize,
            metadata::info_func_index as *const () as usize,
            metadata::info_var_index as *const () as usize,
            metadata::info_custom as *const () as usize,
            metadata::info_func_custom as *const () as usize,
            metadata::info_param_custom as *const () as usize,
            metadata::info_var_custom as *const () as usize,
            metadata::info_impl_custom as *const () as usize,
            metadata::info_help as *const () as usize,
            metadata::info_all as *const () as usize,
            metadata::info_all_func as *const () as usize,
            metadata::info_all_param as *const () as usize,
            metadata::info_all_var as *const () as usize,
            metadata::info_all_impl as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn info_query(
    this: *mut Info,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    match query_iid(iid, out) {
        Ok(crate::com::IID_IUnknown | IID_TYPE_INFO | IID_TYPE_INFO2) => {
            info_addref(this);
            out.write_unaligned(this.cast());
            S_OK
        }
        Ok(IID_TYPE_COMP) => info_comp(this, out),
        Ok(_) => crate::types::E_NOINTERFACE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn info_addref(this: *mut Info) -> u32 {
    ComObj::add_ref((*this).parent);
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn info_release(this: *mut Info) -> u32 {
    let remaining = rpc::remove_reference(this);
    image::release((*this).parent);
    remaining
}

impl Info {
    fn dispatch_count(&self) -> u16 {
        let pointer_size = if self.library().attr.syskind == SYS_WIN64 {
            8
        } else {
            4
        };
        (self.ty().attr.vtable_size / pointer_size).max(self.ty().attr.funcs)
    }

    fn func_position(&self, index: u32) -> Option<(imports::Entry<'_>, usize)> {
        if self.kind() != TKIND_DISPATCH {
            return (index < self.ty().attr.funcs as u32)
                .then_some((self.entry_for_type(), index as usize));
        }
        // Dispatch views enumerate inherited slots first. When a referenced
        // base library is missing, don't relabel local members as base slots.
        let mut end = self.dispatch_count() as u32;
        if index >= end {
            return None;
        }
        for entry in self.hierarchy_entries() {
            end = end.checked_sub(entry.ty().attr.funcs as u32)?;
            if index >= end {
                return Some((entry, (index - end) as usize));
            }
        }
        None
    }

    // Dispatch type descriptions count their inheritance level upward
    // from the root interface in the high byte of a user-defined HREFTYPE.
    fn href_offset(&self, entry: imports::Entry<'_>) -> u32 {
        if self.kind() != TKIND_DISPATCH
            || (self.parent == entry.object && self.index == entry.index)
        {
            return 0;
        }
        let depth = self
            .hierarchy_entries()
            .skip_while(|current| current.object != entry.object || current.index != entry.index)
            .count();
        (depth as u32) << 24
    }
}

unsafe extern "win64" fn info_attr(this: *mut Info, out: *mut *mut TypeAttr) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    let info = &*this;
    let mut value = info.ty().attr;
    let mut storage = DescriptorStorage::default();
    value.kind = info.kind();
    if let Some(data) = info
        .library()
        .metadata
        .attached
        .get(&metadata::Subject::Type(info.index))
    {
        value.schema = match storage.schema(&data.schema) {
            Ok(ptr) => ptr,
            Err(hr) => return hr,
        };
    }
    if value.kind == TKIND_ALIAS {
        value.alias = match storage.desc(info.library(), info.ty().data, 0) {
            Ok(desc) => desc,
            Err(hr) => return hr,
        };
        if info.library().attr.syskind != SYS_WIN64 && info.library().method_pointer_size == 8 {
            match info
                .entry_for_type()
                .alias_layout(&mut storage, value.alias, 0)
            {
                Ok(Some((size, alignment))) => {
                    value.instance_size = size;
                    value.alignment = alignment;
                }
                Ok(None) => (),
                Err(hr) => return hr,
            }
        }
    } else if value.kind == TKIND_DISPATCH {
        value.funcs = info.dispatch_count();
        value.vtable_size = 7 * 8;
        value.flags &= !TYPEFLAG_FOLEAUTOMATION;
    }
    out.write_unaligned(Returned { value, storage }.into_ptr());
    S_OK
}

unsafe extern "win64" fn info_comp(this: *mut Info, out: *mut *mut c_void) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    info_addref(this);
    out.write_unaligned(ComObj::new(compiler_vtable(), Compiler::Info(this)).cast());
    S_OK
}

unsafe extern "win64" fn info_func(
    this: *mut Info,
    index: u32,
    out: *mut *mut FuncDesc,
) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    let info = &*this;
    let Some((entry, index)) = info.func_position(index) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    let member = &entry.ty().members[index];
    match member
        .function_at(
            entry.library,
            info.kind() == TKIND_DISPATCH,
            info.href_offset(entry),
        )
        .and_then(|desc| {
            desc.attach(
                entry
                    .library
                    .metadata
                    .attached
                    .get(&metadata::Subject::Function(entry.index, index)),
            )
        }) {
        Ok(desc) => {
            out.write_unaligned(desc.into_ptr());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn info_var(this: *mut Info, index: u32, out: *mut *mut VarDesc) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    let info = &*this;
    let Some(member) = info
        .ty()
        .members
        .get(info.ty().attr.funcs as usize + index as usize)
    else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    match member.variable(info.library()).and_then(|desc| {
        desc.attach(
            info.library()
                .metadata
                .attached
                .get(&metadata::Subject::Variable(info.index, index as usize)),
        )
    }) {
        Ok(desc) => {
            out.write_unaligned(desc.into_ptr());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn info_names(
    this: *mut Info,
    id: i32,
    names: *mut *mut u16,
    limit: u32,
    count: *mut u32,
) -> HRESULT {
    if !writable(names, limit as usize) || !writable(count, 1) {
        return E_INVALIDARG;
    }
    count.write_unaligned(0);
    let info = &*this;
    let Some((_, member)) = info.member(id) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    if limit == 0 || member.doc.name.is_none() {
        return S_OK;
    }
    let mut outputs = vec![(names, member.doc.name.as_deref())];
    if let Detail::Function { params, kind, .. } = &member.detail {
        let dispatch = info.kind() == TKIND_DISPATCH && *kind != 4;
        for param in visible_params(params, dispatch) {
            if outputs.len() == limit as usize || param.name.is_none() {
                break;
            }
            outputs.push((names.add(outputs.len()), param.name.as_deref()));
        }
    }
    let hr = write_texts(&outputs);
    if hr >= 0 {
        count.write_unaligned(outputs.len() as u32);
    }
    hr
}

unsafe extern "win64" fn info_ref(this: *mut Info, index: u32, out: *mut u32) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    let info = &*this;
    let ty = info.ty();
    let href = if index == u32::MAX && ty.attr.flags & TYPEFLAG_FDUAL != 0 {
        (-2i32) as u32
    } else if index == 0 && info.kind() == TKIND_DISPATCH {
        info.library().dispatch_ref
    } else if let Some(&(href, _)) = ty.implemented.get(index as usize) {
        href | if info.kind() == TKIND_INTERFACE { 2 } else { 0 }
    } else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    out.write_unaligned(href);
    S_OK
}

unsafe extern "win64" fn info_flags(this: *mut Info, index: u32, out: *mut i32) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    let info = &*this;
    let flags = if index == 0 && info.kind() == TKIND_DISPATCH {
        0
    } else if let Some(&(_, flags)) = info.ty().implemented.get(index as usize) {
        flags
    } else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    out.write_unaligned(flags);
    S_OK
}

unsafe extern "win64" fn info_ids(
    this: *mut Info,
    names: *const *const u16,
    count: u32,
    ids: *mut i32,
) -> HRESULT {
    if count == 0 || !readable(names, count as usize) || !writable(ids, count as usize) {
        return E_INVALIDARG;
    }
    let first = match guest_text(names.read_unaligned()) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let member = (&*this).hierarchy().find_map(|ty| {
        ty.members
            .iter()
            .find(|m| matches_name(&m.doc.name, &first))
    });
    let mut hr = S_OK;
    for i in 0..count as usize {
        let id = if let Some(member) = member {
            if i == 0 {
                Some(member.id)
            } else if let Detail::Function { params, .. } = &member.detail {
                let name = names.add(i).read_unaligned();
                guest_text(name).ok().and_then(|s| {
                    params
                        .iter()
                        .position(|p| matches_name(&p.name, &s))
                        .map(|j| j as i32)
                })
            } else {
                None
            }
        } else {
            None
        };
        if id.is_none() {
            hr = DISP_E_UNKNOWNNAME;
        }
        ids.add(i).write_unaligned(id.unwrap_or(-1));
    }
    hr
}

unsafe extern "win64" fn info_invoke(
    this: *mut Info,
    instance: *mut c_void,
    id: i32,
    flags: u16,
    params: *mut u8,
    result: *mut u8,
    exception: *mut u8,
    arg_error: *mut u32,
) -> HRESULT {
    const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;
    const DISP_E_BADPARAMCOUNT: HRESULT = 0x8002_000eu32 as i32;
    let info = &*this;
    if info.ty().attr.flags & 0x200 != 0 {
        return DISP_E_MEMBERNOTFOUND;
    }
    if params.is_null()
        || crate::kernel32::memory::inaccessible(params as usize, 24, false).is_some()
    {
        return E_INVALIDARG;
    }
    let count = params.add(16).cast::<u32>().read_unaligned();
    if params.add(20).cast::<u32>().read_unaligned() > count {
        return E_INVALIDARG;
    }
    for entry in info.hierarchy_entries() {
        let ty = entry.ty();
        if ty.attr.flags & 0x200 != 0 {
            return DISP_E_MEMBERNOTFOUND;
        }
        let mut bad_put = false;
        for member in ty.members.iter().filter(|m| m.id == id) {
            let Detail::Function {
                kind,
                invoke,
                params: formal,
                ..
            } = &member.detail
            else {
                if ty.attr.kind == TKIND_DISPATCH
                    && matches!(member.detail, Detail::Variable { kind: 3, .. })
                {
                    if !invoke::allowed_property(flags, member.flags) {
                        return DISP_E_MEMBERNOTFOUND;
                    }
                    return invoke::delegate(
                        instance, id, flags, params, result, exception, arg_error,
                    );
                }
                return record::invoke_variable(
                    entry, member, instance, flags, params, result, arg_error,
                );
            };
            if member.flags & 1 != 0 && member.id >= 0 {
                continue;
            }
            if (*invoke & flags as u32) == 0 {
                if flags & 4 != 0 && invoke & 2 != 0 {
                    let n = formal.iter().filter(|p| p.flags & 8 == 0).count() as u32;
                    bad_put |= n == 0 || count == n + 1;
                }
                continue;
            }
            if *kind == 4 {
                return invoke::delegate(instance, id, flags, params, result, exception, arg_error);
            }
            // Invoke needs the original virtual signature, including the
            // HRESULT, [lcid] and [retval] hidden by GetFuncDesc on a dispinterface.
            let mut desc = match member.function(entry.library, false) {
                Ok(desc) => desc,
                Err(hr) => return hr,
            };
            let iids = if matches!(kind, 0 | 1) {
                match invoke::resolve_signature(entry, &mut desc) {
                    Ok(iids) => iids,
                    Err(hr) => return hr,
                }
            } else {
                Vec::new()
            };
            // ICreateTypeLib2 can describe a 32-bit target while the
            // instance and its method table still use the Win64 guest ABI.
            if entry.library.method_pointer_size == 4 {
                let Some(offset) = desc.value.offset.checked_mul(2) else {
                    return TYPE_E_INVDATAREAD;
                };
                desc.value.offset = offset;
            }
            return super::typeinfo::invoke_typed(
                (&raw const desc.value).cast(),
                instance,
                flags,
                params,
                result,
                exception,
                arg_error,
                ty.attr.lcid,
                &iids,
            );
        }
        if bad_put {
            return DISP_E_BADPARAMCOUNT;
        }
    }
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn info_doc(
    this: *mut Info,
    id: i32,
    name: *mut *mut u16,
    description: *mut *mut u16,
    context: *mut u32,
    file: *mut *mut u16,
) -> HRESULT {
    let info = &*this;
    let (lib, doc) = if id == -1 {
        (info.library(), &info.ty().doc)
    } else if let Some((lib, member)) = info.member(id) {
        (lib, &member.doc)
    } else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    doc.write(lib, name, description, context, file)
}

impl Info {
    fn entry(
        &self,
        id: i32,
        flags: u32,
    ) -> Result<(Option<&Arc<str>>, Option<&str>, u16), HRESULT> {
        if self.kind() != TKIND_MODULE {
            return Err(TYPE_E_BADMODULEKIND);
        }
        for member in &self.ty().members {
            if let Detail::Function {
                invoke,
                entry,
                ordinal,
                ..
            } = &member.detail
            {
                if member.id == id && invoke & flags != 0 {
                    return Ok((self.ty().dll.as_ref(), entry.as_deref(), *ordinal));
                }
            }
        }
        Err(TYPE_E_ELEMENTNOTFOUND)
    }
}

unsafe extern "win64" fn info_entry(
    this: *mut Info,
    id: i32,
    flags: u32,
    dll: *mut *mut u16,
    name: *mut *mut u16,
    ordinal: *mut u16,
) -> HRESULT {
    if !optional_output(dll) || !optional_output(name) || !optional_output(ordinal) {
        return E_INVALIDARG;
    }
    crate::strings::write_null_out(dll);
    crate::strings::write_null_out(name);
    if !ordinal.is_null() {
        ordinal.write_unaligned(0);
    }
    match (&*this).entry(id, flags) {
        Ok((module, entry, ord)) => {
            let hr = write_texts(&[(dll, module.map(Arc::as_ref)), (name, entry)]);
            if hr >= 0 && !ordinal.is_null() {
                ordinal.write_unaligned(ord);
            }
            hr
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn info_ref_info(
    this: *mut Info,
    href: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    let info = &*this;
    if href == (-2i32) as u32
        && info.ty().attr.flags & TYPEFLAG_FDUAL != 0
        && matches!(info.kind(), TKIND_INTERFACE | TKIND_DISPATCH)
    {
        out.write_unaligned(info_at(info.parent, info.index, !info.dual_view).cast());
        return S_OK;
    }
    out.write_unaligned(null_mut());
    let (entry, href) = if href >> 24 != 0 && info.kind() == TKIND_DISPATCH {
        let levels: Vec<_> = info.hierarchy_entries().collect();
        let Some(entry) = levels.into_iter().rev().nth((href >> 24) as usize - 1) else {
            return TYPE_E_ELEMENTNOTFOUND;
        };
        (entry, href & 0xff_ffff)
    } else {
        (info.entry_for_type(), href)
    };
    match entry.resolve(href) {
        Err(hr) => hr,
        Ok(target) => {
            let attr = target.ty().attr;
            let dual = href & 2 != 0
                && attr.flags & TYPEFLAG_FDUAL != 0
                && matches!(attr.kind, TKIND_DISPATCH | TKIND_INTERFACE);
            out.write_unaligned(info_at(target.object, target.index, dual).cast());
            S_OK
        }
    }
}

unsafe extern "win64" fn info_address(
    this: *mut Info,
    id: i32,
    flags: u32,
    out: *mut *const c_void,
) -> HRESULT {
    const TYPE_E_DLLFUNCTIONNOTFOUND: HRESULT = 0x8002_802fu32 as i32;
    const STG_E_FILENOTFOUND: HRESULT = 0x8003_0002u32 as i32;
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null());
    let info = &*this;
    let (module, entry, ordinal) = match info.entry(id, flags) {
        Ok(found) => found,
        Err(hr) => return hr,
    };
    let Some(dll) = module else {
        return STG_E_FILENOTFOUND;
    };
    let handle = info.library().module(dll);
    if handle.is_null() {
        return STG_E_FILENOTFOUND;
    }
    let address = if let Some(entry) = entry {
        // GetProcAddress consumes the narrow export spelling in the active
        // Windows code page. The metadata itself is held as Unicode.
        let wide: Vec<_> = entry.encode_utf16().collect();
        let Ok((bytes, _)) =
            crate::kernel32::string::wide_to_mb(crate::kernel32::string::CP_ACP, 0, &wide, None)
        else {
            return TYPE_E_DLLFUNCTIONNOTFOUND;
        };
        let Ok(name) = std::ffi::CString::new(bytes) else {
            return TYPE_E_DLLFUNCTIONNOTFOUND;
        };
        module::GetProcAddress(handle, name.as_ptr().cast())
    } else {
        module::GetProcAddress(handle, ordinal as usize as *const u8)
    };
    if address.is_null() {
        return TYPE_E_DLLFUNCTIONNOTFOUND;
    }
    out.write_unaligned(address);
    S_OK
}

unsafe extern "win64" fn info_create(
    this: *mut Info,
    outer: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out, 1) || !readable(iid, 1) {
        return E_INVALIDARG;
    }
    let iid = iid.read_unaligned();
    out.write_unaligned(null_mut());
    if !outer.is_null() {
        return 0x8004_0110u32 as i32; // CLASS_E_NOAGGREGATION
    }
    let info = &*this;
    if info.kind() != TKIND_COCLASS {
        return E_INVALIDARG;
    }
    let clsid = info.ty().attr.guid;
    if info.ty().attr.flags & TYPEFLAG_FAPPOBJECT != 0 {
        // Wine first queries the running application object for this IID.
        // Hold the ROT reference only across QueryInterface. A missing
        // object or an unsupported IID falls back to normal activation.
        let mut active = null_mut();
        if super::GetActiveObject(&clsid, null_mut(), &mut active) == S_OK {
            if let Ok(active) = metadata_ptr(active, false) {
                let mut result: *mut c_void = null_mut();
                let hr = call_metadata(
                    active.as_ptr(),
                    0,
                    &[&raw const iid as u64, &raw mut result as u64],
                );
                if matches!(hr, Ok(status) if status as HRESULT == S_OK) && !result.is_null() {
                    out.write_unaligned(result);
                    return S_OK;
                }
            }
        }
    }
    crate::misc::ole32::CoCreateInstance(
        (&raw const clsid).cast(),
        null_mut(),
        5,
        (&raw const iid).cast(),
        out,
    )
}

unsafe extern "win64" fn info_mops(this: *mut Info, id: i32, out: *mut *mut u16) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    for entry in (*this).hierarchy_entries() {
        let ty = entry.ty();
        let Some(index) = ty
            .members
            .iter()
            .take(ty.attr.funcs as usize)
            .position(|m| m.id == id)
        else {
            continue;
        };
        let subject = metadata::Subject::Function(entry.index, index);
        let Some(mops) = entry
            .library
            .metadata
            .attached
            .get(&subject)
            .and_then(|data| data.mops.as_deref())
        else {
            // GetMops returns a null BSTR for a method without an attached
            // marshalling string, including methods loaded from disk.
            return S_OK;
        };
        let copy = super::SysAllocStringByteLen(mops.as_ptr(), mops.len() as u32);
        if copy.is_null() {
            return E_OUTOFMEMORY;
        }
        out.write_unaligned(copy);
        return S_OK;
    }
    TYPE_E_ELEMENTNOTFOUND
}

unsafe extern "win64" fn info_parent(
    this: *mut Info,
    out: *mut *mut c_void,
    index: *mut u32,
) -> HRESULT {
    if !optional_output(out) || !optional_output(index) {
        return E_INVALIDARG;
    }
    if !index.is_null() {
        index.write_unaligned((*this).index as u32);
    }
    if !out.is_null() {
        ComObj::add_ref((*this).parent);
        out.write_unaligned((*this).parent.cast());
    }
    S_OK
}

unsafe extern "win64" fn info_release_attr(_this: *mut Info, attr: *mut TypeAttr) {
    Returned::release(attr);
}

unsafe extern "win64" fn info_release_func(_this: *mut Info, desc: *mut FuncDesc) {
    Returned::release(desc);
}

unsafe extern "win64" fn info_release_var(_this: *mut Info, desc: *mut VarDesc) {
    Returned::release(desc);
}

enum Compiler {
    Library(*mut Lib),
    Info(*mut Info),
    Live(create::LiveCompiler),
}

impl Drop for Compiler {
    fn drop(&mut self) {
        unsafe {
            match *self {
                Self::Library(lib) => image::release(lib),
                Self::Info(info) => info_release(info),
                Self::Live(_) => return, // LiveCompiler drops its view.
            };
        }
    }
}

fn compiler_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            compiler_query as *const () as usize,
            crate::com::com_add_ref::<Compiler> as *const () as usize,
            crate::com::com_release::<Compiler> as *const () as usize,
            compiler_bind as *const () as usize,
            compiler_bind_type as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn compiler_query(
    this: *mut ComObj<Compiler>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let iid = match query_iid(iid, out) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    if iid == IID_TYPE_COMP {
        return crate::com::qi_helper(this, &iid, out, &[IID_TYPE_COMP]);
    }
    match *ComObj::inner(this) {
        Compiler::Library(lib) => lib_query(lib, &iid, out),
        Compiler::Info(info) => info_query(info, &iid, out),
        Compiler::Live(ref live) => live.query(&iid, out),
    }
}

unsafe extern "win64" fn compiler_bind_type(
    this: *mut ComObj<Compiler>,
    name: *const u16,
    _hash: u32,
    out: *mut *mut c_void,
    compiler: *mut *mut c_void,
) -> HRESULT {
    // A type-scoped compiler has no nested types. Its BindType does
    // not require a name, but both result slots are mandatory.
    let library_scope = match ComObj::inner(this) {
        Compiler::Library(_) => true,
        Compiler::Info(_) => false,
        Compiler::Live(live) => live.library_scope(),
    };
    if !writable(out, 1) || !writable(compiler, 1) {
        return if library_scope {
            E_INVALIDARG
        } else {
            E_POINTER
        };
    }
    if library_scope && name.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    compiler.write_unaligned(null_mut());
    if !library_scope {
        return S_OK;
    }
    let name = match guest_text(name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if let Compiler::Live(live) = ComObj::inner(this) {
        return live.bind_type(&name, out, compiler);
    }
    if let Compiler::Library(lib) = *ComObj::inner(this) {
        if let Some(idx) = ComObj::inner(lib)
            .types
            .iter()
            .position(|t| matches_name(&t.doc.name, &name))
        {
            let info = info_at(lib, idx, false);
            out.write_unaligned(info.cast());
            return info_comp(info, compiler);
        }
    }
    S_OK
}

impl Info {
    fn binding(
        &self,
        name: &str,
        flags: u16,
    ) -> Result<Option<(imports::Entry<'_>, usize, bool)>, HRESULT> {
        let mut dispatch = self.kind() == TKIND_DISPATCH;
        for (depth, entry) in self.hierarchy_entries().enumerate() {
            let ty = entry.ty();
            if depth != 0 && ty.attr.kind == TKIND_DISPATCH {
                dispatch = true;
            }
            let mut mismatch = false;
            for (index, member) in ty.members.iter().enumerate() {
                if !matches_name(&member.doc.name, name) {
                    continue;
                }
                if let Detail::Function { invoke, .. } = member.detail {
                    if flags != 0 && invoke & flags as u32 == 0 {
                        mismatch = true;
                        continue;
                    }
                }
                return Ok(Some((entry, index, dispatch)));
            }
            // A local accessor with the wrong INVOKEKIND shadows any
            // same-named inherited function.
            if mismatch {
                return Err(TYPE_E_TYPEMISMATCH);
            }
        }
        Ok(None)
    }
}

// Binding a global member of an application object returns a VAR_STATIC
// for the object itself. VT_PTR -> VT_USERDEFINED resolves in the coclass's
// own library and has the same release contract as a normal VARDESC.
fn implicit_app_object(href: u32) -> Result<Returned<VarDesc>, HRESULT> {
    let mut storage = DescriptorStorage::default();
    let inner = storage.block(size_of::<TypeDesc>())?.cast::<TypeDesc>();
    unsafe {
        inner.write_unaligned(TypeDesc {
            vt: 29,
            value: href as usize,
        });
    }
    Ok(Returned {
        value: VarDesc {
            id: -2,
            schema: 0,
            value: 0,
            element: Element {
                ty: TypeDesc {
                    vt: 26,
                    value: inner as usize,
                },
                ..Element::default()
            },
            flags: 0,
            kind: 1,
        },
        storage,
    })
}

unsafe fn bind_member(
    info: *mut Info,
    name: &str,
    flags: u16,
    implicit: bool,
    out: *mut *mut c_void,
    kind: *mut u32,
    binding: *mut *mut c_void,
) -> HRESULT {
    let instance = &*info;
    let (entry, index, dispatch) = match instance.binding(name, flags) {
        Ok(Some(found)) => found,
        Ok(None) => return S_OK,
        Err(hr) => return hr,
    };
    let ty = entry.ty();
    let member = &ty.members[index];
    let lib = entry.library;
    let attached = &lib.metadata.attached;
    // The returned type info owns the descriptor. Inherited HREFTYPEs
    // therefore refer directly to their declaring interface's library.
    let descriptor = if implicit {
        implicit_app_object(instance.ty().href).map(|d| (4, d.into_ptr().cast::<c_void>()))
    } else {
        match member.detail {
            Detail::Function { .. } => member
                .function(lib, dispatch)
                .and_then(|desc| {
                    desc.attach(attached.get(&metadata::Subject::Function(entry.index, index)))
                })
                .map(|d| (1, d.into_ptr().cast::<c_void>())),
            Detail::Variable { .. } => member
                .variable(lib)
                .and_then(|desc| {
                    desc.attach(attached.get(&metadata::Subject::Variable(
                        entry.index,
                        index - ty.attr.funcs as usize,
                    )))
                })
                .map(|d| (2, d.into_ptr().cast::<c_void>())),
        }
    };
    let (descriptor, ptr) = match descriptor {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let owner = if implicit || (entry.object == instance.parent && entry.index == instance.index) {
        info_addref(info);
        info
    } else {
        info_at(entry.object, entry.index, false)
    };
    out.write_unaligned(owner.cast());
    kind.write_unaligned(descriptor);
    binding.write_unaligned(ptr);
    S_OK
}

unsafe extern "win64" fn compiler_bind(
    this: *mut ComObj<Compiler>,
    name: *const u16,
    _hash: u32,
    flags: u16,
    out: *mut *mut c_void,
    kind: *mut u32,
    binding: *mut *mut c_void,
) -> HRESULT {
    if name.is_null() || !writable(out, 1) || !writable(kind, 1) || !writable(binding, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    kind.write_unaligned(0);
    binding.write_unaligned(null_mut());
    let name = match guest_text(name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    match *ComObj::inner(this) {
        Compiler::Info(info) => bind_member(info, &name, flags, false, out, kind, binding),
        Compiler::Library(lib) => bind_library(lib, &name, flags, out, kind, binding, None),
        Compiler::Live(ref live) => live.bind(&name, flags, out, kind, binding),
    }
}

unsafe fn bind_library(
    lib: *mut Lib,
    name: &str,
    flags: u16,
    out: *mut *mut c_void,
    kind: *mut u32,
    binding: *mut *mut c_void,
    live: Option<&create::LiveCompiler>,
) -> HRESULT {
    let mut mismatch = false;
    for (i, ty) in ComObj::inner(lib).types.iter().enumerate() {
        let implicit = ty.attr.kind == TKIND_COCLASS && ty.attr.flags & TYPEFLAG_FAPPOBJECT != 0;
        if !implicit && !matches!(ty.attr.kind, 0 | 2) {
            // Only enums, modules and application objects have globals.
            continue;
        }
        if !implicit && ty.doc.name.as_deref() == Some(name) {
            if let Some(compiler) = live.and_then(|view| view.nested(ty.href)) {
                kind.write_unaligned(3);
                binding.write_unaligned(compiler);
                return S_OK;
            }
            let info = info_at(lib, i, false);
            let hr = info_comp(info, binding);
            info_release(info);
            if hr >= 0 {
                kind.write_unaligned(3); // DESCKIND_TYPECOMP
            }
            return hr;
        }
        let info = info_at(lib, i, false);
        let hr = bind_member(info, name, flags, implicit, out, kind, binding);
        info_release(info);
        if hr == TYPE_E_TYPEMISMATCH {
            mismatch = true;
        } else if hr < 0 || kind.read_unaligned() != 0 {
            return hr;
        }
    }
    if mismatch {
        TYPE_E_TYPEMISMATCH
    } else {
        S_OK
    }
}

#[cfg(test)]
mod tests;
