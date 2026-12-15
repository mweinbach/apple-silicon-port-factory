//! `shdocvw.dll` private ordinal `#140` (`DragDrop`).
//!
//! Static retail PE/PDB reference (WS03 SP2 x64):
//! - `shdocvw.dll` (SP2QFE, KB3065822):
//!   - Private ordinal `#140` (`DragDrop`, RVA `0x12cf50`; SP2GDR PDB `DragDrop`)
//!   - `_SetPreferredDropEffect` (RVA `0x12cdd0`; SP2GDR PDB `_SetPreferredDropEffect`)
//! - `shell32.dll` (SP2GDR, KB2483185):
//!   - Ordinal `#88` (`SHDoDragDrop`, RVA `0x1bc420`)
//!   - `#16` (`ILFindLastID`), `#151` (`SHLoadOLE`), `#155` (`ILFree`)
//! - `browseui.dll` (SP2QFE, KB3065822) delay-import call sites (`0x702a9`, `0x9de92`, `0xbd233`):
//!   `HRESULT WINAPI DragDrop(HWND hwnd, IShellFolder *psf, LPCITEMIDLIST pidl,
//!                            DWORD dwPrefEffect, DWORD *pdwEffect)`
//!
//! Behavior:
//! - When `psf` is non-null, validates `pidl` as a single-level child PIDL relative to `psf` and
//!   holds a verified `IShellFolder` reference (`AddRef` / `Release`).
//! - When `psf` is null, validates `pidl` as an absolute PIDL (unwrapping a single-item
//!   `SHID_ROOTED` `0x1e` wrapper via offset `0x14` when present), binds the parent folder via
//!   `SHBindToObject`, and uses the trailing child item.
//! - Queries `IShellFolder::GetAttributesOf(1, &pidlChild, &dwAttrib)` starting from
//!   `SFGAO_CANCOPY | SFGAO_CANMOVE | SFGAO_CANLINK` (`0x7`), then requests `IID_IDataObject` via
//!   `IShellFolder::GetUIObjectOf(NULL, 1, &pidlChild, &IID_IDataObject, NULL, &pdtobj)`.
//! - Masks allowed drop effects to `dwAttrib & 0x7`. When `dwPrefEffect != 0` and
//!   `(allowed & dwPrefEffect) != 0` (except browser-only legacy platform), publishes
//!   `"Preferred DropEffect"` via `IDataObject::SetData` with a 4-byte `GPTR` `HGLOBAL` and
//!   `fRelease = TRUE` (freeing the handle on failure).
//! - Invokes `CLSID_DragDropHelper` / `IID_IDragSourceHelper::InitializeFromWindow(hwnd, NULL, pdtobj)`
//!   when available, then runs `shell32::SHDoDragDrop(hwnd, pdtobj, NULL, allowed, &effect)`.
//! - Re-validates caller `pdwEffect` writability after callbacks before storing the final effect,
//!   and releases `pdtobj` then `psf` using verified COM dispatch.

use crate::com::{guid, Guid};
use crate::kernel32::memory::{inaccessible, GlobalAlloc, GlobalFree};
use crate::misc::combase::interface;
use crate::misc::{ole32, shcore, shell32, shlwapi};
use crate::strings::to_wide_z;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, HWND, TRUE,
};
use crate::user32::misc::RegisterClipboardFormatW;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

const IID_ISHELLFOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
const IID_IDATAOBJECT: Guid = guid("0000010e-0000-0000-c000-000000000046");
const CLSID_DRAGDROPHELPER: Guid = guid("4657278a-411b-11d2-839a-00c04fd918d0");
const IID_IDRAGSOURCEHELPER: Guid = guid("de5bf786-477a-11d2-839d-00c04fd918d0");

const DROPEFFECT_LINK: u32 = 4;
const DROPEFFECT_ALL: u32 = 7; // DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK
const SFGAO_DROP_MASK: u32 = 7; // SFGAO_CANCOPY | SFGAO_CANMOVE | SFGAO_CANLINK

const CLSCTX_INPROC_SERVER: u32 = 1;
const PLATFORM_BROWSERONLY: u32 = 1;
const OS_WIN98ORGREATER: u32 = 2;
const TYMED_HGLOBAL: u32 = 1;
const GPTR: u32 = 0x0040; // GMEM_FIXED | GMEM_ZEROINIT

const SHID_ROOTED: u8 = 0x1e;
const ROOTED_HEADER_LEN: usize = 0x14;
const MAX_PIDL_BYTES: usize = 0x10_0000; // 1 MiB, matching shell32 PIDL parser
const MAX_PIDL_ITEMS: usize = 4096;

/// Verify that `ptr` is non-null, writable for 4 bytes, and does not overrun a heap block.
fn writable_u32(ptr: *mut u32) -> bool {
    !ptr.is_null()
        && inaccessible(ptr as usize, size_of::<u32>(), true).is_none()
        && unsafe { crate::heap::size(ptr.cast()) }.is_none_or(|sz| sz >= size_of::<u32>())
}

/// Verify that `obj` exposes valid `IUnknown` slots (QueryInterface, AddRef, Release).
unsafe fn verify_iunknown(obj: *mut c_void) -> Result<(), HRESULT> {
    interface::method(obj, 0)?;
    interface::method(obj, 1)?;
    interface::method(obj, 2)?;
    Ok(())
}

/// Owned COM interface pointer whose `Drop` re-validates slot 2 (`Release`) before calling.
struct CheckedComPtr(*mut c_void, interface::MethodWatch<3>);

