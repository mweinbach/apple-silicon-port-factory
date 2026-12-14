//! Shell folder binding, PIDL metadata and selection transfer. Adapted from
//! Wine 12.0-rc2 dlls/shell32/{pidl.c,pidl.h,shellole.c,shellord.c,
//! shfldr_desktop.c,shfldr_fs.c,shfldr_mycomp.c,shlfolder.c,enumidlist.c,
//! shell32.rc} and include/{shlobj.h,shobjidl.idl,shtypes.idl,propkey.h}.
//! Copyright 1997 Marcus Meissner, 1998–2002 Juergen Schmied and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod menu;
mod view;
pub use menu::{CDefFolderMenu_Create2, SHCreateDefaultContextMenu};
pub(super) use view::view_for_folder;
pub use view::{SHCreateShellFolderView, SHCreateShellFolderViewEx, SHShellFolderView_Message};

use super::{
    alloc_cotask_bytes, alloc_cotask_wide, append_pidl_drive_item, append_pidl_fs_item,
    append_pidl_guid_item,
    dataobject::{with_cida, IID_DATA_OBJECT},
    decode_pidl_bytes_to_path, decode_pidl_item_fs_name, hresult_from_win32,
    items::return_interface,
    parse_display_name_internal, read_pidl_bytes, shell_item_leaf_name, ILCombine, ILFindChild,
    SHCreateDataObject, CLASS_E_NOAGGREGATION, CLSID_MY_COMPUTER_BYTES, IID_PERSIST_FOLDER2,
    MAX_SELECTION_BYTES, MAX_SELECTION_ITEMS, PIDL_BEEF0004, PT_DRIVE1, PT_FOLDER, PT_GUID,
    PT_VALUE,
};
use crate::com::{
    com_add_ref, com_call_qi_bytes, com_call_slot_raw, com_release, guid, qi_from_table, qi_helper,
    read_guid_from_bytes, register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IPersist,
};
use crate::kernel32::{
    file::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN},
    memory::inaccessible,
    string::{mb_to_wide, wide_to_mb},
    time::{DosDateTimeToFileTime, FileTimeToDosDateTime},
};
use crate::misc::ole32::{CLSIDFromString, CoCreateInstance};
use crate::strings::{read_wide_units_z, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

const IID_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
const IID_FOLDER2: Guid = guid("93f2f68c-1d1b-11d3-a30e-00c04f79abd1");
const IID_PERSIST_FOLDER: Guid = guid("000214ea-0000-0000-c000-000000000046");
const IID_PERSIST_FOLDER3: Guid = guid("cef04fdf-fe72-11d2-87a5-00c04f6837cf");
const IID_ITEM_LIMITS: Guid = guid("1df0d7f1-b267-4d28-8b10-12e23202a5c4");
const IID_ENUM_IDLIST: Guid = guid("000214f2-0000-0000-c000-000000000046");
const CLSID_DESKTOP: Guid = guid("00021400-0000-0000-c000-000000000046");
const CLSID_COMPUTER: Guid = Guid::from_bytes(CLSID_MY_COMPUTER_BYTES);
const CLSID_FS_FOLDER: Guid = guid("f3364ba0-65b9-11ce-a9ba-00aa004ae837");
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const CLSCTX_INPROC_SERVER: u32 = 1;
const MAX_PIDL_BODY: usize = 0x10_0000;

// Shell32 #84 probes the object's vtable span and IUnknown::Release.
// The size is a byte count, including any methods beyond IUnknown.
// Public prototype and field order: ReactOS undocshell.h, SHIsBadInterfacePtr.
pub unsafe extern "win64" fn SHIsBadInterfacePtr(object: *const c_void, bytes: usize) -> BOOL {
    use super::wine_paths::readable;
    let ptr = object.cast::<*const u8>();
    if !readable(ptr, 1) {
        return TRUE;
    }
    let table = ptr.read_unaligned();
    if !readable(table, bytes.max(3 * std::mem::size_of::<usize>())) {
        return TRUE;
    }
    let release = table.cast::<*const c_void>().add(2).read_unaligned();
    crate::kernel32::memory::IsBadCodePtr(release)
}

pub unsafe extern "win64" fn SHCoCreateInstance(
    class_name: LPCWSTR,
    clsid: *const u8,
    outer: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut parsed = [0u8; 16];
    let clsid = if clsid.is_null() {
        if class_name.is_null() {
            return REGDB_E_CLASSNOTREG;
        }
        let hr = CLSIDFromString(class_name, parsed.as_mut_ptr());
        if hr < 0 {
            return hr;
        }
        parsed.as_ptr()
    } else {
        clsid
    };
    let Some(iid_value) = read_guid_from_bytes(iid) else {
        return E_POINTER;
    };
    let Some(class) = read_guid_from_bytes(clsid) else {
        return E_POINTER;
    };
    // ShellLink can be supplied by a guest class factory. COM checks
    // CoRegisterClassObject before falling back to our built-in ShellLink.
    if super::shlink124::is_class(&class) {
        return CoCreateInstance(clsid, outer, CLSCTX_INPROC_SERVER, iid, out);
    }
    if let Some(hr) = super::create_instance(&class, &iid_value, outer, out) {
        return hr;
    }
    CoCreateInstance(clsid, outer, CLSCTX_INPROC_SERVER, iid, out)
}

// Wine shellole.c, IDefClFImpl, shared by DllGetClassObject and ordinal
// 70. A class factory pins the callback's owning DLL until the last Release,
// independently of the number of outstanding factory interface references.
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const FOLDER_CLASSES: [Guid; 3] = [CLSID_DESKTOP, CLSID_FS_FOLDER, CLSID_COMPUTER];

#[derive(Clone, Copy)]
enum Target {
    Builtin(Guid),
    Callback {
        entry: usize,
        interface: Option<Guid>,
    },
}

struct Factory {
    target: Target,
    dll_refs: *mut u32,
    locks: std::sync::atomic::AtomicU32,
}

unsafe fn adjust_dll_refs(count: *mut u32, delta: u32) {
    use std::sync::atomic::{AtomicU32, Ordering};
    if count.is_null() {
        return;
    }
    if count.cast::<AtomicU32>().is_aligned() {
        AtomicU32::from_ptr(count).fetch_add(delta, Ordering::SeqCst);
    } else {
        // Darwin atomics require natural alignment. Keep the guest slot
        // serialized only for this operation, never across a guest call.
        static UNALIGNED: Mutex<()> = Mutex::new(());
        let _guard = UNALIGNED.lock().unwrap_or_else(|e| e.into_inner());
        count.write_unaligned(count.read_unaligned().wrapping_add(delta));
    }
}

impl Drop for Factory {
    fn drop(&mut self) {
        // As in SHCreateDefClassObject the caller owns this DLL counter and
        // must keep it live until this final Release.
        unsafe { adjust_dll_refs(self.dll_refs, u32::MAX) };
    }
}

unsafe extern "win64" fn factory_qi(
    this: *mut ComObj<Factory>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[crate::com::IID_IClassFactory])
}

unsafe extern "win64" fn factory_create(
    this: *mut ComObj<Factory>,
    outer: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(request) = crate::com::read_guid(iid) else {
        return E_POINTER;
    };
    match ComObj::inner(this).target {
        Target::Builtin(class) => super::create_instance(&class, &request, outer, out)
            .unwrap_or(CLASS_E_CLASSNOTAVAILABLE),
        Target::Callback { entry, interface } => {
            if request != crate::com::IID_IUnknown && interface.is_some_and(|id| id != request) {
                return E_NOINTERFACE;
            }
            // LPFNCREATEINSTANCE is a plain CALLBACK, not a COM method.
            // Its first argument is the outer IUnknown, not this factory.
            crate::call_guest8(entry, outer as u64, iid as u64, out as u64, 0, 0, 0, 0, 0)
                as HRESULT
        }
    }
}

unsafe extern "win64" fn factory_lock(this: *mut ComObj<Factory>, lock: BOOL) -> HRESULT {
    use std::sync::atomic::Ordering;
    // A server lock pins this class object (and its pcRefDll) independently
    // of a client's references. Use COM's external object lock, not the
    // process-server counter, which would suspend unrelated registered classes.
    let count = &ComObj::inner(this).locks;
    if lock != FALSE {
        let hr = crate::misc::ole32::CoLockObjectExternal(this.cast(), TRUE, FALSE);
        if hr < 0 {
            return hr;
        }
        if count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .is_err()
        {
            crate::misc::ole32::CoLockObjectExternal(this.cast(), FALSE, TRUE);
            return E_OUTOFMEMORY;
        }
        return S_OK;
    }
    if count
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
        .is_err()
    {
        return 0x8000_ffffu32 as i32; // E_UNEXPECTED, unpaired unlock
    }
    crate::misc::ole32::CoLockObjectExternal(this.cast(), FALSE, TRUE)
}

unsafe fn new_factory(target: Target, dll_refs: *mut u32) -> *mut c_void {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    let vt = register_vtable_once(&VT, || {
        [
            factory_qi as *const () as usize,
            com_add_ref::<Factory> as *const () as usize,
            com_release::<Factory> as *const () as usize,
            factory_create as *const () as usize,
            factory_lock as *const () as usize,
        ]
    });
    adjust_dll_refs(dll_refs, 1);
    ComObj::new(
        vt,
        Factory {
            target,
            dll_refs,
            locks: 0.into(),
        },
    )
    .cast()
}

// The build specification says "long" in the third position. In the
// implementation LPFNCREATEINSTANCE is a pointer and uses all of R8 on x64.
pub(super) unsafe extern "win64" fn SHCreateDefClassObject(
    iid: *const Guid,
    out: *mut *mut c_void,
    callback: *const c_void,
    dll_refs: *mut u32,
    instance_iid: *const Guid,
) -> HRESULT {
    if crate::com::read_guid(iid) != Some(crate::com::IID_IClassFactory) {
        // Native code checks the requested IID before touching the output.
        return E_NOINTERFACE;
    }
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if callback.is_null() {
        return E_INVALIDARG;
    }
    if !dll_refs.is_null() && inaccessible(dll_refs as usize, 4, true).is_some() {
        return E_POINTER;
    }
    let target = Target::Callback {
        entry: callback as usize,
        interface: crate::com::read_guid(instance_iid),
    };
    out.write_unaligned(new_factory(target, dll_refs));
    S_OK
}

// SHELL32.128 has the same implementation as the named DllGetClassObject.
// Only offer factories for shell classes with a local constructor.
pub unsafe extern "win64" fn DllGetClassObject(
    clsid: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let Some(class) = read_guid_from_bytes(clsid) else {
        return E_INVALIDARG;
    };
    if class != crate::com::CLSID_ShellItem
        && !super::shlink124::is_class(&class)
        && !FOLDER_CLASSES.contains(&class)
        && !crate::misc::shlwapi::assoc::is_class(&class)
    {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if iid.is_null() {
        return E_INVALIDARG;
    }
    return_interface(new_factory(Target::Builtin(class), null_mut()), iid, out)
}

pub unsafe extern "win64" fn SHCreateQueryCancelAutoPlayMoniker(out: *mut *mut c_void) -> HRESULT {
    const CLSID_QUERY_CANCEL_AUTOPLAY: Guid = guid("331f1768-05a9-4ddd-b86e-dae34ddc998a");
    if out.is_null() {
        return E_INVALIDARG;
    }
    crate::misc::ole32::CreateClassMoniker(&CLSID_QUERY_CANCEL_AUTOPLAY, out)
}

pub unsafe extern "win64" fn CIDLData_CreateFromIDArray(
    parent: *const u8,
    count: u32,
    children: *const *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    SHCreateDataObject(
        parent,
        count,
        children,
        null_mut(),
        IID_DATA_OBJECT.to_bytes().as_ptr(),
        out,
    )
}

// Shell32's unsuffixed entry points follow the NT Unicode branch. Neither
// ordinal has a public spelling in the Wine specification.
pub(super) unsafe extern "win64" fn ILGetDisplayName(pidl: *const u8, out: LPWSTR) -> BOOL {
    ILGetDisplayNameEx(null_mut(), pidl, out, 0)
}

pub(super) unsafe extern "win64" fn ILGetDisplayNameEx(
    folder: *mut c_void,
    pidl: *const u8,
    out: LPWSTR,
    kind: u32,
) -> BOOL {
    if pidl.is_null() || out.is_null() || inaccessible(pidl as usize, 2, false).is_some() {
        return FALSE;
    }
    let flags = match kind {
        1 => 0,      // ILGDN_NORMAL
        2 => 1,      // ILGDN_INFOLDER
        _ => 0xc000, // SHGDN_FORPARSING | SHGDN_FORADDRESSBAR
    };
    let mut item = pidl;
    let mut parent = null_mut();
    if kind != 0 && pidl.cast::<u16>().read_unaligned() != 0 {
        if SHBindToParent(pidl, IID_FOLDER.to_bytes().as_ptr(), &mut parent, &mut item) < 0 {
            return FALSE;
        }
    } else if folder.is_null() {
        parent = desktop_folder();
    }
    let owned = ComPtr::from_raw(parent);
    let target = owned.as_ref().map_or(folder, ComPtr::as_ptr);
    // The largest Win64 STRRET union member holds 260 ANSI bytes. Align
    // the union to 8 bytes for STRRET_WSTR and round the total to 272.
    let mut result = [0u64; 34];
    if crate::com::com_call_slot(target, 11, item as u64, flags, result.as_mut_ptr() as u64) < 0 {
        return FALSE;
    }
    (crate::misc::shlwapi::StrRetToBufW(result.as_mut_ptr().cast(), item, out, 260) >= 0) as BOOL
}

const IID_QUERY_INFO: Guid = guid("00021500-0000-0000-c000-000000000046");

// Adapted from Wine 12.0-rc2 dlls/shlwapi/ordinal.c, Copyright 1997 Marcus
// Meissner, 1998 Jürgen Schmied and 2001–2003 Jon Griffiths. SHLWAPI.195
// queries the extension's IQueryInfo flags, independent of SFGAO_FOLDER.
pub(crate) unsafe extern "win64" fn SHIsExpandableFolder(
    folder: *mut c_void,
    child: *const u8,
) -> HRESULT {
    if folder.is_null() || child.is_null() {
        return E_INVALIDARG;
    }
    let Ok(info) = child_ui_object(folder, child, &IID_QUERY_INFO) else {
        return S_FALSE;
    };
    let mut flags = 0u32;
    let hr = crate::com::com_call_slot(info.as_ptr(), 4, &mut flags as *mut _ as u64, 0, 0);
    if hr < 0 {
        hr
    } else if flags & 2 != 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub(super) unsafe fn child_ui_object(
    folder: *mut c_void,
    child: *const u8,
    iid: &Guid,
) -> Result<ComPtr, HRESULT> {
    // IShellFolder::GetUIObjectOf has six parameters after this. The returned
    // interface may be implemented by the guest and owns one COM reference.
    let mut object: *mut c_void = null_mut();
    let hr = com_call_slot_raw(
        folder,
        10,
        &[
            0,
            1,
            &child as *const _ as u64,
            iid as *const _ as u64,
            0,
            &mut object as *mut _ as u64,
        ],
    )
    .map_or(E_NOINTERFACE, |v| v as HRESULT);
    if hr < 0 {
        return Err(hr);
    }
    if !super::wine_storage::interface(object, 3) {
        return Err(E_NOINTERFACE);
    }
    ComPtr::from_raw(object).ok_or(E_NOINTERFACE)
}

pub unsafe extern "win64" fn SHGetRealIDL(
    folder: *mut c_void,
    simple: *const u8,
    out: *mut *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if folder.is_null() || simple.is_null() {
        return E_INVALIDARG;
    }
    let data = match child_ui_object(folder, simple, &IID_DATA_OBJECT) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    with_cida(data.as_ptr(), |parent, children| {
        let [child] = children else {
            return E_FAIL;
        };
        if super::pidl_byte_len(parent) + super::pidl_byte_len(*child) > MAX_PIDL_BODY + 4 {
            return E_OUTOFMEMORY;
        }
        let absolute = ILCombine(parent, *child);
        if absolute.is_null() {
            return E_OUTOFMEMORY;
        }
        out.write_unaligned(absolute);
        S_OK
    })
}

// Extract a single validated SHITEMID without walking into an unrelated item.
// In particular an ITEMID_CHILD's cb does not include its list terminator.
unsafe fn first_item(pidl: *const u8) -> Option<Vec<u8>> {
    if pidl.is_null() || inaccessible(pidl as usize, 2, false).is_some() {
        return None;
    }
    let cb = pidl.cast::<u16>().read_unaligned() as usize;
    if cb < 3 || inaccessible(pidl as usize, cb, false).is_some() {
        return None;
    }
    Some(std::slice::from_raw_parts(pidl, cb).to_vec())
}

fn word(item: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([item[at], item[at + 1]])
}

// A child may carry two ANSI names, a UTF-16 extension (BEEF0004), or
// inline UTF-16 text. Keep every search inside cb, including the DOS alias.
struct FileNames<'a> {
    ansi: &'a [u8],
    short: &'a [u8],
    wide: Option<Vec<u16>>,
}

fn terminated_wide(bytes: &[u8]) -> Option<Vec<u16>> {
    let mut units = Vec::new();
    for pair in bytes.chunks_exact(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            return (!units.is_empty()).then_some(units);
        }
        units.push(unit);
    }
    None
}

fn file_names(item: &[u8]) -> Option<FileNames<'_>> {
    let names = item.get(14..)?;
    match item[2] {
        0x35 | 0x36 => {
            return Some(FileNames {
                ansi: &[],
                short: &[],
                wide: Some(terminated_wide(names)?),
            })
        }
        PT_FOLDER | PT_VALUE => {}
        _ => return None,
    }
    let end = names.iter().position(|&b| b == 0)?;
    let ext = word(item, item.len() - 2) as usize;
    let mut limit = item.len();
    let mut wide = None;
    // A Unicode extension starts after the ANSI fields. Its first WORD
    // includes the trailing offset WORD, which is outside the name.
    if ext >= 15 && ext + 8 <= item.len() && item[ext + 4..ext + 8] == PIDL_BEEF0004.to_le_bytes() {
        if ext < 15 + end
            || ext & 1 != 0
            || ext + 24 > item.len()
            || ext + word(item, ext) as usize != item.len()
        {
            return None;
        }
        wide = Some(terminated_wide(&item[ext + 20..item.len() - 2])?);
        limit = ext;
    }
    if end == 0 && wide.is_none() {
        return None;
    }
    let second = &item[15 + end..limit];
    let short = if second.is_empty() {
        &[][..]
    } else {
        &second[..second.iter().position(|&b| b == 0)?]
    };
    Some(FileNames {
        ansi: &names[..end],
        short,
        wide,
    })
}

