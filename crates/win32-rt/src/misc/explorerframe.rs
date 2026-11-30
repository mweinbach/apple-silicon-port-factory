// Ported from Wine 11.23 dlls/explorerframe/ (LGPL-2.1-or-later)
//! `explorerframe.dll`: Windows Explorer Frame COM components.
//!
//! Implements:
//! - `CLSID_NamespaceTreeControl`: `INameSpaceTreeControl` + `INameSpaceTreeControl2` + `IOleWindow`
//!   with full in-memory root/item tree state, `IShellItemArray` enumeration (`GetRootItems`,
//!   `GetSelectedItems`), item state (`SetItemState`/`GetItemState`/`GetItemCustomState`/
//!   `SetItemCustomState`), navigation (`GetNextItem`), `HitTest`, `GetItemRect`, `CollapseAll`,
//!   control styles (`SetControlStyle`/`GetControlStyle`/`SetControlStyle2`/`GetControlStyle2`),
//!   and `TreeAdvise`/`TreeUnadvise` event delivery (`INameSpaceTreeControlEvents`).
//! - `CLSID_TaskbarList`: `ITaskbarList` / `ITaskbarList2` / `ITaskbarList3` / `ITaskbarList4`
//!   with per-HWND tab, fullscreen, progress, overlay, tooltip, and clip state tracking.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IClassFactory, IID_IUnknown,
};
use crate::strings;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

struct RetainedCom(usize);

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                com_call_release(self.0 as *mut c_void);
            }
        }
    }
}

impl RetainedCom {
    fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, IIDs, CLSIDs
// ---------------------------------------------------------------------------

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

pub const CLSID_NamespaceTreeControl: Guid = guid("ae054212-3535-4430-83ed-d501aa6680e6");
pub const CLSID_TaskbarList: Guid = guid("56fdf344-fd6d-11d0-958a-006097c9a090");

pub const IID_INameSpaceTreeControl: Guid = guid("028212a3-b627-47e9-8856-c14265554e4f");
pub const IID_INameSpaceTreeControl2: Guid = guid("7cc7aed8-290e-49bc-8945-c1401cc9306c");
pub const IID_INameSpaceTreeControlEvents: Guid = guid("93d77985-b3d8-4484-8318-672cdda002ce");
pub const IID_INameSpaceTreeControlCustomDraw: Guid = guid("2d3ba758-33ee-42d5-bb7b-5f3431d86c78");
pub const IID_INameSpaceTreeControlDropHandler: Guid = guid("f9c665d6-c2f2-4c19-bf33-8322d7352f51");

pub const IID_ITaskbarList: Guid = guid("56fdf342-fd6d-11d0-958a-006097c9a090");
pub const IID_ITaskbarList2: Guid = guid("602d4995-b13a-429b-a66e-1935e44f4317");
pub const IID_ITaskbarList3: Guid = guid("ea1afb91-9e28-4b86-90e9-9e9f8a5eefaf");
pub const IID_ITaskbarList4: Guid = guid("c43dc798-95d1-4bea-9030-bb99e2983a1a");

const IID_IOleWindow: Guid = guid("00000114-0000-0000-c000-000000000046");
const IID_IShellItemArray: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");
const IID_IEnumShellItems: Guid = guid("70629033-e363-4a28-a567-0db78006e6d7");

// NSTCSTYLE flags
const NSTCS_HASEXPANDOS: u32 = 0x0000_0001;
const NSTCS_HASLINES: u32 = 0x0000_0002;
const NSTCS_SINGLECLICKEXPAND: u32 = 0x0000_0004;
const NSTCS_FULLROWSELECT: u32 = 0x0000_0008;
const NSTCS_HORIZONTALSCROLL: u32 = 0x0000_0020;
const NSTCS_ROOTHASEXPANDO: u32 = 0x0000_0040;
const NSTCS_SHOWSELECTIONALWAYS: u32 = 0x0000_0080;
const NSTCS_NOINFOTIP: u32 = 0x0000_0200;
const NSTCS_EVENHEIGHT: u32 = 0x0000_0400;
const NSTCS_NOREPLACEOPEN: u32 = 0x0000_0800;
const NSTCS_DISABLEDRAGDROP: u32 = 0x0000_1000;
const NSTCS_NOORDERSTREAM: u32 = 0x0000_2000;
const NSTCS_BORDER: u32 = 0x0000_8000;
const NSTCS_NOEDITLABELS: u32 = 0x0001_0000;
const NSTCS_TABSTOP: u32 = 0x0002_0000;
const NSTCS_FAVORITESMODE: u32 = 0x0008_0000;
const NSTCS_EMPTYTEXT: u32 = 0x0040_0000;
const NSTCS_CHECKBOXES: u32 = 0x0080_0000;
const NSTCS_ALLOWJUNCTIONS: u32 = 0x1000_0000;
const NSTCS_SHOWTABSBUTTON: u32 = 0x2000_0000;
const NSTCS_SHOWDELETEBUTTON: u32 = 0x4000_0000;
const NSTCS_SHOWREFRESHBUTTON: u32 = 0x8000_0000;

const KNOWN_NSTC_STYLES: u32 = NSTCS_HASEXPANDOS
    | NSTCS_HASLINES
    | NSTCS_FULLROWSELECT
    | NSTCS_HORIZONTALSCROLL
    | NSTCS_ROOTHASEXPANDO
    | NSTCS_SHOWSELECTIONALWAYS
    | NSTCS_NOINFOTIP
    | NSTCS_EVENHEIGHT
    | NSTCS_DISABLEDRAGDROP
    | NSTCS_NOEDITLABELS
    | NSTCS_CHECKBOXES
    | NSTCS_TABSTOP
    | NSTCS_BORDER
    | NSTCS_SINGLECLICKEXPAND
    | NSTCS_NOREPLACEOPEN
    | NSTCS_NOORDERSTREAM
    | NSTCS_FAVORITESMODE
    | NSTCS_EMPTYTEXT
    | NSTCS_ALLOWJUNCTIONS
    | NSTCS_SHOWTABSBUTTON
    | NSTCS_SHOWDELETEBUTTON
    | NSTCS_SHOWREFRESHBUTTON;

// NSTCITEMSTATE flags
const NSTCIS_SELECTED: u32 = 0x0001;
const NSTCIS_EXPANDED: u32 = 0x0002;
const NSTCIS_BOLD: u32 = 0x0004;
const NSTCIS_DISABLED: u32 = 0x0008;
const NSTCIS_SELECTEDNOEXPAND: u32 = 0x0010;

// NSTCROOTSTYLE flags
const NSTCRS_EXPANDED: u32 = 0x0002;

// NSTCGNI enum
const NSTCGNI_NEXT: u32 = 0;
const NSTCGNI_NEXTVISIBLE: u32 = 1;
const NSTCGNI_PREV: u32 = 2;
const NSTCGNI_PREVVISIBLE: u32 = 3;
const NSTCGNI_PARENT: u32 = 4;
const NSTCGNI_CHILD: u32 = 5;
const NSTCGNI_FIRSTVISIBLE: u32 = 6;
const NSTCGNI_LASTVISIBLE: u32 = 7;

// SICHINT_DISPLAY
const SICHINT_DISPLAY: u32 = 0;

static MODULE_REFS: AtomicU32 = AtomicU32::new(0);

fn lock_module() {
    MODULE_REFS.fetch_add(1, Ordering::AcqRel);
}

fn unlock_module() {
    let _ = MODULE_REFS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
        Some(v.saturating_sub(1))
    });
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DLLVERSIONINFO {
    cb_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
}

