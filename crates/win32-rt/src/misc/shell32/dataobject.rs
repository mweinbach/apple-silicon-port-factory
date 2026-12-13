//! Shell selection transfer. Adapted from Wine 12.0-rc2 dlls/shell32/
//! shellitem.c (Copyright 2008 Vincent Povirk for CodeWeavers),
//! dataobject.c and clipboard.c (Copyright 1998–2000 Juergen Schmied).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    decode_pidl_bytes_to_path, dropfiles::GlobalView, items::return_interface, read_pidl_bytes,
    DragQueryFileW, SHCreateItemFromParsingName, SHCreateItemWithParent, SHCreateShellItemArray,
    SHCreateStdEnumFmtEtc, MAX_SELECTION_BYTES, MAX_SELECTION_ITEMS,
};
use crate::com::{
    com_add_ref, com_call_slot, com_call_slot_raw, com_release, guid, qi_helper,
    register_vtable_once, write_null_out, ComObj, ComPtr, Guid,
};
use crate::kernel32::memory::{inaccessible, GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
use crate::misc::ole32::ReleaseStgMedium;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};

pub(super) const IID_DATA_OBJECT: Guid = guid("0000010e-0000-0000-c000-000000000046");
const CF_HDROP: u16 = 15;
const DV_E_FORMATETC: HRESULT = 0x8004_0064u32 as i32;
const DV_E_TYMED: HRESULT = 0x8004_0069u32 as i32;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;
const DATA_S_SAMEFORMATETC: HRESULT = 0x0004_0130;
const OLE_E_ADVISENOTSUPPORTED: HRESULT = 0x8004_0003u32 as i32;
const TYMED_HGLOBAL: u32 = 1;
const DOGIF_NO_HDROP: u32 = 2;
const DOGIF_ONLY_IF_ONE: u32 = 8;

// FORMATETC is 32 bytes on Win64. The target device is null, dwAspect is
// DVASPECT_CONTENT, lindex is -1, and tymed is TYMED_HGLOBAL.
fn format(cf: u16) -> [u64; 4] {
    [cf as u64, 0, 0xffff_ffff_0000_0001, TYMED_HGLOBAL as u64]
}

fn registered_format(name: &str) -> u16 {
    let name = to_wide_z(name);
    unsafe { crate::user32::misc::RegisterClipboardFormatW(name.as_ptr()) as u16 }
}

unsafe fn with_global(object: *mut c_void, cf: u16, f: impl FnOnce(HANDLE) -> HRESULT) -> HRESULT {
    if cf == 0 {
        return DV_E_FORMATETC;
    }
    let descriptor = format(cf);
    let mut medium = [0u64; 3];
    let hr = com_call_slot(
        object,
        3,
        descriptor.as_ptr() as u64,
        medium.as_mut_ptr() as u64,
        0,
    );
    if hr < 0 {
        return hr;
    }
    let hr = if medium[0] as u32 != TYMED_HGLOBAL || medium[1] == 0 {
        DV_E_TYMED
    } else {
        f(medium[1] as HANDLE)
    };
    // An external IDataObject may supply a non-null pUnkForRelease.
    ReleaseStgMedium(medium.as_mut_ptr().cast());
    hr
}

// CIDA offsets point into one HGLOBAL. Walk every SHITEMID with an explicit
// end bound before passing any pointer to the general shell PIDL routines.
unsafe fn cida_pointers(view: &GlobalView) -> Result<Vec<*const u8>, HRESULT> {
    let count = view.word::<u32>(0).ok_or(E_FAIL)? as usize;
    if count > MAX_SELECTION_ITEMS || view.size > MAX_SELECTION_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    let header_size = (count + 2) * 4;
    if count == 0 || header_size > view.size {
        return Err(E_FAIL);
    }
    let mut pointers = Vec::new();
    pointers
        .try_reserve_exact(count + 1)
        .map_err(|_| E_OUTOFMEMORY)?;
    let mut decoded_bytes = 0usize;
    for i in 0..=count {
        let offset = view.word::<u32>(4 + i * 4).ok_or(E_FAIL)? as usize;
        if offset < header_size || offset >= view.size {
            return Err(E_FAIL);
        }
        let mut pos = offset;
        loop {
            let cb = view.word::<u16>(pos).ok_or(E_FAIL)? as usize;
            if cb == 0 {
                break;
            }
            if cb < 2 || pos - offset + cb > 0x10_0000 {
                return Err(E_FAIL);
            }
            pos += cb;
        }
        decoded_bytes += pos - offset + 2;
        if decoded_bytes > MAX_SELECTION_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        pointers.push(view.data.add(offset));
    }
    Ok(pointers)
}