unsafe fn fill_find_data(item: &[u8], dest: *mut u8, wide: bool) -> HRESULT {
    let Some(names) = file_names(item) else {
        return E_INVALIDARG;
    };
    // The Win64 A and W layouts share a 44-byte header. Only the low
    // DWORD of a file size is represented by this PIDL format.
    let mut data = [0u8; 592];
    data[..2].copy_from_slice(&item[12..14]);
    if matches!(item[2], PT_VALUE | 0x36) {
        data[32..36].copy_from_slice(&item[4..8]);
    }
    DosDateTimeToFileTime(
        word(item, 8),
        word(item, 10),
        data.as_mut_ptr().add(20).cast(),
    );
    if wide {
        let long = match names.wide {
            Some(w) => w,
            None => match mb_to_wide(0, 0, names.ansi) {
                Ok(w) => w,
                Err(_) => return E_INVALIDARG,
            },
        };
        let Ok(dos) = mb_to_wide(0, 0, names.short) else {
            return E_INVALIDARG;
        };
        super::write_u16_z(data.as_mut_ptr().add(44).cast(), &long, 260);
        super::write_u16_z(data.as_mut_ptr().add(564).cast(), &dos, 14);
    } else {
        let converted;
        let long = if names.ansi.is_empty() {
            let Ok((bytes, _)) = wide_to_mb(0, 0, names.wide.as_deref().unwrap_or_default(), None)
            else {
                return E_INVALIDARG;
            };
            converted = bytes;
            &converted[..]
        } else {
            names.ansi
        };
        let n = long.len().min(259);
        let m = names.short.len().min(13);
        data[44..44 + n].copy_from_slice(&long[..n]);
        data[304..304 + m].copy_from_slice(&names.short[..m]);
    }
    dest.copy_from_nonoverlapping(data.as_ptr(), if wide { 592 } else { 320 });
    S_OK
}

unsafe fn get_data(
    folder: *mut c_void,
    pidl: *const u8,
    format: i32,
    dest: *mut c_void,
    len: i32,
    wide: bool,
) -> HRESULT {
    let required = match format {
        1 => {
            if wide {
                592
            } else {
                320
            }
        } // SHGDFIL_FINDDATA
        2 => {
            log::warn!(
                "SHGetDataFromIDList cannot decode SHGDFIL_NETRESOURCE without a network provider"
            );
            return E_INVALIDARG;
        }
        3 => 20, // SHGDFIL_DESCRIPTIONID
        _ => return E_INVALIDARG,
    };
    if folder.is_null()
        || dest.is_null()
        || len < required
        || inaccessible(dest as usize, required as usize, true).is_some()
    {
        return E_INVALIDARG;
    }
    let Some(item) = first_item(pidl) else {
        return E_INVALIDARG;
    };
    if format == 1 {
        return fill_find_data(&item, dest.cast(), wide);
    }
    // A namespace root contains its own CLSID. Do not guess an extension
    // class from a filesystem item whose serialized metadata has none.
    if item.len() < 20 || !matches!(item[2], PT_GUID | 0x2e | 0x70) {
        return E_INVALIDARG;
    }
    dest.cast::<u32>().write_unaligned(1); // SHDID_ROOT_REGITEM
    dest.cast::<u8>()
        .add(4)
        .copy_from_nonoverlapping(item.as_ptr().add(4), 16);
    S_OK
}

pub unsafe extern "win64" fn SHGetDataFromIDListA(
    folder: *mut c_void,
    pidl: *const u8,
    format: i32,
    dest: *mut c_void,
    len: i32,
) -> HRESULT {
    get_data(folder, pidl, format, dest, len, false)
}

pub unsafe extern "win64" fn SHGetDataFromIDListW(
    folder: *mut c_void,
    pidl: *const u8,
    format: i32,
    dest: *mut c_void,
    len: i32,
) -> HRESULT {
    get_data(folder, pidl, format, dest, len, true)
}

// Parent binding returns a pointer into the original list. Determine the
// offset from a private, completely validated snapshot before any COM call.
fn last_offset(list: &[u8]) -> Option<usize> {
    let mut last = 0;
    let mut pos = 0;
    while pos + 2 <= list.len() {
        let cb = word(list, pos) as usize;
        if cb == 0 {
            return (pos + 2 == list.len()).then_some(last);
        }
        if cb < 2 {
            return None;
        }
        last = pos;
        pos += cb;
    }
    None
}

pub(super) unsafe fn bind(
    folder: *mut c_void,
    pidl: *const u8,
    context: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
    parent: bool,
    last: *mut *const u8,
) -> HRESULT {
    if !last.is_null() {
        last.write_unaligned(null());
    }
    write_null_out(out);
    if out.is_null() || (parent && pidl.is_null()) {
        return E_INVALIDARG;
    }
    if iid.is_null() {
        return E_POINTER;
    }
    let mut list = if pidl.is_null() {
        vec![0, 0]
    } else if let Some(bytes) = read_pidl_bytes(pidl) {
        bytes
    } else {
        return E_INVALIDARG;
    };
    let Some(offset) = last_offset(&list) else {
        return E_INVALIDARG;
    };
    let desktop;
    let root = if folder.is_null() {
        desktop = ComPtr::from_raw(desktop_folder());
        let Some(desktop) = &desktop else {
            return E_OUTOFMEMORY;
        };
        desktop.as_ptr()
    } else {
        folder
    };
    let mut bound: *mut c_void = null_mut();
    let hr = if offset == 0 {
        // Wine's _ILIsPidlSimple includes the empty PIDL and a single ID.
        com_call_qi_bytes(root, iid, &mut bound)
    } else {
        let target = if parent {
            list[offset..offset + 2].fill(0);
            list.as_ptr()
        } else {
            pidl
        };
        com_call_slot_raw(
            root,
            5,
            &[
                target as u64,
                context as u64,
                iid as u64,
                &mut bound as *mut _ as u64,
            ],
        )
        .map_or(E_NOINTERFACE, |value| value as HRESULT)
    };
    if hr >= 0 {
        if bound.is_null() {
            return E_NOINTERFACE;
        }
        out.write_unaligned(bound);
        if !last.is_null() {
            last.write_unaligned(pidl.add(offset));
        }
    }
    hr
}

pub unsafe extern "win64" fn SHBindToParent(
    pidl: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
    last: *mut *const u8,
) -> HRESULT {
    SHBindToFolderIDListParent(null_mut(), pidl, iid, out, last)
}

pub unsafe extern "win64" fn SHBindToFolderIDListParent(
    root: *mut c_void,
    pidl: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
    last: *mut *const u8,
) -> HRESULT {
    bind(root, pidl, null_mut(), iid, out, true, last)
}

pub unsafe extern "win64" fn SHBindToObject(
    folder: *mut c_void,
    pidl: *const u8,
    context: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    bind(folder, pidl, context, iid, out, false, null_mut())
}

#[repr(C)]
struct FolderState {
    // Secondary interfaces share the controlling IUnknown and refcount.
    persist: *const usize,
    limits: *const usize,
    clsid: Guid,
    location: Mutex<Option<Location>>,
}
type Folder = ComObj<FolderState>;

// Namespace identity and the effective target differ for folder shortcuts.
// Publish them together, so failure never leaves a half-rebound folder.
#[derive(Clone)]
struct Location {
    identity: Arc<[u8]>,
    target: Option<Shortcut>,
}

#[derive(Clone)]
struct Shortcut {
    folder: Arc<[u8]>,
    attributes: u32,
    csidl: i32,
}

impl Location {
    fn normal(root: Vec<u8>) -> Self {
        Self {
            identity: root.into(),
            target: None,
        }
    }

    fn effective(&self) -> Result<Arc<[u8]>, HRESULT> {
        let Some(target) = &self.target else {
            return Ok(self.identity.clone());
        };
        if target.csidl != -1 && target.csidl & TRACK_TARGET != 0 {
            // Re-evaluate the virtual special-folder mapping on each use.
            // Never replay the CREATE flag while inspecting a shortcut.
            let name = current_csidl(target.csidl, false)?;
            return target_from_path(&name, target.attributes);
        }
        Ok(target.folder.clone())
    }
}

impl FolderState {
    fn location(&self) -> Result<Location, HRESULT> {
        self.location
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(E_FAIL)
    }
    fn snapshot(&self) -> Result<Arc<[u8]>, HRESULT> {
        self.location()?.effective()
    }
    fn initialize(&self, location: Location) {
        *self.location.lock().unwrap_or_else(|e| e.into_inner()) = Some(location);
    }
}

fn create_folder(clsid: Guid, root: Option<Vec<u8>>) -> *mut c_void {
    static FOLDER: OnceLock<[usize; 20]> = OnceLock::new();
    static PERSIST: OnceLock<[usize; 8]> = OnceLock::new();
    static LIMITS: OnceLock<[usize; 5]> = OnceLock::new();
    let vt = register_vtable_once(&FOLDER, || {
        [
            folder_qi as *const () as usize,
            com_add_ref::<FolderState> as *const () as usize,
            com_release::<FolderState> as *const () as usize,
            folder_parse as *const () as usize,
            folder_enumerate as *const () as usize,
            folder_bind as *const () as usize,
            folder_storage as *const () as usize,
            folder_compare as *const () as usize,
            folder_view as *const () as usize,
            folder_attributes as *const () as usize,
            folder_ui as *const () as usize,
            folder_name as *const () as usize,
            folder_rename as *const () as usize,
            default_search as *const () as usize,
            enum_searches as *const () as usize,
            default_column as *const () as usize,
            column_state as *const () as usize,
            folder_details_ex as *const () as usize,
            folder_details as *const () as usize,
            column_key as *const () as usize,
        ]
    });
    let persist = register_vtable_once(&PERSIST, || {
        [
            persist_qi as *const () as usize,
            persist_add_ref as *const () as usize,
            persist_release as *const () as usize,
            persist_class as *const () as usize,
            persist_initialize as *const () as usize,
            persist_current as *const () as usize,
            persist_initialize_ex as *const () as usize,
            persist_target_info as *const () as usize,
        ]
    });
    let limits = register_vtable_once(&LIMITS, || {
        [
            limits_qi as *const () as usize,
            limits_add_ref as *const () as usize,
            limits_release as *const () as usize,
            valid_characters as *const () as usize,
            max_name_length as *const () as usize,
        ]
    });
    ComObj::new(
        vt,
        FolderState {
            persist,
            limits,
            clsid,
            location: Mutex::new(root.map(Location::normal)),
        },
    )
    .cast()
}

unsafe fn desktop_folder() -> *mut c_void {
    // Keep one permanent process reference, as in ISF_Desktop_Constructor.
    static DESKTOP: OnceLock<usize> = OnceLock::new();
    let ptr = *DESKTOP.get_or_init(|| create_folder(CLSID_DESKTOP, Some(vec![0, 0])) as usize)
        as *mut Folder;
    ComObj::add_ref(ptr);
    ptr.cast()
}

fn computer_list() -> Vec<u8> {
    let mut pidl = Vec::new();
    append_pidl_guid_item(&mut pidl, &CLSID_MY_COMPUTER_BYTES);
    pidl.extend([0, 0]);
    pidl
}

fn is_computer(pidl: &[u8]) -> bool {
    pidl.len() == 22 && pidl[2] == PT_GUID && pidl[4..20] == CLSID_MY_COMPUTER_BYTES
}

pub(super) unsafe fn create_folder_instance(
    clsid: &Guid,
    iid: &Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if !FOLDER_CLASSES.contains(clsid) {
        return None;
    }
    if out.is_null() {
        return Some(E_POINTER);
    }
    write_null_out(out);
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    let folder = if *clsid == CLSID_DESKTOP {
        desktop_folder()
    } else {
        create_folder(*clsid, (*clsid == CLSID_COMPUTER).then(computer_list))
    };
    Some(return_interface(folder, iid.to_bytes().as_ptr(), out))
}

pub unsafe extern "win64" fn SHGetDesktopFolder(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(desktop_folder());
    S_OK
}

unsafe extern "win64" fn folder_qi(
    this: *mut Folder,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ComObj::inner(this).clsid != CLSID_COMPUTER
        && crate::com::read_guid(iid) == Some(IID_ITEM_LIMITS)
    {
        let limits = std::ptr::addr_of_mut!((*this).inner.limits).cast();
        return qi_from_table(this, iid, out, &[(IID_ITEM_LIMITS, limits)]);
    }
    let persist = std::ptr::addr_of_mut!((*this).inner.persist).cast();
    if ComObj::inner(this).clsid == CLSID_FS_FOLDER
        && crate::com::read_guid(iid) == Some(IID_PERSIST_FOLDER3)
    {
        return qi_from_table(this, iid, out, &[(IID_PERSIST_FOLDER3, persist)]);
    }
    qi_from_table(
        this,
        iid,
        out,
        &[
            (IID_FOLDER, this.cast()),
            (IID_FOLDER2, this.cast()),
            (IID_IPersist, persist),
            (IID_PERSIST_FOLDER, persist),
            (IID_PERSIST_FOLDER2, persist),
        ],
    )
}

unsafe fn from_limits(this: *mut c_void) -> *mut Folder {
    this.cast::<u8>()
        .sub(std::mem::offset_of!(Folder, inner.limits))
        .cast()
}

unsafe extern "win64" fn limits_qi(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    folder_qi(from_limits(this), iid, out)
}

unsafe extern "win64" fn limits_add_ref(this: *mut c_void) -> u32 {
    ComObj::add_ref(from_limits(this))
}

unsafe extern "win64" fn limits_release(this: *mut c_void) -> u32 {
    ComObj::release(from_limits(this))
}