const _: () = assert!(std::mem::size_of::<DLLVERSIONINFO>() == 20);

// ---------------------------------------------------------------------------
// Internal IShellItemArray + IEnumShellItems implementation
// ---------------------------------------------------------------------------

struct ShellItemArrayInner {
    items: Mutex<Vec<usize>>,
}

impl Drop for ShellItemArrayInner {
    fn drop(&mut self) {
        let items = {
            let mut g = self.items.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *g)
        };
        for ptr in items {
            if ptr != 0 {
                unsafe {
                    com_call_release(ptr as *mut c_void);
                }
            }
        }
    }
}

type ShellItemArrayObj = ComObj<ShellItemArrayInner>;
static SHELL_ITEM_ARRAY_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

struct EnumShellItemsInner {
    items: Vec<usize>,
    pos: Mutex<usize>,
}

impl Drop for EnumShellItemsInner {
    fn drop(&mut self) {
        for &ptr in &self.items {
            if ptr != 0 {
                unsafe {
                    com_call_release(ptr as *mut c_void);
                }
            }
        }
    }
}

type EnumShellItemsObj = ComObj<EnumShellItemsInner>;
static ENUM_SHELL_ITEMS_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe extern "win64" fn esi_qi(
    this: *mut EnumShellItemsObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumShellItems])
}