pub(super) unsafe fn with_cida(
    object: *mut c_void,
    f: impl FnOnce(*const u8, &[*const u8]) -> HRESULT,
) -> HRESULT {
    with_global(object, registered_format("Shell IDList Array"), |handle| {
        let Some(view) = GlobalView::lock(handle) else {
            return E_FAIL;
        };
        match cida_pointers(&view) {
            Ok(pointers) => f(pointers[0], &pointers[1..]),
            Err(hr) => hr,
        }
    })
}

pub unsafe extern "win64" fn SHCreateShellItemArrayFromDataObject(
    object: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if object.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    with_cida(object, |parent, children| {
        let mut array = null_mut();
        let hr = SHCreateShellItemArray(
            parent,
            null_mut(),
            children.len() as u32,
            children.as_ptr(),
            &mut array,
        );
        if hr < 0 {
            return hr;
        }
        return_interface(array, iid, out)
    })
}

pub unsafe extern "win64" fn SHGetItemFromDataObject(
    object: *mut c_void,
    flags: u32,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if object.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    let only_one = flags & DOGIF_ONLY_IF_ONE != 0;
    let hr = with_cida(object, |parent, children| {
        if only_one && children.len() != 1 {
            return E_FAIL;
        }
        SHCreateItemWithParent(parent, null_mut(), children[0], iid, out)
    });
    if hr >= 0 || flags & DOGIF_NO_HDROP != 0 {
        return hr;
    }
    with_global(object, CF_HDROP, |handle| {
        let count = DragQueryFileW(handle, u32::MAX, null_mut(), 0);
        if count == 0 || (only_one && count != 1) {
            return E_FAIL;
        }
        let len = DragQueryFileW(handle, 0, null_mut(), 0);
        if len == 0 || len == u32::MAX {
            return E_FAIL;
        }
        let mut path = vec![0u16; len as usize + 1];
        if DragQueryFileW(handle, 0, path.as_mut_ptr(), len + 1) != len {
            return E_FAIL;
        }
        SHCreateItemFromParsingName(path.as_ptr(), null_mut(), iid, out)
    })
}

struct Selection {
    formats: Mutex<Vec<(u16, Arc<[u8]>)>>,
    inner: Option<ComPtr>,
}
type DataObject = ComObj<Selection>;

impl Selection {
    unsafe fn bytes(&self, desc: *const u8) -> Option<Arc<[u8]>> {
        if desc.is_null() || desc.add(24).cast::<u32>().read_unaligned() & TYMED_HGLOBAL == 0 {
            return None;
        }
        let cf = desc.cast::<u16>().read_unaligned();
        self.formats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find_map(|(id, data)| (*id == cf).then(|| Arc::clone(data)))
    }

    unsafe fn delegate(&self, slot: usize, args: &[u64], failure: HRESULT) -> HRESULT {
        self.inner
            .as_ref()
            .and_then(|inner| com_call_slot_raw(inner.as_ptr(), slot, args))
            .map_or(failure, |hr| hr as HRESULT)
    }
}

unsafe extern "win64" fn data_qi(
    this: *mut DataObject,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_DATA_OBJECT])
}