impl CheckedComPtr {
    unsafe fn owned(ptr: *mut c_void) -> Result<Self, HRESULT> {
        Ok(Self(ptr, interface::MethodWatch::capture(ptr, [0, 1, 2])?))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = self.1.target(2) {
                let _ = crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

/// Validate a single-level child PIDL (`cb >= 2`, readable `[0..cb+2)`, terminated by `u16 == 0`).
unsafe fn validate_child_pidl(pidl: *const u8) -> Result<usize, HRESULT> {
    if pidl.is_null() {
        return Err(E_INVALIDARG);
    }
    let extent = crate::heap::size(pidl.cast_mut().cast()).unwrap_or(usize::MAX);
    if extent < 4 || inaccessible(pidl as usize, 2, false).is_some() {
        return Err(E_INVALIDARG);
    }
    let cb = pidl.cast::<u16>().read_unaligned() as usize;
    if cb < 2 {
        return Err(E_INVALIDARG);
    }
    let Some(total) = cb.checked_add(2) else {
        return Err(E_INVALIDARG);
    };
    if total > MAX_PIDL_BYTES || total > extent {
        return Err(E_INVALIDARG);
    }
    if inaccessible(pidl as usize, total, false).is_some() {
        return Err(E_INVALIDARG);
    }
    let next_cb = pidl.add(cb).cast::<u16>().read_unaligned();
    if next_cb != 0 {
        return Err(E_INVALIDARG);
    }
    Ok(total)
}

/// Validate a non-empty bounded absolute PIDL and return `(bytes, item_count, last_item_offset)`.
unsafe fn validate_absolute_pidl(pidl: *const u8) -> Result<(Vec<u8>, usize, usize), HRESULT> {
    if pidl.is_null() {
        return Err(E_INVALIDARG);
    }
    let extent = crate::heap::size(pidl.cast_mut().cast()).unwrap_or(usize::MAX);
    let mut off = 0usize;
    let mut items = 0usize;
    let mut last_off = 0usize;
    loop {
        let Some(hdr_end) = off.checked_add(2) else {
            return Err(E_INVALIDARG);
        };
        if hdr_end > extent || hdr_end > MAX_PIDL_BYTES {
            return Err(E_INVALIDARG);
        }
        let field = pidl.wrapping_add(off);
        if inaccessible(field as usize, 2, false).is_some() {
            return Err(E_INVALIDARG);
        }
        let cb = field.cast::<u16>().read_unaligned() as usize;
        if cb == 0 {
            if items == 0 {
                return Err(E_INVALIDARG);
            }
            if inaccessible(pidl as usize, hdr_end, false).is_some() {
                return Err(E_INVALIDARG);
            }
            let mut buf = Vec::new();
            buf.try_reserve_exact(hdr_end).map_err(|_| E_OUTOFMEMORY)?;
            std::ptr::copy_nonoverlapping(pidl, buf.as_mut_ptr(), hdr_end);
            buf.set_len(hdr_end);
            return Ok((buf, items, last_off));
        }
        if cb < 2 || items >= MAX_PIDL_ITEMS {
            return Err(E_INVALIDARG);
        }
        let Some(next) = off.checked_add(cb) else {
            return Err(E_INVALIDARG);
        };
        if next > MAX_PIDL_BYTES || next > extent {
            return Err(E_INVALIDARG);
        }
        last_off = off;
        off = next;
        items += 1;
    }
}

/// Validate an embedded inner PIDL inside a single-item `SHID_ROOTED` (`0x1e`) wrapper.
fn parse_inner_pidl(slice: &[u8]) -> Result<(Vec<u8>, usize), HRESULT> {
    let mut off = 0usize;
    let mut items = 0usize;
    let mut last_off = 0usize;
    loop {
        let Some(hdr_end) = off.checked_add(2) else {
            return Err(E_INVALIDARG);
        };
        if hdr_end > slice.len() {
            return Err(E_INVALIDARG);
        }
        let cb = u16::from_le_bytes([slice[off], slice[off + 1]]) as usize;
        if cb == 0 {
            if items == 0 {
                return Err(E_INVALIDARG);
            }
            let mut buf = Vec::new();
            buf.try_reserve_exact(hdr_end).map_err(|_| E_OUTOFMEMORY)?;
            buf.extend_from_slice(&slice[..hdr_end]);
            return Ok((buf, last_off));
        }
        if cb < 2 || items >= MAX_PIDL_ITEMS {
            return Err(E_INVALIDARG);
        }
        let Some(next) = off.checked_add(cb) else {
            return Err(E_INVALIDARG);
        };
        if next > slice.len() {
            return Err(E_INVALIDARG);
        }
        last_off = off;
        off = next;
        items += 1;
    }
}

/// WS03 `shdocvw!_SetPreferredDropEffect` (RVA `0x12cdd0`).
///
/// Allocates a 4-byte `GPTR` `HGLOBAL` holding `dw_effect` and calls
/// `IDataObject::SetData` for `"Preferred DropEffect"` with `fRelease = TRUE`.
/// Frees the `HGLOBAL` if `SetData` fails.
unsafe fn set_preferred_drop_effect(pdtobj: *mut c_void, dw_effect: u32) -> HRESULT {
    let set_data = match interface::method(pdtobj, 7) {
        Ok(addr) => addr,
        Err(hr) => return hr,
    };
    let cf = RegisterClipboardFormatW(to_wide_z("Preferred DropEffect").as_ptr());
    if cf == 0 || cf > u16::MAX as u32 {
        return E_FAIL;
    }
    let hglobal = GlobalAlloc(GPTR, size_of::<u32>());
    if hglobal.is_null() {
        return E_OUTOFMEMORY;
    }
    hglobal.cast::<u32>().write_unaligned(dw_effect);

    // Win64 FORMATETC: { cfFormat: u16, ptd: NULL, dwAspect: DVASPECT_CONTENT (1),
    //                    lindex: -1, tymed: TYMED_HGLOBAL (1) } (32 bytes).
    let fmte = [
        cf as u64,
        0u64,
        0xffff_ffff_0000_0001u64,
        TYMED_HGLOBAL as u64,
    ];
    // Win64 STGMEDIUM: { tymed: TYMED_HGLOBAL (1), hGlobal, pUnkForRelease: NULL } (24 bytes).
    let mut medium = [TYMED_HGLOBAL as u64, hglobal as u64, 0u64];
    let hr = crate::call_guest8(
        set_data,
        pdtobj as u64,
        fmte.as_ptr() as u64,
        medium.as_mut_ptr() as u64,
        TRUE as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        GlobalFree(hglobal);
    }
    hr
}

/// WS03 `SHLoadOLE(2)` equivalent without altering the caller's OLE init count.
unsafe fn touch_shell_ole_allocator() {
    let mut allocator = null_mut();
    let _ = shell32::SHGetMalloc(&mut allocator);
    if !allocator.is_null() {
        if let Ok(release) = interface::method(allocator, 2) {
            let _ = crate::call_guest8(release, allocator as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

/// WS03 `DragDrop` `CLSID_DragDropHelper` -> `IDragSourceHelper::InitializeFromWindow`.
unsafe fn init_drag_source_helper(hwnd: HWND, pdtobj: *mut c_void) {
    let clsid = CLSID_DRAGDROPHELPER.to_bytes();
    let iid = IID_IDRAGSOURCEHELPER.to_bytes();
    let mut raw_dsh = null_mut();
    let hr = ole32::CoCreateInstance(
        clsid.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        iid.as_ptr(),
        &mut raw_dsh,
    );
    if hr < 0 || raw_dsh.is_null() {
        return;
    }
    if verify_iunknown(raw_dsh).is_err() {
        return;
    }
    let Ok(dsh) = CheckedComPtr::owned(raw_dsh) else { return };
    if let Ok(init_from_window) = interface::method(dsh.as_ptr(), 4) {
        let _ = crate::call_guest8(
            init_from_window,
            dsh.as_ptr() as u64,
            hwnd as u64,
            0,
            pdtobj as u64,
            0,
            0,
            0,
            0,
        );
    }
}

/// `shdocvw.dll` private ordinal `#140` (`DragDrop`, WS03 x64 RVA `0x12cf50`).
#[allow(non_snake_case)]
pub(super) unsafe extern "win64" fn DragDrop(
    hwnd: HWND,
    psf: *mut c_void,
    pidl: *const u8,
    dw_pref_effect: u32,
    pdw_effect: *mut u32,
) -> HRESULT {
    let effect_out = if pdw_effect.is_null() {
        None
    } else {
        let Some(out) = crate::heap::OutputSpan::capture(pdw_effect as usize, 4,
            |addr, _| writable_u32(addr as *mut u32)) else { return E_POINTER };
        Some(out)
    };

    let caller_psf = !psf.is_null();
    let mut child_watch = None;
    let mut folder_methods = None;
    let absolute_snapshot;
    let (psf_guard, pidl_child): (CheckedComPtr, *const u8) = if caller_psf {
        let len = match validate_child_pidl(pidl) {
            Ok(len) => len,
            Err(hr) => return hr,
        };
        let Ok(input) = interface::InputWatch::capture(pidl as usize, len) else { return E_INVALIDARG };
        let methods = match interface::MethodWatch::capture(psf, [0, 1, 2, 9, 10]) {
            Ok(methods) => methods,
            Err(hr) => return hr,
        };
        let add_ref = match methods.target(1) {
            Ok(addr) => addr,
            Err(hr) => return hr,
        };
        let Ok(identity) = interface::MethodWatch::capture(psf, [0, 1, 2]) else { return E_POINTER };
        if crate::call_guest8(add_ref, psf as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return E_POINTER;
        }
        let owner = CheckedComPtr(psf, identity);
        if !input.live() || validate_child_pidl(pidl) != Ok(len) {
            return E_INVALIDARG;
        }
        child_watch = Some((input, len));
        folder_methods = Some(methods);
        (owner, pidl)
    } else {
        if pidl.is_null() {
            return E_FAIL;
        }
        let (bytes, items, last_off) = match validate_absolute_pidl(pidl) {
            Ok(parsed) => parsed,
            Err(hr) => return hr,
        };
        let first_cb = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        let (target_bytes, target_last_off) =
            if items == 1 && first_cb > ROOTED_HEADER_LEN && bytes[2] == SHID_ROOTED {
                let (inner_bytes, inner_last_off) =
                    match parse_inner_pidl(&bytes[ROOTED_HEADER_LEN..first_cb]) {
                        Ok(parsed) => parsed,
                        Err(hr) => return hr,
                    };
                (inner_bytes, inner_last_off)
            } else {
                (bytes, last_off)
            };

        let mut parent_bytes = Vec::new();
        if parent_bytes.try_reserve_exact(target_last_off + 2).is_err() {
            return E_OUTOFMEMORY;
        }
        parent_bytes.extend_from_slice(&target_bytes[..target_last_off]);
        parent_bytes.extend_from_slice(&[0u8, 0u8]);

        let iid_sf = IID_ISHELLFOLDER.to_bytes();
        let mut raw_psf = null_mut();
        let hr = shell32::SHBindToObject(
            null_mut(),
            parent_bytes.as_ptr(),
            null_mut(),
            iid_sf.as_ptr(),
            &mut raw_psf,
        );
        if hr < 0 {
            return hr;
        }
        if raw_psf.is_null() {
            return E_FAIL;
        }
        if let Err(hr) = verify_iunknown(raw_psf) {
            return hr;
        }
        let Ok(owner) = CheckedComPtr::owned(raw_psf) else { return E_POINTER };
        // Keep the verified child in the same snapshot as its bound parent.
        // Never reread an embedded PIDL from guest memory after binding.
        absolute_snapshot = target_bytes;
        (owner, absolute_snapshot.as_ptr().add(target_last_off))
    };

    // IShellFolder::GetAttributesOf(1, &pidlChild, &dwAttrib) (slot 9).
    let folder_slot = |slot| match &folder_methods {
        Some(methods) => methods.target(slot),
        None => interface::method(psf_guard.as_ptr(), slot),
    };
    let get_attrs = match folder_slot(9) {
        Ok(addr) => addr,
        Err(hr) => return hr,
    };
    let mut attrib: u32 = SFGAO_DROP_MASK;
    let mut child_slot: *const u8 = pidl_child;
    let _ = crate::call_guest8(
        get_attrs,
        psf_guard.as_ptr() as u64,
        1,
        (&mut child_slot as *mut *const u8) as u64,
        (&mut attrib as *mut u32) as u64,
        0,
        0,
        0,
        0,
    );

    // Re-validate caller child PIDL in case GetAttributesOf modified/freed it.
    if let Some((input, len)) = child_watch {
        if !input.live() || validate_child_pidl(pidl_child) != Ok(len) {
            return E_INVALIDARG;
        }
    }

    // IShellFolder::GetUIObjectOf(NULL, 1, &pidlChild, &IID_IDataObject, NULL, &pdtobj) (slot 10).
    let get_ui_object = match folder_slot(10) {
        Ok(addr) => addr,
        Err(hr) => return hr,
    };
    child_slot = pidl_child;
    let iid_data = IID_IDATAOBJECT;
    let mut raw_dtobj: *mut c_void = null_mut();
    let ui_hr = crate::call_guest8(
        get_ui_object,
        psf_guard.as_ptr() as u64,
        0, // hwndOwner = NULL in WS03 shdocvw!DragDrop
        1,
        (&mut child_slot as *mut *const u8) as u64,
        (&iid_data as *const Guid) as u64,
        0,
        (&mut raw_dtobj as *mut *mut c_void) as u64,
        0,
    ) as HRESULT;
    if ui_hr < 0 {
        return ui_hr;
    }
    if raw_dtobj.is_null() {
        return E_FAIL;
    }
    if let Err(hr) = verify_iunknown(raw_dtobj) {
        return hr;
    }
    let Ok(dtobj_guard) = CheckedComPtr::owned(raw_dtobj) else { return E_POINTER };

    let mut allowed = attrib & DROPEFFECT_ALL;
    if dw_pref_effect != 0 {
        if shlwapi::WhichPlatform() == PLATFORM_BROWSERONLY && shcore::IsOS(OS_WIN98ORGREATER) != 0
        {
            allowed = attrib & DROPEFFECT_LINK;
        } else if (allowed & dw_pref_effect) != 0 {
            let _ = set_preferred_drop_effect(dtobj_guard.as_ptr(), dw_pref_effect);
        }
    }

    touch_shell_ole_allocator();
    if dtobj_guard.1.target(0).is_err() { return E_POINTER; }
    init_drag_source_helper(hwnd, dtobj_guard.as_ptr());
    if dtobj_guard.1.target(0).is_err() { return E_POINTER; }

    let mut final_effect = allowed;
    let drag_hr = shell32::SHDoDragDrop(
        hwnd,
        dtobj_guard.as_ptr(),
        null_mut(),
        allowed,
        &mut final_effect,
    );

    if let Some(out) = effect_out {
        if !out.publish(None, || pdw_effect.write_unaligned(final_effect)) {
            return E_POINTER;
        }
    }

    // Drop order releases pdtobj first, then psf, matching WS03 0x12d172..0x12d188.
    drag_hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{register_vtable, IID_IClassFactory, IID_IUnknown};
    use crate::kernel32::file::{CreateFileW, DeleteFileW, GetTempPathW};
    use crate::kernel32::memory::{
        GlobalLock, GlobalSize, GlobalUnlock, VirtualAlloc, VirtualFree, VirtualProtect,
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::ole32::{
        CoRegisterClassObject, CoRevokeClassObject, OleInitialize, OleUninitialize,
        RegisterDragDrop, RevokeDragDrop,
    };
    use crate::types::{
        BOOL, E_NOINTERFACE, E_NOTIMPL, FALSE, HANDLE, INVALID_HANDLE_VALUE, S_OK,
    };
    use crate::user32::{
        class, cursor, input, keymap, message, window, wm, ws, MSG, POINT,
        WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ptr::{addr_of, addr_of_mut, null};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
    const DRAGDROP_S_DROP: HRESULT = 0x0004_0100;
    const DRAGDROP_S_CANCEL: HRESULT = 0x0004_0101;
    const DROPEFFECT_NONE: u32 = 0;
    const DROPEFFECT_COPY: u32 = 1;
    const DROPEFFECT_MOVE: u32 = 2;
    const CF_HDROP: u16 = 15;
    const DV_E_FORMATETC: HRESULT = 0x8004_0064u32 as i32;

    fn make_child_pidl(tag: u8) -> [u8; 10] {
        // Single-item SHITEMID: cb = 8, payload = 6 bytes, terminator = 0x0000.
        [8, 0, 0x32, tag, b'a', b'4', b'3', b'8', 0, 0]
    }

    struct DataState {
        refs: u32,
        set_data_calls: u32,
        pref_effect: Option<u32>,
        set_data_hr: HRESULT,
        cf_pref: u16,
    }

    #[repr(C)]
    struct MockDataObject {
        vtbl: *const usize,
        state: *mut DataState,
    }

    unsafe extern "win64" fn data_qi(
        this: *mut MockDataObject,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        if iid.is_null() {
            return E_INVALIDARG;
        }
        let id = iid.read_unaligned();
        if id == IID_IUnknown || id == IID_IDATAOBJECT {
            data_addref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn data_addref(this: *mut MockDataObject) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.refs += 1;
        s.refs
    }

    unsafe extern "win64" fn data_release(this: *mut MockDataObject) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.refs -= 1;
        s.refs
    }

    unsafe extern "win64" fn data_get_data(
        this: *mut MockDataObject,
        fmte: *const u8,
        med: *mut u8,
    ) -> HRESULT {
        let s = &*addr_of!((*this).state).read_unaligned();
        if fmte.is_null() || med.is_null() {
            return E_POINTER;
        }
        let cf = fmte.cast::<u16>().read_unaligned();
        if cf == s.cf_pref {
            if let Some(val) = s.pref_effect {
                let h = GlobalAlloc(GPTR, 4);
                if h.is_null() {
                    return E_OUTOFMEMORY;
                }
                h.cast::<u32>().write_unaligned(val);
                med.cast::<u32>().write_unaligned(TYMED_HGLOBAL);
                med.add(8).cast::<HANDLE>().write_unaligned(h);
                med.add(16).cast::<usize>().write_unaligned(0);
                return S_OK;
            }
        }
        DV_E_FORMATETC
    }

    unsafe extern "win64" fn data_set_data(
        this: *mut MockDataObject,
        fmte: *const u8,
        med: *const u8,
        f_release: BOOL,
    ) -> HRESULT {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.set_data_calls += 1;
        if s.set_data_hr < 0 {
            return s.set_data_hr;
        }
        let cf = fmte.cast::<u16>().read_unaligned();
        let aspect = fmte.add(16).cast::<u32>().read_unaligned();
        let lindex = fmte.add(20).cast::<i32>().read_unaligned();
        let tymed = fmte.add(24).cast::<u32>().read_unaligned();
        let m_tymed = med.cast::<u32>().read_unaligned();
        let h = med.add(8).cast::<HANDLE>().read_unaligned();
        assert_eq!(cf, s.cf_pref);
        assert_eq!(aspect, 1);
        assert_eq!(lindex, -1);
        assert_eq!(tymed, TYMED_HGLOBAL);
        assert_eq!(m_tymed, TYMED_HGLOBAL);
        assert_eq!(f_release, TRUE);
        assert!(!h.is_null());
        let p = GlobalLock(h);
        assert!(!p.is_null());
        assert!(GlobalSize(h) >= 4);
        s.pref_effect = Some(p.cast::<u32>().read_unaligned());
        GlobalUnlock(h);
        if f_release != FALSE {
            assert!(GlobalFree(h).is_null());
        }
        S_OK
    }

    unsafe extern "win64" fn data_notimpl(_this: *mut MockDataObject) -> HRESULT {
        E_NOTIMPL
    }

    struct FolderState {
        refs: u32,
        attr_calls: u32,
        ui_calls: u32,
        expected_pidl: *const u8,
        saw_initial_attr: u32,
        return_attr: u32,
        ui_hr: HRESULT,
        dtobj: *mut MockDataObject,
        revoke_pidl_page: *mut c_void,
    }

    #[repr(C)]
    struct MockFolder {
        vtbl: *const usize,
        state: *mut FolderState,
    }

    unsafe extern "win64" fn folder_qi(
        this: *mut MockFolder,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        if iid.is_null() {
            return E_INVALIDARG;
        }
        let id = iid.read_unaligned();
        if id == IID_IUnknown || id == IID_ISHELLFOLDER {
            folder_addref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn folder_addref(this: *mut MockFolder) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.refs += 1;
        s.refs
    }

    unsafe extern "win64" fn folder_release(this: *mut MockFolder) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.refs -= 1;
        s.refs
    }

    unsafe extern "win64" fn folder_get_attrs(
        this: *mut MockFolder,
        cidl: u32,
        apidl: *const *const u8,
        rgf: *mut u32,
    ) -> HRESULT {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.attr_calls += 1;
        assert_eq!(cidl, 1);
        assert_eq!(apidl.read_unaligned(), s.expected_pidl);
        s.saw_initial_attr = rgf.read_unaligned();
        rgf.write_unaligned(s.return_attr);
        if !s.revoke_pidl_page.is_null() {
            let mut old = 0u32;
            assert_ne!(VirtualProtect(s.revoke_pidl_page, 0x1000, PAGE_NOACCESS, &mut old), FALSE);
        }
        S_OK
    }

    unsafe extern "win64" fn folder_get_ui(
        this: *mut MockFolder,
        hwnd_owner: HWND,
        cidl: u32,
        apidl: *const *const u8,
        riid: *const Guid,
        reserved: *mut u32,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.ui_calls += 1;
        assert!(hwnd_owner.is_null());
        assert_eq!(cidl, 1);
        assert_eq!(apidl.read_unaligned(), s.expected_pidl);
        assert_eq!(riid.read_unaligned(), IID_IDATAOBJECT);
        assert!(reserved.is_null());
        if s.ui_hr < 0 {
            ppv.write_unaligned(null_mut());
            return s.ui_hr;
        }
        data_addref(s.dtobj);
        ppv.write_unaligned(s.dtobj.cast());
        S_OK
    }

    unsafe extern "win64" fn folder_notimpl(_this: *mut MockFolder) -> HRESULT {
        E_NOTIMPL
    }

    struct HelperState {
        factory_refs: u32,
        helper_refs: u32,
        init_calls: u32,
        saw_hwnd: HWND,
        saw_ppt_null: bool,
        saw_dtobj: *mut c_void,
        helper_obj: *mut MockHelper,
    }

    #[repr(C)]
    struct MockHelper {
        vtbl: *const usize,
        state: *mut HelperState,
    }

    unsafe extern "win64" fn helper_qi(
        this: *mut MockHelper,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let id = iid.read_unaligned();
        if id == IID_IUnknown || id == IID_IDRAGSOURCEHELPER {
            helper_addref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn helper_addref(this: *mut MockHelper) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.helper_refs += 1;
        s.helper_refs
    }

    unsafe extern "win64" fn helper_release(this: *mut MockHelper) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.helper_refs -= 1;
        s.helper_refs
    }

    unsafe extern "win64" fn helper_init_from_window(
        this: *mut MockHelper,
        hwnd: HWND,
        ppt: *const POINT,
        dtobj: *mut c_void,
    ) -> HRESULT {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.init_calls += 1;
        s.saw_hwnd = hwnd;
        s.saw_ppt_null = ppt.is_null();
        s.saw_dtobj = dtobj;
        S_OK
    }

    unsafe extern "win64" fn helper_init_from_bitmap(_this: *mut MockHelper) -> HRESULT {
        E_NOTIMPL
    }

    #[repr(C)]
    struct MockFactory {
        vtbl: *const usize,
        state: *mut HelperState,
    }

    unsafe extern "win64" fn factory_qi(
        this: *mut MockFactory,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let id = iid.read_unaligned();
        if id == IID_IUnknown || id == IID_IClassFactory {
            factory_addref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn factory_addref(this: *mut MockFactory) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.factory_refs += 1;
        s.factory_refs
    }

    unsafe extern "win64" fn factory_release(this: *mut MockFactory) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.factory_refs -= 1;
        s.factory_refs
    }

    unsafe extern "win64" fn factory_create(
        this: *mut MockFactory,
        outer: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() {
            return E_NOINTERFACE;
        }
        let s = &mut *addr_of!((*this).state).read_unaligned();
        helper_qi(s.helper_obj, iid, out)
    }

    unsafe extern "win64" fn factory_lock(_this: *mut MockFactory, _lock: BOOL) -> HRESULT {
        S_OK
    }

    struct TargetState {
        refs: u32,
        enter_calls: u32,
        over_calls: u32,
        leave_calls: u32,
        drop_calls: u32,
        expected_dtobj: *mut c_void,
        saw_enter_allowed: u32,
        saw_drop_allowed: u32,
        enter_reply_effect: u32,
        drop_reply_effect: u32,
        release_button_on_over: bool,
        cancel_on_over: bool,
        post_on_over_pt: POINT,
        cf_pref: u16,
        saw_pref_effect: Option<u32>,
        saw_hdrop: bool,
        revoke_effect_page: *mut c_void,
    }

    #[repr(C)]
    struct MockTarget {
        vtbl: *const usize,
        state: *mut TargetState,
    }

    unsafe extern "win64" fn target_qi(
        this: *mut MockTarget,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let iid_drop_target = guid("00000122-0000-0000-c000-000000000046");
        let id = iid.read_unaligned();
        if id == IID_IUnknown || id == iid_drop_target {
            target_addref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn target_addref(this: *mut MockTarget) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.refs += 1;
        s.refs
    }

    unsafe extern "win64" fn target_release(this: *mut MockTarget) -> u32 {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.refs -= 1;
        s.refs
    }

    unsafe fn probe_dtobj_formats(dtobj: *mut c_void, s: &mut TargetState) {
        let Ok(get_data) = interface::method(dtobj, 3) else {
            return;
        };
        if s.cf_pref != 0 {
            let fmte = [s.cf_pref as u64, 0, 0xffff_ffff_0000_0001, TYMED_HGLOBAL as u64];
            let mut med = [0u64; 3];
            let hr = crate::call_guest8(
                get_data,
                dtobj as u64,
                fmte.as_ptr() as u64,
                med.as_mut_ptr() as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr == S_OK && med[0] as u32 == TYMED_HGLOBAL && med[1] != 0 {
                let h = med[1] as HANDLE;
                let p = GlobalLock(h);
                if !p.is_null() && GlobalSize(h) >= 4 {
                    s.saw_pref_effect = Some(p.cast::<u32>().read_unaligned());
                }
                GlobalUnlock(h);
                ole32::ReleaseStgMedium(med.as_mut_ptr().cast());
            }
        }
        let fmte_hdrop = [CF_HDROP as u64, 0, 0xffff_ffff_0000_0001, TYMED_HGLOBAL as u64];
        let mut med_hdrop = [0u64; 3];
        let hr = crate::call_guest8(
            get_data,
            dtobj as u64,
            fmte_hdrop.as_ptr() as u64,
            med_hdrop.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr == S_OK && med_hdrop[0] as u32 == TYMED_HGLOBAL && med_hdrop[1] != 0 {
            let hdrop = med_hdrop[1] as HANDLE;
            let count = shell32::DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
            s.saw_hdrop = count >= 1;
            ole32::ReleaseStgMedium(med_hdrop.as_mut_ptr().cast());
        }
    }

    unsafe extern "win64" fn target_enter(
        this: *mut MockTarget,
        dtobj: *mut c_void,
        _keys: u32,
        _pt: u64,
        effect: *mut u32,
    ) -> HRESULT {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.enter_calls += 1;
        if !s.expected_dtobj.is_null() {
            assert_eq!(dtobj, s.expected_dtobj);
        }
        s.saw_enter_allowed = effect.read_unaligned();
        probe_dtobj_formats(dtobj, s);
        effect.write_unaligned(s.enter_reply_effect);
        S_OK
    }

    unsafe extern "win64" fn target_over(
        this: *mut MockTarget,
        _keys: u32,
        _pt: u64,
        effect: *mut u32,
    ) -> HRESULT {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.over_calls += 1;
        effect.write_unaligned(s.enter_reply_effect);
        if s.cancel_on_over {
            message::current_queue().post(MSG {
                message: wm::KEYDOWN,
                wparam: keymap::VK_ESCAPE as usize,
                pt: s.post_on_over_pt,
                ..MSG::default()
            });
        } else if s.release_button_on_over {
            let mut ks = [0u8; 256];
            input::GetKeyboardState(ks.as_mut_ptr());
            ks[keymap::VK_LBUTTON as usize] = 0;
            input::SetKeyboardState(ks.as_ptr());
            message::current_queue().post(MSG {
                message: wm::KEYDOWN,
                wparam: b'B' as usize,
                pt: s.post_on_over_pt,
                ..MSG::default()
            });
        }
        S_OK
    }

    unsafe extern "win64" fn target_leave(this: *mut MockTarget) -> HRESULT {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.leave_calls += 1;
        S_OK
    }

    unsafe extern "win64" fn target_drop(
        this: *mut MockTarget,
        dtobj: *mut c_void,
        _keys: u32,
        _pt: u64,
        effect: *mut u32,
    ) -> HRESULT {
        let s = &mut *addr_of!((*this).state).read_unaligned();
        s.drop_calls += 1;
        if !s.expected_dtobj.is_null() {
            assert_eq!(dtobj, s.expected_dtobj);
        }
        s.saw_drop_allowed = effect.read_unaligned();
        effect.write_unaligned(s.drop_reply_effect);
        if !s.revoke_effect_page.is_null() {
            let mut old = 0u32;
            assert_ne!(
                VirtualProtect(s.revoke_effect_page, 0x1000, PAGE_READONLY, &mut old),
                FALSE
            );
        }
        S_OK
    }

    fn make_folder_vtbl() -> [usize; 13] {
        register_vtable([
            folder_qi as *const () as usize,
            folder_addref as *const () as usize,
            folder_release as *const () as usize,
            folder_notimpl as *const () as usize,
            folder_notimpl as *const () as usize,
            folder_notimpl as *const () as usize,
            folder_notimpl as *const () as usize,
            folder_notimpl as *const () as usize,
            folder_notimpl as *const () as usize,
            folder_get_attrs as *const () as usize,
            folder_get_ui as *const () as usize,
            folder_notimpl as *const () as usize,
            folder_notimpl as *const () as usize,
        ])
    }

    fn make_data_vtbl() -> [usize; 12] {
        register_vtable([
            data_qi as *const () as usize,
            data_addref as *const () as usize,
            data_release as *const () as usize,
            data_get_data as *const () as usize,
            data_notimpl as *const () as usize,
            data_notimpl as *const () as usize,
            data_notimpl as *const () as usize,
            data_set_data as *const () as usize,
            data_notimpl as *const () as usize,
            data_notimpl as *const () as usize,
            data_notimpl as *const () as usize,
            data_notimpl as *const () as usize,
        ])
    }

    fn make_target_vtbl() -> [usize; 7] {
        register_vtable([
            target_qi as *const () as usize,
            target_addref as *const () as usize,
            target_release as *const () as usize,
            target_enter as *const () as usize,
            target_over as *const () as usize,
            target_leave as *const () as usize,
            target_drop as *const () as usize,
        ])
    }

    fn make_helper_vtbl() -> [usize; 5] {
        register_vtable([
            helper_qi as *const () as usize,
            helper_addref as *const () as usize,
            helper_release as *const () as usize,
            helper_init_from_bitmap as *const () as usize,
            helper_init_from_window as *const () as usize,
        ])
    }

    fn make_factory_vtbl() -> [usize; 5] {
        register_vtable([
            factory_qi as *const () as usize,
            factory_addref as *const () as usize,
            factory_release as *const () as usize,
            factory_create as *const () as usize,
            factory_lock as *const () as usize,
        ])
    }

    unsafe fn drain_queue() {
        let mut msg = MSG::default();
        // Only discard stale input. WM_PAINT stays pending until dispatched.
        for (first, last) in [(0x100, 0x109), (0x200, 0x20e)] {
            while message::PeekMessageW(&mut msg, null_mut(), first, last, message::PM_REMOVE) != FALSE {}
        }
    }

    #[test]
    fn drag438_validation_and_uninitialized_ole() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cf_pref =
                RegisterClipboardFormatW(to_wide_z("Preferred DropEffect").as_ptr()) as u16;
            let data_vtbl = make_data_vtbl();
            let folder_vtbl = make_folder_vtbl();

            let mut dstate = DataState {
                refs: 1,
                set_data_calls: 0,
                pref_effect: None,
                set_data_hr: S_OK,
                cf_pref,
            };
            let mut dtobj = MockDataObject {
                vtbl: data_vtbl.as_ptr(),
                state: addr_of_mut!(dstate),
            };
            let child = make_child_pidl(1);
            let mut fstate = FolderState {
                refs: 1,
                attr_calls: 0,
                ui_calls: 0,
                expected_pidl: child.as_ptr(),
                saw_initial_attr: 0,
                return_attr: DROPEFFECT_COPY | DROPEFFECT_LINK,
                ui_hr: S_OK,
                dtobj: addr_of_mut!(dtobj),
                revoke_pidl_page: null_mut(),
            };
            let mut folder = MockFolder {
                vtbl: folder_vtbl.as_ptr(),
                state: addr_of_mut!(fstate),
            };

            // 1. NULL psf + NULL pidl => E_FAIL (WS03 0x12d010 -> 0x12d1a8).
            assert_eq!(DragDrop(null_mut(), null_mut(), null(), 0, null_mut()), E_FAIL);

            // 2. Non-null psf with invalid child PIDLs => E_INVALIDARG, psf untouched.
            let empty_pidl = [0u8, 0u8];
            let bad_cb1_pidl = [1u8, 0u8, 0u8, 0u8];
            let multi_pidl = [4u8, 0, 1, 2, 4, 0, 3, 4, 0, 0];
            assert_eq!(
                DragDrop(null_mut(), addr_of_mut!(folder).cast(), null(), 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                DragDrop(
                    null_mut(),
                    addr_of_mut!(folder).cast(),
                    empty_pidl.as_ptr(),
                    0,
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DragDrop(
                    null_mut(),
                    addr_of_mut!(folder).cast(),
                    bad_cb1_pidl.as_ptr(),
                    0,
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DragDrop(
                    null_mut(),
                    addr_of_mut!(folder).cast(),
                    multi_pidl.as_ptr(),
                    0,
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(fstate.refs, 1);
            assert_eq!(fstate.attr_calls, 0);

            // 3. Guard / read-only output pointer rejected on entry before touching psf.
            let page = VirtualAlloc(null_mut(), 0x2000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old = 0u32;
            assert_ne!(VirtualProtect(page, 0x1000, PAGE_READONLY, &mut old), FALSE);
            assert_ne!(
                VirtualProtect(page.cast::<u8>().add(0x1000).cast(), 0x1000, PAGE_NOACCESS, &mut old),
                FALSE
            );
            assert_eq!(
                DragDrop(
                    null_mut(),
                    addr_of_mut!(folder).cast(),
                    child.as_ptr(),
                    0,
                    page.cast::<u32>(),
                ),
                E_POINTER
            );
            assert_eq!(
                DragDrop(
                    null_mut(),
                    addr_of_mut!(folder).cast(),
                    page.cast::<u8>().add(0x1000),
                    0,
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DragDrop(
                    null_mut(),
                    page.cast::<u8>().add(0x1000).cast(),
                    child.as_ptr(),
                    0,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(fstate.refs, 1);

            // 4. Zero vtable slot on guest IShellFolder rejected via interface::method.
            let bad_vtbl = [0usize; 13];
            let mut bad_folder = MockFolder {
                vtbl: bad_vtbl.as_ptr(),
                state: addr_of_mut!(fstate),
            };
            assert_eq!(
                DragDrop(
                    null_mut(),
                    addr_of_mut!(bad_folder).cast(),
                    child.as_ptr(),
                    0,
                    null_mut(),
                ),
                E_NOTIMPL
            );

            // 5. GetUIObjectOf error propagates and balances psf refcount.
            fstate.ui_hr = E_ACCESSDENIED;
            let mut eff = 0xdead_beefu32;
            assert_eq!(
                DragDrop(
                    null_mut(),
                    addr_of_mut!(folder).cast(),
                    child.as_ptr(),
                    DROPEFFECT_COPY,
                    &mut eff,
                ),
                E_ACCESSDENIED
            );
            assert_eq!(eff, 0xdead_beef);
            assert_eq!(fstate.refs, 1);
            assert_eq!(dstate.refs, 1);

            // 6. Uninitialized OLE reaches SHDoDragDrop -> CO_E_NOTINITIALIZED, refcounts balanced.
            fstate.ui_hr = S_OK;
            assert_eq!(
                DragDrop(
                    null_mut(),
                    addr_of_mut!(folder).cast(),
                    child.as_ptr(),
                    DROPEFFECT_LINK,
                    &mut eff,
                ),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(fstate.refs, 1);
            assert_eq!(dstate.refs, 1);
            assert_eq!(dstate.set_data_calls, 1);
            assert_eq!(dstate.pref_effect, Some(DROPEFFECT_LINK));

            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), FALSE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn drag438_guest_folder_genuine_drop_cancel_helper_and_output_lifetime() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let mut saved_keys = [0u8; 256];
            input::GetKeyboardState(saved_keys.as_mut_ptr());
            let mut saved_pos = POINT { x: 0, y: 0 };
            cursor::GetCursorPos(&mut saved_pos);

            let cf_pref =
                RegisterClipboardFormatW(to_wide_z("Preferred DropEffect").as_ptr()) as u16;
            assert_ne!(cf_pref, 0);

            let atom = class::register(class::ClassDesc {
                name: "Drag438NativeTarget".into(),
                style: 0,
                wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                icon_sm: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                unicode: true,
            });
            assert_ne!(atom, 0);
            let cls = atom as *const u16;
            let target_hwnd = window::CreateWindowExW(
                ws::EX_TOPMOST | ws::EX_NOACTIVATE,
                cls,
                null(),
                ws::POPUP,
                40,
                50,
                220,
                160,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!target_hwnd.is_null());
            window::ShowWindow(target_hwnd, window::SW_SHOWNOACTIVATE);
            let pt = POINT { x: 110, y: 120 };
            assert_eq!(window::WindowFromPoint(pt), target_hwnd);

            let data_vtbl = make_data_vtbl();
            let folder_vtbl = make_folder_vtbl();
            let target_vtbl = make_target_vtbl();
            let helper_vtbl = make_helper_vtbl();
            let factory_vtbl = make_factory_vtbl();

            let mut dstate = DataState {
                refs: 1,
                set_data_calls: 0,
                pref_effect: None,
                set_data_hr: S_OK,
                cf_pref,
            };
            let mut dtobj = MockDataObject {
                vtbl: data_vtbl.as_ptr(),
                state: addr_of_mut!(dstate),
            };
            let child = make_child_pidl(7);
            let mut fstate = FolderState {
                refs: 1,
                attr_calls: 0,
                ui_calls: 0,
                expected_pidl: child.as_ptr(),
                saw_initial_attr: 0,
                return_attr: 0x4000_0000 | DROPEFFECT_COPY | DROPEFFECT_LINK,
                ui_hr: S_OK,
                dtobj: addr_of_mut!(dtobj),
                revoke_pidl_page: null_mut(),
            };
            let mut folder = MockFolder {
                vtbl: folder_vtbl.as_ptr(),
                state: addr_of_mut!(fstate),
            };
            let mut tstate = TargetState {
                refs: 1,
                enter_calls: 0,
                over_calls: 0,
                leave_calls: 0,
                drop_calls: 0,
                expected_dtobj: addr_of_mut!(dtobj).cast(),
                saw_enter_allowed: 0,
                saw_drop_allowed: 0,
                enter_reply_effect: DROPEFFECT_COPY | DROPEFFECT_MOVE,
                drop_reply_effect: DROPEFFECT_MOVE | DROPEFFECT_LINK,
                release_button_on_over: true,
                cancel_on_over: false,
                post_on_over_pt: pt,
                cf_pref,
                saw_pref_effect: None,
                saw_hdrop: false,
                revoke_effect_page: null_mut(),
            };
            let mut target = MockTarget {
                vtbl: target_vtbl.as_ptr(),
                state: addr_of_mut!(tstate),
            };
            assert_eq!(RegisterDragDrop(target_hwnd, addr_of_mut!(target).cast()), S_OK);
            assert_eq!(tstate.refs, 2);

            let mut hstate = HelperState {
                factory_refs: 1,
                helper_refs: 1,
                init_calls: 0,
                saw_hwnd: null_mut(),
                saw_ppt_null: false,
                saw_dtobj: null_mut(),
                helper_obj: null_mut(),
            };
            let mut helper = MockHelper {
                vtbl: helper_vtbl.as_ptr(),
                state: addr_of_mut!(hstate),
            };
            hstate.helper_obj = addr_of_mut!(helper);
            let mut factory = MockFactory {
                vtbl: factory_vtbl.as_ptr(),
                state: addr_of_mut!(hstate),
            };
            let clsid_bytes = CLSID_DRAGDROPHELPER.to_bytes();
            let mut reg_cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    addr_of_mut!(factory).cast(),
                    CLSCTX_INPROC_SERVER,
                    1, // REGCLS_MULTIPLEUSE
                    &mut reg_cookie,
                ),
                S_OK
            );

            // 1. Genuine drop with DragEnter -> DragOver -> Drop, unaligned output + canary bytes.
            drain_queue();
            let mut ks = [0u8; 256];
            ks[keymap::VK_LBUTTON as usize] = 0x80;
            input::SetKeyboardState(ks.as_ptr());
            message::current_queue().post(MSG {
                message: wm::KEYDOWN,
                wparam: b'A' as usize,
                pt,
                ..MSG::default()
            });
            let mut raw_out = [0x5au8; 6];
            let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<u32>();
            let hr = DragDrop(
                target_hwnd,
                addr_of_mut!(folder).cast(),
                child.as_ptr(),
                DROPEFFECT_LINK,
                unaligned_out,
            );
            assert_eq!(hr, DRAGDROP_S_DROP);
            assert_eq!(unaligned_out.read_unaligned(), DROPEFFECT_LINK);
            assert_eq!((raw_out[0], raw_out[5]), (0x5a, 0x5a));
            assert_eq!(fstate.saw_initial_attr, SFGAO_DROP_MASK);
            assert_eq!(dstate.set_data_calls, 1);
            assert_eq!(dstate.pref_effect, Some(DROPEFFECT_LINK));
            assert_eq!(hstate.init_calls, 1);
            assert_eq!(hstate.saw_hwnd, target_hwnd);
            assert!(hstate.saw_ppt_null);
            assert_eq!(hstate.saw_dtobj, addr_of_mut!(dtobj).cast());
            assert_eq!(hstate.helper_refs, 1);
            assert_eq!((tstate.enter_calls, tstate.over_calls, tstate.drop_calls, tstate.leave_calls), (1, 1, 1, 0));
            assert_eq!(tstate.saw_enter_allowed, DROPEFFECT_COPY | DROPEFFECT_LINK);
            assert_eq!(tstate.saw_drop_allowed, DROPEFFECT_COPY | DROPEFFECT_LINK);
            assert_eq!(tstate.saw_pref_effect, Some(DROPEFFECT_LINK));
            assert_eq!(fstate.refs, 1);
            assert_eq!(dstate.refs, 1);

            // 2. Cancellation via VK_ESCAPE after DragEnter/DragOver -> DragLeave, DRAGDROP_S_CANCEL + DROPEFFECT_NONE.
            drain_queue();
            ks[keymap::VK_LBUTTON as usize] = 0x80;
            input::SetKeyboardState(ks.as_ptr());
            tstate.release_button_on_over = false;
            tstate.cancel_on_over = true;
            message::current_queue().post(MSG {
                message: wm::KEYDOWN,
                wparam: b'X' as usize,
                pt,
                ..MSG::default()
            });
            let mut cancel_eff = 0x99u32;
            let hr = DragDrop(
                target_hwnd,
                addr_of_mut!(folder).cast(),
                child.as_ptr(),
                0,
                &mut cancel_eff,
            );
            assert_eq!(hr, DRAGDROP_S_CANCEL);
            assert_eq!(cancel_eff, DROPEFFECT_NONE);
            assert_eq!(tstate.leave_calls, 1);
            assert_eq!(tstate.drop_calls, 1);
            assert_eq!(dstate.set_data_calls, 1); // dwPrefEffect == 0 skipped SetData

            // 3. Output pointer revoked to PAGE_READONLY during Drop -> E_POINTER, no write, clean Release.
            tstate.cancel_on_over = false;
            ks[keymap::VK_LBUTTON as usize] = 0;
            input::SetKeyboardState(ks.as_ptr());
            let out_page = VirtualAlloc(null_mut(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!out_page.is_null());
            out_page.cast::<u32>().write_unaligned(0x1357_9bdf);
            tstate.revoke_effect_page = out_page;
            drain_queue();
            message::current_queue().post(MSG {
                message: wm::KEYDOWN,
                wparam: b'C' as usize,
                pt,
                ..MSG::default()
            });
            let hr = DragDrop(
                target_hwnd,
                addr_of_mut!(folder).cast(),
                child.as_ptr(),
                DROPEFFECT_COPY,
                out_page.cast::<u32>(),
            );
            assert_eq!(hr, E_POINTER);
            assert_eq!(out_page.cast::<u32>().read_unaligned(), 0x1357_9bdf);
            assert_eq!(fstate.refs, 1);
            assert_eq!(dstate.refs, 1);
            tstate.revoke_effect_page = null_mut();
            assert_ne!(VirtualFree(out_page, 0, MEM_RELEASE), FALSE);

            // 4. Child PIDL revoked during GetAttributesOf -> rejected before GetUIObjectOf.
            let pidl_page = VirtualAlloc(null_mut(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!pidl_page.is_null());
            std::ptr::copy_nonoverlapping(child.as_ptr(), pidl_page.cast::<u8>(), child.len());
            fstate.expected_pidl = pidl_page.cast::<u8>();
            fstate.revoke_pidl_page = pidl_page;
            let ui_before = fstate.ui_calls;
            assert_eq!(
                DragDrop(
                    target_hwnd,
                    addr_of_mut!(folder).cast(),
                    pidl_page.cast::<u8>(),
                    0,
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(fstate.ui_calls, ui_before);
            assert_eq!(fstate.refs, 1);
            assert_ne!(VirtualFree(pidl_page, 0, MEM_RELEASE), FALSE);

            assert_eq!(CoRevokeClassObject(reg_cookie), S_OK);
            assert_eq!(hstate.factory_refs, 1);
            assert_eq!(RevokeDragDrop(target_hwnd), S_OK);
            assert_eq!(tstate.refs, 1);
            assert_ne!(window::DestroyWindow(target_hwnd), FALSE);
            assert_ne!(class::UnregisterClassW(cls, null_mut()), FALSE);
            input::SetKeyboardState(saved_keys.as_ptr());
            cursor::SetCursorPos(saved_pos.x, saved_pos.y);
            OleUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn drag438_null_psf_binds_real_file_and_rooted_pidl() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        static SEQ: AtomicUsize = AtomicUsize::new(1);
        std::thread::spawn(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let mut saved_keys = [0u8; 256];
            input::GetKeyboardState(saved_keys.as_mut_ptr());
            let mut saved_pos = POINT { x: 0, y: 0 };
            cursor::GetCursorPos(&mut saved_pos);

            // Create a strictly guest-local file in the virtual temp directory.
            let mut tmp_buf = [0u16; 260];
            let n = GetTempPathW(tmp_buf.len() as u32, tmp_buf.as_mut_ptr());
            assert!(n > 0 && (n as usize) < tmp_buf.len());
            let dir = String::from_utf16_lossy(&tmp_buf[..n as usize]);
            let _mount = crate::path::tests::temp_mount(&dir);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let file_path = format!("{dir}drag438_native_{id}.txt");
            let wide_path = to_wide_z(&file_path);
            let hfile = CreateFileW(
                wide_path.as_ptr(),
                0x4000_0000, // GENERIC_WRITE
                3,           // FILE_SHARE_READ | FILE_SHARE_WRITE
                null_mut(),
                2,           // CREATE_ALWAYS
                0x80,        // FILE_ATTRIBUTE_NORMAL
                null_mut(),
            );
            assert_ne!(hfile, INVALID_HANDLE_VALUE);
            assert_ne!(CloseHandle(hfile), FALSE);

            let mut abs_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHParseDisplayName(wide_path.as_ptr(), null_mut(), &mut abs_pidl, 0, null_mut()),
                S_OK
            );
            assert!(!abs_pidl.is_null());

            let atom = class::register(class::ClassDesc {
                name: "Drag438NullPsfTarget".into(),
                style: 0,
                wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                icon_sm: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                unicode: true,
            });
            assert_ne!(atom, 0);
            let cls = atom as *const u16;
            let target_hwnd = window::CreateWindowExW(
                ws::EX_TOPMOST | ws::EX_NOACTIVATE,
                cls,
                null(),
                ws::POPUP,
                60,
                60,
                200,
                160,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!target_hwnd.is_null());
            window::ShowWindow(target_hwnd, window::SW_SHOWNOACTIVATE);
            let pt = POINT { x: 120, y: 120 };
            assert_eq!(window::WindowFromPoint(pt), target_hwnd);

            let cf_pref =
                RegisterClipboardFormatW(to_wide_z("Preferred DropEffect").as_ptr()) as u16;
            let target_vtbl = make_target_vtbl();
            let mut tstate = TargetState {
                refs: 1,
                enter_calls: 0,
                over_calls: 0,
                leave_calls: 0,
                drop_calls: 0,
                expected_dtobj: null_mut(),
                saw_enter_allowed: 0,
                saw_drop_allowed: 0,
                enter_reply_effect: DROPEFFECT_COPY,
                drop_reply_effect: DROPEFFECT_COPY,
                release_button_on_over: false,
                cancel_on_over: false,
                post_on_over_pt: pt,
                cf_pref,
                saw_pref_effect: None,
                saw_hdrop: false,
                revoke_effect_page: null_mut(),
            };
            let mut target = MockTarget {
                vtbl: target_vtbl.as_ptr(),
                state: addr_of_mut!(tstate),
            };
            assert_eq!(RegisterDragDrop(target_hwnd, addr_of_mut!(target).cast()), S_OK);

            // 1. Direct absolute PIDL with psf == NULL.
            drain_queue();
            let ks = [0u8; 256];
            input::SetKeyboardState(ks.as_ptr());
            message::current_queue().post(MSG {
                message: wm::KEYDOWN,
                wparam: b'D' as usize,
                pt,
                ..MSG::default()
            });
            let mut effect = 0u32;
            let hr = DragDrop(target_hwnd, null_mut(), abs_pidl, DROPEFFECT_COPY, &mut effect);
            assert_eq!(hr, DRAGDROP_S_DROP);
            assert_eq!(effect, DROPEFFECT_COPY);
            assert_eq!(tstate.drop_calls, 1);
            assert!(tstate.saw_hdrop);
            assert_eq!(tstate.saw_pref_effect, Some(DROPEFFECT_COPY));

            // 2. Single-item SHID_ROOTED (0x1e) wrapper around the absolute PIDL.
            let (raw_abs, _, _) = validate_absolute_pidl(abs_pidl).unwrap();
            let rooted_cb = (ROOTED_HEADER_LEN + raw_abs.len()) as u16;
            let mut rooted = Vec::with_capacity(rooted_cb as usize + 2);
            rooted.extend_from_slice(&rooted_cb.to_le_bytes());
            rooted.push(SHID_ROOTED);
            rooted.push(0);
            rooted.extend_from_slice(&[0u8; 16]);
            rooted.extend_from_slice(&raw_abs);
            rooted.extend_from_slice(&[0u8, 0u8]);

            tstate.saw_hdrop = false;
            tstate.saw_pref_effect = None;
            drain_queue();
            message::current_queue().post(MSG {
                message: wm::KEYDOWN,
                wparam: b'R' as usize,
                pt,
                ..MSG::default()
            });
            effect = 0;
            let hr = DragDrop(
                target_hwnd,
                null_mut(),
                rooted.as_ptr(),
                DROPEFFECT_MOVE,
                &mut effect,
            );
            assert_eq!(hr, DRAGDROP_S_DROP);
            assert_eq!(effect, DROPEFFECT_COPY);
            assert_eq!(tstate.drop_calls, 2);
            assert!(tstate.saw_hdrop);
            assert_eq!(tstate.saw_pref_effect, Some(DROPEFFECT_MOVE));

            assert_eq!(RevokeDragDrop(target_hwnd), S_OK);
            assert_ne!(window::DestroyWindow(target_hwnd), FALSE);
            assert_ne!(class::UnregisterClassW(cls, null_mut()), FALSE);
            shell32::ILFree(abs_pidl);
            let _ = DeleteFileW(wide_path.as_ptr());
            input::SetKeyboardState(saved_keys.as_ptr());
            cursor::SetCursorPos(saved_pos.x, saved_pos.y);
            OleUninitialize();
        })
        .join()
        .unwrap();
    }
}