unsafe extern "win64" fn esi_next(
    this: *mut EnumShellItemsObj,
    celt: u32,
    rgelt: *mut *mut c_void,
    fetched: *mut u32,
) -> HRESULT {
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, 0);
    }
    if this.is_null() || rgelt.is_null() {
        return E_INVALIDARG;
    }
    let slice: Vec<usize> = {
        let mut pos = (*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let avail = (*this).inner.items.len().saturating_sub(*pos);
        let take = (celt as usize).min(avail);
        let out = (&(*this).inner.items)[*pos..*pos + take].to_vec();
        *pos += take;
        out
    };
    for (i, ptr) in slice.iter().enumerate() {
        if *ptr != 0 {
            com_call_add_ref(*ptr as *mut c_void);
        }
        std::ptr::write_unaligned(rgelt.add(i), *ptr as *mut c_void);
    }
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, slice.len() as u32);
    }
    if slice.len() == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn esi_skip(this: *mut EnumShellItemsObj, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut pos = (*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let len = (*this).inner.items.len();
    let new_pos = pos.saturating_add(celt as usize);
    if new_pos > len {
        *pos = len;
        S_FALSE
    } else {
        *pos = new_pos;
        S_OK
    }
}

unsafe extern "win64" fn esi_reset(this: *mut EnumShellItemsObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *(*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn esi_clone(
    this: *mut EnumShellItemsObj,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    write_null_out(ppenum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let pos = *(*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = (*this).inner.items.clone();
    for &p in &cloned {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    let obj = ComObj::new(
        enum_shell_items_vtbl(),
        EnumShellItemsInner { items: cloned, pos: Mutex::new(pos) },
    );
    std::ptr::write_unaligned(ppenum, obj as *mut c_void);
    S_OK
}

fn enum_shell_items_vtbl() -> *const usize {
    register_vtable_once(&ENUM_SHELL_ITEMS_VTBL, || {
        [
            esi_qi as *const () as usize,
            com_add_ref::<EnumShellItemsInner> as *const () as usize,
            com_release::<EnumShellItemsInner> as *const () as usize,
            esi_next as *const () as usize,
            esi_skip as *const () as usize,
            esi_reset as *const () as usize,
            esi_clone as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn sia_qi(
    this: *mut ShellItemArrayObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IShellItemArray])
}

unsafe extern "win64" fn sia_not_impl() -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sia_get_attributes(
    _this: *mut ShellItemArrayObj,
    _flags: u32,
    _mask: u32,
    p_attribs: *mut u32,
) -> HRESULT {
    if p_attribs.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_attribs, 0);
    S_OK
}

unsafe extern "win64" fn sia_get_count(
    this: *mut ShellItemArrayObj,
    pdw_num_items: *mut u32,
) -> HRESULT {
    if pdw_num_items.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let count = (*this).inner.items.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    std::ptr::write_unaligned(pdw_num_items, count);
    S_OK
}

unsafe extern "win64" fn sia_get_item_at(
    this: *mut ShellItemArrayObj,
    dw_index: u32,
    ppsi: *mut *mut c_void,
) -> HRESULT {
    if ppsi.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsi);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let item = {
        let g = (*this).inner.items.lock().unwrap_or_else(|e| e.into_inner());
        g.get(dw_index as usize).copied()
    };
    let Some(ptr) = item else {
        return E_FAIL;
    };
    if ptr != 0 {
        com_call_add_ref(ptr as *mut c_void);
    }
    std::ptr::write_unaligned(ppsi, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sia_enum_items(
    this: *mut ShellItemArrayObj,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    write_null_out(ppenum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let cloned = (*this).inner.items.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for &p in &cloned {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    let obj = ComObj::new(
        enum_shell_items_vtbl(),
        EnumShellItemsInner { items: cloned, pos: Mutex::new(0) },
    );
    std::ptr::write_unaligned(ppenum, obj as *mut c_void);
    S_OK
}

fn shell_item_array_vtbl() -> *const usize {
    register_vtable_once(&SHELL_ITEM_ARRAY_VTBL, || {
        [
            sia_qi as *const () as usize,
            com_add_ref::<ShellItemArrayInner> as *const () as usize,
            com_release::<ShellItemArrayInner> as *const () as usize,
            sia_not_impl as *const () as usize, // BindToHandler
            sia_not_impl as *const () as usize, // GetPropertyStore
            sia_not_impl as *const () as usize, // GetPropertyDescriptionList
            sia_get_attributes as *const () as usize,
            sia_get_count as *const () as usize,
            sia_get_item_at as *const () as usize,
            sia_enum_items as *const () as usize,
        ]
    })
}

unsafe fn create_shell_item_array(items: Vec<usize>) -> *mut c_void {
    for &p in &items {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    ComObj::new(shell_item_array_vtbl(), ShellItemArrayInner { items: Mutex::new(items) })
        as *mut c_void
}

unsafe fn shell_items_equal(a: *mut c_void, b: *mut c_void) -> bool {
    if a == b {
        return true;
    }
    if a.is_null() || b.is_null() {
        return false;
    }
    let mut order: i32 = -1;
    // IShellItem::Compare is vtable slot 7
    let hr = com_call_slot_raw(
        a,
        7,
        &[b as u64, SICHINT_DISPLAY as u64, &mut order as *mut i32 as u64],
    )
    .unwrap_or(E_FAIL as u64) as HRESULT;
    hr == S_OK && order == 0
}

// ---------------------------------------------------------------------------
// NamespaceTreeControl (INameSpaceTreeControl + INameSpaceTreeControl2 + IOleWindow)
// ---------------------------------------------------------------------------

struct NstcRootEntry {
    psi: Arc<RetainedCom>,
    _enum_flags: u32,
    _root_style: u32,
    _filter: Option<Arc<RetainedCom>>,
    state: u32,
    custom_state: i32,
}

struct NstcState {
    hwnd_parent: usize,
    hwnd_main: usize,
    rect: RECT,
    style: u32,
    style2: u32,
    theme: String,
    roots: Vec<NstcRootEntry>,
    selected_idx: Option<usize>,
    events: Option<Arc<RetainedCom>>,
    customdraw: Option<Arc<RetainedCom>>,
    dragdrop: Option<Arc<RetainedCom>>,
}

#[repr(C)]
struct NstcObj {
    vtbl_nstc2: *const usize,
    vtbl_ole_window: *const usize,
    refs: AtomicU32,
    state: Mutex<NstcState>,
}

static NSTC2_VTBL: OnceLock<[usize; 26]> = OnceLock::new();
static NSTC_OW_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

impl NstcObj {
    unsafe fn from_ole_window(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_ole_window);
        (iface as *mut u8).sub(off) as *mut Self
    }

    unsafe fn ole_window_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_ole_window);
        (this as *mut u8).add(off) as *mut c_void
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if this.is_null() {
            return E_INVALIDARG;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown
            || iid == IID_INameSpaceTreeControl
            || iid == IID_INameSpaceTreeControl2
        {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IOleWindow {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::ole_window_iface(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let drained = {
                let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
                (
                    std::mem::take(&mut st.roots),
                    st.events.take(),
                    st.customdraw.take(),
                    st.dragdrop.take(),
                )
            };
            drop(drained);
            drop(Box::from_raw(this));
            unlock_module();
            0
        } else {
            prev - 1
        }
    }
}

unsafe fn fire_on_item_added(events: &RetainedCom, psi: &RetainedCom, is_root: BOOL) {
    let ev = events.ptr();
    let item = psi.ptr();
    if ev.is_null() || item.is_null() {
        return;
    }
    com_call_add_ref(item);
    let _ = com_call_slot_raw(ev, 15, &[item as u64, is_root as u64]);
    com_call_release(item);
}

unsafe fn fire_on_item_deleted(events: &RetainedCom, psi: &RetainedCom, is_root: BOOL) {
    let ev = events.ptr();
    let item = psi.ptr();
    if ev.is_null() || item.is_null() {
        return;
    }
    com_call_add_ref(item);
    let _ = com_call_slot_raw(ev, 16, &[item as u64, is_root as u64]);
    com_call_release(item);
}

unsafe fn find_root_index(this: *mut NstcObj, psi: *mut c_void) -> Option<usize> {
    if psi.is_null() {
        return None;
    }
    let snapshot: Vec<Arc<RetainedCom>> = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.roots.iter().map(|r| Arc::clone(&r.psi)).collect()
    };
    for (idx, candidate) in snapshot.into_iter().enumerate() {
        if shell_items_equal(psi, candidate.ptr()) {
            return Some(idx);
        }
    }
    None
}

unsafe extern "win64" fn nstc_qi(
    this: *mut NstcObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    NstcObj::qi_impl(this, riid, ppv)
}
unsafe extern "win64" fn nstc_add_ref(this: *mut NstcObj) -> u32 {
    NstcObj::add_ref_impl(this)
}
unsafe extern "win64" fn nstc_release(this: *mut NstcObj) -> u32 {
    NstcObj::release_impl(this)
}

unsafe extern "win64" fn nstc_initialize(
    this: *mut NstcObj,
    hwnd_parent: HWND,
    prc: *const RECT,
    nstcs_flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let rect = if prc.is_null() {
        RECT::default()
    } else {
        std::ptr::read_unaligned(prc)
    };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.hwnd_parent = hwnd_parent as usize;
    st.hwnd_main = if !hwnd_parent.is_null() {
        hwnd_parent as usize
    } else {
        this as usize
    };
    st.rect = rect;
    st.style = nstcs_flags;
    S_OK
}

unsafe extern "win64" fn nstc_tree_advise(
    this: *mut NstcObj,
    handler: *mut c_void,
    cookie: *mut u32,
) -> HRESULT {
    if cookie.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(cookie, 0);
    if this.is_null() || handler.is_null() {
        return E_INVALIDARG;
    }
    {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.events.is_some() || st.customdraw.is_some() || st.dragdrop.is_some() {
            return E_FAIL;
        }
    }
    let mut ev: *mut c_void = std::ptr::null_mut();
    let mut cd: *mut c_void = std::ptr::null_mut();
    let mut dd: *mut c_void = std::ptr::null_mut();
    let _ = com_call_qi(handler, &IID_INameSpaceTreeControlEvents, &mut ev);
    let _ = com_call_qi(handler, &IID_INameSpaceTreeControlCustomDraw, &mut cd);
    let _ = com_call_qi(handler, &IID_INameSpaceTreeControlDropHandler, &mut dd);

    if ev.is_null() && cd.is_null() && dd.is_null() {
        return E_FAIL;
    }
    let ev_arc = (!ev.is_null()).then(|| Arc::new(RetainedCom(ev as usize)));
    let cd_arc = (!cd.is_null()).then(|| Arc::new(RetainedCom(cd as usize)));
    let dd_arc = (!dd.is_null()).then(|| Arc::new(RetainedCom(dd as usize)));
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.events.is_some() || st.customdraw.is_some() || st.dragdrop.is_some() {
        drop(st);
        drop((ev_arc, cd_arc, dd_arc));
        return E_FAIL;
    }
    st.events = ev_arc;
    st.customdraw = cd_arc;
    st.dragdrop = dd_arc;
    drop(st);
    std::ptr::write_unaligned(cookie, 1);
    S_OK
}

unsafe extern "win64" fn nstc_tree_unadvise(this: *mut NstcObj, _cookie: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let released = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.events.take(), st.customdraw.take(), st.dragdrop.take())
    };
    drop(released);
    S_OK
}

unsafe extern "win64" fn nstc_insert_root(
    this: *mut NstcObj,
    i_index: i32,
    psi_root: *mut c_void,
    grf_enum_flags: u32,
    grf_root_style: u32,
    pif: *mut c_void,
) -> HRESULT {
    if this.is_null() || psi_root.is_null() {
        return E_INVALIDARG;
    }
    com_call_add_ref(psi_root);
    let psi_arc = Arc::new(RetainedCom(psi_root as usize));
    let filter_arc = if !pif.is_null() {
        com_call_add_ref(pif);
        Some(Arc::new(RetainedCom(pif as usize)))
    } else {
        None
    };
    let initial_state = if (grf_root_style & NSTCRS_EXPANDED) != 0 {
        NSTCIS_EXPANDED
    } else {
        0
    };
    let events = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = (i_index.max(0) as usize).min(st.roots.len());
        st.roots.insert(
            idx,
            NstcRootEntry {
                psi: Arc::clone(&psi_arc),
                _enum_flags: grf_enum_flags,
                _root_style: grf_root_style,
                _filter: filter_arc,
                state: initial_state,
                custom_state: 0,
            },
        );
        if let Some(sel) = st.selected_idx {
            if idx <= sel {
                st.selected_idx = Some(sel + 1);
            }
        }
        st.events.clone()
    };
    if let Some(ev) = events {
        fire_on_item_added(&ev, &psi_arc, TRUE);
    }
    S_OK
}

unsafe extern "win64" fn nstc_append_root(
    this: *mut NstcObj,
    psi_root: *mut c_void,
    grf_enum_flags: u32,
    grf_root_style: u32,
    pif: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let len = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).roots.len() as i32;
    nstc_insert_root(this, len, psi_root, grf_enum_flags, grf_root_style, pif)
}

unsafe extern "win64" fn nstc_remove_root(this: *mut NstcObj, psi_root: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if psi_root.is_null() {
        return E_NOINTERFACE;
    }
    let Some(idx) = find_root_index(this, psi_root) else {
        return E_FAIL;
    };
    let (removed, events) = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if idx >= st.roots.len() {
            return E_FAIL;
        }
        let r = st.roots.remove(idx);
        st.selected_idx = match st.selected_idx {
            Some(sel) if sel == idx => None,
            Some(sel) if sel > idx => Some(sel - 1),
            other => other,
        };
        (r, st.events.clone())
    };
    if let Some(ev) = events {
        fire_on_item_deleted(&ev, &removed.psi, TRUE);
    }
    drop(removed);
    S_OK
}

unsafe extern "win64" fn nstc_remove_all_roots(this: *mut NstcObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (removed, events) = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.roots.is_empty() {
            return E_INVALIDARG;
        }
        let roots = std::mem::take(&mut st.roots);
        st.selected_idx = None;
        (roots, st.events.clone())
    };
    for r in removed {
        if let Some(ref ev) = events {
            fire_on_item_deleted(ev, &r.psi, TRUE);
        }
        drop(r);
    }
    S_OK
}

unsafe extern "win64" fn nstc_get_root_items(
    this: *mut NstcObj,
    ppsia_root_items: *mut *mut c_void,
) -> HRESULT {
    if ppsia_root_items.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsia_root_items);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let items: Vec<Arc<RetainedCom>> = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.roots.iter().map(|r| Arc::clone(&r.psi)).collect()
    };
    if items.is_empty() {
        return E_INVALIDARG;
    }
    let raw_ptrs: Vec<usize> = items.iter().map(|a| a.0).collect();
    let arr = create_shell_item_array(raw_ptrs);
    drop(items);
    std::ptr::write_unaligned(ppsia_root_items, arr);
    S_OK
}

unsafe extern "win64" fn nstc_set_item_state(
    this: *mut NstcObj,
    psi: *mut c_void,
    mask: u32,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(idx) = find_root_index(this, psi) else {
        return E_INVALIDARG;
    };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if idx >= st.roots.len() {
        return E_INVALIDARG;
    }
    let effective_sel = (mask & flags) & (NSTCIS_SELECTED | NSTCIS_SELECTEDNOEXPAND);
    if effective_sel != 0 {
        for r in &mut st.roots {
            r.state &= !NSTCIS_SELECTED;
        }
        st.roots[idx].state |= NSTCIS_SELECTED;
        st.selected_idx = Some(idx);
    } else if (mask & NSTCIS_SELECTED) != 0 && (flags & NSTCIS_SELECTED) == 0 {
        st.roots[idx].state &= !NSTCIS_SELECTED;
        if st.selected_idx == Some(idx) {
            st.selected_idx = None;
        }
    }
    if ((mask | flags) & NSTCIS_EXPANDED) != 0 {
        if (flags & NSTCIS_EXPANDED) != 0 {
            st.roots[idx].state |= NSTCIS_EXPANDED;
        } else {
            st.roots[idx].state &= !NSTCIS_EXPANDED;
        }
    }
    if (mask & NSTCIS_BOLD) != 0 {
        if (flags & NSTCIS_BOLD) != 0 {
            st.roots[idx].state |= NSTCIS_BOLD;
        } else {
            st.roots[idx].state &= !NSTCIS_BOLD;
        }
    }
    if (mask & NSTCIS_DISABLED) != 0 {
        if (flags & NSTCIS_DISABLED) != 0 {
            st.roots[idx].state |= NSTCIS_DISABLED;
        } else {
            st.roots[idx].state &= !NSTCIS_DISABLED;
        }
    }
    S_OK
}

unsafe extern "win64" fn nstc_get_item_state(
    this: *mut NstcObj,
    psi: *mut c_void,
    mask: u32,
    p_flags: *mut u32,
) -> HRESULT {
    if p_flags.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(idx) = find_root_index(this, psi) else {
        return E_INVALIDARG;
    };
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let state = st.roots.get(idx).map_or(0, |r| r.state);
    std::ptr::write_unaligned(p_flags, state & mask);
    S_OK
}

unsafe extern "win64" fn nstc_get_selected_items(
    this: *mut NstcObj,
    psia_items: *mut *mut c_void,
) -> HRESULT {
    if psia_items.is_null() {
        return E_POINTER;
    }
    write_null_out(psia_items);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let selected = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.selected_idx.and_then(|i| st.roots.get(i)).map(|r| Arc::clone(&r.psi))
    };
    let Some(psi) = selected else {
        return E_FAIL;
    };
    let arr = create_shell_item_array(vec![psi.0]);
    drop(psi);
    std::ptr::write_unaligned(psia_items, arr);
    S_OK
}

unsafe extern "win64" fn nstc_get_item_custom_state(
    this: *mut NstcObj,
    psi: *mut c_void,
    pi_state_number: *mut i32,
) -> HRESULT {
    if pi_state_number.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(idx) = find_root_index(this, psi) else {
        return E_INVALIDARG;
    };
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let val = st.roots.get(idx).map_or(0, |r| r.custom_state);
    std::ptr::write_unaligned(pi_state_number, val);
    S_OK
}

unsafe extern "win64" fn nstc_set_item_custom_state(
    this: *mut NstcObj,
    psi: *mut c_void,
    i_state_number: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(idx) = find_root_index(this, psi) else {
        return E_INVALIDARG;
    };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = st.roots.get_mut(idx) {
        r.custom_state = i_state_number;
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn nstc_ensure_item_visible(this: *mut NstcObj, psi: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if find_root_index(this, psi).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn nstc_set_theme(this: *mut NstcObj, psz_theme: LPCWSTR) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.theme = strings::from_wide_opt(psz_theme).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn nstc_get_next_item(
    this: *mut NstcObj,
    psi: *mut c_void,
    nstcgi: u32,
    ppsi_next: *mut *mut c_void,
) -> HRESULT {
    if ppsi_next.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsi_next);
    if this.is_null() || psi.is_null() {
        return E_FAIL;
    }
    let Some(idx) = find_root_index(this, psi) else {
        return E_INVALIDARG;
    };
    let next_ptr = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        match nstcgi {
            NSTCGNI_NEXT | NSTCGNI_NEXTVISIBLE => st.roots.get(idx + 1).map(|r| Arc::clone(&r.psi)),
            NSTCGNI_PREV | NSTCGNI_PREVVISIBLE => {
                idx.checked_sub(1).and_then(|i| st.roots.get(i)).map(|r| Arc::clone(&r.psi))
            }
            NSTCGNI_FIRSTVISIBLE => st.roots.first().map(|r| Arc::clone(&r.psi)),
            NSTCGNI_LASTVISIBLE => st.roots.last().map(|r| Arc::clone(&r.psi)),
            NSTCGNI_PARENT | NSTCGNI_CHILD => None,
            _ => None,
        }
    };
    if let Some(p) = next_ptr {
        if !p.ptr().is_null() {
            com_call_add_ref(p.ptr());
        }
        std::ptr::write_unaligned(ppsi_next, p.ptr());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn nstc_hit_test(
    this: *mut NstcObj,
    ppt: *const POINT,
    ppsi_out: *mut *mut c_void,
) -> HRESULT {
    if ppt.is_null() || ppsi_out.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsi_out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let pt = std::ptr::read_unaligned(ppt);
    if pt.y < 0 || pt.x < 0 {
        return S_FALSE;
    }
    const ROW_HEIGHT: i32 = 20;
    let row = (pt.y / ROW_HEIGHT) as usize;
    let hit = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.roots.get(row).map(|r| Arc::clone(&r.psi))
    };
    if let Some(p) = hit {
        if !p.ptr().is_null() {
            com_call_add_ref(p.ptr());
        }
        std::ptr::write_unaligned(ppsi_out, p.ptr());
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn nstc_get_item_rect(
    this: *mut NstcObj,
    psi: *mut c_void,
    prect: *mut RECT,
) -> HRESULT {
    if psi.is_null() || prect.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(idx) = find_root_index(this, psi) else {
        return E_INVALIDARG;
    };
    let rc = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let top = st.rect.top + (idx as i32) * 20;
        let width = (st.rect.right - st.rect.left).max(160);
        RECT { left: st.rect.left, top, right: st.rect.left + width, bottom: top + 20 }
    };
    std::ptr::write_unaligned(prect, rc);
    S_OK
}

unsafe extern "win64" fn nstc_collapse_all(this: *mut NstcObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    for r in &mut st.roots {
        r.state &= !NSTCIS_EXPANDED;
    }
    S_OK
}

unsafe extern "win64" fn nstc_set_control_style(
    this: *mut NstcObj,
    mask: u32,
    style: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if (mask & !KNOWN_NSTC_STYLES) != 0 {
        return E_FAIL;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.style = (st.style & !mask) | (style & mask);
    S_OK
}

unsafe extern "win64" fn nstc_get_control_style(
    this: *mut NstcObj,
    mask: u32,
    p_style: *mut u32,
) -> HRESULT {
    if p_style.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_style, st.style & mask);
    S_OK
}

unsafe extern "win64" fn nstc_set_control_style2(
    this: *mut NstcObj,
    mask: u32,
    style: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.style2 = (st.style2 & !mask) | (style & mask);
    S_OK
}

unsafe extern "win64" fn nstc_get_control_style2(
    this: *mut NstcObj,
    mask: u32,
    p_style: *mut u32,
) -> HRESULT {
    if p_style.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_style, st.style2 & mask);
    S_OK
}

unsafe extern "win64" fn nstc_ow_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    NstcObj::qi_impl(NstcObj::from_ole_window(iface), riid, ppv)
}
unsafe extern "win64" fn nstc_ow_add_ref(iface: *mut c_void) -> u32 {
    NstcObj::add_ref_impl(NstcObj::from_ole_window(iface))
}
unsafe extern "win64" fn nstc_ow_release(iface: *mut c_void) -> u32 {
    NstcObj::release_impl(NstcObj::from_ole_window(iface))
}
unsafe extern "win64" fn nstc_ow_get_window(iface: *mut c_void, phwnd: *mut HWND) -> HRESULT {
    if phwnd.is_null() {
        return E_POINTER;
    }
    let this = NstcObj::from_ole_window(iface);
    let hwnd = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).hwnd_main;
    std::ptr::write_unaligned(phwnd, hwnd as HWND);
    S_OK
}
unsafe extern "win64" fn nstc_ow_context_help(_iface: *mut c_void, _enter: BOOL) -> HRESULT {
    E_NOTIMPL
}

fn nstc2_vtbl() -> *const usize {
    register_vtable_once(&NSTC2_VTBL, || {
        [
            nstc_qi as *const () as usize,
            nstc_add_ref as *const () as usize,
            nstc_release as *const () as usize,
            nstc_initialize as *const () as usize,
            nstc_tree_advise as *const () as usize,
            nstc_tree_unadvise as *const () as usize,
            nstc_append_root as *const () as usize,
            nstc_insert_root as *const () as usize,
            nstc_remove_root as *const () as usize,
            nstc_remove_all_roots as *const () as usize,
            nstc_get_root_items as *const () as usize,
            nstc_set_item_state as *const () as usize,
            nstc_get_item_state as *const () as usize,
            nstc_get_selected_items as *const () as usize,
            nstc_get_item_custom_state as *const () as usize,
            nstc_set_item_custom_state as *const () as usize,
            nstc_ensure_item_visible as *const () as usize,
            nstc_set_theme as *const () as usize,
            nstc_get_next_item as *const () as usize,
            nstc_hit_test as *const () as usize,
            nstc_get_item_rect as *const () as usize,
            nstc_collapse_all as *const () as usize,
            nstc_set_control_style as *const () as usize,
            nstc_get_control_style as *const () as usize,
            nstc_set_control_style2 as *const () as usize,
            nstc_get_control_style2 as *const () as usize,
        ]
    })
}

fn nstc_ow_vtbl() -> *const usize {
    register_vtable_once(&NSTC_OW_VTBL, || {
        [
            nstc_ow_qi as *const () as usize,
            nstc_ow_add_ref as *const () as usize,
            nstc_ow_release as *const () as usize,
            nstc_ow_get_window as *const () as usize,
            nstc_ow_context_help as *const () as usize,
        ]
    })
}

unsafe fn create_nstc(outer: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    lock_module();
    let obj = Box::into_raw(Box::new(NstcObj {
        vtbl_nstc2: nstc2_vtbl(),
        vtbl_ole_window: nstc_ow_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(NstcState {
            hwnd_parent: 0,
            hwnd_main: 0,
            rect: RECT::default(),
            style: 0,
            style2: 0,
            theme: String::new(),
            roots: Vec::new(),
            selected_idx: None,
            events: None,
            customdraw: None,
            dragdrop: None,
        }),
    }));
    let hr = NstcObj::qi_impl(obj, riid, ppv);
    NstcObj::release_impl(obj);
    hr
}

// ---------------------------------------------------------------------------
// TaskbarList (ITaskbarList / ITaskbarList2 / ITaskbarList3 / ITaskbarList4)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct TaskbarTabState {
    fullscreen: bool,
    progress_completed: u64,
    progress_total: u64,
    progress_state: u32,
    overlay_icon: usize,
    overlay_desc: String,
    tooltip: String,
    clip: Option<RECT>,
    tab_props: u32,
    mdi_parent: usize,
}