unsafe extern "win64" fn data_get(
    this: *mut DataObject,
    desc: *const u8,
    medium: *mut u8,
) -> HRESULT {
    if desc.is_null() || medium.is_null() {
        return E_POINTER;
    }
    let selection = ComObj::inner(this);
    let Some(bytes) = selection.bytes(desc) else {
        return selection.delegate(3, &[desc as u64, medium as u64], DV_E_FORMATETC);
    };
    let handle = GlobalAlloc(0x42, bytes.len());
    if handle.is_null() {
        return E_OUTOFMEMORY;
    }
    if !bytes.is_empty() {
        let dest = GlobalLock(handle).cast::<u8>();
        if dest.is_null() {
            GlobalFree(handle);
            return E_OUTOFMEMORY;
        }
        dest.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        GlobalUnlock(handle);
    }
    medium.cast::<u32>().write_unaligned(TYMED_HGLOBAL);
    medium.add(8).cast::<HANDLE>().write_unaligned(handle);
    medium.add(16).cast::<HANDLE>().write_unaligned(null_mut());
    S_OK
}

unsafe extern "win64" fn data_get_here(
    this: *mut DataObject,
    desc: *const u8,
    medium: *mut u8,
) -> HRESULT {
    if desc.is_null() || medium.is_null() {
        return E_POINTER;
    }
    let selection = ComObj::inner(this);
    let Some(bytes) = selection.bytes(desc) else {
        return selection.delegate(4, &[desc as u64, medium as u64], DV_E_FORMATETC);
    };
    if medium.cast::<u32>().read_unaligned() != TYMED_HGLOBAL {
        return DV_E_TYMED;
    }
    let Some(view) = GlobalView::lock(medium.add(8).cast::<HANDLE>().read_unaligned()) else {
        return DV_E_TYMED;
    };
    if view.size < bytes.len() {
        return STG_E_MEDIUMFULL;
    }
    view.data
        .cast_mut()
        .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
    S_OK
}

unsafe extern "win64" fn data_query(this: *mut DataObject, desc: *const u8) -> HRESULT {
    if desc.is_null() {
        return E_POINTER;
    }
    let selection = ComObj::inner(this);
    if selection.bytes(desc).is_some() {
        S_OK
    } else {
        selection.delegate(5, &[desc as u64], S_FALSE)
    }
}

unsafe extern "win64" fn data_canonical(
    this: *mut DataObject,
    desc: *const u8,
    out: *mut u8,
) -> HRESULT {
    if desc.is_null() || out.is_null() {
        return E_POINTER;
    }
    let selection = ComObj::inner(this);
    if selection.bytes(desc).is_none() && selection.inner.is_some() {
        return selection.delegate(6, &[desc as u64, out as u64], DV_E_FORMATETC);
    }
    out.add(8).cast::<HANDLE>().write_unaligned(null_mut());
    DATA_S_SAMEFORMATETC
}

unsafe extern "win64" fn data_set(
    this: *mut DataObject,
    desc: *const u8,
    medium: *mut u8,
    transfer: BOOL,
) -> HRESULT {
    if desc.is_null() || medium.is_null() {
        return E_POINTER;
    }
    let selection = ComObj::inner(this);
    if desc.add(24).cast::<u32>().read_unaligned() & TYMED_HGLOBAL == 0
        || medium.cast::<u32>().read_unaligned() != TYMED_HGLOBAL
    {
        return selection.delegate(
            7,
            &[desc as u64, medium as u64, transfer as u64],
            DV_E_TYMED,
        );
    }
    let cf = desc.cast::<u16>().read_unaligned();
    let bytes = {
        let Some(view) = GlobalView::lock(medium.add(8).cast::<HANDLE>().read_unaligned()) else {
            return DV_E_TYMED;
        };
        if view.size > MAX_SELECTION_BYTES {
            return E_OUTOFMEMORY;
        }
        Arc::<[u8]>::from(std::slice::from_raw_parts(view.data, view.size))
    };
    {
        let mut formats = selection.formats.lock().unwrap_or_else(|e| e.into_inner());
        let existing = formats
            .iter()
            .filter(|(id, _)| *id != cf)
            .map(|(_, data)| data.len())
            .sum::<usize>();
        if bytes.len() > MAX_SELECTION_BYTES.saturating_sub(existing) {
            return E_OUTOFMEMORY;
        }
        if let Some((_, data)) = formats.iter_mut().find(|(id, _)| *id == cf) {
            *data = bytes;
        } else {
            formats.push((cf, bytes));
        }
    }
    // Drop the HGLOBAL lock and the selection mutex before a release callback.
    if transfer != FALSE {
        ReleaseStgMedium(medium.cast());
    }
    S_OK
}