unsafe extern "win64" fn valid_characters(
    _this: *mut c_void,
    valid: *mut LPWSTR,
    invalid: *mut LPWSTR,
) -> HRESULT {
    if valid.is_null() || invalid.is_null() {
        return E_POINTER;
    }
    if valid == invalid {
        return E_INVALIDARG;
    }
    // IItemNameLimits::GetValidCharacters specifies a NULL allow-list for
    // the standard filesystem and a task-allocated deny-list.
    write_null_out(valid);
    let names = alloc_cotask_wide(INVALID_COMPONENT);
    invalid.write_unaligned(names);
    if names.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "win64" fn max_name_length(
    this: *mut c_void,
    name: LPCWSTR,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if name.is_null() {
        return E_INVALIDARG;
    }
    let root = match ComObj::inner(from_limits(this)).snapshot() {
        Ok(root) => root,
        Err(hr) => return hr,
    };
    let Some(folder) = filesystem_path(&root) else {
        return E_FAIL;
    };
    let Some(drive) = folder.get(..2).filter(|d| d.ends_with(':')) else {
        return E_FAIL;
    };
    // The local volume's limit applies to the whole UTF-16 component,
    // independent of how many characters the edit already contains.
    let mut max_component = 0;
    if crate::kernel32::file::GetVolumeInformationW(
        to_wide_z(&format!("{drive}\\")).as_ptr(),
        null_mut(),
        0,
        null_mut(),
        &mut max_component,
        null_mut(),
        null_mut(),
        0,
    ) == FALSE
    {
        return hresult_from_win32(crate::teb::last_error());
    }
    let prefix = folder.trim_end_matches('\\').encode_utf16().count() + 1;
    let remaining = 32767usize.saturating_sub(prefix);
    out.write_unaligned(remaining.min(max_component as usize) as i32);
    S_OK
}

unsafe fn from_persist(this: *mut c_void) -> *mut Folder {
    this.cast::<u8>()
        .sub(std::mem::offset_of!(Folder, inner.persist))
        .cast()
}

unsafe extern "win64" fn persist_qi(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    folder_qi(from_persist(this), iid, out)
}

unsafe extern "win64" fn persist_add_ref(this: *mut c_void) -> u32 {
    ComObj::add_ref(from_persist(this))
}

unsafe extern "win64" fn persist_release(this: *mut c_void) -> u32 {
    ComObj::release(from_persist(this))
}

unsafe extern "win64" fn persist_class(this: *mut c_void, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(ComObj::inner(from_persist(this)).clsid);
    S_OK
}

unsafe extern "win64" fn persist_initialize(this: *mut c_void, pidl: *const u8) -> HRESULT {
    let state = ComObj::inner(from_persist(this));
    if state.clsid != CLSID_FS_FOLDER {
        // The desktop singleton and Computer root are immutable. Wine
        // shfldr_desktop.c and shfldr_mycomp.c both reject Initialize.
        log::warn!(
            "IPersistFolder::Initialize cannot rebind fixed root {:?}",
            state.clsid
        );
        return E_NOTIMPL;
    }
    let Some(list) = read_pidl_bytes(pidl) else {
        return E_INVALIDARG;
    };
    if !filesystem_folder(&list) {
        return E_INVALIDARG;
    }
    state.initialize(Location::normal(list));
    S_OK
}

unsafe fn return_pidl(list: &[u8], out: *mut *mut u8) -> HRESULT {
    let copy = alloc_cotask_bytes(list);
    out.write_unaligned(copy);
    if copy.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "win64" fn persist_current(this: *mut c_void, out: *mut *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match ComObj::inner(from_persist(this)).location() {
        Ok(location) => return_pidl(&location.identity, out),
        Err(hr) => hr,
    }
}

// PERSIST_FOLDER_TARGET_INFO is a pointer, two WCHAR[MAX_PATH] arrays,
// FILE_ATTRIBUTE_* flags and a signed CSIDL. The two sentinel values are -1.
const TARGET_INFO_SIZE: usize = 1056;
const TARGET_NAME: usize = 8;
const TARGET_PROVIDER: usize = 528;
const TARGET_ATTRIBUTES: usize = 1048;
const TARGET_CSIDL: usize = 1052;
const TRACK_TARGET: i32 = 0x4000; // CSIDL_FLAG_PFTI_TRACKTARGET

// Resolve through the public path handler so redirections apply to display,
// enumeration and shortcut creation consistently. TRACKTARGET is a persistence
// option. Its bit aliases CSIDL_FLAG_DONT_VERIFY in SHGetFolderPathW.
fn current_csidl(id: i32, create: bool) -> Result<String, HRESULT> {
    let mut path = [0u16; 260];
    let flags = if create {
        super::CSIDL_FLAG_CREATE
    } else {
        super::CSIDL_FLAG_DONT_VERIFY
    };
    unsafe {
        let hr = super::SHGetFolderPathW(
            null_mut(),
            (id & 0xff) | flags,
            null_mut(),
            0,
            path.as_mut_ptr(),
        );
        if hr < 0 {
            return Err(hr);
        }
        if create {
            let attrs = crate::kernel32::file::GetFileAttributesW(path.as_ptr());
            if attrs == u32::MAX {
                return Err(hresult_from_win32(crate::teb::last_error()));
            }
            if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
                return Err(E_FAIL);
            }
        }
    }
    let end = path
        .iter()
        .position(|&unit| unit == 0)
        .ok_or(E_INVALIDARG)?;
    if end == 0 {
        return Err(E_FAIL);
    }
    String::from_utf16(&path[..end]).map_err(|_| E_INVALIDARG)
}

fn target_from_path(name: &str, attributes: u32) -> Result<Arc<[u8]>, HRESULT> {
    let bytes = name.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
        || name[3..].contains(':')
    {
        return Err(E_INVALIDARG);
    }
    let attrs = if attributes == u32::MAX {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        attributes
    };
    let path = crate::path::absolute(name);
    let list =
        super::build_pidl_bytes_for_path(&path, true, 0, attrs as u16).ok_or(E_INVALIDARG)?;
    if !filesystem_folder(&list) {
        return Err(E_INVALIDARG);
    }
    Ok(list.into())
}

unsafe fn shortcut(info: *const u8) -> Result<Shortcut, HRESULT> {
    if inaccessible(info as usize, TARGET_INFO_SIZE, false).is_some() {
        return Err(E_INVALIDARG);
    }
    if info.add(TARGET_PROVIDER).cast::<u16>().read_unaligned() != 0 {
        log::warn!("IPersistFolder3::InitializeEx network providers are unavailable");
        return Err(hresult_from_win32(err::ERROR_NOT_SUPPORTED));
    }
    let attributes = info.add(TARGET_ATTRIBUTES).cast::<u32>().read_unaligned();
    let csidl = info.add(TARGET_CSIDL).cast::<i32>().read_unaligned();
    // Wine shfldr_fs.c selects a CSIDL before a parsing name, then a PIDL.
    let folder = if csidl != -1 {
        if csidl & !(0xff | super::CSIDL_FLAG_CREATE | TRACK_TARGET) != 0 {
            return Err(E_INVALIDARG);
        }
        let name = current_csidl(csidl, csidl & super::CSIDL_FLAG_CREATE != 0)?;
        target_from_path(&name, attributes)?
    } else if info.add(TARGET_NAME).cast::<u16>().read_unaligned() != 0 {
        let units = read_wide_units_z(info.add(TARGET_NAME).cast(), 260);
        if units.len() == 260 {
            return Err(E_INVALIDARG);
        }
        let name = String::from_utf16(&units).map_err(|_| E_INVALIDARG)?;
        target_from_path(&name, attributes)?
    } else {
        let pidl = info.cast::<*const u8>().read_unaligned();
        let list = read_pidl_bytes(pidl).ok_or(E_INVALIDARG)?;
        if !filesystem_folder(&list) {
            return Err(E_INVALIDARG);
        }
        list.into()
    };
    Ok(Shortcut {
        folder,
        attributes,
        csidl,
    })
}

unsafe extern "win64" fn persist_initialize_ex(
    this: *mut c_void,
    _context: *mut c_void,
    pidl: *const u8,
    info: *const u8,
) -> HRESULT {
    if info.is_null() {
        return persist_initialize(this, pidl);
    }
    let state = ComObj::inner(from_persist(this));
    if state.clsid != CLSID_FS_FOLDER {
        return E_NOINTERFACE;
    }
    let Some(identity) = read_pidl_bytes(pidl) else {
        return E_INVALIDARG;
    };
    let target = match shortcut(info) {
        Ok(target) => target,
        Err(hr) => return hr,
    };
    state.initialize(Location {
        identity: identity.into(),
        target: Some(target),
    });
    S_OK
}

unsafe extern "win64" fn persist_target_info(this: *mut c_void, info: *mut u8) -> HRESULT {
    if info.is_null() || inaccessible(info as usize, TARGET_INFO_SIZE, true).is_some() {
        return E_POINTER;
    }
    // This is an output-only record. The caller need not initialize it.
    info.write_bytes(0, TARGET_INFO_SIZE);
    info.add(TARGET_ATTRIBUTES)
        .cast::<u32>()
        .write_unaligned(u32::MAX);
    info.add(TARGET_CSIDL).cast::<i32>().write_unaligned(-1);
    let location = match ComObj::inner(from_persist(this)).location() {
        Ok(location) => location,
        Err(hr) => return hr,
    };
    let Some(shortcut) = &location.target else {
        return E_FAIL;
    };
    let target = match location.effective() {
        Ok(list) => list,
        Err(hr) => return hr,
    };
    let Some(name) = filesystem_path(&target) else {
        return E_FAIL;
    };
    let pidl = alloc_cotask_bytes(&target);
    if pidl.is_null() {
        return E_OUTOFMEMORY;
    }
    info.cast::<*mut u8>().write_unaligned(pidl);
    // A long target is accurately represented by its PIDL alone.
    if name.encode_utf16().count() < 260 {
        crate::strings::write_wide_z(info.add(TARGET_NAME).cast(), 260, &name);
    }
    info.add(TARGET_ATTRIBUTES)
        .cast::<u32>()
        .write_unaligned(shortcut.attributes);
    info.add(TARGET_CSIDL)
        .cast::<i32>()
        .write_unaligned(shortcut.csidl);
    S_OK
}

const COMPUTER_PARSE_NAME: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

// Only recognized folder IDs are eligible for local binding. Foreign shell
// folders receive their own opaque lists unchanged through the COM bridge.
fn filesystem_path(list: &[u8]) -> Option<String> {
    if list == [0, 0] {
        return current_csidl(0x10, false).ok();
    }
    let mut pos = 0;
    let mut desktop_child = false;
    while pos + 2 <= list.len() {
        let cb = word(list, pos) as usize;
        if cb == 0 {
            if pos + 2 != list.len() {
                return None;
            }
            break;
        }
        let item = list.get(pos..pos + cb)?;
        match *item.get(2)? {
            PT_GUID if pos == 0 && cb >= 20 => {}
            0x23 | 0x25 | 0x29 | PT_DRIVE1
                if (pos == 0 || pos == 20 && list[4..20] == CLSID_MY_COMPUTER_BYTES)
                    && cb >= 6
                    && item[3].is_ascii_alphabetic()
                    && item[4] == b':'
                    && (item[5] == 0 || item[5] == b'\\' && item.get(6) == Some(&0)) => {}
            PT_FOLDER | PT_VALUE | 0x35 | 0x36 => {
                if pos == 0 {
                    desktop_child = true;
                }
                if matches!(item[2], PT_VALUE | 0x36) && pos + cb + 2 != list.len() {
                    return None;
                }
                file_names(item)?;
                let name = decode_pidl_item_fs_name(item)?;
                if name == "." || name == ".." || name.contains(['\\', '/', ':']) {
                    return None;
                }
            }
            _ => return None,
        }
        pos += cb;
    }
    if desktop_child {
        let mut absolute = super::build_pidl_bytes_for_path(
            &current_csidl(0x10, false).ok()?,
            true,
            0,
            FILE_ATTRIBUTE_DIRECTORY as u16,
        )?;
        absolute.truncate(absolute.len() - 2);
        absolute.extend_from_slice(list);
        decode_pidl_bytes_to_path(&absolute)
    } else {
        decode_pidl_bytes_to_path(list)
    }
}

fn filesystem_folder(list: &[u8]) -> bool {
    let Some(offset) = last_offset(list) else {
        return false;
    };
    !matches!(list.get(offset + 2).copied(), None | Some(PT_VALUE | 0x36))
        && filesystem_path(list).is_some()
}

unsafe fn combined(root: &[u8], child: *const u8) -> Result<Vec<u8>, HRESULT> {
    let child = read_pidl_bytes(child).ok_or(E_INVALIDARG)?;
    if root.len() + child.len() > MAX_PIDL_BODY + 4 {
        return Err(E_OUTOFMEMORY);
    }
    let mut list = Vec::new();
    list.try_reserve_exact(root.len() + child.len() - 2)
        .map_err(|_| E_OUTOFMEMORY)?;
    list.extend_from_slice(&root[..root.len() - 2]);
    list.extend_from_slice(&child);
    Ok(list)
}

unsafe fn folder_child(this: *mut Folder, child: *const u8) -> Result<Vec<u8>, HRESULT> {
    let root = ComObj::inner(this).snapshot()?;
    combined(&root, child)
}

unsafe fn parse_child(root: &[u8], name: &str) -> Result<(Vec<u8>, u32), HRESULT> {
    let desktop = root == [0, 0];
    let computer = is_computer(root);
    if desktop && (name.is_empty() || name.eq_ignore_ascii_case(COMPUTER_PARSE_NAME)) {
        return Ok((computer_list(), COMPUTER_ATTRIBUTES));
    }
    let mut name = name;
    if desktop {
        if let Some((first, rest)) = name.split_once('\\') {
            if first.eq_ignore_ascii_case(COMPUTER_PARSE_NAME) {
                name = rest;
            }
        }
    }
    let drive = name.as_bytes().get(1) == Some(&b':');
    let absolute = desktop
        && (drive
            || name.starts_with("::")
            || name
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("shell:")));
    let (full, prefix) = if absolute {
        (name.to_owned(), None)
    } else if computer && drive {
        (name.to_owned(), Some(root.to_vec()))
    } else {
        if name.is_empty()
            || drive
            || name.starts_with(['\\', '/'])
            || name
                .split(['\\', '/'])
                .any(|part| part == ".." || part == ".")
        {
            return Err(E_INVALIDARG);
        }
        let base = filesystem_path(root).ok_or(E_INVALIDARG)?;
        let prefix =
            super::build_pidl_bytes_for_path(&base, true, 0, FILE_ATTRIBUTE_DIRECTORY as u16)
                .ok_or(E_INVALIDARG)?;
        (
            format!("{}\\{}", base.trim_end_matches('\\'), name),
            Some(prefix),
        )
    };
    let (_, list, attributes) = parse_display_name_internal(&full, true)?;
    if !super::valid_stream_pidl(&list) {
        return Err(E_INVALIDARG);
    }
    let Some(prefix) = prefix else {
        return Ok((list, attributes));
    };
    let child = ILFindChild(prefix.as_ptr(), list.as_ptr());
    if child.is_null() || child.cast::<u16>().read_unaligned() == 0 {
        return Err(E_INVALIDARG);
    }
    Ok((read_pidl_bytes(child).ok_or(E_INVALIDARG)?, attributes))
}

// Snapshot guest strings page by page, including a potentially split WCHAR.
// Preserve the original code units for validation before path resolution.
fn input_units(address: usize, limit: usize) -> Result<Vec<u16>, HRESULT> {
    if address.checked_add(limit.saturating_mul(2)).is_none() {
        return Err(E_INVALIDARG);
    }
    let bytes = crate::kernel32::memory::read_terminated_bytes::<2>(address, limit).map_err(
        |err| match err {
            err::ERROR_INSUFFICIENT_BUFFER => hresult_from_win32(super::ERROR_FILENAME_EXCED_RANGE),
            err::ERROR_NOT_ENOUGH_MEMORY => E_OUTOFMEMORY,
            _ => E_INVALIDARG,
        },
    )?;
    Ok(bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect())
}

unsafe extern "win64" fn folder_parse(
    this: *mut Folder,
    _owner: HWND,
    _context: *mut c_void,
    name: LPCWSTR,
    eaten: *mut u32,
    out: *mut *mut u8,
    attrs: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if name.is_null() {
        return E_INVALIDARG;
    }
    if !eaten.is_null() {
        eaten.write_unaligned(0);
    }
    let units = match input_units(name as usize, 32768) {
        Ok(text) => text,
        Err(hr) => return hr,
    };
    if units
        .split(|u| *u == 92 || *u == 47)
        .any(|part| part.len() > 255)
    {
        return hresult_from_win32(super::ERROR_FILENAME_EXCED_RANGE);
    }
    let Ok(input) = String::from_utf16(&units) else {
        return E_INVALIDARG;
    };
    let (list, flags) = match ComObj::inner(this)
        .snapshot()
        .and_then(|root| parse_child(&root, &input))
    {
        Ok(result) => result,
        Err(hr) => return hr,
    };
    let hr = return_pidl(&list, out);
    if hr >= 0 && !attrs.is_null() {
        attrs.write_unaligned(attrs.read_unaligned() & flags);
    }
    hr
}

unsafe extern "win64" fn folder_bind(
    this: *mut Folder,
    child: *const u8,
    _ctx: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if iid.is_null() || child.is_null() {
        return E_INVALIDARG;
    }
    let list = match folder_child(this, child) {
        Ok(list) => list,
        Err(hr) => return hr,
    };
    if child.cast::<u16>().read_unaligned() == 0 {
        return E_INVALIDARG;
    }
    let clsid = if is_computer(&list) {
        CLSID_COMPUTER
    } else if filesystem_folder(&list) {
        CLSID_FS_FOLDER
    } else {
        return hresult_from_win32(err::ERROR_FILE_NOT_FOUND);
    };
    return_interface(create_folder(clsid, Some(list)), iid, out)
}

unsafe extern "win64" fn folder_storage(
    this: *mut Folder,
    child: *const u8,
    _ctx: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(id) = read_guid_from_bytes(iid) else {
        return E_POINTER;
    };
    if id != crate::com::IID_IStream && id != crate::com::IID_ISequentialStream {
        return E_NOINTERFACE;
    }
    let list = match folder_child(this, child) {
        Ok(list) => list,
        Err(hr) => return hr,
    };
    if !matches!(
        last_offset(&list).and_then(|i| list.get(i + 2)).copied(),
        Some(PT_VALUE | 0x36)
    ) {
        return E_NOINTERFACE;
    }
    let Some(name) = filesystem_path(&list) else {
        return E_INVALIDARG;
    };
    let mut stream = null_mut();
    let hr =
        crate::misc::shcore::SHCreateStreamOnFileW(to_wide_z(&name).as_ptr(), 0x40, &mut stream);
    if hr < 0 {
        return hr;
    }
    return_interface(stream, iid, out)
}

fn compare_ids(mut a: &[u8], mut b: &[u8]) -> Result<std::cmp::Ordering, HRESULT> {
    loop {
        let ca = word(a, 0) as usize;
        let cb = word(b, 0) as usize;
        if ca == 0 || cb == 0 {
            return Ok(ca.cmp(&cb));
        }
        if ca < 3 || cb < 3 || ca + 2 > a.len() || cb + 2 > b.len() {
            return Err(E_INVALIDARG);
        }
        // PT_UNICODE_FLAG changes the name encoding, not the identity.
        let kind = |byte| match byte {
            0x35 => PT_FOLDER,
            0x36 => PT_VALUE,
            other => other,
        };
        if kind(a[2]) != kind(b[2]) {
            return Ok(kind(a[2]).cmp(&kind(b[2])));
        }
        let left = &a[..ca];
        let right = &b[..cb];
        if !super::same_shell_id(left, right) {
            let order = match (
                decode_pidl_item_fs_name(left),
                decode_pidl_item_fs_name(right),
            ) {
                (Some(x), Some(y)) if matches!(a[2], PT_FOLDER | PT_VALUE | 0x35 | 0x36) => {
                    x.to_lowercase().cmp(&y.to_lowercase())
                }
                _ => left[2..].cmp(&right[2..]),
            };
            return Ok(order);
        }
        a = &a[ca..];
        b = &b[cb..];
    }
}

fn attribute_letters(bits: u16) -> String {
    [(1, 'R'), (2, 'H'), (4, 'S'), (32, 'A'), (0x800, 'C')]
        .into_iter()
        .filter_map(|(flag, letter)| (bits & flag != 0).then_some(letter))
        .collect()
}

// Wine shlview.c ShellView_ListViewCompareItems sorts the raw metadata,
// never the localized or rounded details strings. An equal column value
// falls through to the normal folder name comparison. Files and folders
// are kept in separate groups, with folders first.
fn file_column_order(pid: u32, a: &[u8], b: &[u8]) -> Result<std::cmp::Ordering, HRESULT> {
    use std::cmp::Ordering::Equal;
    let file = |id: &[u8]| matches!(id[2], PT_VALUE | 0x36);
    let dir = |id: &[u8]| matches!(id[2], PT_FOLDER | 0x35);
    for item in [a, b] {
        if (file(item) || dir(item)) && file_names(item).is_none() {
            return Err(E_INVALIDARG);
        }
    }
    if file(a) != file(b) {
        return Ok(file(a).cmp(&file(b)));
    }
    if !file(a) && !(dir(a) && dir(b)) {
        return Ok(Equal);
    }
    let kind = |id: &[u8]| {
        let name = decode_pidl_item_fs_name(id).ok_or(E_INVALIDARG)?;
        Ok::<String, HRESULT>(super::describe_file_type(false, &name).to_lowercase())
    };
    let size = |id: &[u8]| u32::from_le_bytes([id[4], id[5], id[6], id[7]]);
    let modified = |id: &[u8]| (word(id, 8), word(id, 10));
    Ok(match pid {
        4 if file(a) => kind(a)?.cmp(&kind(b)?),
        12 if file(a) => size(a).cmp(&size(b)),
        13 => attribute_letters(word(a, 12)).cmp(&attribute_letters(word(b, 12))),
        14 => modified(b).cmp(&modified(a)), // newest first, missing timestamps last
        4 | 12 => Equal,
        _ => return Err(E_INVALIDARG),
    })
}

unsafe fn compare_column(
    this: *mut Folder,
    param: u32,
    mut a: &[u8],
    mut b: &[u8],
) -> Result<std::cmp::Ordering, HRESULT> {
    const ALL_FIELDS: u32 = 0x8000_0000;
    const CANONICAL_ONLY: u32 = 0x1000_0000;
    let index = param & 0xffff;
    let flags = param & 0xffff_0000;
    if flags & !(ALL_FIELDS | CANONICAL_ONLY) != 0 || flags & ALL_FIELDS != 0 && index != 0 {
        return Err(E_INVALIDARG);
    }
    let col = column(this, index).ok_or(E_INVALIDARG)?;
    if index == 0 {
        // compare_ids always uses parsing names, even when extensions are
        // hidden. ALLFIELDS also distinguishes PIDL snapshots of one name.
        let order = compare_ids(a, b)?;
        return Ok(if flags & ALL_FIELDS != 0 {
            order.then_with(|| a.cmp(b))
        } else {
            order
        });
    }
    loop {
        let ca = word(a, 0) as usize;
        let cb = word(b, 0) as usize;
        if ca == 0 || cb == 0 {
            return Ok(ca.cmp(&cb));
        }
        if ca < 3 || cb < 3 || ca + 2 > a.len() || cb + 2 > b.len() {
            return Err(E_INVALIDARG);
        }
        if (ca + 2 < a.len() || cb + 2 < b.len()) && super::same_shell_id(&a[..ca], &b[..cb]) {
            a = &a[ca..];
            b = &b[cb..];
            continue;
        }
        let order = if col.pid == 0 {
            if super::same_shell_id(&a[..ca], &b[..cb]) {
                std::cmp::Ordering::Equal
            } else {
                let left = drive_space(this, a.as_ptr(), index == 2)?;
                let right = drive_space(this, b.as_ptr(), index == 2)?;
                left.cmp(&right)
            }
        } else {
            file_column_order(col.pid, &a[..ca], &b[..cb])?
        };
        return if order.is_eq() {
            compare_ids(a, b)
        } else {
            Ok(order)
        };
    }
}