struct TaskbarListInner {
    state: Mutex<TaskbarListState>,
}

#[derive(Default)]
struct TaskbarListState {
    initialized: bool,
    tabs: HashMap<usize, TaskbarTabState>,
    active_tab: usize,
}

impl Drop for TaskbarListInner {
    fn drop(&mut self) {
        unlock_module();
    }
}

type TaskbarListObj = ComObj<TaskbarListInner>;
static TASKBAR_VTBL: OnceLock<[usize; 22]> = OnceLock::new();

unsafe extern "win64" fn tbl_qi(
    this: *mut TaskbarListObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_ITaskbarList, IID_ITaskbarList2, IID_ITaskbarList3, IID_ITaskbarList4],
    )
}

unsafe extern "win64" fn tbl_hr_init(this: *mut TaskbarListObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).initialized = true;
    S_OK
}

unsafe extern "win64" fn tbl_add_tab(this: *mut TaskbarListObj, hwnd: HWND) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tabs
        .entry(hwnd as usize)
        .or_default();
    S_OK
}

unsafe extern "win64" fn tbl_delete_tab(this: *mut TaskbarListObj, hwnd: HWND) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.tabs.remove(&(hwnd as usize));
    if st.active_tab == hwnd as usize {
        st.active_tab = 0;
    }
    S_OK
}