unsafe extern "win64" fn data_enum(
    this: *mut DataObject,
    direction: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let selection = ComObj::inner(this);
    if direction != 1 {
        return selection.delegate(8, &[direction as u64, out as u64], E_NOTIMPL);
    }
    let mut formats = selection
        .formats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(id, _)| format(*id))
        .collect::<Vec<_>>();
    if let Some(inner) = &selection.inner {
        let mut en = null_mut();
        let hr = com_call_slot(inner.as_ptr(), 8, 1, &mut en as *mut _ as u64, 0);
        if hr >= 0 {
            if let Some(en) = ComPtr::from_raw(en) {
                // Clipboard format IDs are WORDs. Bound iteration even if a
                // guest enumerator never signals the end of its sequence.
                for _ in 0..=u16::MAX {
                    let mut desc = [0u64; 4];
                    let mut fetched = 0u32;
                    let hr = com_call_slot(
                        en.as_ptr(),
                        3,
                        1,
                        desc.as_mut_ptr() as u64,
                        &mut fetched as *mut _ as u64,
                    );
                    if hr != S_OK || fetched != 1 {
                        break;
                    }
                    if desc[1] != 0 {
                        // The target device belongs to the enumerator's caller.
                        crate::misc::ole32::CoTaskMemFree(desc[1] as *mut c_void);
                        continue;
                    }
                    if !formats.iter().any(|f| f[0] as u16 == desc[0] as u16) {
                        formats.push(desc);
                    }
                }
            }
        }
    }
    SHCreateStdEnumFmtEtc(formats.len() as u32, formats.as_ptr().cast(), out)
}

unsafe extern "win64" fn data_advise(
    this: *mut DataObject,
    desc: *const u8,
    flags: u32,
    sink: *mut c_void,
    connection: *mut u32,
) -> HRESULT {
    ComObj::inner(this).delegate(
        9,
        &[desc as u64, flags as u64, sink as u64, connection as u64],
        OLE_E_ADVISENOTSUPPORTED,
    )
}

unsafe extern "win64" fn data_unadvise(this: *mut DataObject, connection: u32) -> HRESULT {
    ComObj::inner(this).delegate(10, &[connection as u64], OLE_E_ADVISENOTSUPPORTED)
}

unsafe extern "win64" fn data_enum_advise(this: *mut DataObject, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    ComObj::inner(this).delegate(11, &[out as u64], OLE_E_ADVISENOTSUPPORTED)
}

static DATA_VTABLE: OnceLock<[usize; 12]> = OnceLock::new();

// Snapshot the entire selection while each transfer medium is locked.
// Return owned names before opening a dialog or touching the filesystem.
// A guest may supply its own IDataObject, but not an arbitrary host target.
pub(super) unsafe fn selected_paths(
    object: *mut c_void,
    limit: usize,
) -> Result<Vec<String>, HRESULT> {
    use super::wine_paths::readable;
    if !readable(object.cast::<usize>(), 1) {
        return Err(E_INVALIDARG);
    }
    let table = object.cast::<*const usize>().read_unaligned();
    if !readable(table, 4) {
        return Err(E_POINTER);
    }
    if DATA_VTABLE.get().is_some_and(|v| v.as_ptr() == table) {
        if !object.cast::<DataObject>().is_aligned() || !readable(object.cast::<DataObject>(), 1) {
            return Err(E_INVALIDARG);
        }
    } else if !crate::has_guest_dispatcher()
        || !crate::user32::is_validated_guest_wndproc_target(table.add(3).read_unaligned())
    {
        return Err(E_NOINTERFACE);
    }
    let mut paths = Vec::new();
    let hr = with_cida(object, |parent, children| {
        if children.len() > limit {
            return E_NOTIMPL;
        }
        let Some(mut joined) = read_pidl_bytes(parent) else { return E_INVALIDARG };
        let head = joined.len() - 2;
        // Prevent a very long common parent from multiplying the CIDA limit.
        if head.saturating_mul(children.len()) > MAX_SELECTION_BYTES {
            return E_OUTOFMEMORY;
        }
        for &item in children {
            let Some(tail) = read_pidl_bytes(item) else { return E_INVALIDARG };
            joined.truncate(head);
            joined.extend(tail);
            let Some(name) = decode_pidl_bytes_to_path(&joined) else {
                return E_INVALIDARG;
            };
            paths.push(name);
        }
        S_OK
    });
    if hr < 0 { Err(hr) } else { Ok(paths) }
}