unsafe extern "win64" fn folder_compare(
    this: *mut Folder,
    param: isize,
    left: *const u8,
    right: *const u8,
) -> HRESULT {
    let list = |p: *const u8| {
        if p.is_null() {
            Some(vec![0, 0])
        } else {
            read_pidl_bytes(p)
        }
    };
    let (Some(a), Some(b)) = (list(left), list(right)) else {
        return E_INVALIDARG;
    };
    match compare_column(this, param as u32, &a, &b) {
        // CompareIDs returns a signed result in the low WORD of a success HRESULT.
        Ok(order) => order as i16 as u16 as HRESULT,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn folder_view(
    this: *mut Folder,
    _owner: HWND,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    view::for_folder(this.cast(), iid, out)
}

const DESKTOP_ATTRIBUTES: u32 = 0x0080_0008 // SFGAO_STORAGEANCESTOR | SFGAO_STORAGE
    | super::SFGAO_HASPROPSHEET | super::SFGAO_FILESYSANCESTOR | super::SFGAO_FOLDER
    | super::SFGAO_FILESYSTEM | super::SFGAO_HASSUBFOLDER;
const COMPUTER_ATTRIBUTES: u32 = super::SFGAO_CANRENAME
    | super::SFGAO_CANDELETE
    | super::SFGAO_HASPROPSHEET
    | super::SFGAO_DROPTARGET
    | super::SFGAO_FILESYSANCESTOR
    | super::SFGAO_FOLDER
    | super::SFGAO_HASSUBFOLDER;

fn attributes(list: &[u8], mask: u32) -> Result<u32, HRESULT> {
    if list == [0, 0] {
        return Ok(DESKTOP_ATTRIBUTES);
    }
    if is_computer(list) {
        return Ok(COMPUTER_ATTRIBUTES);
    }
    let name = filesystem_path(list).ok_or(E_INVALIDARG)?;
    let offset = last_offset(list).ok_or(E_INVALIDARG)?;
    let last = &list[offset..];
    let attrs = match last[2] {
        PT_FOLDER | PT_VALUE | 0x35 | 0x36 if last.len() >= 16 => word(last, 12) as u32,
        _ => FILE_ATTRIBUTE_DIRECTORY,
    };
    const SFGAO_VALIDATE: u32 = 0x0100_0000;
    if mask & (SFGAO_VALIDATE | super::SFGAO_HASSUBFOLDER) != 0 {
        if let Some(info) = super::query_file_info(&name, 0, super::SHGFI_ATTRIBUTES, 0) {
            return Ok(info.sfgao);
        }
        if mask & SFGAO_VALIDATE != 0 {
            return Err(hresult_from_win32(err::ERROR_FILE_NOT_FOUND));
        }
    }
    super::query_file_info(
        &name,
        attrs,
        super::SHGFI_ATTRIBUTES | super::SHGFI_USEFILEATTRIBUTES,
        0,
    )
    .map(|info| info.sfgao)
    .ok_or(E_FAIL)
}

unsafe extern "win64" fn folder_attributes(
    this: *mut Folder,
    count: u32,
    children: *const *const u8,
    mask: *mut u32,
) -> HRESULT {
    if mask.is_null() {
        return E_INVALIDARG;
    }
    let n = count as usize;
    if n > MAX_SELECTION_ITEMS {
        return E_OUTOFMEMORY;
    }
    if n != 0
        && (children.is_null()
            || inaccessible(
                children as usize,
                n * std::mem::size_of::<*const u8>(),
                false,
            )
            .is_some())
    {
        return E_INVALIDARG;
    }
    let root = match ComObj::inner(this).snapshot() {
        Ok(root) => root,
        Err(hr) => return hr,
    };
    let request = match mask.read_unaligned() {
        0 => !0x0100_0000u32,
        bits => bits,
    };
    let mut bits = request;
    if n == 0 {
        match attributes(&root, request) {
            Ok(attr) => bits &= attr,
            Err(hr) => return hr,
        }
    } else {
        let mut budget = MAX_SELECTION_BYTES;
        for i in 0..n {
            let list = match combined(&root, children.add(i).read_unaligned()) {
                Ok(list) => list,
                Err(hr) => return hr,
            };
            if list.len() > budget {
                return E_OUTOFMEMORY;
            }
            budget -= list.len();
            match attributes(&list, request) {
                Ok(attr) => bits &= attr,
                Err(hr) => return hr,
            }
        }
    }
    mask.write_unaligned(bits & !0x0100_0000);
    S_OK
}

const CLSID_ASSOCIATIONS: Guid = guid("a07034fd-6caa-4954-ac3f-97a27216f98a");
const IID_ASSOCIATIONS: Guid = guid("c46ca590-3c3f-11d2-bee6-0000f805ca57");

// Keep registry and association policy in SHLWAPI. Only the selected item's
// class or extension crosses this boundary, never an arbitrary path as a key.
unsafe fn item_associations(absolute: &[u8], owner: HWND, out: *mut *mut c_void) -> HRESULT {
    let Some(offset) = last_offset(absolute) else {
        return E_INVALIDARG;
    };
    let Some(path) = filesystem_path(absolute) else {
        return E_NOINTERFACE;
    };
    let name = match absolute.get(offset + 2).copied() {
        Some(PT_VALUE | 0x36) => {
            let leaf = shell_item_leaf_name(&path);
            match leaf.rsplit_once('.') {
                Some((_, suffix)) if !suffix.is_empty() => format!(".{suffix}"),
                _ => "*".to_owned(),
            }
        }
        Some(PT_FOLDER | 0x35) => "Directory".to_owned(),
        Some(0x23 | 0x25 | 0x29 | PT_DRIVE1) => "Drive".to_owned(),
        _ => return E_NOINTERFACE,
    };
    let mut query = null_mut();
    let hr = crate::misc::shlwapi::AssocCreate(&CLSID_ASSOCIATIONS, &IID_ASSOCIATIONS, &mut query);
    if hr < 0 {
        return hr;
    }
    let Some(query) = ComPtr::from_raw(query) else {
        return E_NOINTERFACE;
    };
    let value = to_wide_z(&name);
    let hr = com_call_slot_raw(
        query.as_ptr(),
        3,
        &[0, value.as_ptr() as u64, 0, owner as u64],
    )
    .map_or(E_NOINTERFACE, |raw| raw as HRESULT);
    if hr < 0 {
        return hr;
    }
    out.write_unaligned(query.into_raw());
    S_OK
}

unsafe extern "win64" fn folder_ui(
    this: *mut Folder,
    owner: HWND,
    count: u32,
    children: *const *const u8,
    iid: *const Guid,
    _reserved: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if iid.is_null() || count == 0 || children.is_null() {
        return E_INVALIDARG;
    }
    let root = match ComObj::inner(this).snapshot() {
        Ok(root) => root,
        Err(hr) => return hr,
    };
    let id = iid.read_unaligned();
    if id == IID_DATA_OBJECT {
        return CIDLData_CreateFromIDArray(root.as_ptr(), count, children, out);
    }
    if menu::is_menu(id) {
        return menu::for_selection(this.cast(), owner, root.as_ptr(), count, children, id, out);
    }
    if count == 1
        && (id == super::wine_icons::IID_EXTRACT_W
            || id == super::wine_icons::IID_EXTRACT_A
            || id == IID_ASSOCIATIONS)
    {
        if inaccessible(children as usize, std::mem::size_of::<*const u8>(), false).is_some() {
            return E_INVALIDARG;
        }
        let absolute = match combined(&root, children.read_unaligned()) {
            Ok(list) => list,
            Err(hr) => return hr,
        };
        if id == IID_ASSOCIATIONS {
            return item_associations(&absolute, owner, out);
        }
        return super::wine_icons::pidl_extractor(&absolute, iid, out);
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn folder_name(
    this: *mut Folder,
    child: *const u8,
    flags: u32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let root = match ComObj::inner(this).snapshot() {
        Ok(root) => root,
        Err(hr) => return hr,
    };
    let list = if child.is_null() {
        root.to_vec()
    } else {
        match combined(&root, child) {
            Ok(list) => list,
            Err(hr) => return hr,
        }
    };
    let parsing = flags & 0x8000 != 0;
    let in_folder = flags & 1 != 0;
    let display = if is_computer(&list) {
        if parsing {
            COMPUTER_PARSE_NAME
        } else {
            "This PC"
        }
        .to_owned()
    } else if list == [0, 0] && (!parsing || in_folder) {
        "Desktop".to_owned()
    } else {
        let Some(name) = filesystem_path(&list) else {
            return E_INVALIDARG;
        };
        if parsing && !in_folder {
            name
        } else {
            let mut leaf = shell_item_leaf_name(&name);
            let file = matches!(
                last_offset(&list).and_then(|i| list.get(i + 2)).copied(),
                Some(PT_VALUE | 0x36)
            );
            if file && !parsing && (in_folder || flags == 0) {
                if let Some(extension) = hidden_extension(&leaf) {
                    leaf.truncate(leaf.len() - extension.len());
                }
            }
            leaf
        }
    };
    write_strret(out, &display)
}

// shfldr_fs.c defaults to visible extensions. Ask the read-only shell
// settings API so explicit ShowExtensions preferences apply to both the
// display label and SetNameOf, without creating any registry keys.
fn extension_tail(leaf: &str) -> Option<&str> {
    let (stem, suffix) = leaf.rsplit_once('.')?;
    if leaf.starts_with('.') || suffix.is_empty() || suffix.contains(' ') {
        return None;
    }
    Some(&leaf[stem.len()..])
}

unsafe fn hidden_extension(leaf: &str) -> Option<&str> {
    let extension = extension_tail(leaf)?;
    const SSF_SHOWEXTENSIONS: u32 = 2;
    let mut settings = SSF_SHOWEXTENSIONS;
    let saved = crate::teb::last_error();
    super::SHGetSettings((&mut settings as *mut u32).cast(), SSF_SHOWEXTENSIONS);
    crate::teb::set_last_error(saved);
    (settings & SSF_SHOWEXTENSIONS == 0).then_some(extension)
}

const INVALID_COMPONENT: &str = r#"\/:*?"<>|"#;
const ERROR_CANCELLED: u32 = 1223;

fn device_component(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let Some(digit) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    else {
        return false;
    };
    matches!(
        digit,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
    )
}

unsafe extern "win64" fn folder_rename(
    this: *mut Folder,
    _owner: HWND,
    child: *const u8,
    name: LPCWSTR,
    flags: u32,
    out: *mut *mut u8,
) -> HRESULT {
    use crate::kernel32::file::{GetFileAttributesExW, MoveFileExW};
    write_null_out(out);
    if name.is_null() {
        return E_INVALIDARG;
    }
    let mut item = match single_child(child) {
        Ok(item) => item,
        Err(hr) => return hr,
    };
    let state = ComObj::inner(this);
    if state.clsid == CLSID_COMPUTER || item[2] == PT_GUID {
        log::warn!(
            "IShellFolder::SetNameOf cannot rename virtual item type {:#x}",
            item[2]
        );
        return E_FAIL;
    }
    if file_names(&item).is_none() {
        return E_INVALIDARG;
    }
    let mut units = match input_units(name as usize, 256) {
        Ok(text) => text,
        Err(hr) => return hr,
    };
    let Ok(mut new_name) = String::from_utf16(&units) else {
        return E_INVALIDARG;
    };
    if new_name
        .chars()
        .any(|c| c < ' ' || INVALID_COMPONENT.contains(c))
    {
        // shfldr_fs.c rejects invalid shell edit characters before moving.
        return hresult_from_win32(ERROR_CANCELLED);
    }
    if new_name.is_empty() || new_name.ends_with([' ', '.']) || device_component(&new_name) {
        return hresult_from_win32(err::ERROR_INVALID_NAME);
    }
    let root = match state.snapshot() {
        Ok(root) => root,
        Err(hr) => return hr,
    };
    let Some(parent) = filesystem_path(&root) else {
        return E_INVALIDARG;
    };
    item.extend([0, 0]);
    let source = match combined(&root, item.as_ptr()) {
        Ok(list) => match filesystem_path(&list) {
            Some(path) => path,
            None => return E_INVALIDARG,
        },
        Err(hr) => return hr,
    };
    // A display-label rename supplies only what the caller could see.
    // Parsing names always supply the complete component instead.
    if flags & 0x8000 == 0 && matches!(item[2], PT_VALUE | 0x36) {
        let leaf = shell_item_leaf_name(&source);
        if let Some(extension) = hidden_extension(&leaf) {
            if extension
                .chars()
                .any(|c| c < ' ' || INVALID_COMPONENT.contains(c))
            {
                return E_INVALIDARG;
            }
            units.extend(extension.encode_utf16());
            if units.len() > 255 {
                return hresult_from_win32(super::ERROR_FILENAME_EXCED_RANGE);
            }
            new_name.push_str(extension);
        }
    }
    let destination = format!("{}\\{new_name}", parent.trim_end_matches('\\'));
    if destination.encode_utf16().count() > 32767 {
        return hresult_from_win32(super::ERROR_FILENAME_EXCED_RANGE);
    }
    let (Some(src), Some(dst)) = (
        crate::path::to_host(&source),
        crate::path::to_host(&destination),
    ) else {
        return E_FAIL;
    };
    // A mount can override even one component. Never cross a mount boundary
    // or silently turn a rename into copy-and-delete.
    if src.parent() != dst.parent() {
        return hresult_from_win32(err::ERROR_ACCESS_DENIED);
    }
    let source = to_wide_z(&source);
    let destination = to_wide_z(&destination);
    let mut data = [0u8; 592];
    if GetFileAttributesExW(source.as_ptr(), 0, data.as_mut_ptr()) == FALSE {
        return E_FAIL;
    }
    let directory = data.as_ptr().cast::<u32>().read_unaligned() & FILE_ATTRIBUTE_DIRECTORY != 0;
    // Prepare the new relative ID before the mutation, so allocation failure
    // cannot turn a completed rename into an ambiguous result.
    let id = if out.is_null() {
        null_mut()
    } else {
        super::write_u16_z(data.as_mut_ptr().add(44).cast(), &units, 260);
        let Some(bytes) = from_find_data(
            &data,
            SHCONTF_FOLDERS | SHCONTF_NONFOLDERS | SHCONTF_INCLUDEHIDDEN,
        ) else {
            return E_INVALIDARG;
        };
        let id = alloc_cotask_bytes(&bytes);
        if id.is_null() {
            return E_OUTOFMEMORY;
        }
        id
    };
    // This path uses the normal VFS sharing and protected-file checks.
    if MoveFileExW(source.as_ptr(), destination.as_ptr(), 0) == FALSE {
        super::ILFree(id);
        return E_FAIL;
    }
    if !out.is_null() {
        out.write_unaligned(id);
    }
    // No folder state, handle or sharing lock is held across notification.
    super::notify::renamed(&src, &dst, directory);
    S_OK
}

// IShellFolder2. The column order, storage property IDs and widths are from
// Wine 12.0-rc2 shfldr_{fs,desktop,mycomp}.c and dlls/shell32/shell32.rc.
// Map the two previously unnamed drive columns to PKEY_Capacity and
// PKEY_FreeSpace from Wine's include/propkey.h.
const FMTID_VOLUME: Guid = guid("9b174b35-40ff-11d2-a27e-00c04fc30871");
#[derive(Clone, Copy)]
struct Column {
    heading: &'static str,
    width: i32,
    pid: u32,
}

const FILE_COLUMNS: [Column; 5] = [
    Column {
        heading: "File",
        width: 15,
        pid: 10,
    },
    Column {
        heading: "Size",
        width: 10,
        pid: 12,
    },
    Column {
        heading: "Type",
        width: 10,
        pid: 4,
    },
    Column {
        heading: "Modified",
        width: 12,
        pid: 14,
    },
    Column {
        heading: "Attributes",
        width: 5,
        pid: 13,
    },
];
const DRIVE_COLUMNS: [Column; 4] = [
    FILE_COLUMNS[0],
    FILE_COLUMNS[2],
    Column {
        heading: "Size",
        width: 10,
        pid: 0,
    },
    Column {
        heading: "Size available",
        width: 10,
        pid: 0,
    },
];

unsafe fn column(this: *mut Folder, index: u32) -> Option<Column> {
    let columns = if ComObj::inner(this).clsid == CLSID_COMPUTER {
        &DRIVE_COLUMNS[..]
    } else {
        &FILE_COLUMNS[..]
    };
    columns.get(index as usize).copied()
}

// None of these namespaces has a registered search provider. Follow the
// folder-specific HRESULT in shfldr_{desktop,fs,mycomp}.c and never publish
// an invented default CLSID or an enumerator for unavailable extensions.
unsafe extern "win64" fn default_search(this: *mut Folder, id: *mut Guid) -> HRESULT {
    if id.is_null() {
        return E_POINTER;
    }
    id.write_unaligned(Guid::ZERO);
    log::warn!(
        "IShellFolder2::GetDefaultSearchGUID has no search provider for {:?}",
        ComObj::inner(this).clsid
    );
    E_NOTIMPL
}

unsafe extern "win64" fn enum_searches(this: *mut Folder, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    log::warn!(
        "IShellFolder2::EnumSearches has no search provider for {:?}",
        ComObj::inner(this).clsid
    );
    E_NOTIMPL
}

unsafe extern "win64" fn default_column(
    _this: *mut Folder,
    reserved: u32,
    sort: *mut u32,
    display: *mut u32,
) -> HRESULT {
    if reserved != 0 || sort.is_null() || display.is_null() {
        return E_INVALIDARG;
    }
    // Both local view tables present the name first. CompareIDs uses names
    // as the default sort key within a PIDL type.
    sort.write_unaligned(0);
    display.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn column_state(this: *mut Folder, index: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(col) = column(this, index) else {
        return E_INVALIDARG;
    };
    let kind = if col.pid == 14 { 3 } else { 1 }; // SHCOLSTATE_TYPE_DATE or TYPE_STR
    out.write_unaligned(0x10 | kind); // SHCOLSTATE_ONBYDEFAULT
    S_OK
}

unsafe extern "win64" fn column_key(
    this: *mut Folder,
    index: u32,
    out: *mut super::PropertyKey,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(col) = column(this, index) else {
        return E_INVALIDARG;
    };
    let (fmtid, pid) = if col.pid == 0 {
        (FMTID_VOLUME, if index == 2 { 3 } else { 2 })
    } else {
        (super::FMTID_STORAGE, col.pid)
    };
    out.write_unaligned(super::PropertyKey {
        fmtid: fmtid.to_bytes(),
        pid,
    });
    S_OK
}

unsafe fn single_child(pidl: *const u8) -> Result<Vec<u8>, HRESULT> {
    let mut list = read_pidl_bytes(pidl).ok_or(E_INVALIDARG)?;
    if list.len() < 5 || word(&list, 0) as usize + 2 != list.len() {
        return Err(E_INVALIDARG);
    }
    list.truncate(list.len() - 2);
    Ok(list)
}

unsafe fn modified_text(item: &[u8]) -> Result<String, HRESULT> {
    use crate::kernel32::{
        string::{GetDateFormatW, GetTimeFormatW},
        time::{FileTimeToLocalFileTime, FileTimeToSystemTime},
    };
    let mut stamp = FILETIME::from_u64(0);
    if DosDateTimeToFileTime(word(item, 8), word(item, 10), &mut stamp) == FALSE {
        // A simple PIDL may have no timestamp. Do not fabricate a date for it.
        return Ok(String::new());
    }
    let mut local = FILETIME::from_u64(0);
    let mut time = SYSTEMTIME::default();
    if FileTimeToLocalFileTime(&stamp, &mut local) == FALSE
        || FileTimeToSystemTime(&local, &mut time) == FALSE
    {
        return Err(E_FAIL);
    }
    let mut date = [0u16; 128];
    let mut clock = [0u16; 128];
    // LOCALE_USER_DEFAULT, DATE_SHORTDATE and TIME_NOSECONDS.
    let d = GetDateFormatW(0x400, 1, &time, null(), date.as_mut_ptr(), 128);
    let t = GetTimeFormatW(0x400, 2, &time, null(), clock.as_mut_ptr(), 128);
    if d <= 0 || t <= 0 {
        return Err(E_FAIL);
    }
    Ok(format!(
        "{} {}",
        String::from_utf16_lossy(&date[..d as usize - 1]),
        String::from_utf16_lossy(&clock[..t as usize - 1])
    ))
}

unsafe fn drive_space(this: *mut Folder, child: *const u8, capacity: bool) -> Result<u64, HRESULT> {
    let item = single_child(child)?;
    if ComObj::inner(this).clsid != CLSID_COMPUTER
        || !matches!(item[2], 0x23 | 0x25 | 0x29 | PT_DRIVE1)
    {
        return Err(E_INVALIDARG);
    }
    let name = filesystem_path(&folder_child(this, child)?).ok_or(E_INVALIDARG)?;
    let (mut available, mut total) = (0, 0);
    if super::SHGetDiskFreeSpaceExW(
        to_wide_z(&name).as_ptr(),
        &mut available,
        &mut total,
        null_mut(),
    ) == FALSE
    {
        return Err(hresult_from_win32(crate::teb::last_error()));
    }
    Ok(if capacity { total } else { available })
}

unsafe fn details_text(
    this: *mut Folder,
    pidl: *const u8,
    index: u32,
    pid: u32,
) -> Result<String, HRESULT> {
    let item = single_child(pidl)?;
    let mut buf = [0u16; 260];
    if pid == 0 {
        let bytes = drive_space(this, pidl, index == 2)?;
        let bytes = i64::try_from(bytes).map_err(|_| E_FAIL)?;
        if crate::misc::shlwapi::StrFormatByteSizeW(bytes, buf.as_mut_ptr(), 260).is_null() {
            return Err(E_FAIL);
        }
        return Ok(crate::strings::from_wide(buf.as_ptr()));
    }
    let file = matches!(item[2], PT_VALUE | 0x36);
    let dir = matches!(item[2], PT_FOLDER | 0x35);
    if file || dir {
        file_names(&item).ok_or(E_INVALIDARG)?;
    } else if !matches!(item[2], PT_GUID | 0x23 | 0x25 | 0x29 | PT_DRIVE1) {
        return Err(E_INVALIDARG);
    }
    match pid {
        4 => Ok(super::describe_file_type(
            !file,
            &decode_pidl_item_fs_name(&item).unwrap_or_default(),
        )),
        12 if file => {
            let size = u32::from_le_bytes(item[4..8].try_into().map_err(|_| E_INVALIDARG)?);
            if crate::misc::shlwapi::StrFormatKBSizeW(i64::from(size), buf.as_mut_ptr(), 260)
                .is_null()
            {
                return Err(E_FAIL);
            }
            Ok(crate::strings::from_wide(buf.as_ptr()))
        }
        13 if file || dir => Ok(attribute_letters(word(&item, 12))),
        14 if file || dir => modified_text(&item),
        12..=14 => Ok(String::new()),
        _ => Err(E_INVALIDARG),
    }
}

unsafe fn write_strret(out: *mut u8, text: &str) -> HRESULT {
    let value = alloc_cotask_wide(text);
    if value.is_null() {
        return E_OUTOFMEMORY;
    }
    out.cast::<u32>().write_unaligned(0); // STRRET_WSTR
    out.add(8).cast::<LPWSTR>().write_unaligned(value);
    S_OK
}

unsafe extern "win64" fn folder_details(
    this: *mut Folder,
    child: *const u8,
    index: u32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(col) = column(this, index) else {
        return E_INVALIDARG;
    };
    // SHELLDETAILS is packed, with a Win64 STRRET at offset 8.
    let hr = if child.is_null() {
        write_strret(out.add(8), col.heading)
    } else if col.pid == 10 {
        if single_child(child).is_err() {
            return E_INVALIDARG;
        }
        folder_name(this, child, 1, out.add(8))
    } else {
        match details_text(this, child, index, col.pid) {
            Ok(text) => write_strret(out.add(8), &text),
            Err(hr) => hr,
        }
    };
    if hr >= 0 {
        out.cast::<i32>().write_unaligned(1); // LVCFMT_RIGHT
        out.add(4).cast::<i32>().write_unaligned(col.width);
    }
    hr
}

unsafe extern "win64" fn folder_details_ex(
    this: *mut Folder,
    child: *const u8,
    key: *const super::PropertyKey,
    out: *mut u8,
) -> HRESULT {
    use crate::misc::{ole32, oleaut32, propsys};
    if out.is_null() || key.is_null() {
        return E_INVALIDARG;
    }
    oleaut32::VariantInit(out);
    if single_child(child).is_err() {
        return E_INVALIDARG;
    }
    let property = key.read_unaligned();
    if property.fmtid == FMTID_VOLUME.to_bytes() && matches!(property.pid, 2 | 3) {
        let bytes = match drive_space(this, child, property.pid == 3) {
            Ok(value) => value,
            Err(hr) => return hr,
        };
        out.cast::<u16>().write_unaligned(21); // VT_UI8
        out.add(8).cast::<u64>().write_unaligned(bytes);
        return S_OK;
    }
    if property.fmtid == super::FMTID_STORAGE.to_bytes() && property.pid == 4 {
        let text = match details_text(this, child, 0, 4) {
            Ok(text) => text,
            Err(hr) => return hr,
        };
        let ptr = oleaut32::SysAllocString(to_wide_z(&text).as_ptr());
        if ptr.is_null() {
            return E_OUTOFMEMORY;
        }
        out.cast::<u16>().write_unaligned(8); // VT_BSTR
        out.add(8).cast::<LPWSTR>().write_unaligned(ptr);
        return S_OK;
    }
    // Use the existing IShellItem2 property path for typed metadata. In
    // particular it preserves full 64-bit file sizes and owns any strings.
    let absolute = match folder_child(this, child) {
        Ok(list) => list,
        Err(hr) => return hr,
    };
    let Some(name) = filesystem_path(&absolute) else {
        return E_INVALIDARG;
    };
    let mut item = null_mut();
    let hr = super::create_shell_item_for_pidl(
        absolute,
        name,
        crate::com::IID_IShellItem2.to_bytes().as_ptr(),
        &mut item,
    );
    if hr < 0 {
        return hr;
    }
    let Some(item) = ComPtr::from_raw(item) else {
        return E_NOINTERFACE;
    };
    let mut value = [0u8; 24];
    let hr = crate::com::com_call_slot(item.as_ptr(), 13, key as u64, value.as_mut_ptr() as u64, 0);
    if hr < 0 {
        return hr;
    }
    let result = if word(&value, 0) == 64 {
        // VT_FILETIME -> VT_DATE
        propsys::InitVariantFromFileTime(value.as_ptr().add(8).cast(), out)
    } else {
        propsys::PropVariantToVariant(value.as_ptr(), out)
    };
    ole32::PropVariantClear(value.as_mut_ptr());
    result
}

const SHCONTF_FOLDERS: u32 = 0x20;
const SHCONTF_NONFOLDERS: u32 = 0x40;
const SHCONTF_INCLUDEHIDDEN: u32 = 0x80;

struct Cursor {
    items: Arc<Vec<Vec<u8>>>,
    position: Mutex<usize>,
}
type EnumIdList = ComObj<Cursor>;

fn enumerator(items: Arc<Vec<Vec<u8>>>, position: usize) -> *mut c_void {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let vt = register_vtable_once(&VTABLE, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<Cursor> as *const () as usize,
            com_release::<Cursor> as *const () as usize,
            enum_next as *const () as usize,
            enum_skip as *const () as usize,
            enum_reset as *const () as usize,
            enum_clone as *const () as usize,
        ]
    });
    ComObj::new(
        vt,
        Cursor {
            items,
            position: Mutex::new(position),
        },
    )
    .cast()
}

unsafe extern "win64" fn enum_qi(
    this: *mut EnumIdList,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_ENUM_IDLIST])
}

unsafe extern "win64" fn enum_next(
    this: *mut EnumIdList,
    count: u32,
    out: *mut *mut u8,
    fetched: *mut u32,
) -> HRESULT {
    if !fetched.is_null() {
        fetched.write_unaligned(0);
    }
    if count == 0 {
        return S_OK;
    }
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if fetched.is_null() && count > 1 {
        return E_INVALIDARG;
    }
    let cursor = ComObj::inner(this);
    let mut pos = cursor.position.lock().unwrap_or_else(|e| e.into_inner());
    let n = (count as usize).min(cursor.items.len() - *pos);
    if n == 0 {
        return S_FALSE;
    }
    if inaccessible(out as usize, n * std::mem::size_of::<*mut u8>(), true).is_some() {
        return E_POINTER;
    }
    for (i, list) in cursor.items[*pos..*pos + n].iter().enumerate() {
        let ptr = alloc_cotask_bytes(list);
        if ptr.is_null() {
            for j in 0..i {
                super::ILFree(out.add(j).read_unaligned());
                write_null_out(out.add(j));
            }
            return E_OUTOFMEMORY;
        }
        out.add(i).write_unaligned(ptr);
    }
    *pos += n;
    if !fetched.is_null() {
        fetched.write_unaligned(n as u32);
    }
    // IEnumIDList in Wine returns S_OK for any nonempty batch.
    S_OK
}

unsafe extern "win64" fn enum_skip(this: *mut EnumIdList, count: u32) -> HRESULT {
    let cursor = ComObj::inner(this);
    let mut pos = cursor.position.lock().unwrap_or_else(|e| e.into_inner());
    let skipped = (count as usize).min(cursor.items.len() - *pos);
    *pos += skipped;
    if skipped == count as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_reset(this: *mut EnumIdList) -> HRESULT {
    *ComObj::inner(this)
        .position
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn enum_clone(this: *mut EnumIdList, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let cursor = ComObj::inner(this);
    let pos = *cursor.position.lock().unwrap_or_else(|e| e.into_inner());
    out.write_unaligned(enumerator(Arc::clone(&cursor.items), pos));
    S_OK
}

unsafe fn from_find_data(data: &[u8; 592], flags: u32) -> Option<Vec<u8>> {
    let attrs = data.as_ptr().cast::<u32>().read_unaligned();
    let dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
    let filter = if dir {
        SHCONTF_FOLDERS
    } else {
        SHCONTF_NONFOLDERS
    };
    if flags & filter == 0
        || attrs & FILE_ATTRIBUTE_HIDDEN != 0 && flags & SHCONTF_INCLUDEHIDDEN == 0
    {
        return None;
    }
    let units = read_wide_units_z(data.as_ptr().add(44).cast(), 260);
    let name = String::from_utf16(&units).ok()?;
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    let size = if dir {
        0
    } else {
        data.as_ptr().add(32).cast::<u32>().read_unaligned()
    };
    let mut list = Vec::new();
    append_pidl_fs_item(&mut list, &name, dir, size, attrs as u16);
    FileTimeToDosDateTime(
        data.as_ptr().add(20).cast(),
        list.as_mut_ptr().add(8).cast(),
        list.as_mut_ptr().add(10).cast(),
    );
    list.extend([0, 0]);
    Some(list)
}

unsafe fn enumerate(root: &[u8], flags: u32) -> Result<Vec<Vec<u8>>, HRESULT> {
    use crate::kernel32::file::{FindClose, FindFirstFileW, FindNextFileW, GetLogicalDrives};
    let mut items = Vec::new();
    if is_computer(root) {
        if flags & SHCONTF_FOLDERS != 0 {
            let drives = GetLogicalDrives();
            for i in 0..26 {
                if drives & (1 << i) != 0 {
                    let mut drive = Vec::new();
                    append_pidl_drive_item(&mut drive, b'A' + i);
                    drive.extend([0, 0]);
                    items.push(drive);
                }
            }
        }
        return Ok(items);
    }
    if flags & (SHCONTF_FOLDERS | SHCONTF_NONFOLDERS) == 0 {
        return Ok(items);
    }
    let desktop = root == [0, 0];
    if desktop && flags & SHCONTF_FOLDERS != 0 {
        items.push(computer_list());
    }
    let name = filesystem_path(root).ok_or(E_INVALIDARG)?;
    let pattern = to_wide_z(&format!("{}\\*", name.trim_end_matches('\\')));
    let mut data = [0u8; 592];
    let handle = FindFirstFileW(pattern.as_ptr(), data.as_mut_ptr());
    if handle == INVALID_HANDLE_VALUE {
        let e = crate::teb::last_error();
        if e == err::ERROR_FILE_NOT_FOUND
            || e == err::ERROR_NO_MORE_FILES
            || desktop && e == err::ERROR_PATH_NOT_FOUND
        {
            return Ok(items);
        }
        return Err(hresult_from_win32(e));
    }
    let mut budget = MAX_SELECTION_BYTES;
    let result = loop {
        if let Some(list) = from_find_data(&data, flags) {
            if list.len() > budget
                || items.len() >= MAX_SELECTION_ITEMS
                || items.try_reserve(1).is_err()
            {
                break Err(E_OUTOFMEMORY);
            }
            budget -= list.len();
            items.push(list);
        }
        if FindNextFileW(handle, data.as_mut_ptr()) == FALSE {
            let e = crate::teb::last_error();
            break if e == err::ERROR_NO_MORE_FILES {
                Ok(items)
            } else {
                Err(hresult_from_win32(e))
            };
        }
    };
    FindClose(handle);
    result
}

unsafe extern "win64" fn folder_enumerate(
    this: *mut Folder,
    _owner: HWND,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match ComObj::inner(this)
        .snapshot()
        .and_then(|root| enumerate(&root, flags))
    {
        Ok(items) => {
            out.write_unaligned(enumerator(Arc::new(items), 0));
            S_OK
        }
        Err(hr) => hr,
    }
}

// The Wine shell32.spec entries 86 and 87 are noname. Only the parent's
// ordinal table exposes them, never the implementation's Rust spelling.
pub(super) unsafe extern "win64" fn SHRegisterDragDrop(hwnd: HWND, target: *mut c_void) -> HRESULT {
    use crate::misc::ole32::{ole_initialized, OleInitialize, RegisterDragDrop};
    // COM apartments are thread-local. A process-wide flag would suppress
    // initialization on a second STA or after OleUninitialize.
    if !ole_initialized() {
        let hr = OleInitialize(null_mut());
        if hr < 0 {
            return hr;
        }
    }
    RegisterDragDrop(hwnd, target)
}

pub(super) unsafe extern "win64" fn SHRevokeDragDrop(hwnd: HWND) -> HRESULT {
    crate::misc::ole32::RevokeDragDrop(hwnd)
}

const IID_DROP_SOURCE: Guid = guid("00000121-0000-0000-c000-000000000046");
const DRAGDROP_S_DROP: HRESULT = 0x0004_0100;
const DRAGDROP_S_CANCEL: HRESULT = 0x0004_0101;
const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = 0x0004_0102;

unsafe extern "win64" fn source_qi(
    this: *mut ComObj<()>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_DROP_SOURCE])
}

unsafe extern "win64" fn source_continue(
    _this: *mut ComObj<()>,
    escape: BOOL,
    keys: u32,
) -> HRESULT {
    const BUTTONS: u32 = 0x01 | 0x02; // MK_LBUTTON | MK_RBUTTON
    if escape != FALSE {
        DRAGDROP_S_CANCEL
    } else if keys & BUTTONS == 0 {
        DRAGDROP_S_DROP
    } else {
        S_OK
    }
}

unsafe extern "win64" fn source_feedback(_this: *mut ComObj<()>, _effect: u32) -> HRESULT {
    DRAGDROP_S_USEDEFAULTCURSORS
}

fn new_drop_source() -> *mut ComObj<()> {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vt = register_vtable_once(&VTABLE, || {
        [
            source_qi as *const () as usize,
            com_add_ref::<()> as *const () as usize,
            com_release::<()> as *const () as usize,
            source_continue as *const () as usize,
            source_feedback as *const () as usize,
        ]
    });
    ComObj::new(vt, ())
}

pub unsafe extern "win64" fn SHDoDragDrop(
    _owner: HWND,
    data: *mut c_void,
    source: *mut c_void,
    allowed: u32,
    effect: *mut u32,
) -> HRESULT {
    use crate::misc::ole32::DoDragDrop;
    if !source.is_null() {
        return DoDragDrop(data, source, allowed, effect);
    }
    let source = new_drop_source();
    let hr = DoDragDrop(data, source.cast(), allowed, effect);
    ComObj::release(source);
    hr
}

#[cfg(test)]
mod tests {
    use super::super::{
        build_pidl_bytes_for_path, ILFindLastID, ILFree, SHCreateShellItem, SHGetIDListFromObject,
    };
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, CLSID_ShellItem, IID_IUnknown};
    use crate::misc::windows_storage;

    #[test]
    fn interface_probe_accepts_packed_tables_and_rejects_an_unreadable_release() {
        unsafe {
            assert_eq!(SHIsBadInterfacePtr(null(), 24), TRUE);
            let mut object = [0u8; 9];
            let mut table = [0u8; 25];
            let ptr = object.as_mut_ptr().add(1);
            let vt = table.as_mut_ptr().add(1);
            ptr.cast::<*const u8>().write_unaligned(vt);
            assert_eq!(SHIsBadInterfacePtr(ptr.cast(), 24), TRUE);
            vt.add(16)
                .cast::<usize>()
                .write_unaligned(SHGetDesktopFolder as *const () as usize);
            assert_eq!(SHIsBadInterfacePtr(ptr.cast(), 24), FALSE);
            assert_eq!(SHIsBadInterfacePtr(ptr.cast(), usize::MAX), TRUE);
            let mut folder = null_mut();
            assert_eq!(SHGetDesktopFolder(&mut folder), S_OK);
            assert_eq!(SHIsBadInterfacePtr(folder, 12 * 8), FALSE);
            com_call_release(folder);
        }
    }

    unsafe fn check_persisted(object: *mut c_void, expected: &[u8]) {
        let mut pidl = null_mut();
        assert_eq!(SHGetIDListFromObject(object, &mut pidl), S_OK);
        assert_ne!(pidl.cast_const(), expected.as_ptr());
        assert_eq!(read_pidl_bytes(pidl).as_deref(), Some(expected));
        ILFree(pidl);
    }

    #[test]
    fn shell_folder_bindings_resolve_by_name_and_verified_ordinals() {
        type CreateData =
            unsafe extern "win64" fn(*const u8, u32, *const *const u8, *mut *mut c_void) -> HRESULT;
        type GetId = unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut u8) -> HRESULT;
        type Create = unsafe extern "win64" fn(
            LPCWSTR,
            *const u8,
            *mut c_void,
            *const u8,
            *mut *mut c_void,
        ) -> HRESULT;
        let data: CreateData = CIDLData_CreateFromIDArray;
        let real: GetId = SHGetRealIDL;
        let create: Create = SHCoCreateInstance;
        for (name, ordinal, ptr) in [
            ("CIDLData_CreateFromIDArray", 83, data as *const ()),
            ("SHGetRealIDL", 98, real as *const ()),
            ("SHCoCreateInstance", 102, create as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("shell32.dll", ordinal), Some(ptr));
            assert_eq!(crate::lookup("shell32.dll", name), Some(ptr));
        }
        for (name, ptr) in [
            ("SHBindToParent", SHBindToParent as *const ()),
            (
                "SHBindToFolderIDListParent",
                SHBindToFolderIDListParent as *const (),
            ),
            ("SHBindToObject", SHBindToObject as *const ()),
            ("SHGetDesktopFolder", SHGetDesktopFolder as *const ()),
            ("SHGetDataFromIDListA", SHGetDataFromIDListA as *const ()),
            ("SHGetDataFromIDListW", SHGetDataFromIDListW as *const ()),
        ] {
            assert_eq!(crate::lookup("shell32.dll", name), Some(ptr));
        }
    }

    #[test]
    fn default_class_factory_passes_callback_arguments_and_holds_a_single_dll_reference() {
        use crate::com::IID_IClassFactory;
        unsafe extern "win64" fn construct(
            outer: *mut c_void,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if outer.is_null() || out.is_null() || !out.read_unaligned().is_null() {
                return E_INVALIDARG;
            }
            let calls = outer.cast::<u32>();
            calls.write_unaligned(calls.read_unaligned() + 1);
            let request = iid.read_unaligned();
            if request != IID_FOLDER && request != IID_IUnknown {
                return E_NOINTERFACE;
            }
            SHGetDesktopFolder(out)
        }
        type Create = unsafe extern "win64" fn(
            *const Guid,
            *mut *mut c_void,
            *const c_void,
            *mut u32,
            *const Guid,
        ) -> HRESULT;
        let new: Create = SHCreateDefClassObject;
        assert_eq!(
            crate::lookup_ordinal("shell32.dll", 70),
            Some(new as *const ())
        );
        assert_eq!(crate::lookup("shell32.dll", "SHCreateDefClassObject"), None);
        unsafe {
            let callback = construct as *const () as *const c_void;
            crate::com::register_vtable_ptrs(&[callback as usize]);
            let mut packed = [0xadu8; 6];
            let refs = packed.as_mut_ptr().add(1).cast::<u32>();
            refs.write_unaligned(27);
            let mut factory = null_mut();
            assert_eq!(
                new(&IID_IUnknown, &mut factory, callback, refs, null()),
                E_NOINTERFACE
            );
            assert_eq!(
                new(&IID_IClassFactory, &mut factory, null(), refs, null()),
                E_INVALIDARG
            );
            assert_eq!(refs.read_unaligned(), 27);
            assert_eq!(
                new(
                    &IID_IClassFactory,
                    &mut factory,
                    callback,
                    refs,
                    &IID_FOLDER
                ),
                S_OK
            );
            assert_eq!(refs.read_unaligned(), 28);
            let mut alias = null_mut();
            assert_eq!(com_call_qi(factory, &IID_IUnknown, &mut alias), S_OK);
            assert_eq!(alias, factory);
            assert_eq!(refs.read_unaligned(), 28);
            assert_eq!(com_call_release(alias), 1);
            assert_eq!(com_call_slot(factory, 4, 0, 0, 0), 0x8000_ffffu32 as i32);
            assert_eq!(com_call_slot(factory, 4, 1, 0, 0), S_OK);
            assert_eq!(ComObj::ref_count(factory.cast::<ComObj<Factory>>()), 2);
            assert_eq!(com_call_slot(factory, 4, 0, 0, 0), S_OK);
            assert_eq!(ComObj::ref_count(factory.cast::<ComObj<Factory>>()), 1);
            assert_eq!(refs.read_unaligned(), 28);
            let mut calls = 0u32;
            let mut result = factory;
            for (iid, expected_hr, expected_calls) in [
                (IID_FOLDER2, E_NOINTERFACE, 0),
                (IID_FOLDER, S_OK, 1),
                (IID_IUnknown, S_OK, 2),
            ] {
                assert_eq!(
                    com_call_slot(
                        factory,
                        3,
                        &mut calls as *mut _ as u64,
                        &iid as *const _ as u64,
                        &mut result as *mut _ as u64
                    ),
                    expected_hr
                );
                assert_eq!(calls, expected_calls);
                if expected_hr < 0 {
                    assert!(result.is_null());
                } else {
                    check_persisted(result, &[0, 0]);
                    com_call_release(result);
                }
            }
            assert_eq!(com_call_release(factory), 0);
            assert_eq!(refs.read_unaligned(), 27);
            assert_eq!((packed[0], packed[5]), (0xad, 0xad));
        }
    }

    #[test]
    fn shell_class_object_alias_returns_only_supported_class_factories() {
        use crate::com::IID_IClassFactory;
        type Lookup = unsafe extern "win64" fn(*const u8, *const u8, *mut *mut c_void) -> HRESULT;
        let get: Lookup = DllGetClassObject;
        assert_eq!(
            crate::lookup_ordinal("shell32.dll", 128),
            Some(get as *const ())
        );
        assert_eq!(
            crate::lookup("shell32.dll", "DllGetClassObject"),
            Some(get as *const ())
        );
        assert_eq!(crate::lookup("shell32.dll", "SHDllGetClassObject"), None);
        unsafe {
            let mut factory = 1usize as *mut c_void;
            let id = IID_IClassFactory.to_bytes();
            assert_eq!(
                get(Guid::ZERO.to_bytes().as_ptr(), id.as_ptr(), &mut factory),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(factory.is_null());
            let desktop = CLSID_DESKTOP.to_bytes();
            assert_eq!(
                crate::misc::ole32::CoGetClassObject(
                    desktop.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    null_mut(),
                    id.as_ptr(),
                    &mut factory
                ),
                S_OK
            );
            assert!(!factory.is_null());
            assert_eq!(com_call_release(factory), 0);
            assert_eq!(
                get(
                    desktop.as_ptr(),
                    IID_FOLDER.to_bytes().as_ptr(),
                    &mut factory
                ),
                E_NOINTERFACE
            );
            assert!(factory.is_null());
            for (class, requested) in [
                (CLSID_DESKTOP, IID_FOLDER),
                (CLSID_FS_FOLDER, IID_PERSIST_FOLDER2),
                (CLSID_COMPUTER, IID_FOLDER2),
                (CLSID_ShellItem, crate::com::IID_IShellItem2),
                (
                    guid("a07034fd-6caa-4954-ac3f-97a27216f98a"), // CLSID_QueryAssociations
                    guid("c46ca590-3c3f-11d2-bee6-0000f805ca57"),
                ),
            ] {
                assert_eq!(
                    get(class.to_bytes().as_ptr(), id.as_ptr(), &mut factory),
                    S_OK
                );
                let mut object = factory;
                assert_eq!(
                    com_call_slot(
                        factory,
                        3,
                        factory as u64,
                        &requested as *const _ as u64,
                        &mut object as *mut _ as u64
                    ),
                    CLASS_E_NOAGGREGATION
                );
                assert!(object.is_null());
                assert_eq!(
                    com_call_slot(
                        factory,
                        3,
                        0,
                        &requested as *const _ as u64,
                        &mut object as *mut _ as u64
                    ),
                    S_OK
                );
                assert!(!object.is_null());
                com_call_release(object);
                assert_eq!(com_call_release(factory), 0);
            }
        }
    }

    #[test]
    fn query_cancel_autoplay_moniker_preserves_the_class_target() {
        let entry: unsafe extern "win64" fn(*mut *mut c_void) -> HRESULT =
            SHCreateQueryCancelAutoPlayMoniker;
        assert_eq!(
            crate::lookup("shell32.dll", "SHCreateQueryCancelAutoPlayMoniker"),
            Some(entry as *const ())
        );
        unsafe {
            assert_eq!(entry(null_mut()), E_INVALIDARG);
            let mut packed = [0x8au8; 10];
            let slot = packed.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(entry(slot), S_OK);
            let moniker = slot.read_unaligned();
            assert_eq!((packed[0], packed[9]), (0x8a, 0x8a));
            let mut kind = 0u32;
            assert_eq!(
                com_call_slot(moniker, 22, &mut kind as *mut _ as u64, 0, 0),
                S_OK
            );
            assert_eq!(kind, 7); // MKSYS_CLASSMONIKER
            let mut class = Guid::ZERO;
            assert_eq!(
                com_call_slot(moniker, 3, &mut class as *mut _ as u64, 0, 0),
                S_OK
            );
            assert_eq!(class, guid("0000031a-0000-0000-c000-000000000046"));
            let mut target: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(moniker, 20, 0, 0, &mut target as *mut _ as u64),
                S_OK
            );
            assert!(crate::strings::from_wide(target)
                .eq_ignore_ascii_case("clsid:331f1768-05a9-4ddd-b86e-dae34ddc998a:"));
            crate::misc::ole32::CoTaskMemFree(target.cast());
            assert_eq!(com_call_release(moniker), 0);
        }
    }

    #[test]
    fn activation_desktop_identity_and_persistent_folder_ownership() {
        unsafe {
            let mut packed = [0xa5u8; 10];
            let out = packed.as_mut_ptr().add(1).cast::<*mut c_void>();
            let mut iid = [0u8; 17];
            iid[1..].copy_from_slice(&IID_FOLDER.to_bytes());
            let id = iid.as_ptr().add(1);
            assert_eq!(SHGetDesktopFolder(null_mut()), E_INVALIDARG);
            assert_eq!(
                SHCoCreateInstance(null(), null(), null_mut(), id, out),
                REGDB_E_CLASSNOTREG
            );
            assert!(out.read_unaligned().is_null());
            let desktop_id = to_wide_z("{00021400-0000-0000-C000-000000000046}");
            assert_eq!(
                SHCoCreateInstance(desktop_id.as_ptr(), null(), null_mut(), id, out),
                S_OK
            );
            let desktop = out.read_unaligned();
            assert!(!desktop.is_null());
            assert_eq!((packed[0], packed[9]), (0xa5, 0xa5));
            let mut again = null_mut();
            assert_eq!(windows_storage::SHGetDesktopFolder(&mut again), S_OK);
            assert_eq!(again, desktop);
            com_call_release(again);
            check_persisted(desktop, &[0, 0]);
            assert_eq!(
                SHCoCreateInstance(desktop_id.as_ptr(), null(), desktop, id, out),
                CLASS_E_NOAGGREGATION
            );
            assert!(out.read_unaligned().is_null());
            let item_class = CLSID_ShellItem.to_bytes();
            assert_eq!(
                SHCoCreateInstance(
                    desktop_id.as_ptr(),
                    item_class.as_ptr(),
                    null_mut(),
                    IID_IUnknown.to_bytes().as_ptr(),
                    out
                ),
                S_OK
            );
            let item = out.read_unaligned();
            assert_ne!(desktop, item);
            com_call_release(item);
            com_call_release(desktop);

            let mut persist = null_mut();
            assert_eq!(
                CoCreateInstance(
                    CLSID_FS_FOLDER.to_bytes().as_ptr(),
                    null_mut(),
                    1,
                    IID_PERSIST_FOLDER2.to_bytes().as_ptr(),
                    &mut persist
                ),
                S_OK
            );
            let mut cls = Guid::ZERO;
            assert_eq!(
                com_call_slot(persist, 3, &mut cls as *mut _ as u64, 0, 0),
                S_OK
            );
            assert!(cls == CLSID_FS_FOLDER);
            let file = build_pidl_bytes_for_path(r"C:\Alpha\file", false, 8, 0x20).unwrap();
            assert_eq!(
                com_call_slot(persist, 4, file.as_ptr() as u64, 0, 0),
                E_INVALIDARG
            );
            let mut root = build_pidl_bytes_for_path(r"C:\Alpha", true, 0, 0x10).unwrap();
            let expected = root.clone();
            assert_eq!(com_call_slot(persist, 4, root.as_ptr() as u64, 0, 0), S_OK);
            root.fill(0);
            let mut folder = null_mut();
            assert_eq!(com_call_qi(persist, &IID_FOLDER, &mut folder), S_OK);
            check_persisted(folder, &expected);
            let mut unknown = null_mut();
            assert_eq!(com_call_qi(persist, &IID_IUnknown, &mut unknown), S_OK);
            assert_eq!(unknown, folder);
            com_call_release(unknown);
            com_call_release(persist);
            assert_eq!(com_call_release(folder), 0);
        }
    }

    #[test]
    fn parent_borrows_last_child_and_roundtrips_real_selection() {
        unsafe {
            let mut bytes = vec![0xaa];
            bytes.extend(
                build_pidl_bytes_for_path(r"C:\Alpha\Béta.bin", false, 0x12345678, 0x21).unwrap(),
            );
            let list = bytes.as_ptr().add(1);
            let id = IID_FOLDER.to_bytes();
            let mut parent = null_mut();
            let mut packed = [0x5au8; 10];
            let last = packed.as_mut_ptr().add(1).cast::<*const u8>();
            assert_eq!(
                windows_storage::SHBindToParent(list, id.as_ptr(), &mut parent, last),
                S_OK
            );
            let child = last.read_unaligned();
            assert_eq!(child, ILFindLastID(list).cast_const());
            assert_eq!((packed[0], packed[9]), (0x5a, 0x5a));
            let expected = build_pidl_bytes_for_path(r"C:\Alpha", true, 0, 0x10).unwrap();
            check_persisted(parent, &expected);
            let mut real = null_mut();
            assert_eq!(SHGetRealIDL(parent, child, &mut real), S_OK);
            assert_eq!(read_pidl_bytes(real).as_deref(), Some(&bytes[1..]));
            assert_ne!(real.cast_const(), list);
            ILFree(real);
            let mut item = null_mut();
            assert_eq!(SHCreateShellItem(null(), parent, child, &mut item), S_OK);
            check_persisted(item, &bytes[1..]);
            com_call_release(item);

            let mut mask = super::super::SFGAO_FILESYSTEM
                | super::super::SFGAO_FOLDER
                | super::super::SFGAO_READONLY;
            assert_eq!(
                com_call_slot(parent, 9, 1, last as u64, &mut mask as *mut _ as u64),
                S_OK
            );
            assert_eq!(
                mask,
                super::super::SFGAO_FILESYSTEM | super::super::SFGAO_READONLY
            );
            let mut raw = [0x55u8; 274];
            let ret = raw.as_mut_ptr().add(1);
            assert_eq!(
                com_call_slot(parent, 11, child as u64, 0x8000, ret as u64),
                S_OK
            );
            assert_eq!(ret.cast::<u32>().read_unaligned(), 0);
            let name = ret.add(8).cast::<LPWSTR>().read_unaligned();
            assert_eq!(crate::strings::from_wide(name), r"C:\Alpha\Béta.bin");
            crate::misc::ole32::CoTaskMemFree(name.cast());

            let mut data = null_mut();
            assert_eq!(
                CIDLData_CreateFromIDArray(expected.as_ptr(), 1, last.cast_const(), &mut data),
                S_OK
            );
            check_persisted(data, &bytes[1..]);
            com_call_release(data);
            assert_eq!(
                CIDLData_CreateFromIDArray(expected.as_ptr(), 1, null(), &mut data),
                E_INVALIDARG
            );
            assert!(data.is_null());
            assert_eq!(
                SHBindToObject(null_mut(), list, null_mut(), id.as_ptr(), &mut item),
                hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert!(item.is_null());
            assert_eq!(
                windows_storage::SHBindToObject(
                    null_mut(),
                    expected.as_ptr(),
                    null_mut(),
                    id.as_ptr(),
                    &mut item
                ),
                S_OK
            );
            check_persisted(item, &expected);
            com_call_release(item);
            assert_eq!(com_call_release(parent), 0);
        }
    }

    #[test]
    fn folder_associations_bind_the_selected_extension_without_assuming_registration() {
        unsafe {
            let list =
                build_pidl_bytes_for_path(r"C:\Selection\part.one.shellquery", false, 0, 0x20)
                    .unwrap();
            let mut folder = null_mut();
            let mut child = null();
            assert_eq!(
                SHBindToParent(
                    list.as_ptr(),
                    IID_FOLDER.to_bytes().as_ptr(),
                    &mut folder,
                    &mut child
                ),
                S_OK
            );
            let mut result = folder;
            let two = [child, child];
            assert_eq!(
                com_call_slot_raw(
                    folder,
                    10,
                    &[
                        0,
                        2,
                        two.as_ptr() as u64,
                        &IID_ASSOCIATIONS as *const _ as u64,
                        0,
                        &mut result as *mut _ as u64
                    ]
                )
                .unwrap() as HRESULT,
                E_NOINTERFACE
            );
            assert!(result.is_null());
            let query = child_ui_object(folder, child, &IID_ASSOCIATIONS).unwrap();
            com_call_release(folder);
            let mut count = 0u32;
            let mut requested = 0u32;
            let hr = crate::misc::shlwapi::AssocQueryStringW(
                0,
                1,
                to_wide_z(".shellquery").as_ptr(),
                null(),
                null_mut(),
                &mut count,
            );
            let actual = com_call_slot_raw(
                query.as_ptr(),
                4,
                &[0, 1, 0, 0, &mut requested as *mut _ as u64],
            )
            .unwrap() as HRESULT;
            assert_eq!(actual, hr);
            assert_eq!(requested, count);
            assert_eq!(
                query.query_interface(&IID_IUnknown).unwrap().as_ptr(),
                query.as_ptr()
            );
        }
    }

    #[test]
    fn shortcut_persistence_keeps_identity_and_target_separate_and_rejects_bad_reinitialization() {
        unsafe {
            let root = build_pidl_bytes_for_path(r"C:\Links\Alias", true, 0, 0x10).unwrap();
            let destination =
                build_pidl_bytes_for_path(r"C:\Targets\Source", true, 0, 0x10).unwrap();
            let folder = create_folder(CLSID_FS_FOLDER, None);
            let mut persist = null_mut();
            assert_eq!(
                com_call_qi(folder, &IID_PERSIST_FOLDER3, &mut persist),
                S_OK
            );
            let mut record = [0u8; TARGET_INFO_SIZE + 2];
            let input = record.as_mut_ptr().add(1);
            input
                .cast::<*const u8>()
                .write_unaligned(destination.as_ptr());
            input.add(TARGET_CSIDL).cast::<i32>().write_unaligned(-1);
            input
                .add(TARGET_ATTRIBUTES)
                .cast::<u32>()
                .write_unaligned(0x10);
            let mut output = [0x91u8; TARGET_INFO_SIZE + 2];
            let out = output.as_mut_ptr().add(1);
            let initialize = |id: *const u8| com_call_slot(persist, 6, 0, id as u64, input as u64);
            let get = || com_call_slot(persist, 7, out as u64, 0, 0);
            assert_eq!(com_call_slot(persist, 7, 0, 0, 0), E_POINTER);
            assert_eq!(get(), E_FAIL);
            assert!(out.cast::<*mut u8>().read_unaligned().is_null());
            assert_eq!(initialize(root.as_ptr()), S_OK);
            check_persisted(folder, &root);
            assert_eq!(get(), S_OK);
            assert_eq!((output[0], output[TARGET_INFO_SIZE + 1]), (0x91, 0x91));
            let target = out.cast::<*mut u8>().read_unaligned();
            assert_ne!(target.cast_const(), destination.as_ptr());
            assert_eq!(read_pidl_bytes(target).unwrap(), destination);
            ILFree(target);
            assert_eq!(
                crate::strings::read_wide_z(out.add(TARGET_NAME).cast(), 260),
                r"C:\Targets\Source"
            );
            assert_eq!(out.add(TARGET_PROVIDER).cast::<u16>().read_unaligned(), 0);
            assert_eq!(
                out.add(TARGET_ATTRIBUTES).cast::<u32>().read_unaligned(),
                0x10
            );
            assert_eq!(out.add(TARGET_CSIDL).cast::<i32>().read_unaligned(), -1);
            // A nonempty parsing name takes precedence over the target PIDL.
            crate::strings::write_wide_z(
                input.add(TARGET_NAME).cast(),
                260,
                r"C:\Targets\Override",
            );
            assert_eq!(initialize(root.as_ptr()), S_OK);
            assert_eq!(get(), S_OK);
            let target = out.cast::<*mut u8>().read_unaligned();
            assert_eq!(
                filesystem_path(&read_pidl_bytes(target).unwrap()).as_deref(),
                Some(r"C:\Targets\Override")
            );
            ILFree(target);
            // A recognized CSIDL takes precedence over both fields.
            input
                .add(TARGET_CSIDL)
                .cast::<i32>()
                .write_unaligned(0x05 | TRACK_TARGET);
            assert_eq!(initialize(root.as_ptr()), S_OK);
            input.add(TARGET_PROVIDER).cast::<u16>().write_unaligned(65);
            assert_eq!(
                initialize(destination.as_ptr()),
                hresult_from_win32(err::ERROR_NOT_SUPPORTED)
            );
            input.add(TARGET_PROVIDER).cast::<u16>().write_unaligned(0);
            input.add(TARGET_CSIDL).cast::<i32>().write_unaligned(0xfe);
            assert_eq!(initialize(destination.as_ptr()), E_INVALIDARG);
            check_persisted(folder, &root);
            assert_eq!(get(), S_OK);
            let target = out.cast::<*mut u8>().read_unaligned();
            assert_eq!(
                filesystem_path(&read_pidl_bytes(target).unwrap()),
                current_csidl(5, false).ok()
            );
            ILFree(target);
            assert_eq!(
                out.add(TARGET_CSIDL).cast::<i32>().read_unaligned(),
                0x05 | TRACK_TARGET
            );
            assert_eq!(
                com_call_slot(persist, 6, 0, destination.as_ptr() as u64, 0),
                S_OK
            );
            check_persisted(folder, &destination);
            assert_eq!(get(), E_FAIL);
            assert!(out.cast::<*mut u8>().read_unaligned().is_null());
            assert_eq!(out.add(TARGET_CSIDL).cast::<i32>().read_unaligned(), -1);
            com_call_release(persist);
            assert_eq!(com_call_release(folder), 0);

            let desktop = desktop_folder();
            assert_eq!(
                com_call_qi(desktop, &IID_PERSIST_FOLDER3, &mut persist),
                E_NOINTERFACE
            );
            assert!(persist.is_null());
            com_call_release(desktop);
        }
    }

    #[test]
    fn filesystem_name_limits_share_identity_and_return_owned_invalid_characters() {
        unsafe {
            let mut desktop = null_mut();
            assert_eq!(SHGetDesktopFolder(&mut desktop), S_OK);
            let mut limits = null_mut();
            assert_eq!(com_call_qi(desktop, &IID_ITEM_LIMITS, &mut limits), S_OK);
            let mut identity = null_mut();
            assert_eq!(com_call_qi(limits, &IID_IUnknown, &mut identity), S_OK);
            assert_eq!(identity, desktop);
            com_call_release(identity);
            let mut outputs = [0xccu8; 18];
            let valid = outputs.as_mut_ptr().add(1).cast::<LPWSTR>();
            let invalid = valid.add(1);
            assert_eq!(
                com_call_slot(limits, 3, valid as u64, invalid as u64, 0),
                S_OK
            );
            assert!(valid.read_unaligned().is_null());
            let blocked = invalid.read_unaligned();
            assert_eq!(crate::strings::from_wide(blocked), r#"\/:*?"<>|"#);
            crate::misc::ole32::CoTaskMemFree(blocked.cast());
            assert_eq!((outputs[0], outputs[17]), (0xcc, 0xcc));
            let max = valid.cast::<i32>();
            assert_eq!(com_call_slot(limits, 4, 0, max as u64, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(
                    limits,
                    4,
                    to_wide_z("part.txt").as_ptr() as u64,
                    max as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(max.read_unaligned(), 255);
            com_call_release(limits);
            let computer = computer_list();
            let mut folder = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    desktop,
                    5,
                    &[
                        computer.as_ptr() as u64,
                        0,
                        &IID_FOLDER as *const _ as u64,
                        &mut folder as *mut *mut c_void as u64
                    ]
                ),
                Some(S_OK as u64)
            );
            assert_eq!(
                com_call_qi(folder, &IID_ITEM_LIMITS, &mut limits),
                E_NOINTERFACE
            );
            assert!(limits.is_null());
            com_call_release(folder);
            com_call_release(desktop);
        }
    }

    #[test]
    fn fixed_folder_roots_and_absent_search_providers_fail_without_changing_identity() {
        unsafe {
            for (class, root) in [
                (CLSID_DESKTOP, vec![0, 0]),
                (CLSID_COMPUTER, computer_list()),
            ] {
                let mut folder = null_mut();
                assert_eq!(
                    create_folder_instance(&class, &IID_FOLDER2, null_mut(), &mut folder),
                    Some(S_OK)
                );
                let mut persist = null_mut();
                assert_eq!(
                    com_call_qi(folder, &IID_PERSIST_FOLDER2, &mut persist),
                    S_OK
                );
                let target = build_pidl_bytes_for_path(r"C:\Changed", true, 0, 0x10).unwrap();
                assert_eq!(
                    com_call_slot(persist, 4, target.as_ptr() as u64, 0, 0),
                    E_NOTIMPL
                );
                check_persisted(folder, &root);
                com_call_release(persist);
                let mut id = IID_FOLDER;
                let mut objects = folder;
                assert_eq!(com_call_slot(folder, 13, 0, 0, 0), E_POINTER);
                assert_eq!(
                    com_call_slot(folder, 13, &mut id as *mut _ as u64, 0, 0),
                    E_NOTIMPL
                );
                assert_eq!(id, Guid::ZERO);
                assert_eq!(com_call_slot(folder, 14, 0, 0, 0), E_POINTER);
                assert_eq!(
                    com_call_slot(folder, 14, &mut objects as *mut _ as u64, 0, 0),
                    E_NOTIMPL
                );
                assert!(objects.is_null());
                assert_eq!(
                    com_call_slot_raw(
                        folder,
                        12,
                        &[
                            0,
                            computer_list().as_ptr() as u64,
                            to_wide_z("New name").as_ptr() as u64,
                            0,
                            0
                        ]
                    )
                    .unwrap() as HRESULT,
                    E_FAIL
                );
                com_call_release(folder);
            }
        }
    }

    #[test]
    fn computer_columns_publish_capacity_and_available_bytes_for_a_mounted_volume() {
        unsafe {
            let dir = std::env::temp_dir();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\", &dir);
            let folder = create_folder(CLSID_COMPUTER, Some(computer_list()));
            let mut drive = Vec::new();
            append_pidl_drive_item(&mut drive, b'Q');
            drive.extend([0, 0]);
            let mut total = 0;
            assert_eq!(
                super::super::SHGetDiskFreeSpaceExW(
                    to_wide_z(r"Q:\").as_ptr(),
                    null_mut(),
                    &mut total,
                    null_mut()
                ),
                TRUE
            );
            for (index, pid) in [(2, 3), (3, 2)] {
                let mut key = super::super::PropertyKey {
                    fmtid: [0; 16],
                    pid: 0,
                };
                assert_eq!(
                    com_call_slot(folder, 19, index, &mut key as *mut _ as u64, 0),
                    S_OK
                );
                assert_eq!(key.fmtid, FMTID_VOLUME.to_bytes());
                assert_eq!(key.pid, pid);
                let mut buf = [0x47u8; 26];
                let var = buf.as_mut_ptr().add(1);
                assert_eq!(
                    com_call_slot(
                        folder,
                        17,
                        drive.as_ptr() as u64,
                        &key as *const _ as u64,
                        var as u64
                    ),
                    S_OK
                );
                assert_eq!(var.cast::<u16>().read_unaligned(), 21);
                let value = var.add(8).cast::<u64>().read_unaligned();
                if index == 2 {
                    assert_eq!(value, total);
                } else {
                    assert!(value <= total);
                }
                assert_eq!((buf[0], buf[25]), (0x47, 0x47));
                assert_eq!(
                    com_call_slot(
                        folder,
                        17,
                        computer_list().as_ptr() as u64,
                        &key as *const _ as u64,
                        var as u64
                    ),
                    E_INVALIDARG
                );
                assert_eq!(var.cast::<u16>().read_unaligned(), 0);
            }
            com_call_release(folder);
        }
    }

    unsafe fn verify_file_selection(folder: *mut c_void, source: *const u8) {
        use crate::com::{IID_ISequentialStream, IID_IStream};
        let mut objects: *mut c_void = null_mut();
        assert_eq!(
            com_call_slot(
                folder,
                4,
                0,
                SHCONTF_NONFOLDERS as u64,
                &mut objects as *mut _ as u64
            ),
            S_OK
        );
        let mut ids = [null_mut::<u8>(); 2];
        assert_eq!(
            com_call_slot(objects, 3, 2, ids.as_mut_ptr() as u64, 0),
            E_INVALIDARG
        );
        let mut count = 0u32;
        assert_eq!(
            com_call_slot(
                objects,
                3,
                2,
                ids.as_mut_ptr() as u64,
                &mut count as *mut _ as u64
            ),
            S_OK
        );
        assert_eq!(count, 2);
        let mut names = ids.map(|id| decode_pidl_item_fs_name(&single_child(id).unwrap()).unwrap());
        names.sort();
        assert_eq!(names, ["occupied.txt", "source.txt"]);
        for id in ids {
            ILFree(id);
        }
        assert_eq!(
            com_call_slot(
                objects,
                3,
                1,
                ids.as_mut_ptr() as u64,
                &mut count as *mut _ as u64
            ),
            S_FALSE
        );
        assert_eq!(count, 0);
        assert_eq!(com_call_release(objects), 0);

        let mut parsed: *mut u8 = null_mut();
        let name = to_wide_z("source.txt");
        let mut requested = super::super::SFGAO_FILESYSTEM;
        let mut eaten = 17u32;
        assert_eq!(
            com_call_slot_raw(
                folder,
                3,
                &[
                    0,
                    0,
                    name.as_ptr() as u64,
                    &mut eaten as *mut _ as u64,
                    &mut parsed as *mut _ as u64,
                    &mut requested as *mut _ as u64
                ]
            )
            .unwrap() as HRESULT,
            S_OK
        );
        assert_eq!((eaten, requested), (0, super::super::SFGAO_FILESYSTEM));
        assert_eq!(
            com_call_slot(folder, 7, 0, source as u64, parsed as u64),
            S_OK
        );
        for (iid, hr) in [
            (IID_DATA_OBJECT, E_NOINTERFACE),
            (IID_IStream, S_OK),
            (IID_ISequentialStream, S_OK),
        ] {
            let mut stream = folder;
            assert_eq!(
                com_call_slot_raw(
                    folder,
                    6,
                    &[
                        parsed as u64,
                        0,
                        &iid as *const _ as u64,
                        &mut stream as *mut _ as u64
                    ]
                )
                .unwrap() as HRESULT,
                hr
            );
            if hr < 0 {
                assert!(stream.is_null());
                continue;
            }
            let mut bytes = [0xeeu8; 8];
            let mut read = 0u32;
            assert_eq!(
                com_call_slot(
                    stream,
                    3,
                    bytes.as_mut_ptr().add(1) as u64,
                    6,
                    &mut read as *mut _ as u64
                ),
                S_OK
            );
            assert_eq!(read, 6);
            assert_eq!(bytes, *b"\xeesource\xee");
            assert_eq!(
                com_call_slot(stream, 4, bytes.as_ptr() as u64, 1, 0),
                0x8003_0005u32 as HRESULT
            );
            assert_eq!(com_call_release(stream), 0);
        }
        ILFree(parsed);
    }

    #[test]
    fn compare_ids_sort_columns_use_raw_values_name_ties_and_signed_success_codes() {
        let item = |name: &str, size: u32, attr: u16, stamp: u16| {
            let mut id = vec![0x55];
            append_pidl_fs_item(&mut id, name, attr & 0x10 != 0, size, attr);
            id[9..11].copy_from_slice(&stamp.to_le_bytes());
            id.extend([0, 0]);
            id
        };
        let a = item("a.txt", u32::MAX, 1, 0x5a22);
        let b = item("b.exe", 1, 32, 0x5a23);
        let c = item("a.txt", 1, 32, 0x5a23);
        let dir = item("z.dir", 0, 0x10, 0);
        unsafe {
            let mut folder = null_mut();
            assert_eq!(SHGetDesktopFolder(&mut folder), S_OK);
            let compare = |col, a: &[u8], b: &[u8]| {
                com_call_slot(
                    folder,
                    7,
                    col,
                    a.as_ptr().add(1) as u64,
                    b.as_ptr().add(1) as u64,
                )
            };
            assert_eq!(compare(0, &a, &b), 0xffff);
            for col in 1..=4 {
                assert_eq!(compare(col, &a, &b), 1);
                assert_eq!(compare(col, &b, &a), 0xffff);
                assert_eq!(compare(col, &dir, &a), 0xffff);
                assert_eq!(compare(col, &a, &a), 0);
            }
            assert_eq!(compare(1, &c, &b), 0xffff); // equal size, name tie-break
            assert_eq!(compare(0x1000_0000, &a, &c), 0);
            assert_ne!(compare(0x8000_0000, &a, &c), 0);
            for unsupported in [5, 0xffff, 0x8000_0001, 0x2000_0000] {
                assert_eq!(compare(unsupported, &a, &b), E_INVALIDARG);
            }
            com_call_release(folder);
        }
    }

    #[test]
    fn display_extension_uses_only_the_final_suffix_of_a_non_dot_name() {
        assert_eq!(extension_tail("report.final.DAT"), Some(".DAT"));
        assert_eq!(extension_tail("図.資料"), Some(".資料"));
        for name in ["name", ".hidden", ".hidden.old", "name.", "foo.a b"] {
            assert_eq!(extension_tail(name), None);
        }
    }

    #[test]
    fn set_name_moves_only_a_valid_child_under_its_own_parent_without_replacement() {
        // Create a private fixture. All failure paths are exercised against
        // that fixture and must leave its source and occupied target intact.
        use std::fs;
        let key = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("shell-rename-{}-{key}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("source.txt");
        let occupied = dir.join("occupied.txt");
        let target = dir.join("renamed.txt");
        fs::write(&source, b"source").unwrap();
        fs::write(&occupied, b"occupied").unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ShellRename", &dir);
        unsafe {
            let list =
                build_pidl_bytes_for_path(r"Q:\ShellRename\source.txt", false, 0, 0x20).unwrap();
            let mut folder = null_mut();
            let mut child = null();
            assert_eq!(
                SHBindToParent(
                    list.as_ptr(),
                    IID_FOLDER.to_bytes().as_ptr(),
                    &mut folder,
                    &mut child
                ),
                S_OK
            );
            verify_file_selection(folder, child);
            let rename = |name: &str, out: &mut *mut u8| {
                let text = to_wide_z(name);
                com_call_slot_raw(
                    folder,
                    12,
                    &[
                        0,
                        child as u64,
                        text.as_ptr() as u64,
                        0x8000,
                        out as *mut _ as u64,
                    ],
                )
                .unwrap() as HRESULT
            };
            let mut renamed = 1usize as *mut u8;
            assert_eq!(
                rename(&"x".repeat(256), &mut renamed),
                hresult_from_win32(super::super::ERROR_FILENAME_EXCED_RANGE)
            );
            assert!(renamed.is_null());
            assert_eq!(
                com_call_slot_raw(
                    folder,
                    12,
                    &[0, child as u64, u64::MAX, 0, &mut renamed as *mut _ as u64]
                )
                .unwrap() as HRESULT,
                E_INVALIDARG
            );
            assert!(renamed.is_null());
            assert_eq!(
                rename(r"..\outside.txt", &mut renamed),
                hresult_from_win32(ERROR_CANCELLED)
            );
            assert!(renamed.is_null());
            for reserved in ["NUL.txt", "com1", ".", "folder.", "LPT²"] {
                assert_eq!(
                    rename(reserved, &mut renamed),
                    hresult_from_win32(err::ERROR_INVALID_NAME)
                );
                assert!(renamed.is_null());
            }
            assert_eq!(rename("occupied.txt", &mut renamed), E_FAIL);
            assert_eq!(fs::read(&occupied).unwrap(), b"occupied");
            assert_eq!(fs::read(&source).unwrap(), b"source");
            assert_eq!(rename("renamed.txt", &mut renamed), S_OK);
            assert!(!source.exists());
            assert_eq!(fs::read(&target).unwrap(), b"source");
            let item = single_child(renamed).unwrap();
            assert_eq!(
                decode_pidl_item_fs_name(&item).as_deref(),
                Some("renamed.txt")
            );
            assert_eq!(item[4..8], 6u32.to_le_bytes());
            ILFree(renamed);
            com_call_release(folder);
        }
        fs::remove_file(&occupied).unwrap();
        fs::remove_file(&target).unwrap();
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn folder2_details_have_packed_headers_columns_and_owned_values() {
        use crate::misc::{oleaut32::VariantClear, shlwapi::StrRetToBufW};
        unsafe {
            let list = build_pidl_bytes_for_path(r"C:\Alpha\doc.txt", false, 1537, 0x21).unwrap();
            let mut parent = null_mut();
            let mut last = null();
            assert_eq!(
                SHBindToParent(
                    list.as_ptr(),
                    IID_FOLDER2.to_bytes().as_ptr(),
                    &mut parent,
                    &mut last
                ),
                S_OK
            );
            let mut sort = 99u32;
            let mut display = 99u32;
            assert_eq!(
                com_call_slot(
                    parent,
                    15,
                    0,
                    &mut sort as *mut _ as u64,
                    &mut display as *mut _ as u64
                ),
                S_OK
            );
            assert_eq!((sort, display), (0, 0));
            let mut state = 0u32;
            assert_eq!(
                com_call_slot(parent, 16, 3, &mut state as *mut _ as u64, 0),
                S_OK
            );
            assert_eq!(state, 0x13);
            assert_eq!(
                com_call_slot(parent, 16, 5, &mut state as *mut _ as u64, 0),
                E_INVALIDARG
            );
            let mut buf = [0xabu8; 282];
            let details = buf.as_mut_ptr().add(1);
            for (child, column, width, expected) in [
                (null(), 3, 12, "Modified"),
                (last, 0, 15, "doc.txt"),
                (last, 1, 10, "2 KB"),
                (last, 2, 10, "Text Document"),
                (last, 4, 5, "RA"),
            ] {
                assert_eq!(
                    com_call_slot(parent, 18, child as u64, column, details as u64),
                    S_OK
                );
                assert_eq!(details.cast::<i32>().read_unaligned(), 1);
                assert_eq!(details.add(4).cast::<i32>().read_unaligned(), width);
                let mut value = [0u16; 260];
                assert_eq!(
                    StrRetToBufW(details.add(8), child, value.as_mut_ptr(), 260),
                    S_OK
                );
                assert_eq!(crate::strings::from_wide(value.as_ptr()), expected);
                assert_eq!((buf[0], buf[281]), (0xab, 0xab));
            }
            assert_eq!(
                com_call_slot(parent, 18, list.as_ptr() as u64, 1, details as u64),
                E_INVALIDARG
            );
            let mut key_buf = [0xbbu8; 22];
            let key = key_buf
                .as_mut_ptr()
                .add(1)
                .cast::<super::super::PropertyKey>();
            let mut variant_buf = [0xccu8; 26];
            let variant = variant_buf.as_mut_ptr().add(1);
            for (column, pid, text) in [(0, 10, "doc.txt"), (2, 4, "Text Document")] {
                assert_eq!(com_call_slot(parent, 19, column, key as u64, 0), S_OK);
                let prop = key.read_unaligned();
                assert_eq!(prop.fmtid, super::super::FMTID_STORAGE.to_bytes());
                assert_eq!(prop.pid, pid);
                assert_eq!(
                    com_call_slot(parent, 17, last as u64, key as u64, variant as u64),
                    S_OK
                );
                assert_eq!(variant.cast::<u16>().read_unaligned(), 8);
                let string = variant.add(8).cast::<LPWSTR>().read_unaligned();
                assert_eq!(crate::strings::from_wide(string), text);
                assert_eq!(VariantClear(variant), S_OK);
                assert_eq!((key_buf[0], key_buf[21]), (0xbb, 0xbb));
                assert_eq!((variant_buf[0], variant_buf[25]), (0xcc, 0xcc));
            }
            assert_eq!(
                com_call_slot(parent, 17, 0, key as u64, variant as u64),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(parent, 19, 5, key as u64, 0), E_INVALIDARG);
            assert_eq!(com_call_release(parent), 0);
        }
    }

    #[test]
    fn binding_and_real_id_fail_without_returning_stale_pointers() {
        unsafe {
            let empty = [0u8; 2];
            let invalid = [1u8, 0, 0, 0];
            let mut out = null_mut();
            let mut last = empty.as_ptr();
            let iid = IID_FOLDER.to_bytes();
            assert_eq!(
                SHBindToParent(null(), iid.as_ptr(), &mut out, &mut last),
                E_INVALIDARG
            );
            assert!(last.is_null());
            assert_eq!(
                SHBindToParent(invalid.as_ptr(), iid.as_ptr(), &mut out, &mut last),
                E_INVALIDARG
            );
            assert!(last.is_null() && out.is_null());
            assert_eq!(
                windows_storage::SHBindToFolderIDListParent(
                    null_mut(),
                    empty.as_ptr(),
                    iid.as_ptr(),
                    &mut out,
                    &mut last
                ),
                S_OK
            );
            assert_eq!(last, empty.as_ptr());
            let mut unsupported = out;
            assert_eq!(
                SHBindToParent(
                    empty.as_ptr(),
                    Guid::ZERO.to_bytes().as_ptr(),
                    &mut unsupported,
                    &mut last
                ),
                E_NOINTERFACE
            );
            assert!(unsupported.is_null() && last.is_null());
            let mut real = empty.as_ptr().cast_mut();
            assert_eq!(SHGetRealIDL(out, invalid.as_ptr(), &mut real), E_INVALIDARG);
            assert!(real.is_null());
            assert_eq!(SHGetRealIDL(out, null(), null_mut()), E_POINTER);
            com_call_release(out);
        }
    }

    #[test]
    fn find_data_respects_odd_offsets_short_names_and_buffer_sizes() {
        unsafe {
            let mut folder = null_mut();
            assert_eq!(SHGetDesktopFolder(&mut folder), S_OK);
            let mut plain = vec![0x33, 0, 0, PT_VALUE, 0];
            plain.extend(0x9876_5432u32.to_le_bytes());
            let date = ((2023 - 1980) << 9) | (11 << 5) | 19u16;
            let time = (10 << 11) | (33 << 5) | 15u16;
            plain.extend(date.to_le_bytes());
            plain.extend(time.to_le_bytes());
            plain.extend(0x21u16.to_le_bytes());
            plain.extend(b"long name.txt\0LONGNA~1.TXT\0");
            let cb = (plain.len() - 1) as u16;
            plain[1..3].copy_from_slice(&cb.to_le_bytes());
            plain.extend([0, 0]);
            let item = plain.as_ptr().add(1);
            let mut raw = [0x5au8; 594];
            let dest = raw.as_mut_ptr().add(1);
            assert_eq!(
                SHGetDataFromIDListW(folder, item, 1, dest.cast(), 591),
                E_INVALIDARG
            );
            assert_eq!(
                SHGetDataFromIDListA(folder, item, 2, dest.cast(), 320),
                E_INVALIDARG
            );
            assert_eq!(
                SHGetDataFromIDListA(null_mut(), item, 1, dest.cast(), 320),
                E_INVALIDARG
            );
            assert!(raw.iter().all(|&x| x == 0x5a));
            assert_eq!(
                SHGetDataFromIDListA(folder, item, 1, dest.cast(), 320),
                S_OK
            );
            assert_eq!(dest.cast::<u32>().read_unaligned(), 0x21);
            assert_eq!(dest.add(32).cast::<u32>().read_unaligned(), 0x9876_5432);
            assert_eq!(&raw[45..59], b"long name.txt\0");
            assert_eq!(&raw[305..318], b"LONGNA~1.TXT\0");
            assert_eq!((raw[0], raw[321]), (0x5a, 0x5a));
            let mut ft = FILETIME::from_u64(0);
            assert_eq!(DosDateTimeToFileTime(date, time, &mut ft), TRUE);
            assert_eq!(dest.add(20).cast::<u64>().read_unaligned(), ft.to_u64());
            assert_eq!(
                SHGetDataFromIDListW(folder, item, 1, dest.cast(), 592),
                S_OK
            );
            assert_eq!(
                crate::strings::from_wide(dest.add(564).cast()),
                "LONGNA~1.TXT"
            );
            let mut unicode = Vec::new();
            append_pidl_fs_item(&mut unicode, "日本語.bin", false, 2, 0x20);
            unicode.extend([0, 0]);
            assert_eq!(
                SHGetDataFromIDListW(folder, unicode.as_ptr(), 1, dest.cast(), 592),
                S_OK
            );
            assert_eq!(crate::strings::from_wide(dest.add(44).cast()), "日本語.bin");
            assert_eq!(dest.add(564).cast::<u16>().read_unaligned(), 0);
            assert_eq!((raw[0], raw[593]), (0x5a, 0x5a));
            assert_eq!(
                SHGetDataFromIDListW(folder, computer_list().as_ptr(), 3, dest.cast(), 20),
                S_OK
            );
            assert_eq!(&raw[5..21], &CLSID_MY_COMPUTER_BYTES);
            com_call_release(folder);
        }
    }

    #[test]
    fn virtual_computer_parses_and_enumerates_owned_drive_ids() {
        unsafe {
            let mut desktop = null_mut();
            assert_eq!(SHGetDesktopFolder(&mut desktop), S_OK);
            let mut computer_id: *mut u8 = null_mut();
            let mut eaten = 123u32;
            let mut attrs = u32::MAX;
            let name = to_wide_z(COMPUTER_PARSE_NAME);
            assert_eq!(
                com_call_slot_raw(
                    desktop,
                    3,
                    &[
                        0,
                        0,
                        name.as_ptr() as u64,
                        &mut eaten as *mut _ as u64,
                        &mut computer_id as *mut _ as u64,
                        &mut attrs as *mut _ as u64
                    ]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(eaten, 0);
            assert_eq!(attrs, COMPUTER_ATTRIBUTES);
            let mut computer: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    desktop,
                    5,
                    &[
                        computer_id as u64,
                        0,
                        &IID_FOLDER as *const _ as u64,
                        &mut computer as *mut _ as u64
                    ]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            ILFree(computer_id);
            com_call_release(desktop);
            check_persisted(computer, &computer_list());

            let mut cursor: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    computer,
                    4,
                    0,
                    SHCONTF_FOLDERS as u64,
                    &mut cursor as *mut _ as u64
                ),
                S_OK
            );
            com_call_release(computer);
            let mut clone: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(cursor, 6, &mut clone as *mut _ as u64, 0, 0),
                S_OK
            );
            let mut ids = [null_mut::<u8>(); 26];
            assert_eq!(
                com_call_slot(cursor, 3, 2, ids.as_mut_ptr() as u64, 0),
                E_INVALIDARG
            );
            let mut fetched = 99u32;
            assert_eq!(
                com_call_slot(
                    cursor,
                    3,
                    26,
                    ids.as_mut_ptr() as u64,
                    &mut fetched as *mut _ as u64
                ),
                S_OK
            );
            assert!((1..=26).contains(&fetched));
            let batch = &ids[..fetched as usize];
            assert!(batch.iter().any(|&p| *p.add(3) == b'C'));
            let mut other: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(clone, 3, 1, &mut other as *mut _ as u64, 0),
                S_OK
            );
            assert_ne!(other, batch[0]);
            assert_eq!(read_pidl_bytes(other), read_pidl_bytes(batch[0]));
            ILFree(other);
            for &p in batch {
                ILFree(p);
            }
            assert_eq!(
                com_call_slot(cursor, 3, 1, &mut other as *mut _ as u64, 0),
                S_FALSE
            );
            assert!(other.is_null());
            assert_eq!(com_call_slot(clone, 5, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(clone, 4, 27, 0, 0), S_FALSE);
            com_call_release(clone);
            com_call_release(cursor);
        }
    }

    #[test]
    fn drag_source_button_state_and_ordinal_visibility() {
        unsafe {
            use crate::misc::ole32::{ole_initialized, OleUninitialize};
            for (ordinal, name, ptr) in [
                (86, "SHRegisterDragDrop", SHRegisterDragDrop as *const ()),
                (87, "SHRevokeDragDrop", SHRevokeDragDrop as *const ()),
            ] {
                assert_eq!(crate::lookup_ordinal("shell32.dll", ordinal), Some(ptr));
                assert_eq!(crate::lookup("shell32.dll", name), None);
                assert_eq!(crate::lookup("shell32.dll", &format!("#{ordinal}")), None);
            }
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", 88),
                Some(SHDoDragDrop as *const ())
            );
            assert_eq!(
                crate::lookup("shell32.dll", "SHDoDragDrop"),
                Some(SHDoDragDrop as *const ())
            );
            let source = new_drop_source().cast();
            let mut same = null_mut();
            assert_eq!(com_call_qi(source, &IID_DROP_SOURCE, &mut same), S_OK);
            assert_eq!(same, source);
            com_call_release(same);
            assert_eq!(com_call_slot(source, 3, 1, 3, 0), DRAGDROP_S_CANCEL);
            assert_eq!(com_call_slot(source, 3, 0, 1, 0), S_OK);
            assert_eq!(com_call_slot(source, 3, 0, 2, 0), S_OK);
            assert_eq!(com_call_slot(source, 3, 0, 0x10, 0), DRAGDROP_S_DROP);
            assert_eq!(
                com_call_slot(source, 4, 1, 0, 0),
                DRAGDROP_S_USEDEFAULTCURSORS
            );

            let was_initialized = ole_initialized();
            let invalid_hwnd = 0x8004_0102u32 as HRESULT;
            assert_eq!(SHRegisterDragDrop(null_mut(), null_mut()), invalid_hwnd);
            assert!(ole_initialized());
            assert_eq!(SHRevokeDragDrop(null_mut()), invalid_hwnd);
            let mut effect = 0;
            assert_eq!(
                SHDoDragDrop(null_mut(), null_mut(), source, 1, &mut effect),
                E_INVALIDARG
            );
            assert_eq!(
                SHDoDragDrop(null_mut(), null_mut(), null_mut(), 1, &mut effect),
                E_INVALIDARG
            );
            assert_eq!(com_call_release(source), 0);
            if !was_initialized {
                OleUninitialize();
            }
        }
    }

    #[test]
    fn ordinal_display_names_select_the_parsing_or_last_component_name() {
        unsafe {
            for (slot, entry) in [
                (15, ILGetDisplayName as *const ()),
                (186, ILGetDisplayNameEx as *const ()),
            ] {
                assert_eq!(crate::lookup_ordinal("shell32.dll", slot), Some(entry));
            }
            assert_eq!(crate::lookup("shell32.dll", "ILGetDisplayName"), None);
            assert_eq!(crate::lookup("shell32.dll", "ILGetDisplayNameEx"), None);
            let path = r"C:\Alpha\élément.txt";
            let list = build_pidl_bytes_for_path(path, false, 5, 0x20).unwrap();
            let mut buf = [0xabu8; 522];
            let out = buf.as_mut_ptr().add(1).cast();
            assert_eq!(ILGetDisplayName(null(), out), FALSE);
            assert_eq!(ILGetDisplayName(list.as_ptr(), out), TRUE);
            assert_eq!(crate::strings::from_wide(out), path);
            for kind in [1, 2] {
                assert_eq!(
                    ILGetDisplayNameEx(null_mut(), list.as_ptr(), out, kind),
                    TRUE
                );
                assert_eq!(crate::strings::from_wide(out), "élément.txt");
            }
            assert_eq!((buf[0], buf[521]), (0xab, 0xab));
        }
    }

    #[test]
    fn expandable_folder_calls_extension_and_releases_the_info_interface() {
        type Info = ComObj<(HRESULT, u32)>;
        unsafe extern "win64" fn info_flags(this: *mut Info, out: *mut u32) -> HRESULT {
            let (hr, flags) = *ComObj::inner(this);
            out.write_unaligned(flags);
            hr
        }
        unsafe extern "win64" fn get_info(
            this: *mut ComObj<*mut Info>,
            owner: HWND,
            n: u32,
            items: *const *const u8,
            iid: *const Guid,
            reserved: *mut u32,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if !owner.is_null()
                || n != 1
                || items.is_null()
                || items.read_unaligned().is_null()
                || !reserved.is_null()
                || iid.read_unaligned() != IID_QUERY_INFO
            {
                return E_INVALIDARG;
            }
            let info = *ComObj::inner(this);
            if info.is_null() {
                return E_NOINTERFACE;
            }
            ComObj::add_ref(info);
            out.write_unaligned(info.cast());
            S_OK
        }
        static FOLDER: OnceLock<[usize; 11]> = OnceLock::new();
        static INFO: OnceLock<[usize; 5]> = OnceLock::new();
        let folder_vt = register_vtable_once(&FOLDER, || {
            let mut table = [0; 11];
            table[10] = get_info as *const () as usize;
            table
        });
        let info_vt = register_vtable_once(&INFO, || {
            [
                0,
                com_add_ref::<(HRESULT, u32)> as *const () as usize,
                com_release::<(HRESULT, u32)> as *const () as usize,
                0,
                info_flags as *const () as usize,
            ]
        });
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 195),
            Some(SHIsExpandableFolder as *const ())
        );
        assert_eq!(crate::lookup("shlwapi.dll", "SHIsExpandableFolder"), None);
        unsafe {
            let list = computer_list();
            let folder = ComObj::new(folder_vt, null_mut::<Info>());
            assert_eq!(SHIsExpandableFolder(folder.cast(), null()), E_INVALIDARG);
            assert_eq!(SHIsExpandableFolder(folder.cast(), list.as_ptr()), S_FALSE);
            for (hr, flags, expected) in [(S_OK, 2, S_OK), (S_OK, 4, S_FALSE), (E_FAIL, 2, E_FAIL)]
            {
                let info = ComObj::new(info_vt, (hr, flags));
                (*folder).inner = info;
                assert_eq!(SHIsExpandableFolder(folder.cast(), list.as_ptr()), expected);
                assert_eq!(ComObj::release(info), 0);
            }
            ComObj::release(folder);
        }
    }
}