unsafe extern "win64" fn tbl_activate_tab(this: *mut TaskbarListObj, hwnd: HWND) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).active_tab = hwnd as usize;
    S_OK
}

unsafe extern "win64" fn tbl_set_active_alt(this: *mut TaskbarListObj, hwnd: HWND) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).active_tab = hwnd as usize;
    S_OK
}

unsafe extern "win64" fn tbl_mark_fullscreen(
    this: *mut TaskbarListObj,
    hwnd: HWND,
    fullscreen: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tabs
        .entry(hwnd as usize)
        .or_default()
        .fullscreen = fullscreen != FALSE;
    S_OK
}

unsafe extern "win64" fn tbl_set_progress_value(
    this: *mut TaskbarListObj,
    hwnd: HWND,
    completed: u64,
    total: u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let tab = st.tabs.entry(hwnd as usize).or_default();
    tab.progress_completed = completed;
    tab.progress_total = total;
    S_OK
}

unsafe extern "win64" fn tbl_set_progress_state(
    this: *mut TaskbarListObj,
    hwnd: HWND,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tabs
        .entry(hwnd as usize)
        .or_default()
        .progress_state = flags;
    S_OK
}

unsafe extern "win64" fn tbl_register_tab(
    this: *mut TaskbarListObj,
    hwnd_tab: HWND,
    hwnd_mdi: HWND,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tabs
        .entry(hwnd_tab as usize)
        .or_default()
        .mdi_parent = hwnd_mdi as usize;
    S_OK
}