fn new_object(selection: Selection) -> *mut c_void {
    let vtbl = register_vtable_once(&DATA_VTABLE, || {
        [
            data_qi as *const () as usize,
            com_add_ref::<Selection> as *const () as usize,
            com_release::<Selection> as *const () as usize,
            data_get as *const () as usize,
            data_get_here as *const () as usize,
            data_query as *const () as usize,
            data_canonical as *const () as usize,
            data_set as *const () as usize,
            data_enum as *const () as usize,
            data_advise as *const () as usize,
            data_unadvise as *const () as usize,
            data_enum_advise as *const () as usize,
        ]
    });
    ComObj::new(vtbl, selection).cast()
}

unsafe fn render_selection(
    parent: *const u8,
    count: u32,
    children: *const *const u8,
) -> Result<Selection, HRESULT> {
    let n = count as usize;
    if n > MAX_SELECTION_ITEMS {
        return Err(E_OUTOFMEMORY);
    }
    if n == 0
        || children.is_null()
        || inaccessible(
            children as usize,
            n * std::mem::size_of::<*const u8>(),
            false,
        )
        .is_some()
    {
        return Err(E_INVALIDARG);
    }
    let parent = if parent.is_null() {
        vec![0, 0]
    } else {
        read_pidl_bytes(parent).ok_or(E_INVALIDARG)?
    };
    if parent.len().saturating_sub(2).saturating_mul(n) > MAX_SELECTION_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    let mut cida = Vec::new();
    let header_size = (n + 2) * 4;
    if header_size > u32::MAX as usize {
        return Err(E_OUTOFMEMORY);
    }
    cida.try_reserve_exact(header_size + parent.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    cida.resize(header_size, 0);
    cida[..4].copy_from_slice(&count.to_le_bytes());
    cida[4..8].copy_from_slice(&(header_size as u32).to_le_bytes());
    cida.extend_from_slice(&parent);

    let mut dropfiles = vec![0u8; 20];
    dropfiles[0..4].copy_from_slice(&20u32.to_le_bytes());
    dropfiles[16..20].copy_from_slice(&1u32.to_le_bytes());
    let mut first_path = None;
    let mut all_files = true;
    for i in 0..n {
        let child = read_pidl_bytes(children.add(i).read_unaligned()).ok_or(E_INVALIDARG)?;
        if child.len() > MAX_SELECTION_BYTES.saturating_sub(cida.len() + dropfiles.len()) {
            return Err(E_OUTOFMEMORY);
        }
        cida.try_reserve(child.len()).map_err(|_| E_OUTOFMEMORY)?;
        let offset = u32::try_from(cida.len()).map_err(|_| E_OUTOFMEMORY)?;
        cida[8 + i * 4..12 + i * 4].copy_from_slice(&offset.to_le_bytes());
        cida.extend_from_slice(&child);
        let mut full = Vec::new();
        full.try_reserve_exact(parent.len() - 2 + child.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        full.extend_from_slice(&parent[..parent.len() - 2]);
        full.extend_from_slice(&child);
        if let Some(name) = decode_pidl_bytes_to_path(&full) {
            let wide = to_wide_z(&name);
            let grow = wide
                .len()
                .checked_mul(2)
                .and_then(|n| n.checked_add(2))
                .ok_or(E_OUTOFMEMORY)?;
            if grow > MAX_SELECTION_BYTES.saturating_sub(cida.len() + dropfiles.len()) {
                return Err(E_OUTOFMEMORY);
            }
            dropfiles.try_reserve(grow).map_err(|_| E_OUTOFMEMORY)?;
            dropfiles.extend(wide.iter().copied().flat_map(u16::to_le_bytes));
            if i == 0 {
                first_path = Some(wide);
            }
        } else {
            all_files = false;
        }
    }
    let id = registered_format("Shell IDList Array");
    if id == 0 {
        return Err(E_FAIL);
    }
    let mut formats = vec![(id, Arc::<[u8]>::from(cida))];
    if all_files {
        dropfiles.extend_from_slice(&[0, 0]);
        formats.push((CF_HDROP, dropfiles.into()));
        if let Some(wide) = first_path {
            let ansi_id = registered_format("FileName");
            let wide_id = registered_format("FileNameW");
            if ansi_id != 0 {
                if let Ok((bytes, _)) = crate::kernel32::string::wide_to_mb(0, 0, &wide, None) {
                    formats.push((ansi_id, bytes.into()));
                }
            }
            if wide_id != 0 {
                formats.push((
                    wide_id,
                    wide.into_iter()
                        .flat_map(u16::to_le_bytes)
                        .collect::<Vec<_>>()
                        .into(),
                ));
            }
        }
    }
    Ok(Selection {
        formats: Mutex::new(formats),
        inner: None,
    })
}

pub unsafe extern "win64" fn SHCreateDataObject(
    parent: *const u8,
    count: u32,
    children: *const *const u8,
    inner: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if iid.is_null() {
        return E_INVALIDARG;
    }
    let mut selection = match render_selection(parent, count, children) {
        Ok(selection) => selection,
        Err(hr) => return hr,
    };
    selection.inner = ComPtr::retain(inner);
    return_interface(new_object(selection), iid, out)
}

#[cfg(test)]
mod tests {
    use super::super::{
        build_pidl_bytes_for_path, ILFindChild, ILFree, ILIsEqual, SHGetIDListFromObject,
    };
    use super::*;
    use crate::com::{com_call_release, IID_IShellItem};
    use std::ptr::null;

    #[test]
    fn invalid_child_ranges_and_oversize_selections_fail_before_allocation() {
        unsafe {
            let invalid = (usize::MAX - 1) as *const u8;
            assert!(read_pidl_bytes(invalid).is_none());
            assert!(matches!(
                render_selection(null(), 1, &invalid),
                Err(E_INVALIDARG)
            ));
            assert!(matches!(
                render_selection(null(), u32::MAX, &invalid),
                Err(E_OUTOFMEMORY)
            ));
        }
    }

    #[test]
    fn file_selection_roundtrips_as_cida_hdrop_and_independent_media() {
        unsafe {
            let parent = build_pidl_bytes_for_path(r"C:\Root", true, 0, 0x10).unwrap();
            let a = build_pidl_bytes_for_path(r"C:\Root\Alpha", true, 0, 0x10).unwrap();
            let b = build_pidl_bytes_for_path(r"C:\Root\Beta", true, 0, 0x10).unwrap();
            let children = [
                ILFindChild(parent.as_ptr(), a.as_ptr()).cast_const(),
                ILFindChild(parent.as_ptr(), b.as_ptr()).cast_const(),
            ];
            let mut obj = null_mut();
            assert_eq!(
                SHCreateDataObject(
                    parent.as_ptr(),
                    2,
                    children.as_ptr(),
                    null_mut(),
                    IID_DATA_OBJECT.to_bytes().as_ptr(),
                    &mut obj
                ),
                S_OK
            );
            let iid = IID_IShellItem.to_bytes();
            let mut result = null_mut();
            assert_eq!(
                SHGetItemFromDataObject(obj, DOGIF_ONLY_IF_ONE, iid.as_ptr(), &mut result),
                E_FAIL
            );
            assert!(result.is_null());
            assert_eq!(
                SHGetItemFromDataObject(obj, 0, iid.as_ptr(), &mut result),
                S_OK
            );
            let mut pidl = null_mut();
            assert_eq!(SHGetIDListFromObject(result, &mut pidl), S_OK);
            assert_eq!(ILIsEqual(pidl, a.as_ptr()), TRUE);
            ILFree(pidl);
            com_call_release(result);

            let array = guid("b63ea76d-1f85-456f-a19c-48159efa858b").to_bytes();
            assert_eq!(
                SHCreateShellItemArrayFromDataObject(obj, array.as_ptr(), &mut result),
                S_OK
            );
            let mut n = 0u32;
            assert_eq!(
                com_call_slot(result, 7, &mut n as *mut _ as u64, 0, 0),
                S_OK
            );
            assert_eq!(n, 2);
            com_call_release(result);

            let desc = format(CF_HDROP);
            assert_eq!(com_call_slot(obj, 5, desc.as_ptr() as u64, 0, 0), S_OK);
            let mut first = [0u64; 3];
            let mut second = [0u64; 3];
            for medium in [&mut first, &mut second] {
                assert_eq!(
                    com_call_slot(obj, 3, desc.as_ptr() as u64, medium.as_mut_ptr() as u64, 0),
                    S_OK
                );
            }
            assert_ne!(first[1], second[1]);
            ReleaseStgMedium(first.as_mut_ptr().cast());
            com_call_release(obj);
            let handle = second[1] as HANDLE;
            assert_eq!(DragQueryFileW(handle, u32::MAX, null_mut(), 0), 2);
            let mut name = [0u16; 64];
            let len = DragQueryFileW(handle, 1, name.as_mut_ptr(), name.len() as u32);
            assert_eq!(
                String::from_utf16_lossy(&name[..len as usize]),
                r"C:\Root\Beta"
            );
            ReleaseStgMedium(second.as_mut_ptr().cast());
        }
    }

    #[test]
    fn transfer_to_data_object_validates_cida_offsets_and_item_boundaries() {
        unsafe {
            let file = build_pidl_bytes_for_path(r"C:\Root\One", true, 0, 0x10).unwrap();
            let mut obj = null_mut();
            assert_eq!(
                SHCreateDataObject(
                    null(),
                    1,
                    &file.as_ptr(),
                    null_mut(),
                    IID_DATA_OBJECT.to_bytes().as_ptr(),
                    &mut obj
                ),
                S_OK
            );
            let mut pidl = null_mut();
            assert_eq!(SHGetIDListFromObject(obj, &mut pidl), S_OK);
            assert_eq!(ILIsEqual(pidl, file.as_ptr()), TRUE);
            ILFree(pidl);
            let desc = format(registered_format("Shell IDList Array"));
            for bad_offset in [1u32, 14, u32::MAX] {
                let handle = GlobalAlloc(0x42, 16);
                let buf = GlobalLock(handle).cast::<u8>();
                buf.cast::<u32>().write_unaligned(1);
                buf.add(4).cast::<u32>().write_unaligned(12);
                buf.add(8).cast::<u32>().write_unaligned(bad_offset);
                buf.add(14).cast::<u16>().write_unaligned(u16::MAX);
                GlobalUnlock(handle);
                let mut medium = [TYMED_HGLOBAL as u64, handle as u64, 0u64];
                assert_eq!(
                    com_call_slot(obj, 7, desc.as_ptr() as u64, medium.as_mut_ptr() as u64, 1),
                    S_OK
                );
                let mut result = null_mut();
                assert_eq!(
                    SHGetItemFromDataObject(
                        obj,
                        DOGIF_NO_HDROP,
                        IID_IShellItem.to_bytes().as_ptr(),
                        &mut result
                    ),
                    E_FAIL
                );
                assert!(result.is_null());
            }
            let mut en: *mut c_void = null_mut();
            assert_eq!(com_call_slot(obj, 8, 1, &mut en as *mut _ as u64, 0), S_OK);
            let mut formats = [[0u64; 4]; 4];
            let mut n = 0u32;
            assert_eq!(
                com_call_slot(
                    en,
                    3,
                    4,
                    formats.as_mut_ptr() as u64,
                    &mut n as *mut _ as u64
                ),
                S_OK
            );
            assert_eq!(n, 4);
            assert_eq!(formats[0], desc);
            assert_eq!(formats[1], format(CF_HDROP));
            com_call_release(en);
            com_call_release(obj);
        }
    }
}