unsafe extern "win64" fn tbl_unregister_tab(this: *mut TaskbarListObj, hwnd_tab: HWND) -> HRESULT {
    tbl_delete_tab(this, hwnd_tab)
}

unsafe extern "win64" fn tbl_set_tab_order(
    _this: *mut TaskbarListObj,
    _hwnd_tab: HWND,
    _hwnd_insert_before: HWND,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn tbl_set_tab_active(
    this: *mut TaskbarListObj,
    hwnd_tab: HWND,
    _hwnd_mdi: HWND,
    _reserved: u32,
) -> HRESULT {
    tbl_activate_tab(this, hwnd_tab)
}

unsafe extern "win64" fn tbl_thumb_bar_add_buttons(
    _this: *mut TaskbarListObj,
    _hwnd: HWND,
    _c_buttons: u32,
    _p_button: *const c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn tbl_thumb_bar_update_buttons(
    _this: *mut TaskbarListObj,
    _hwnd: HWND,
    _c_buttons: u32,
    _p_button: *const c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn tbl_thumb_bar_set_image_list(
    _this: *mut TaskbarListObj,
    _hwnd: HWND,
    _himl: *mut c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn tbl_set_overlay_icon(
    this: *mut TaskbarListObj,
    hwnd: HWND,
    h_icon: HANDLE,
    psz_desc: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let tab = st.tabs.entry(hwnd as usize).or_default();
    tab.overlay_icon = h_icon as usize;
    tab.overlay_desc = strings::from_wide_opt(psz_desc).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn tbl_set_thumbnail_tooltip(
    this: *mut TaskbarListObj,
    hwnd: HWND,
    psz_tip: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tabs
        .entry(hwnd as usize)
        .or_default()
        .tooltip = strings::from_wide_opt(psz_tip).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn tbl_set_thumbnail_clip(
    this: *mut TaskbarListObj,
    hwnd: HWND,
    prc_clip: *const RECT,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let clip = if prc_clip.is_null() {
        None
    } else {
        Some(std::ptr::read_unaligned(prc_clip))
    };
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tabs
        .entry(hwnd as usize)
        .or_default()
        .clip = clip;
    S_OK
}

unsafe extern "win64" fn tbl_set_tab_properties(
    this: *mut TaskbarListObj,
    hwnd_tab: HWND,
    stp_flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tabs
        .entry(hwnd_tab as usize)
        .or_default()
        .tab_props = stp_flags;
    S_OK
}

fn taskbar_vtbl() -> *const usize {
    register_vtable_once(&TASKBAR_VTBL, || {
        [
            tbl_qi as *const () as usize,
            com_add_ref::<TaskbarListInner> as *const () as usize,
            com_release::<TaskbarListInner> as *const () as usize,
            tbl_hr_init as *const () as usize,
            tbl_add_tab as *const () as usize,
            tbl_delete_tab as *const () as usize,
            tbl_activate_tab as *const () as usize,
            tbl_set_active_alt as *const () as usize,
            tbl_mark_fullscreen as *const () as usize,
            tbl_set_progress_value as *const () as usize,
            tbl_set_progress_state as *const () as usize,
            tbl_register_tab as *const () as usize,
            tbl_unregister_tab as *const () as usize,
            tbl_set_tab_order as *const () as usize,
            tbl_set_tab_active as *const () as usize,
            tbl_thumb_bar_add_buttons as *const () as usize,
            tbl_thumb_bar_update_buttons as *const () as usize,
            tbl_thumb_bar_set_image_list as *const () as usize,
            tbl_set_overlay_icon as *const () as usize,
            tbl_set_thumbnail_tooltip as *const () as usize,
            tbl_set_thumbnail_clip as *const () as usize,
            tbl_set_tab_properties as *const () as usize,
        ]
    })
}

unsafe fn create_taskbar_list(
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    lock_module();
    let obj = ComObj::new(
        taskbar_vtbl(),
        TaskbarListInner { state: Mutex::new(TaskbarListState::default()) },
    );
    let hr = com_call_qi(obj as *mut c_void, riid, ppv);
    com_call_release(obj as *mut c_void);
    hr
}

// ---------------------------------------------------------------------------
// Class Factory
// ---------------------------------------------------------------------------

enum FactoryKind {
    Nstc,
    TaskbarList,
}

type EfFactoryObj = ComObj<FactoryKind>;
static EF_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe extern "win64" fn ef_cf_qi(
    this: *mut EfFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn ef_cf_create(
    this: *mut EfFactoryObj,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    match (*this).inner {
        FactoryKind::Nstc => create_nstc(outer, riid, ppv),
        FactoryKind::TaskbarList => create_taskbar_list(outer, riid, ppv),
    }
}

unsafe extern "win64" fn ef_cf_lock(_this: *mut EfFactoryObj, f_lock: BOOL) -> HRESULT {
    if f_lock != FALSE {
        lock_module();
    } else {
        unlock_module();
    }
    S_OK
}

fn ef_cf_vtbl() -> *const usize {
    register_vtable_once(&EF_CF_VTBL, || {
        [
            ef_cf_qi as *const () as usize,
            com_add_ref::<FactoryKind> as *const () as usize,
            com_release::<FactoryKind> as *const () as usize,
            ef_cf_create as *const () as usize,
            ef_cf_lock as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MODULE_REFS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let kind = if clsid == CLSID_NamespaceTreeControl {
        FactoryKind::Nstc
    } else if clsid == CLSID_TaskbarList {
        FactoryKind::TaskbarList
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(ef_cf_vtbl(), kind);
    let hr = com_call_qi(cf as *mut c_void, riid, ppv);
    com_call_release(cf as *mut c_void);
    hr
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut u8) -> HRESULT {
    if pdvi.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(pdvi as *const u32);
    if cb < std::mem::size_of::<DLLVERSIONINFO>() as u32 {
        return E_INVALIDARG;
    }
    let info = DLLVERSIONINFO {
        cb_size: cb,
        dw_major_version: 6,
        dw_minor_version: 1,
        dw_build_number: 7601,
        dw_platform_id: 2,
    };
    std::ptr::write_unaligned(pdvi as *mut DLLVERSIONINFO, info);
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shell32::SHCreateItemFromParsingName;

    #[test]
    fn explorerframe_nstc_roots_state_styles_and_ole_window() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_NamespaceTreeControl, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut nstc: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot_raw(
                cf,
                3,
                &[
                    0,
                    &IID_INameSpaceTreeControl2 as *const Guid as u64,
                    &mut nstc as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(!nstc.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // Initialize + IOleWindow::GetWindow
            let rc = RECT { left: 10, top: 20, right: 310, bottom: 420 };
            let hwnd_parent = 0x1000usize as HWND;
            assert_eq!(
                com_call_slot_raw(
                    nstc,
                    3,
                    &[hwnd_parent as u64, &rc as *const RECT as u64, NSTCS_HASEXPANDOS as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );

            let mut ow: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(nstc, &IID_IOleWindow, &mut ow), S_OK);
            let mut got_hwnd: HWND = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(ow, 3, &[&mut got_hwnd as *mut HWND as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(got_hwnd, hwnd_parent);
            com_call_release(ow);

            // ControlStyle & ControlStyle2
            assert_eq!(
                com_call_slot_raw(nstc, 22, &[0x0004_0000, 0x0004_0000]).unwrap() as HRESULT,
                E_FAIL
            );
            assert_eq!(
                com_call_slot_raw(nstc, 22, &[NSTCS_HASLINES as u64, NSTCS_HASLINES as u64])
                    .unwrap() as HRESULT,
                S_OK
            );
            let mut st_out: u32 = 0;
            assert_eq!(
                com_call_slot_raw(
                    nstc,
                    23,
                    &[(NSTCS_HASEXPANDOS | NSTCS_HASLINES) as u64, &mut st_out as *mut u32 as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(st_out, NSTCS_HASEXPANDOS | NSTCS_HASLINES);

            assert_eq!(com_call_slot_raw(nstc, 24, &[0x3, 0x2]).unwrap() as HRESULT, S_OK);
            let mut st2_out: u32 = 0;
            assert_eq!(
                com_call_slot_raw(nstc, 25, &[0x3, &mut st2_out as *mut u32 as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(st2_out, 0x2);

            // Append two real IShellItem roots backed by a temp mount
            let tmp = std::env::temp_dir().join(format!(
                "win32_explorerframe_test_{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(tmp.join("Alpha")).unwrap();
            std::fs::create_dir_all(tmp.join("Beta")).unwrap();
            crate::path::add_mount("E:\\NstcTest", &tmp);

            let p1 = strings::to_wide_z("E:\\NstcTest\\Alpha");
            let p2 = strings::to_wide_z("E:\\NstcTest\\Beta");
            let mut item1: *mut c_void = std::ptr::null_mut();
            let mut item2: *mut c_void = std::ptr::null_mut();
            let iid_si = crate::com::IID_IShellItem.to_bytes();
            assert_eq!(
                SHCreateItemFromParsingName(p1.as_ptr(), std::ptr::null_mut(), iid_si.as_ptr(), &mut item1),
                S_OK
            );
            assert_eq!(
                SHCreateItemFromParsingName(p2.as_ptr(), std::ptr::null_mut(), iid_si.as_ptr(), &mut item2),
                S_OK
            );

            assert_eq!(
                com_call_slot_raw(nstc, 6, &[item1 as u64, 0, NSTCRS_EXPANDED as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(nstc, 6, &[item2 as u64, 0, 0, 0]).unwrap() as HRESULT,
                S_OK
            );

            // GetRootItems -> IShellItemArray with count == 2
            let mut arr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(nstc, 10, &[&mut arr as *mut *mut c_void as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            let mut count: u32 = 0;
            assert_eq!(
                com_call_slot_raw(arr, 7, &[&mut count as *mut u32 as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(count, 2);
            com_call_release(arr);

            // SetItemState / GetItemState / GetSelectedItems
            assert_eq!(
                com_call_slot_raw(
                    nstc,
                    11,
                    &[item2 as u64, (NSTCIS_SELECTED | NSTCIS_BOLD) as u64, (NSTCIS_SELECTED | NSTCIS_BOLD) as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut flags_out: u32 = 0;
            assert_eq!(
                com_call_slot_raw(
                    nstc,
                    12,
                    &[item2 as u64, 0xFFFF, &mut flags_out as *mut u32 as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(flags_out, NSTCIS_SELECTED | NSTCIS_BOLD);

            let mut sel_arr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(nstc, 13, &[&mut sel_arr as *mut *mut c_void as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            let mut sel_count: u32 = 0;
            assert_eq!(
                com_call_slot_raw(sel_arr, 7, &[&mut sel_count as *mut u32 as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(sel_count, 1);
            com_call_release(sel_arr);

            // GetNextItem: item1 -> NEXT -> item2
            let mut next_item: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    nstc,
                    18,
                    &[item1 as u64, NSTCGNI_NEXT as u64, &mut next_item as *mut *mut c_void as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert!(shell_items_equal(next_item, item2));
            com_call_release(next_item);

            // RemoveAllRoots
            assert_eq!(com_call_slot_raw(nstc, 9, &[]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(nstc, 9, &[]).unwrap() as HRESULT, E_INVALIDARG);

            com_call_release(item1);
            com_call_release(item2);
            com_call_release(nstc);
            com_call_release(cf);
            let _ = std::fs::remove_dir_all(&tmp);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn explorerframe_taskbar_list4_roundtrip() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_TaskbarList, &IID_IClassFactory, &mut cf), S_OK);
            let mut tbl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[0, &IID_ITaskbarList4 as *const Guid as u64, &mut tbl as *mut *mut c_void as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );

            let hwnd = 0x2000usize as HWND;
            assert_eq!(com_call_slot_raw(tbl, 3, &[]).unwrap() as HRESULT, S_OK); // HrInit
            assert_eq!(com_call_slot_raw(tbl, 4, &[hwnd as u64]).unwrap() as HRESULT, S_OK); // AddTab
            assert_eq!(com_call_slot_raw(tbl, 8, &[hwnd as u64, TRUE as u64]).unwrap() as HRESULT, S_OK); // MarkFullscreenWindow
            assert_eq!(com_call_slot_raw(tbl, 9, &[hwnd as u64, 50, 100]).unwrap() as HRESULT, S_OK); // SetProgressValue
            assert_eq!(com_call_slot_raw(tbl, 10, &[hwnd as u64, 2]).unwrap() as HRESULT, S_OK); // SetProgressState
            let tip = strings::to_wide_z("Downloading...");
            assert_eq!(
                com_call_slot_raw(tbl, 19, &[hwnd as u64, tip.as_ptr() as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(com_call_slot_raw(tbl, 21, &[hwnd as u64, 1]).unwrap() as HRESULT, S_OK); // SetTabProperties
            assert_eq!(com_call_slot_raw(tbl, 5, &[hwnd as u64]).unwrap() as HRESULT, S_OK); // DeleteTab

            com_call_release(tbl);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
