//! Default folder views. Adapted from Wine 12.0-rc2 dlls/shell32/shlview.c,
//! Copyright 1998, 1999 Juergen Schmied. Layouts and flags follow
//! include/{shlobj.h,shobjidl.idl,shlguid.h,oleidl.idl}.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The runtime's user32 child window paints rows itself. All item discovery,
//! labels, selection data and folder identity go through the supplying COM
//! folder, including folders implemented by guest code.

mod messages;
pub use messages::SHShellFolderView_Message;

use super::{
    enumerator, read_pidl_bytes, return_interface, return_pidl, IID_ENUM_IDLIST, IID_FOLDER2,
    MAX_SELECTION_BYTES, MAX_SELECTION_ITEMS, SHCONTF_FOLDERS, SHCONTF_NONFOLDERS,
};
use crate::com::{
    com_add_ref, com_call_qi, com_call_qi_bytes, com_call_slot, com_call_slot_raw, com_release,
    guid, qi_from_table, register_vtable_once, write_null_out, ComObj, ComPtr, Guid,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::{gdi32, ole32::CoTaskMemFree, shlwapi::StrRetToStrW, uxtheme};
use crate::strings::{read_wide_units_z, to_wide_z};
use crate::types::*;
use crate::user32::{
    self, class, defproc::DefWindowProcW, input, misc, window, wm, ws, LPARAM, LRESULT, MSG, POINT,
    RECT, WPARAM,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};

type Interface = *mut c_void;
type View = ComObj<ViewState>;

const IID_VIEW: Guid = guid("000214e3-0000-0000-c000-000000000046");
const IID_VIEW2: Guid = guid("88e39e80-3578-11cf-ae69-08002b2e1262");
const IID_VIEW3: Guid = guid("ec39fa88-f8af-41c5-8421-38bed28f4673");
const IID_DEFVIEW: Guid = guid("4434ff80-ef4c-11ce-ae65-08002b2e1262");
const IID_FOLDER_VIEW: Guid = guid("cde725b0-ccc9-4519-917e-325d72fab4ce");
const IID_OLE_WINDOW: Guid = guid("00000114-0000-0000-c000-000000000046");
const IID_COMM_DLG_BROWSER: Guid = guid("000214f1-0000-0000-c000-000000000046");
const IID_ARRAY: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");
const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010eu32 as i32;
const FVM_AUTO: u32 = u32::MAX;
const FVM_ICON: u32 = 1;
const FVM_LIST: u32 = 3;
const FVM_DETAILS: u32 = 4;
const FVM_TILE: u32 = 6;
const FORCE_MODE: u32 = 2;
const FORCE_FLAGS: u32 = 4;
// shlguid.h identifiers in FOLDERVIEWMODE order. GetView can report a
// configured pre-window mode even if this renderer cannot display it.
const VIDS: [Guid; 8] = [
    guid("0057d0e0-3573-11cf-ae69-08002b2e1262"),
    guid("089000c0-3573-11cf-ae69-08002b2e1262"),
    guid("0e1fa5e0-3573-11cf-ae69-08002b2e1262"),
    guid("137e7700-3573-11cf-ae69-08002b2e1262"),
    guid("8bebb290-52d0-11d0-b7f4-00c04fd706ec"),
    guid("65f125e5-7be1-4810-ba9d-d271c8432ce3"),
    guid("8eefa624-d1e9-445b-94b7-74fbce2ea11a"),
    guid("30c2c434-0889-4c8d-985d-a9f71830b0a9"),
];
const FWF_SINGLESEL: u32 = 0x40;
const FWF_NOSUBFOLDERS: u32 = 0x80;
const FWF_NOVISIBLE: u32 = 0x4000;
const FWF_CHECKSELECT: u32 = 0x0004_0000;
const FWF_TRICHECKSELECT: u32 = 0x0400_0000;
const FWF_AUTOCHECKSELECT: u32 = 0x0800_0000;
const FWF_NOCOLUMNHEADER: u32 = 0x0080_0000;
const FWF_NOHEADERINALLVIEWS: u32 = 0x0100_0000;
const FWF_NOBROWSERVIEWSTATE: u32 = 0x1000_0000;
const FWF_USESEARCHFOLDER: u32 = 0x4000_0000;
const SVGIO_BACKGROUND: u32 = 0;
const SVGIO_SELECTION: u32 = 1;
const SVGIO_ALLVIEW: u32 = 2;
const SVGIO_FLAG_VIEWORDER: u32 = 0x8000_0000;
const SVSI_SELECT: u32 = 1;
const SVSI_EDIT: u32 = 3;
const LABEL_EDIT: usize = 0x0100;
const SVSI_DESELECTOTHERS: u32 = 4;
const SVSI_ENSUREVISIBLE: u32 = 8;
const SVSI_FOCUSED: u32 = 0x10;
const SVSI_SELECTIONMARK: u32 = 0x40;
const SVSI_CHECK: u32 = 0x100;
const SVSI_CHECK2: u32 = 0x200;
const SVSI_NOSTATECHANGE: u32 = 0x8000_0000;
const SFVM_WINDOWCREATED: u32 = 15;
const SFVM_ADDPROPERTYPAGES: u32 = 47;
const CDBOSC_SETFOCUS: u32 = 0;
const CDBOSC_KILLFOCUS: u32 = 1;
const CDBOSC_SELCHANGE: u32 = 2;
const CDBOSC_RENAME: u32 = 3;
const CDBOSC_STATECHANGE: u32 = 4;
const ROW_HEIGHT: i32 = 22;
pub(super) const LISTVIEW: u32 = 0x702b;
pub(super) const REPORTVIEW: u32 = 0x702c;
pub(super) const REFRESH: u32 = 0x7100;

// Each child window owns one reference. No native pointer is placed in
// GWLP_USERDATA or trusted when a guest sends a window message directly.
static WINDOWS: LazyLock<Mutex<HashMap<usize, Arc<ComPtr>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// A folder may pump messages or close the view during QueryInterface,
// GetCurFolder or Release. Do not hold locks, or take an Arc (and risk
// releasing a COM pointer) for a window hosted by another thread.
pub(in crate::misc::shell32) unsafe fn view_for_folder(pidl: &[u8]) -> Option<Arc<ComPtr>> {
    use super::super::{get_persisted_pidl, ILIsEqual, IID_PERSIST_FOLDER2};
    use std::cell::Cell;
    thread_local! { static LOOKING_UP: Cell<bool> = const { Cell::new(false) }; }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            LOOKING_UP.set(false);
        }
    }
    super::last_offset(pidl)?;
    if LOOKING_UP.replace(true) {
        return None;
    }
    let _guard = Guard;
    let mut handles: Vec<_> = WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .copied()
        .collect();
    let focus = input::GetFocus() as usize;
    handles.sort_unstable_by_key(|h| (*h != focus, *h));
    for hwnd in handles {
        if window::GetWindowThreadProcessId(hwnd as HWND, null_mut()) != crate::teb::thread_id() {
            continue;
        }
        let Some(view) = WINDOWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&hwnd)
            .cloned()
        else {
            continue;
        };
        let state = ComObj::inner(view.as_ptr().cast::<View>());
        let ready = || {
            let m = state.lock();
            m.hwnd == hwnd && !m.loading && !m.creating && !m.opening_editor
        };
        if !ready() {
            continue;
        }
        let mut current = null_mut();
        let hr = get_persisted_pidl(state.folder.as_ptr(), &IID_PERSIST_FOLDER2, &mut current);
        if hr < 0 || current.is_null() {
            continue;
        }
        let same = ILIsEqual(pidl.as_ptr(), current) != FALSE;
        CoTaskMemFree(current.cast());
        if same
            && ready()
            && WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&hwnd)
                .is_some_and(|live| Arc::ptr_eq(&view, live))
        {
            return Some(view);
        }
    }
    None
}

enum Callback {
    Object(ComPtr),
    Legacy {
        owner: Option<ComPtr>,
        function: usize,
    },
}

struct Browser {
    owner: ComPtr,
    parent: usize,
    dialog: Option<ComPtr>,
}

#[derive(Clone)]
struct Column {
    heading: Vec<u16>,
    width: i32,
}

#[derive(Clone)]
struct Row {
    id: Vec<u8>,
    cells: Vec<Vec<u16>>,
}

#[derive(Clone, Default)]
struct Listing {
    columns: Vec<Column>,
    rows: Vec<Row>,
}

struct Editor {
    child: usize,
    index: usize,
    original: Vec<u16>,
}

struct Model {
    hwnd: usize,
    browser: Option<Arc<Browser>>,
    creating: bool,
    opening_editor: bool,
    editor: Option<Editor>,
    loading: bool,
    activation: u32,
    help_mode: bool,
    changing_help: bool,
    saving: bool,
    mode: u32,
    flags: u32,
    listing: Arc<Listing>,
    sort: Option<(u32, bool)>, // column, descending
    selected: BTreeSet<usize>,
    checks: BTreeMap<usize, u32>,
    focus: Option<usize>,
    mark: Option<usize>,
    scroll: usize,
    width: i32,
    height: i32,
}

impl Model {
    fn header_height(&self) -> i32 {
        if self.mode == FVM_DETAILS
            && self.flags & (FWF_NOCOLUMNHEADER | FWF_NOHEADERINALLVIEWS) == 0
        {
            ROW_HEIGHT
        } else {
            0
        }
    }

    fn visible_count(&self) -> usize {
        ((self.height - self.header_height()) / ROW_HEIGHT).max(1) as usize
    }

    fn clamp_scroll(&mut self) {
        self.scroll = self
            .scroll
            .min(self.listing.rows.len().saturating_sub(self.visible_count()));
    }

    fn replace_listing(&mut self, listing: Arc<Listing>) {
        self.listing = listing;
        self.sort = None;
        self.selected.clear();
        self.checks.clear();
        self.focus = None;
        self.mark = None;
        self.scroll = 0;
    }

    // A list/details switch changes columns, not the folder selection.
    // Remap by opaque PIDL so a provider reordering rows during the
    // background command cannot transfer focus to a different item.
    fn replace_columns(&mut self, list: Arc<Listing>) -> bool {
        let rows: HashMap<&[u8], usize> = list
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id.as_slice(), i))
            .collect();
        let resolve = |i: usize| rows.get(self.listing.rows.get(i)?.id.as_slice()).copied();
        let count = self.selected.len();
        self.focus = self.focus.and_then(resolve);
        self.mark = self.mark.and_then(resolve);
        self.selected = self.selected.iter().copied().filter_map(resolve).collect();
        self.checks = self
            .checks
            .iter()
            .filter_map(|(&i, &state)| Some((resolve(i)?, state)))
            .collect();
        self.listing = list;
        self.sort = None;
        self.clamp_scroll();
        self.selected.len() != count
    }

    fn checkbox(&self, row: usize) -> Option<u32> {
        if self.flags & FWF_TRICHECKSELECT == 0 && self.flags & FWF_AUTOCHECKSELECT != 0 {
            Some(if self.selected.contains(&row) {
                SVSI_CHECK
            } else {
                0
            })
        } else if self.flags & (FWF_TRICHECKSELECT | FWF_CHECKSELECT) != 0 {
            Some(self.checks.get(&row).copied().unwrap_or(0))
        } else {
            None
        }
    }

    fn check_thread(&self) -> Result<(), HRESULT> {
        if self.hwnd != 0 {
            let thread = unsafe { window::GetWindowThreadProcessId(self.hwnd as HWND, null_mut()) };
            if thread != crate::teb::thread_id() {
                return Err(RPC_E_WRONG_THREAD);
            }
        }
        Ok(())
    }
}

struct ViewState {
    fv_vtable: usize,
    folder: ComPtr,
    callback: Option<Callback>,
    model: Mutex<Model>,
}

impl ViewState {
    fn lock(&self) -> MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe fn notify(&self, message: u32, wp: WPARAM, lp: LPARAM) -> HRESULT {
        match &self.callback {
            Some(Callback::Object(cb)) => {
                com_call_slot(cb.as_ptr(), 3, message as u64, wp as u64, lp as u64)
            }
            Some(Callback::Legacy { owner, function }) => {
                let parent = self.lock().browser.as_ref().map_or(0, |b| b.parent);
                crate::call_guest8(
                    *function,
                    owner.as_ref().map_or(null_mut(), ComPtr::as_ptr) as u64,
                    self.folder.as_ptr() as u64,
                    parent as u64,
                    message as u64,
                    wp as u64,
                    lp as u64,
                    0,
                    0,
                ) as HRESULT
            }
            None => E_NOTIMPL,
        }
    }
}

fn new_view(folder: ComPtr, callback: Option<Callback>) -> *mut View {
    static VIEW: OnceLock<[usize; 21]> = OnceLock::new();
    static FV: OnceLock<[usize; 17]> = OnceLock::new();
    let vt = register_vtable_once(&VIEW, || {
        [
            view_qi as *const () as usize,
            com_add_ref::<ViewState> as *const () as usize,
            com_release::<ViewState> as *const () as usize,
            get_window as *const () as usize,
            context_help as *const () as usize,
            translate as *const () as usize,
            enable_modeless as *const () as usize,
            activate as *const () as usize,
            refresh as *const () as usize,
            create_window as *const () as usize,
            destroy_window as *const () as usize,
            get_settings as *const () as usize,
            property_pages as *const () as usize,
            save_settings as *const () as usize,
            select_id as *const () as usize,
            item_object as *const () as usize,
            get_view as *const () as usize,
            create_window2 as *const () as usize,
            handle_rename as *const () as usize,
            select_and_position as *const () as usize,
            create_window3 as *const () as usize,
        ]
    });
    let fv = register_vtable_once(&FV, || {
        [
            fv_qi as *const () as usize,
            fv_add_ref as *const () as usize,
            fv_release as *const () as usize,
            get_mode as *const () as usize,
            set_mode as *const () as usize,
            get_folder as *const () as usize,
            item as *const () as usize,
            item_count as *const () as usize,
            items as *const () as usize,
            marked as *const () as usize,
            focused as *const () as usize,
            position as *const () as usize,
            spacing as *const () as usize,
            default_spacing as *const () as usize,
            auto_arrange as *const () as usize,
            select_index as *const () as usize,
            select_multiple as *const () as usize,
        ]
    });
    ComObj::new(
        vt,
        ViewState {
            fv_vtable: fv as usize,
            folder,
            callback,
            model: Mutex::new(Model {
                hwnd: 0,
                browser: None,
                creating: false,
                opening_editor: false,
                editor: None,
                loading: false,
                activation: 0,
                help_mode: false,
                changing_help: false,
                saving: false,
                mode: FVM_TILE,
                flags: FWF_USESEARCHFOLDER,
                listing: Arc::default(),
                sort: None,
                selected: BTreeSet::new(),
                checks: BTreeMap::new(),
                focus: None,
                mark: None,
                scroll: 0,
                width: 0,
                height: 0,
            }),
        },
    )
}

pub(super) unsafe fn for_folder(folder: Interface, iid: *const u8, out: *mut Interface) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(folder) = ComPtr::retain(folder) else {
        return E_UNEXPECTED;
    };
    return_interface(new_view(folder, None).cast(), iid, out)
}

pub unsafe extern "win64" fn SHCreateShellFolderView(
    desc: *const u8,
    out: *mut Interface,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    // SFV_CREATE is packed to 8. Modern callers must supply the exact size.
    if desc.is_null()
        || inaccessible(desc as usize, 32, false).is_some()
        || desc.cast::<u32>().read_unaligned() != 32
    {
        return E_INVALIDARG;
    }
    let Some(folder) = ComPtr::retain(desc.add(8).cast::<Interface>().read_unaligned()) else {
        return E_UNEXPECTED;
    };
    let cb =
        ComPtr::retain(desc.add(24).cast::<Interface>().read_unaligned()).map(Callback::Object);
    out.write_unaligned(new_view(folder, cb).cast());
    S_OK
}

pub unsafe extern "win64" fn SHCreateShellFolderViewEx(
    desc: *const u8,
    out: *mut Interface,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    // Legacy callers can pass a zero cbSize. Only read the callback in a
    // complete Win64 CSFV. A zero-sized record contributes pshf alone.
    if desc.is_null() || inaccessible(desc as usize, 16, false).is_some() {
        return E_INVALIDARG;
    }
    let size = desc.cast::<u32>().read_unaligned();
    let Some(folder) = ComPtr::retain(desc.add(8).cast::<Interface>().read_unaligned()) else {
        return E_UNEXPECTED;
    };
    let cb = if size == 56 {
        if inaccessible(desc as usize, 56, false).is_some() {
            return E_INVALIDARG;
        }
        let function = desc.add(40).cast::<usize>().read_unaligned();
        (function != 0).then(|| Callback::Legacy {
            owner: ComPtr::retain(desc.add(16).cast::<Interface>().read_unaligned()),
            function,
        })
    } else {
        None
    };
    out.write_unaligned(new_view(folder, cb).cast());
    S_OK
}

unsafe extern "win64" fn view_qi(
    this: *mut View,
    iid: *const Guid,
    out: *mut Interface,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let fv = std::ptr::addr_of_mut!((*this).inner.fv_vtable).cast();
    qi_from_table(
        this,
        iid,
        out,
        &[
            (IID_VIEW, this.cast()),
            (IID_VIEW2, this.cast()),
            (IID_VIEW3, this.cast()),
            (IID_DEFVIEW, this.cast()),
            (IID_OLE_WINDOW, this.cast()),
            (IID_FOLDER_VIEW, fv),
        ],
    )
}

unsafe fn primary(this: Interface) -> *mut View {
    this.cast::<u8>()
        .sub(std::mem::offset_of!(View, inner.fv_vtable))
        .cast()
}
unsafe extern "win64" fn fv_qi(this: Interface, iid: *const Guid, out: *mut Interface) -> HRESULT {
    view_qi(primary(this), iid, out)
}
unsafe extern "win64" fn fv_add_ref(this: Interface) -> u32 {
    ComObj::add_ref(primary(this))
}
unsafe extern "win64" fn fv_release(this: Interface) -> u32 {
    ComObj::release(primary(this))
}

unsafe fn interface(object: Interface, iid: &Guid) -> Result<ComPtr, HRESULT> {
    let mut result = null_mut();
    let hr = com_call_qi(object, iid, &mut result);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(result).ok_or(E_NOINTERFACE)
}

// The view never assumes a child ID belongs to our local filesystem. Even an
// extension's opaque PIDL must stay relative to its original IShellFolder.
unsafe fn take_text(ret: *mut u8, child: *const u8) -> Result<Vec<u16>, HRESULT> {
    let mut text = null_mut();
    let hr = StrRetToStrW(ret, child, &mut text);
    if hr < 0 {
        return Err(hr);
    }
    if text.is_null() {
        return Err(E_FAIL);
    }
    let units = read_wide_units_z(text, 32768);
    CoTaskMemFree(text.cast());
    if units.len() == 32768 {
        return Err(E_INVALIDARG);
    }
    Ok(units)
}

unsafe fn label(folder: Interface, child: *const u8, flags: u32) -> Result<Vec<u16>, HRESULT> {
    let mut ret = [0u64; 34]; // STRRET
    let hr = com_call_slot(
        folder,
        11,
        child as u64,
        flags as u64,
        ret.as_mut_ptr() as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    take_text(ret.as_mut_ptr().cast(), child)
}

unsafe fn cell(
    folder2: Interface,
    child: *const u8,
    index: u32,
) -> Result<(Vec<u16>, i32), HRESULT> {
    let mut details = [0u64; 35]; // SHELLDETAILS
    let out = details.as_mut_ptr().cast::<u8>();
    let hr = com_call_slot(folder2, 18, child as u64, index as u64, out as u64);
    if hr < 0 {
        return Err(hr);
    }
    let text = take_text(out.add(8), child)?;
    let chars = out.add(4).cast::<i32>().read_unaligned().clamp(5, 256);
    Ok((text, chars * 8 + 16))
}

// The caller validates the child and charges its PIDL bytes before
// asking the browser's IncludeObject callback or preparing any cells.
unsafe fn prepare_row(
    folder: Interface,
    details: Option<&ComPtr>,
    columns: usize,
    id: Vec<u8>,
    budget: &mut usize,
) -> Result<Row, HRESULT> {
    let name = label(folder, id.as_ptr(), 1)?;
    *budget = budget.checked_sub(name.len() * 2).ok_or(E_OUTOFMEMORY)?;
    let mut cells = vec![name];
    if let Some(details) = details {
        for index in 1..columns {
            let text = match cell(details.as_ptr(), id.as_ptr(), index as u32) {
                Ok((text, _)) => text,
                // Specific columns need not have a value for every item.
                Err(E_OUTOFMEMORY) => return Err(E_OUTOFMEMORY),
                Err(_) => Vec::new(),
            };
            *budget = budget
                .checked_sub(text.len() * 2 + std::mem::size_of::<Vec<u16>>())
                .ok_or(E_OUTOFMEMORY)?;
            cells.push(text);
        }
    }
    Ok(Row { id, cells })
}

unsafe fn listing(
    this: *mut View,
    hwnd: HWND,
    browser: Option<&Browser>,
    mode: u32,
    flags: u32,
) -> Result<Arc<Listing>, HRESULT> {
    let folder = ComObj::inner(this).folder.as_ptr();
    let details = if mode == FVM_DETAILS {
        Some(interface(folder, &IID_FOLDER2)?)
    } else {
        None
    };
    let mut list = Listing::default();
    let mut budget = MAX_SELECTION_BYTES;
    if let Some(details) = &details {
        // Bound the number of columns a foreign extension can enumerate.
        // Our local shell folders report four or five.
        for index in 0..64 {
            match cell(details.as_ptr(), null(), index) {
                Ok((heading, width)) => {
                    budget = budget.checked_sub(heading.len() * 2).ok_or(E_OUTOFMEMORY)?;
                    list.columns.push(Column { heading, width });
                }
                Err(_) if index != 0 => break,
                Err(hr) => return Err(hr),
            }
        }
    }
    let mut objects = null_mut();
    let mut filter = SHCONTF_NONFOLDERS;
    if flags & FWF_NOSUBFOLDERS == 0 {
        filter |= SHCONTF_FOLDERS;
    }
    let hr = com_call_slot(
        folder,
        4,
        hwnd as u64,
        filter as u64,
        &mut objects as *mut Interface as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    let Some(objects) = ComPtr::from_raw(objects) else {
        return if hr == S_FALSE {
            Ok(Arc::new(list))
        } else {
            Err(E_NOINTERFACE)
        };
    };
    let mut scanned = 0usize;
    loop {
        let mut raw: *mut u8 = null_mut();
        let mut read = 0u32;
        let hr = com_call_slot(
            objects.as_ptr(),
            3,
            1,
            &mut raw as *mut _ as u64,
            &mut read as *mut _ as u64,
        );
        if hr < 0 {
            return Err(hr);
        }
        if raw.is_null() {
            if hr == S_FALSE && read == 0 {
                break;
            }
            return Err(E_FAIL);
        }
        let id = read_pidl_bytes(raw);
        super::super::ILFree(raw);
        let id = id.ok_or(E_INVALIDARG)?;
        if read != 1 || id.len() == 2 {
            return Err(E_FAIL);
        }
        // Charge filtered items too. A callback that rejects everything
        // must not allow a broken enumerator to loop indefinitely.
        scanned += 1;
        if scanned > MAX_SELECTION_ITEMS {
            return Err(E_OUTOFMEMORY);
        }
        budget = budget.checked_sub(id.len()).ok_or(E_OUTOFMEMORY)?;
        if let Some(dialog) = browser.and_then(|b| b.dialog.as_ref()) {
            let include = com_call_slot(dialog.as_ptr(), 5, this as u64, id.as_ptr() as u64, 0);
            if include != S_OK {
                if hr == S_FALSE {
                    break;
                }
                continue;
            }
        }
        let row = prepare_row(
            folder,
            details.as_ref(),
            list.columns.len(),
            id,
            &mut budget,
        )?;
        list.rows.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        list.rows.push(row);
        if hr == S_FALSE {
            break;
        }
    }
    Ok(Arc::new(list))
}

unsafe fn reload(this: *mut View, change: Option<u32>, renamed: Option<&[u8]>) -> HRESULT {
    let state = ComObj::inner(this);
    let (hwnd, browser, mode, flags, editor) = {
        let mut m = state.lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        if m.loading || m.creating {
            return E_UNEXPECTED;
        }
        let mode = change.unwrap_or(m.mode);
        if !matches!(mode, FVM_LIST | FVM_DETAILS) {
            log::warn!("IShellView::Refresh cannot render folder view mode {mode}");
            return E_NOTIMPL;
        }
        m.loading = true;
        (m.hwnd, m.browser.clone(), mode, m.flags, m.editor.take())
    };
    if let Some(editor) = editor {
        window::DestroyWindow(editor.child as HWND);
    }
    // Never hold the model lock across a shell extension callback. Destroy
    // or refresh from inside EnumObjects must not race a partial publication.
    let next = listing(this, hwnd as HWND, browser.as_deref(), mode, flags).and_then(|list| {
        // A rename notification arrives after the namespace has changed.
        // Resolve against a fresh snapshot before publishing the replacement.
        let row = renamed
            .map(|id| row_for_id(state, &list, id.as_ptr()))
            .transpose()?;
        Ok((list, row))
    });
    let had_selection = {
        let mut m = state.lock();
        m.loading = false;
        if m.hwnd != hwnd {
            return E_UNEXPECTED;
        }
        let (list, row) = match next {
            Ok(result) => result,
            Err(hr) => return hr,
        };
        let selected = !m.selected.is_empty();
        m.mode = mode;
        if change.is_some() {
            m.replace_columns(list)
        } else {
            m.replace_listing(list);
            if let Some(index) = row {
                m.selected.insert(index);
                m.focus = Some(index);
                m.mark = Some(index);
                m.scroll = (index + 1).saturating_sub(m.visible_count());
            }
            selected || row.is_some()
        }
    };
    if hwnd != 0 {
        window::InvalidateRect(hwnd as HWND, null(), TRUE);
    }
    if renamed.is_some() {
        notify_dialog(this, CDBOSC_RENAME);
    }
    if had_selection {
        notify_dialog(this, CDBOSC_SELCHANGE);
    }
    S_OK
}

unsafe extern "win64" fn refresh(this: *mut View) -> HRESULT {
    reload(this, None, None)
}

unsafe extern "win64" fn get_settings(this: *mut View, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let m = ComObj::inner(this).lock();
    out.write_unaligned(m.mode);
    out.add(1).write_unaligned(m.flags);
    S_OK
}

unsafe extern "win64" fn get_mode(this: Interface, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(ComObj::inner(primary(this)).lock().mode);
    S_OK
}

unsafe extern "win64" fn set_mode(this: Interface, mode: u32) -> HRESULT {
    set_view_mode(primary(this), mode)
}

unsafe fn set_view_mode(view: *mut View, mode: u32) -> HRESULT {
    let mode = if mode == FVM_AUTO {
        if ComObj::inner(view).lock().hwnd == 0 {
            FVM_ICON
        } else {
            FVM_LIST
        }
    } else {
        mode
    };
    if !(1..=8).contains(&mode) {
        return E_INVALIDARG;
    }
    {
        let mut m = ComObj::inner(view).lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        if m.loading || m.creating {
            return E_UNEXPECTED;
        }
        if m.mode == mode {
            return S_OK;
        }
        if m.hwnd == 0 {
            m.mode = mode;
            m.replace_listing(Arc::default());
            return S_OK;
        }
    }
    reload(view, Some(mode), None)
}

unsafe extern "win64" fn get_folder(
    this: Interface,
    iid: *const u8,
    out: *mut Interface,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if iid.is_null() {
        return E_INVALIDARG;
    }
    com_call_qi_bytes(ComObj::inner(primary(this)).folder.as_ptr(), iid, out)
}

unsafe extern "win64" fn item(this: Interface, index: i32, out: *mut *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let list = ComObj::inner(primary(this)).lock().listing.clone();
    match list.rows.get(index as usize) {
        Some(row) => return_pidl(&row.id, out),
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn item_count(this: Interface, flags: u32, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let m = ComObj::inner(primary(this)).lock();
    let count = match flags & !SVGIO_FLAG_VIEWORDER {
        SVGIO_SELECTION => m.selected.len(),
        SVGIO_ALLVIEW => m.listing.rows.len(),
        _ => return E_INVALIDARG,
    };
    out.write_unaligned(count as i32);
    S_OK
}

// A selected item's Rename verb is available only in its originating
// same-thread folder view. A weak window reference cannot keep the view
// alive, retarget the command to a replacement HWND or follow a new selection.
pub(super) struct RenameTarget {
    view: std::sync::Weak<ComPtr>,
    owner: usize,
    id: Vec<u8>,
}

impl RenameTarget {
    pub(super) unsafe fn from_selection(
        owner: HWND,
        folder: Interface,
        child: *const u8,
    ) -> Option<Self> {
        if owner.is_null()
            || window::GetWindowThreadProcessId(owner, null_mut()) != crate::teb::thread_id()
        {
            return None;
        }
        let id = read_pidl_bytes(child)?;
        let view = WINDOWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(owner as usize))
            .cloned()?;
        let state = ComObj::inner(view.as_ptr().cast::<View>());
        if state.folder.as_ptr() != folder {
            return None;
        }
        let m = state.lock();
        if m.hwnd != owner as usize
            || !m
                .selected
                .iter()
                .any(|&i| m.listing.rows.get(i).is_some_and(|row| row.id == id))
        {
            return None;
        }
        Some(Self {
            view: Arc::downgrade(&view),
            owner: owner as usize,
            id,
        })
    }

    pub(super) unsafe fn available(&self) -> bool {
        if window::GetWindowThreadProcessId(self.owner as HWND, null_mut())
            != crate::teb::thread_id()
        {
            return false;
        }
        self.view.upgrade().is_some_and(|view| {
            let m = ComObj::inner(view.as_ptr().cast::<View>()).lock();
            m.hwnd == self.owner
                && !m.loading
                && !m.creating
                && m.selected
                    .iter()
                    .any(|&i| m.listing.rows.get(i).is_some_and(|row| row.id == self.id))
        })
    }

    pub(super) unsafe fn invoke(&self) -> HRESULT {
        if !self.available() {
            return E_UNEXPECTED;
        }
        let Some(view) = self.view.upgrade() else {
            return E_UNEXPECTED;
        };
        select_id(
            view.as_ptr().cast(),
            self.id.as_ptr(),
            SVSI_EDIT | SVSI_DESELECTOTHERS | SVSI_ENSUREVISIBLE | SVSI_FOCUSED,
        )
    }
}

// The menu keeps the COM object alive, but its verbs belong to a particular
// view window. Never act on a replacement created after DestroyViewWindow.
pub(super) struct Background {
    object: ComPtr,
    hwnd: usize,
}

impl Background {
    pub(super) unsafe fn checked_command(&self) -> Result<u32, HRESULT> {
        let m = ComObj::inner(self.object.as_ptr().cast::<View>()).lock();
        m.check_thread()?;
        if m.hwnd != self.hwnd || m.loading || m.creating {
            return Err(E_UNEXPECTED);
        }
        match m.mode {
            FVM_LIST => Ok(LISTVIEW),
            FVM_DETAILS => Ok(REPORTVIEW),
            _ => Err(E_UNEXPECTED),
        }
    }

    pub(super) unsafe fn invoke(&self, command: u32) -> HRESULT {
        if let Err(hr) = self.checked_command() {
            return hr;
        }
        run_command(self.object.as_ptr().cast(), command)
    }
}

unsafe fn run_command(this: *mut View, command: u32) -> HRESULT {
    match command {
        LISTVIEW => set_view_mode(this, FVM_LIST),
        REPORTVIEW => set_view_mode(this, FVM_DETAILS),
        REFRESH => refresh(this),
        0x30..=0x33 => arrange_column(this, command - 0x30),
        _ => E_INVALIDARG,
    }
}

unsafe fn get_objects(
    this: *mut View,
    flags: u32,
    iid: *const Guid,
    out: *mut Interface,
    as_ui: bool,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = crate::com::read_guid(iid) else {
        return E_INVALIDARG;
    };
    let state = ComObj::inner(this);
    if flags == SVGIO_BACKGROUND && as_ui && super::menu::is_menu(iid) {
        let hwnd = {
            let m = state.lock();
            if let Err(hr) = m.check_thread() {
                return hr;
            }
            if m.hwnd == 0 || m.loading || m.creating {
                return E_UNEXPECTED;
            }
            m.hwnd
        };
        let Some(object) = ComPtr::retain(this.cast()) else {
            return E_FAIL;
        };
        return super::menu::for_background(
            state.folder.as_ptr(),
            hwnd as HWND,
            Background { object, hwnd },
            iid,
            out,
        );
    }
    // The Arc keeps the PIDL storage alive if the called extension invokes
    // Refresh or DestroyViewWindow before returning the requested object.
    let (hwnd, list, indices) = {
        let m = state.lock();
        let mut indices: Vec<usize> = match flags & !SVGIO_FLAG_VIEWORDER {
            SVGIO_SELECTION => m.selected.iter().copied().collect(),
            SVGIO_ALLVIEW => (0..m.listing.rows.len()).collect(),
            _ => return E_NOINTERFACE,
        };
        // SVSI_FOCUSED puts the focused selection first, unless the caller
        // explicitly asks for SVGIO_FLAG_VIEWORDER.
        if flags == SVGIO_SELECTION {
            if let Some(focus) = m.focus {
                if let Ok(index) = indices.binary_search(&focus) {
                    indices[..=index].rotate_right(1);
                }
            }
        }
        (m.hwnd, m.listing.clone(), indices)
    };
    if indices.is_empty() {
        return E_FAIL;
    }
    if !as_ui && iid == IID_ENUM_IDLIST {
        let ids = indices.iter().map(|&i| list.rows[i].id.clone()).collect();
        out.write_unaligned(enumerator(Arc::new(ids), 0));
        return S_OK;
    }
    let children: Vec<*const u8> = indices.iter().map(|&i| list.rows[i].id.as_ptr()).collect();
    let folder = state.folder.as_ptr();
    if as_ui {
        return com_call_slot_raw(
            folder,
            10,
            &[
                hwnd as u64,
                children.len() as u64,
                children.as_ptr() as u64,
                &iid as *const _ as u64,
                0,
                out as u64,
            ],
        )
        .map_or(E_NOINTERFACE, |hr| hr as HRESULT);
    }
    if iid == IID_ARRAY {
        return super::super::SHCreateShellItemArray(
            null(),
            folder,
            children.len() as u32,
            children.as_ptr(),
            out,
        );
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn items(
    this: Interface,
    flags: u32,
    iid: *const Guid,
    out: *mut Interface,
) -> HRESULT {
    get_objects(primary(this), flags, iid, out, false)
}

unsafe extern "win64" fn item_object(
    this: *mut View,
    which: u32,
    iid: *const Guid,
    out: *mut Interface,
) -> HRESULT {
    get_objects(this, which, iid, out, true)
}

unsafe extern "win64" fn marked(this: Interface, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(
        ComObj::inner(primary(this))
            .lock()
            .mark
            .map_or(-1, |i| i as i32),
    );
    S_OK
}
unsafe extern "win64" fn focused(this: Interface, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(
        ComObj::inner(primary(this))
            .lock()
            .focus
            .map_or(-1, |i| i as i32),
    );
    S_OK
}

unsafe fn row_for_id(
    state: &ViewState,
    list: &Listing,
    child: *const u8,
) -> Result<usize, HRESULT> {
    let id = read_pidl_bytes(child).ok_or(E_INVALIDARG)?;
    if let Some(index) = list.rows.iter().position(|r| r.id == id) {
        return Ok(index);
    }
    for (i, row) in list.rows.iter().enumerate() {
        let order = com_call_slot(
            state.folder.as_ptr(),
            7,
            0,
            row.id.as_ptr() as u64,
            id.as_ptr() as u64,
        );
        if order >= 0 && order as u16 == 0 {
            return Ok(i);
        }
    }
    Err(E_INVALIDARG)
}

unsafe extern "win64" fn position(this: Interface, child: *const u8, out: *mut POINT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let state = ComObj::inner(primary(this));
    let list = state.lock().listing.clone();
    let i = match row_for_id(state, &list, child) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    let m = state.lock();
    if !Arc::ptr_eq(&list, &m.listing) || m.hwnd == 0 {
        return E_UNEXPECTED;
    }
    out.write_unaligned(POINT {
        x: 0,
        y: m.header_height() + (i as i32 - m.scroll as i32) * ROW_HEIGHT,
    });
    S_OK
}

unsafe extern "win64" fn spacing(this: Interface, out: *mut POINT) -> HRESULT {
    let m = ComObj::inner(primary(this)).lock();
    if m.hwnd == 0 {
        return S_FALSE;
    }
    if !out.is_null() {
        out.write_unaligned(POINT {
            x: m.width,
            y: ROW_HEIGHT,
        });
    }
    S_OK
}

unsafe extern "win64" fn default_spacing(this: Interface, out: *mut POINT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    spacing(this, out)
}

unsafe extern "win64" fn auto_arrange(this: Interface) -> HRESULT {
    let m = ComObj::inner(primary(this)).lock();
    // List and details modes lay out all rows automatically.
    if matches!(m.mode, FVM_LIST | FVM_DETAILS) || m.flags & 1 != 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe fn notify_dialog(this: *mut View, change: u32) {
    let browser = ComObj::inner(this).lock().browser.clone();
    if let Some(dialog) = browser.as_ref().and_then(|b| b.dialog.as_ref()) {
        com_call_slot(dialog.as_ptr(), 4, this as u64, change as u64, 0);
    }
}

unsafe fn select(this: *mut View, list: &Arc<Listing>, rows: &[usize], flags: u32) -> HRESULT {
    const CHECK: u32 = SVSI_CHECK | SVSI_CHECK2;
    const SUPPORTED: u32 = SVSI_SELECT
        | SVSI_DESELECTOTHERS
        | SVSI_ENSUREVISIBLE
        | SVSI_FOCUSED
        | SVSI_SELECTIONMARK
        | CHECK
        | 0x400
        | 0x4000_0000
        | SVSI_NOSTATECHANGE;
    if flags & !(SUPPORTED | 0xa2) != 0 || flags & CHECK == CHECK {
        return E_INVALIDARG;
    }
    if flags & SVSI_EDIT == SVSI_EDIT {
        let [index] = rows else {
            return E_INVALIDARG;
        };
        if flags & SVSI_NOSTATECHANGE != 0 {
            return E_INVALIDARG;
        }
        return begin_edit(this, list, *index, flags);
    }
    if flags & !SUPPORTED != 0 {
        log::warn!("IFolderView::SelectItem unsupported edit or placement flags {flags:#x}");
        return E_NOTIMPL;
    }
    let (hwnd, changed, check_changed, editor) = {
        let mut m = ComObj::inner(this).lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        if !Arc::ptr_eq(list, &m.listing) {
            return E_UNEXPECTED;
        }
        if rows.iter().any(|&index| index >= list.rows.len()) {
            return E_INVALIDARG;
        }
        let check = flags & CHECK;
        let three = m.flags & FWF_TRICHECKSELECT != 0;
        let automatic = m.flags & FWF_AUTOCHECKSELECT != 0 && !three;
        if check == SVSI_CHECK2 && !three || check == SVSI_CHECK && m.checkbox(0).is_none() {
            log::warn!("IFolderView::SelectItem unsupported checkbox state {check:#x} for folder flags {:#x}", m.flags);
            return E_NOTIMPL;
        }
        let flags = if automatic && check == SVSI_CHECK {
            flags | SVSI_SELECT
        } else {
            flags
        };
        let mut changed = false;
        let mut check_changed = false;
        if flags & SVSI_NOSTATECHANGE == 0 {
            let one = m.flags & FWF_SINGLESEL != 0 && flags & SVSI_SELECT != 0;
            if one && rows.len() > 1 {
                return E_INVALIDARG;
            }
            if one || flags & SVSI_DESELECTOTHERS != 0 {
                let replacement = if flags & SVSI_SELECT != 0 {
                    rows.iter().copied().collect()
                } else {
                    BTreeSet::new()
                };
                changed = m.selected != replacement;
                m.selected = replacement;
            } else {
                for &index in rows {
                    changed |= if flags & SVSI_SELECT != 0 {
                        m.selected.insert(index)
                    } else {
                        m.selected.remove(&index)
                    };
                }
            }
            if automatic {
                check_changed = changed;
            } else if check != 0 {
                for &index in rows {
                    check_changed |= m.checks.insert(index, check) != Some(check);
                }
            } else if flags == 0 {
                for index in rows {
                    check_changed |= m.checks.remove(index).is_some();
                }
            }
            if let Some(&index) = rows.last() {
                if flags & SVSI_FOCUSED != 0 {
                    m.focus = Some(index);
                }
                if flags & SVSI_SELECTIONMARK != 0 {
                    m.mark = Some(index);
                }
            }
        }
        if flags & SVSI_ENSUREVISIBLE != 0 {
            if let Some(&i) = rows.last() {
                let page = m.visible_count();
                if i < m.scroll {
                    m.scroll = i;
                }
                if i >= m.scroll + page {
                    m.scroll = i + 1 - page;
                }
            }
        }
        (m.hwnd, changed, check_changed, m.editor.take())
    };
    if let Some(editor) = editor {
        window::DestroyWindow(editor.child as HWND);
    }
    if hwnd != 0 {
        window::InvalidateRect(hwnd as HWND, null(), FALSE);
    }
    if changed {
        notify_dialog(this, CDBOSC_SELCHANGE);
    }
    if check_changed {
        notify_dialog(this, CDBOSC_STATECHANGE);
    }
    S_OK
}

unsafe extern "win64" fn select_index(this: Interface, index: i32, flags: u32) -> HRESULT {
    let this = primary(this);
    let list = ComObj::inner(this).lock().listing.clone();
    if index == -1 {
        let all = (0..list.rows.len()).collect::<Vec<_>>();
        return select(this, &list, &all, flags);
    }
    select(this, &list, &[index as usize], flags)
}

unsafe extern "win64" fn select_id(this: *mut View, child: *const u8, flags: u32) -> HRESULT {
    let state = ComObj::inner(this);
    let list = state.lock().listing.clone();
    if child.is_null() && flags & SVSI_DESELECTOTHERS != 0 {
        return select(this, &list, &[], flags);
    }
    let i = match row_for_id(state, &list, child) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    select(this, &list, &[i], flags)
}

unsafe extern "win64" fn select_multiple(
    this: Interface,
    count: u32,
    children: *const *const u8,
    _positions: *const POINT,
    flags: u32,
) -> HRESULT {
    let this = primary(this);
    let n = count as usize;
    if n > MAX_SELECTION_ITEMS {
        return E_OUTOFMEMORY;
    }
    if n != 0 && (children.is_null() || inaccessible(children as usize, n * 8, false).is_some()) {
        return E_INVALIDARG;
    }
    let state = ComObj::inner(this);
    let list = state.lock().listing.clone();
    let mut indices = Vec::new();
    if indices.try_reserve_exact(n).is_err() {
        return E_OUTOFMEMORY;
    }
    for i in 0..n {
        match row_for_id(state, &list, children.add(i).read_unaligned()) {
            Ok(index) => indices.push(index),
            Err(hr) => return hr,
        }
    }
    select(this, &list, &indices, flags)
}

unsafe extern "win64" fn get_window(this: *mut View, out: *mut HWND) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(ComObj::inner(this).lock().hwnd as HWND);
    S_OK
}

unsafe fn ensure_class(name: LPCWSTR) -> bool {
    let procedure = user32::register_typed_host_wndproc(view_proc);
    let wc = class::WNDCLASS {
        style: 0xb, // CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS
        wndproc: procedure,
        cls_extra: 0,
        wnd_extra: 0,
        instance: 0,
        icon: 0,
        cursor: 0,
        background: 0,
        menu_name: 0,
        class_name: name as usize,
    };
    let mut existing: class::WNDCLASS = std::mem::zeroed();
    if class::GetClassInfoW(null_mut(), name, &mut existing) == FALSE
        && class::RegisterClassW(&wc) != 0
    {
        return true;
    }
    // Do not attach our state to a same-named class registered by a caller.
    class::GetClassInfoW(null_mut(), name, &mut existing) != FALSE && existing.wndproc == procedure
}

unsafe fn open_view(
    this: *mut View,
    owner: Interface,
    rect: RECT,
    mode: u32,
    flags: u32,
    policy: u32,
) -> Result<HWND, HRESULT> {
    let Some(owner) = ComPtr::retain(owner) else {
        return Err(E_UNEXPECTED);
    };
    let mut parent: HWND = null_mut();
    let hr = com_call_slot(owner.as_ptr(), 3, &mut parent as *mut _ as u64, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    if parent.is_null() || window::IsWindow(parent) == FALSE {
        return Err(E_UNEXPECTED);
    }
    if window::GetWindowThreadProcessId(parent, null_mut()) != crate::teb::thread_id() {
        return Err(RPC_E_WRONG_THREAD);
    }
    let width = rect
        .right
        .checked_sub(rect.left)
        .filter(|&v| v >= 0)
        .ok_or(E_INVALIDARG)?;
    let height = rect
        .bottom
        .checked_sub(rect.top)
        .filter(|&v| v >= 0)
        .ok_or(E_INVALIDARG)?;
    let dialog = interface(owner.as_ptr(), &IID_COMM_DLG_BROWSER).ok();
    let browser = Arc::new(Browser {
        owner,
        dialog,
        parent: parent as usize,
    });
    let saved = if flags & FWF_NOBROWSERVIEWSTATE == 0 {
        restore(&browser)
    } else {
        None
    };
    let requested = if mode == FVM_AUTO { FVM_LIST } else { mode };
    let mode = if policy & FORCE_MODE == 0 {
        saved.map_or(requested, |state| state.mode)
    } else {
        requested
    };
    // Persist the presentation preference only. Security, visibility and
    // selection flags belong to the current caller.
    let flags = if policy & FORCE_FLAGS == 0 {
        saved.map_or(flags, |state| (flags & !FWF_NOCOLUMNHEADER) | state.header)
    } else {
        flags
    };
    let name = to_wide_z("SHELLDLL_DefView");
    if !ensure_class(name.as_ptr()) {
        return Err(E_FAIL);
    }
    let reference = Arc::new(ComPtr::retain(this.cast()).ok_or(E_UNEXPECTED)?);
    let hwnd = window::CreateWindowExW(
        0,
        name.as_ptr(),
        null(),
        ws::CHILD | ws::TABSTOP,
        rect.left,
        rect.top,
        width,
        height,
        parent,
        0,
        null_mut(),
        null_mut(),
    );
    if hwnd.is_null() || window::IsWindow(hwnd) == FALSE {
        return Err(E_FAIL);
    }
    let state = ComObj::inner(this);
    {
        let mut m = state.lock();
        m.hwnd = hwnd as usize;
        m.browser = Some(browser.clone());
        m.width = width;
        m.height = height;
        m.mode = mode;
        m.flags = flags;
        m.replace_listing(Arc::default());
    }
    WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hwnd as usize, reference);
    state.notify(SFVM_WINDOWCREATED, hwnd as WPARAM, 0);
    if state.lock().hwnd != hwnd as usize {
        return Err(E_UNEXPECTED);
    }
    let next = listing(this, hwnd, Some(&browser), mode, flags);
    if state.lock().hwnd != hwnd as usize {
        return Err(E_UNEXPECTED);
    }
    match next {
        Ok(list) => {
            let mut m = state.lock();
            m.replace_listing(list);
            if let Some(saved) = saved {
                m.scroll = saved.scroll;
                m.clamp_scroll();
            }
        }
        Err(hr) => {
            window::DestroyWindow(hwnd);
            return Err(hr);
        }
    }
    if flags & FWF_NOVISIBLE == 0 {
        window::ShowWindow(hwnd, 4); // SW_SHOWNOACTIVATE
        window::InvalidateRect(hwnd, null(), TRUE);
        window::UpdateWindow(hwnd);
    }
    if state.lock().hwnd == hwnd as usize {
        Ok(hwnd)
    } else {
        Err(E_UNEXPECTED)
    }
}

unsafe extern "win64" fn create_window(
    this: *mut View,
    _previous: Interface,
    settings: *const u32,
    owner: Interface,
    rect: *const RECT,
    out: *mut HWND,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if owner.is_null() {
        return E_UNEXPECTED;
    }
    if settings.is_null() || rect.is_null() {
        return E_INVALIDARG;
    }
    let mode = settings.read_unaligned();
    let flags = settings.add(1).read_unaligned();
    let policy = if mode == FVM_AUTO {
        FORCE_FLAGS
    } else {
        FORCE_FLAGS | FORCE_MODE
    };
    create_window3(
        this,
        owner,
        _previous,
        policy,
        u32::MAX,
        flags,
        mode,
        null(),
        rect,
        out,
    )
}

unsafe extern "win64" fn get_view(this: *mut View, out: *mut Guid, kind: u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let mode = match kind {
        u32::MAX => ComObj::inner(this).lock().mode, // SV2GV_CURRENTVIEW
        0xffff_fffe | 0 => FVM_LIST,                 // SV2GV_DEFAULTVIEW, first supported VID
        1 => FVM_DETAILS,
        _ => return E_INVALIDARG,
    };
    let Some(id) = VIDS.get(mode.wrapping_sub(1) as usize) else {
        return E_FAIL;
    };
    out.write_unaligned(*id);
    S_OK
}

unsafe extern "win64" fn create_window2(this: *mut View, params: *mut u8) -> HRESULT {
    // SV2CVW2_PARAMS is 56 bytes on Win64, with HWND as the last member.
    if params.is_null()
        || inaccessible(params as usize, 4, false).is_some()
        || params.cast::<u32>().read_unaligned() != 56
        || inaccessible(params as usize, 56, false).is_some()
    {
        return E_INVALIDARG;
    }
    let out = params.add(48).cast::<HWND>();
    if inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    write_null_out(out);
    let previous = params.add(8).cast::<Interface>().read_unaligned();
    let settings = params.add(16).cast::<*const u32>().read_unaligned();
    let browser = params.add(24).cast::<Interface>().read_unaligned();
    let rect = params.add(32).cast::<*const RECT>().read_unaligned();
    let id = params.add(40).cast::<*const Guid>().read_unaligned();
    if settings.is_null() || inaccessible(settings as usize, 8, false).is_some() {
        return E_INVALIDARG;
    }
    let mode = settings.read_unaligned();
    let flags = settings.add(1).read_unaligned();
    let policy = if id.is_null() && mode == FVM_AUTO {
        FORCE_FLAGS
    } else {
        FORCE_FLAGS | FORCE_MODE
    };
    create_window3(
        this,
        browser,
        previous,
        policy,
        u32::MAX,
        flags,
        mode,
        id,
        rect,
        out,
    )
}

unsafe extern "win64" fn handle_rename(this: *mut View, child: *const u8) -> HRESULT {
    if ComObj::inner(this).lock().hwnd == 0 {
        return E_UNEXPECTED;
    }
    let Some(id) = read_pidl_bytes(child) else {
        return E_INVALIDARG;
    };
    if super::last_offset(&id) != Some(0) || id.len() <= 2 {
        return E_INVALIDARG;
    }
    reload(this, None, Some(&id))
}

unsafe extern "win64" fn select_and_position(
    this: *mut View,
    child: *const u8,
    flags: u32,
    _position: *const POINT,
) -> HRESULT {
    // List and details modes auto-arrange. Position flags are rejected by
    // the same validated selection path as IFolderView::SelectAndPositionItems.
    select_id(this, child, flags)
}

unsafe extern "win64" fn create_window3(
    this: *mut View,
    owner: Interface,
    _previous: Interface,
    policy: u32,
    mask: u32,
    options: u32,
    mode: u32,
    id: *const Guid,
    rect: *const RECT,
    out: *mut HWND,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if owner.is_null() {
        return E_UNEXPECTED;
    }
    if rect.is_null() || policy & !7 != 0 {
        return E_INVALIDARG;
    }
    // SV3CVW3_NONINTERACTIVE is intrinsic: no failure path displays UI.
    let flags = options & mask;
    let mode = if id.is_null() {
        mode
    } else {
        let requested = id.read_unaligned();
        let Some(index) = VIDS.iter().position(|vid| requested == *vid) else {
            log::warn!("IShellView3::CreateViewWindow3 unknown shell view ID {requested:?}");
            return E_NOTIMPL;
        };
        index as u32 + 1
    };
    let state = ComObj::inner(this);
    let before = {
        let mut m = state.lock();
        if m.hwnd != 0 || m.creating || m.loading {
            return E_UNEXPECTED;
        }
        if !matches!(mode, FVM_AUTO | FVM_LIST | FVM_DETAILS) {
            log::warn!("IShellView::CreateViewWindow unsupported folder view mode {mode}");
            return E_NOTIMPL;
        }
        m.creating = true;
        (m.mode, m.flags)
    };
    let result = open_view(this, owner, rect.read_unaligned(), mode, flags, policy);
    let mut m = state.lock();
    m.creating = false;
    match result {
        Ok(hwnd) => {
            out.write_unaligned(hwnd);
            S_OK
        }
        Err(hr) => {
            (m.mode, m.flags) = before;
            hr
        }
    }
}

unsafe extern "win64" fn destroy_window(this: *mut View) -> HRESULT {
    let hwnd = {
        let m = ComObj::inner(this).lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        m.hwnd as HWND
    };
    if hwnd.is_null() {
        return E_UNEXPECTED;
    }
    if window::DestroyWindow(hwnd) == FALSE {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn activate(this: *mut View, status: u32) -> HRESULT {
    if status > 3 {
        return E_INVALIDARG;
    }
    let hwnd = {
        let mut m = ComObj::inner(this).lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        if m.hwnd == 0 {
            return E_UNEXPECTED;
        }
        if m.activation == status {
            return S_OK;
        }
        m.activation = status;
        m.hwnd as HWND
    };
    match status {
        0 if input::GetFocus() == hwnd => {
            input::SetFocus(null_mut());
        }
        2 => {
            input::SetFocus(hwnd);
        }
        _ => {}
    }
    window::InvalidateRect(hwnd, null(), FALSE);
    S_OK
}

unsafe extern "win64" fn translate(this: *mut View, msg: *const MSG) -> HRESULT {
    if msg.is_null() || inaccessible(msg as usize, std::mem::size_of::<MSG>(), false).is_some() {
        return E_INVALIDARG;
    }
    let msg = msg.read_unaligned();
    if msg.message != wm::KEYDOWN || msg.hwnd == 0 {
        return S_FALSE;
    }
    let (hwnd, editor) = {
        let m = ComObj::inner(this).lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        (m.hwnd, m.editor.as_ref().map(|e| e.child))
    };
    if editor == Some(msg.hwnd) && matches!(msg.wparam, 0x0d | 0x1b) {
        // Consume the key in the label control before a surrounding dialog
        // treats Return or Escape as its own accept or cancel accelerator.
        user32::message::SendMessageW(msg.hwnd as HWND, wm::KEYDOWN, msg.wparam, msg.lparam);
        S_OK
    } else if msg.hwnd == hwnd && key_down(this, msg.wparam) {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn context_help(this: *mut View, enter: BOOL) -> HRESULT {
    let state = ComObj::inner(this);
    let (browser, hwnd) = {
        let mut m = state.lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        let Some(browser) = m.browser.clone() else {
            return E_UNEXPECTED;
        };
        if m.changing_help {
            return E_UNEXPECTED;
        }
        m.changing_help = true;
        (browser, m.hwnd)
    };
    let hr = com_call_slot(browser.owner.as_ptr(), 4, enter as u64, 0, 0);
    let mut m = state.lock();
    m.changing_help = false;
    if m.hwnd != hwnd {
        return E_UNEXPECTED;
    }
    if hr == E_NOTIMPL {
        log::warn!("IOleWindow::ContextSensitiveHelp unsupported by the current shell browser");
    }
    if hr == S_OK {
        m.help_mode = enter != FALSE;
    }
    hr
}

unsafe extern "win64" fn enable_modeless(_this: *mut View, enable: BOOL) -> HRESULT {
    // This view owns no modeless dialogs. Enabling its child HWND would
    // instead disable the actual view, unrelated to this optional method.
    log::warn!("IShellView::EnableModeless({enable}) has no modeless dialog provider");
    E_NOTIMPL
}

#[repr(C)]
struct PropertyPageData {
    reserved: u32,
    padding: u32,
    add_page: usize,
    data: LPARAM,
}

unsafe extern "win64" fn property_pages(
    this: *mut View,
    reserved: u32,
    add_page: usize,
    data: LPARAM,
) -> HRESULT {
    if add_page == 0 {
        return E_INVALIDARG;
    }
    // SFVM_ADDPROPERTYPAGES forwards the pair unchanged through the Win64
    // SFVM_PROPPAGE_DATA record. The extension owns the actual page handles.
    let mut request = PropertyPageData {
        reserved,
        padding: 0,
        add_page,
        data,
    };
    let hr = ComObj::inner(this).notify(SFVM_ADDPROPERTYPAGES, 0, &mut request as *mut _ as LPARAM);
    if hr == E_NOTIMPL {
        log::warn!("IShellView::AddPropertySheetPages has no callback providing property pages");
    }
    hr
}

// IShellBrowser owns a per-view IStream. Its contents are private to the
// view implementation. This version keeps mode, first row and header visibility. It
// never deserializes process-local handles or pointers.
const STATE_TAG: u32 = u32::from_le_bytes(*b"PSVW");
const STATE_VERSION: u32 = 1;
const STATE_BYTES: u64 = 20;

#[derive(Clone, Copy)]
struct SavedState {
    mode: u32,
    scroll: usize,
    header: u32,
}

unsafe fn state_stream(browser: &Browser, access: u32) -> Result<ComPtr, HRESULT> {
    let mut stream: Interface = null_mut();
    let hr = com_call_slot(
        browser.owner.as_ptr(),
        12,
        access as u64,
        &mut stream as *mut _ as u64,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    let stream = ComPtr::from_raw(stream).ok_or(E_FAIL)?;
    let hr = com_call_slot(stream.as_ptr(), 5, 0, 0, 0); // Seek to start
    if hr < 0 {
        return Err(hr);
    }
    Ok(stream)
}

unsafe fn restore(browser: &Browser) -> Option<SavedState> {
    let stream = state_stream(browser, 0).ok()?; // STGM_READ
    let mut data = [0u32; 5];
    let mut read = 0u32;
    let hr = com_call_slot(
        stream.as_ptr(),
        3,
        data.as_mut_ptr() as u64,
        STATE_BYTES,
        &mut read as *mut _ as u64,
    );
    if hr != S_OK
        || u64::from(read) != STATE_BYTES
        || data[0] != STATE_TAG
        || data[1] != STATE_VERSION
        || !matches!(data[2], FVM_LIST | FVM_DETAILS)
    {
        return None;
    }
    Some(SavedState {
        mode: data[2],
        scroll: data[3] as usize,
        header: data[4] & FWF_NOCOLUMNHEADER,
    })
}

unsafe fn store(browser: &Browser, mode: u32, scroll: usize, flags: u32) -> HRESULT {
    let stream = match state_stream(browser, 1) {
        // STGM_WRITE
        Ok(stream) => stream,
        Err(hr) => return hr,
    };
    let record = [
        STATE_TAG,
        STATE_VERSION,
        mode,
        scroll as u32,
        flags & FWF_NOCOLUMNHEADER,
    ];
    let mut written = 0u32;
    let hr = com_call_slot(
        stream.as_ptr(),
        4,
        record.as_ptr() as u64,
        STATE_BYTES,
        &mut written as *mut _ as u64,
    );
    if hr < 0 {
        return hr;
    }
    if u64::from(written) != STATE_BYTES {
        return 0x8003_001du32 as i32;
    } // STG_E_WRITEFAULT
    com_call_slot(stream.as_ptr(), 8, 0, 0, 0) // IStream::Commit
}

unsafe extern "win64" fn save_settings(this: *mut View) -> HRESULT {
    let state = ComObj::inner(this);
    let (browser, mode, scroll, flags) = {
        let mut m = state.lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        let Some(browser) = m.browser.clone() else {
            return E_UNEXPECTED;
        };
        if m.saving || m.creating {
            return E_UNEXPECTED;
        }
        if m.flags & FWF_NOBROWSERVIEWSTATE != 0 {
            return S_FALSE;
        }
        m.saving = true;
        (browser, m.mode, m.scroll, m.flags)
    };
    let hr = store(&browser, mode, scroll, flags);
    state.lock().saving = false;
    if hr == E_NOTIMPL {
        log::warn!("IShellView::SaveViewState browser has no writable view-state stream");
    }
    hr
}

// Draw only rows intersecting the client area. The column headers and values
// are snapshots from IShellFolder2, so painting cannot reenter a guest folder.
unsafe fn draw_label(dc: usize, text: &[u16], mut cell: RECT) {
    if text.is_empty() || cell.right - cell.left < 8 {
        return;
    }
    cell.left += 4;
    cell.right -= 4;
    // DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS
    misc::DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut cell, 0x8824);
}

unsafe fn paint(this: *mut View, hwnd: HWND) {
    let mut ps: window::PAINTSTRUCT = std::mem::zeroed();
    let dc = window::BeginPaint(hwnd, &mut ps);
    if dc == 0 {
        return;
    }
    let (list, start, selected, focus, header, width, height, sort) = {
        let m = ComObj::inner(this).lock();
        let end = (m.scroll + m.visible_count() + 1).min(m.listing.rows.len());
        let selected = (m.scroll..end)
            .map(|i| (m.selected.contains(&i), m.checkbox(i)))
            .collect::<Vec<_>>();
        (
            m.listing.clone(),
            m.scroll,
            selected,
            m.focus,
            m.header_height(),
            m.width,
            m.height,
            m.sort,
        )
    };
    let area = RECT::new(0, 0, width, height);
    misc::FillRect(dc, &area, misc::GetSysColorBrush(5)); // COLOR_WINDOW
    let old_mode = gdi32::SetBkMode(dc, 1); // TRANSPARENT
    let old_color = gdi32::SetTextColor(dc, misc::GetSysColor(8));
    if header > 0 {
        let rect = RECT::new(0, 0, width, header);
        misc::FillRect(dc, &rect, misc::GetSysColorBrush(15)); // COLOR_BTNFACE
        let mut x = 0;
        for (index, column) in list.columns.iter().enumerate() {
            let right = (x + column.width).min(width);
            if let Some((_, descending)) = sort.filter(|(i, _)| *i == index as u32) {
                let mut heading = column.heading.clone();
                heading.extend([0x20, if descending { 0x25bc } else { 0x25b2 }]);
                draw_label(dc, &heading, RECT::new(x, 0, right, header));
            } else {
                draw_label(dc, &column.heading, RECT::new(x, 0, right, header));
            }
            if right >= width {
                break;
            }
            x = right;
        }
    }
    let focused = input::GetFocus() == hwnd;
    for (offset, (selected, check)) in selected.into_iter().enumerate() {
        let i = start + offset;
        let y = header + offset as i32 * ROW_HEIGHT;
        if y >= height {
            break;
        }
        let rect = RECT::new(0, y, width, y + ROW_HEIGHT);
        if selected {
            misc::FillRect(dc, &rect, misc::GetSysColorBrush(13)); // COLOR_HIGHLIGHT
        }
        gdi32::SetTextColor(dc, misc::GetSysColor(if selected { 14 } else { 8 }));
        let mut x = 0;
        if let Some(check) = check {
            let mut box_rect = RECT::new(3, y + 3, ROW_HEIGHT - 3, y + ROW_HEIGHT - 3);
            let style = match check {
                SVSI_CHECK => 0x400,  // DFCS_CHECKED
                SVSI_CHECK2 => 0x408, // DFCS_BUTTON3STATE | DFCS_CHECKED
                _ => 0,
            };
            misc::DrawFrameControl(dc, &mut box_rect, 4, style); // DFC_BUTTON
        }
        for (j, text) in list.rows[i].cells.iter().enumerate() {
            let right = list
                .columns
                .get(j)
                .map_or(width, |c| (x + c.width).min(width));
            let left = if j == 0 && check.is_some() {
                ROW_HEIGHT
            } else {
                x
            };
            draw_label(dc, text, RECT::new(left, y, right, y + ROW_HEIGHT));
            if right >= width {
                break;
            }
            x = right;
        }
        if focused && focus == Some(i) {
            misc::DrawFocusRect(dc, &rect);
        }
    }
    gdi32::SetTextColor(dc, old_color);
    gdi32::SetBkMode(dc, old_mode);
    window::EndPaint(hwnd, &ps);
}

unsafe fn default_command(this: *mut View) -> bool {
    let browser = ComObj::inner(this).lock().browser.clone();
    let Some(dialog) = browser.as_ref().and_then(|b| b.dialog.as_ref()) else {
        return false;
    };
    com_call_slot(dialog.as_ptr(), 3, this as u64, 0, 0) == S_OK
}

unsafe fn toggle_check(this: *mut View, list: &Arc<Listing>, index: usize) -> bool {
    let (hwnd, automatic) = {
        let mut m = ComObj::inner(this).lock();
        if !Arc::ptr_eq(&m.listing, list) || index >= list.rows.len() {
            return false;
        }
        let Some(current) = m.checkbox(index) else {
            return false;
        };
        let three = m.flags & FWF_TRICHECKSELECT != 0;
        if !three && m.flags & FWF_AUTOCHECKSELECT != 0 {
            (m.hwnd, Some(current == 0))
        } else {
            match current {
                0 => {
                    m.checks.insert(index, SVSI_CHECK);
                }
                SVSI_CHECK if three => {
                    m.checks.insert(index, SVSI_CHECK2);
                }
                _ => {
                    m.checks.remove(&index);
                }
            }
            m.focus = Some(index);
            (m.hwnd, None)
        }
    };
    if let Some(checked) = automatic {
        let flags = SVSI_FOCUSED | SVSI_ENSUREVISIBLE | if checked { SVSI_SELECT } else { 0 };
        return select(this, list, &[index], flags) == S_OK;
    }
    if hwnd != 0 {
        window::InvalidateRect(hwnd as HWND, null(), FALSE);
    }
    notify_dialog(this, CDBOSC_STATECHANGE);
    true
}

// Wine shlview.c starts a label edit only for a renameable item. The
// filesystem editor needs a movable child, excluding virtual roots and
// volume labels. Never interpret a guest provider's private PIDL bytes.
unsafe fn begin_edit(this: *mut View, list: &Arc<Listing>, index: usize, flags: u32) -> HRESULT {
    use super::super::{SHLimitInputEdit, SFGAO_CANMOVE, SFGAO_CANRENAME, SFGAO_FILESYSTEM};
    let Some(row) = list.rows.get(index) else {
        return E_INVALIDARG;
    };
    let state = ComObj::inner(this);
    {
        let mut m = state.lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        if m.hwnd == 0
            || m.loading
            || m.creating
            || m.opening_editor
            || !Arc::ptr_eq(list, &m.listing)
        {
            return E_UNEXPECTED;
        }
        m.opening_editor = true;
    }
    // GetAttributesOf, selection notifications and IItemNameLimits callbacks
    // can replace the listing or destroy the view while the edit is opening.
    let result = (|| {
        const NEEDED: u32 = SFGAO_CANMOVE | SFGAO_CANRENAME | SFGAO_FILESYSTEM;
        let mut attrs = NEEDED;
        let pidl = row.id.as_ptr();
        let hr = com_call_slot(
            state.folder.as_ptr(),
            9,
            1,
            &pidl as *const _ as u64,
            &mut attrs as *mut _ as u64,
        );
        if hr < 0 {
            return hr;
        }
        if attrs & NEEDED != NEEDED {
            log::warn!("IShellView label editing unavailable for namespace attributes {attrs:#x}");
            return E_NOTIMPL;
        }
        let select_flags = (flags & !SVSI_EDIT)
            | SVSI_SELECT
            | SVSI_DESELECTOTHERS
            | SVSI_FOCUSED
            | SVSI_ENSUREVISIBLE;
        let hr = select(this, list, &[index], select_flags);
        if hr < 0 {
            return hr;
        }
        // A settings change can hide an extension between listing and F2.
        // Ask the folder again. If the parsing name has a hidden suffix,
        // select the entire visible stem, including any internal periods.
        let mut name = match label(state.folder.as_ptr(), pidl, 1) {
            Ok(name) => name,
            Err(hr) => return hr,
        };
        let end = name
            .iter()
            .rposition(|&ch| ch == b'.' as u16)
            .filter(|&i| i > 0 && !name.starts_with(&[b'.' as u16]))
            .filter(|_| label(state.folder.as_ptr(), pidl, 0x8001).is_ok_and(|full| full == name))
            .unwrap_or(name.len());
        let live = |m: &Model| {
            m.hwnd != 0
                && Arc::ptr_eq(list, &m.listing)
                && m.focus == Some(index)
                && m.selected.contains(&index)
        };
        let (owner, x, y, width) = {
            let m = state.lock();
            if !live(&m) || index < m.scroll || index - m.scroll >= m.visible_count() {
                return E_UNEXPECTED;
            }
            let x = if m.checkbox(index).is_some() {
                ROW_HEIGHT
            } else {
                0
            };
            let right = list
                .columns
                .first()
                .map_or(m.width, |c| c.width.min(m.width));
            let y = m.header_height() + (index - m.scroll) as i32 * ROW_HEIGHT;
            if right <= x || y >= m.height {
                return E_FAIL;
            }
            (m.hwnd, x, y, right - x)
        };
        name.push(0);
        let editor = window::CreateWindowExW(
            0,
            to_wide_z("EDIT").as_ptr(),
            name.as_ptr(),
            ws::CHILD | ws::VISIBLE | ws::BORDER | user32::controls::ES_AUTOHSCROLL,
            x,
            y,
            width,
            ROW_HEIGHT,
            owner as HWND,
            LABEL_EDIT,
            null_mut(),
            null_mut(),
        );
        if editor.is_null() {
            return E_FAIL;
        }
        let hr = SHLimitInputEdit(editor, state.folder.as_ptr());
        if hr < 0 && hr != E_NOINTERFACE {
            window::DestroyWindow(editor);
            return hr;
        }
        let callback = editor_proc as *const () as usize;
        crate::register_native_va(callback as u64, callback);
        if uxtheme::SetWindowSubclass(editor, callback, LABEL_EDIT, owner) == FALSE {
            window::DestroyWindow(editor);
            return E_FAIL;
        }
        {
            let mut m = state.lock();
            if !live(&m) || m.hwnd != owner {
                drop(m);
                window::DestroyWindow(editor);
                return E_UNEXPECTED;
            }
            name.pop();
            m.editor = Some(Editor {
                child: editor as usize,
                index,
                original: name,
            });
        }
        input::SetFocus(editor);
        if input::GetFocus() != editor {
            cancel_editor(this);
            return E_FAIL;
        }
        user32::message::SendMessageW(editor, wm::EM_SETSEL, 0, end as isize);
        S_OK
    })();
    state.lock().opening_editor = false;
    result
}

unsafe fn cancel_editor(this: *mut View) {
    let editor = ComObj::inner(this).lock().editor.take();
    if let Some(editor) = editor {
        window::DestroyWindow(editor.child as HWND);
    }
}

// Like LVN_ENDLABELEDITW, only an accepted label may reach SetNameOf.
// Keep the original PIDL alive across reentrant folder and browser calls.
unsafe fn finish_edit(this: *mut View, child: HWND, commit: bool) -> HRESULT {
    let state = ComObj::inner(this);
    let (owner, list, editor) = {
        let mut m = state.lock();
        if !m
            .editor
            .as_ref()
            .is_some_and(|edit| edit.child == child as usize)
        {
            return E_UNEXPECTED;
        }
        let Some(editor) = m.editor.take() else {
            return E_UNEXPECTED;
        };
        (m.hwnd, m.listing.clone(), editor)
    };
    let name = if commit {
        window::internal_text(child as usize)
    } else {
        None
    };
    window::DestroyWindow(child);
    if !commit {
        return S_FALSE;
    }
    let Some(mut name) = name else {
        return E_FAIL;
    };
    if name.is_empty() || name.len() >= 32768 || name.contains(&0) {
        return E_INVALIDARG;
    }
    let Some(row) = list.rows.get(editor.index) else {
        return E_UNEXPECTED;
    };
    if name == editor.original {
        return S_FALSE;
    }
    // A provider rename or an extension policy change during a pending
    // edit invalidates the original label. Never commit against stale text.
    match label(state.folder.as_ptr(), row.id.as_ptr(), 1) {
        Ok(current) if current == editor.original => {}
        Ok(_) => return E_UNEXPECTED,
        Err(hr) => return hr,
    }
    name.push(0);
    let live = || {
        let m = state.lock();
        m.hwnd == owner && Arc::ptr_eq(&list, &m.listing)
    };
    if !live() {
        return E_UNEXPECTED;
    }
    let mut renamed: *mut u8 = null_mut();
    let hr = com_call_slot_raw(
        state.folder.as_ptr(),
        12,
        &[
            0,
            row.id.as_ptr() as u64,
            name.as_ptr() as u64,
            1, // SHGDN_INFOLDER
            &mut renamed as *mut _ as u64,
        ],
    )
    .map_or(E_NOINTERFACE, |hr| hr as HRESULT);
    if hr < 0 {
        return hr;
    }
    if renamed.is_null() {
        return E_FAIL;
    }
    let result = if live() {
        handle_rename(this, renamed)
    } else {
        E_UNEXPECTED
    };
    CoTaskMemFree(renamed.cast());
    result
}

unsafe extern "win64" fn editor_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    owner: usize,
) -> LRESULT {
    let object = WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&owner)
        .cloned();
    let Some(object) = object else {
        return uxtheme::DefSubclassProc(hwnd, msg, wp, lp);
    };
    let this = object.as_ptr().cast::<View>();
    let active = ComObj::inner(this)
        .lock()
        .editor
        .as_ref()
        .is_some_and(|edit| edit.child == hwnd as usize);
    if active {
        match msg {
            wm::KEYDOWN if matches!(wp, 0x0d | 0x1b) => {
                let hr = finish_edit(this, hwnd, wp == 0x0d);
                if hr < 0 {
                    log::warn!("IShellView rejected edited label with HRESULT {hr:#x}");
                }
                if window::exists(owner) && input::GetFocus().is_null() {
                    input::SetFocus(owner as HWND);
                }
                return 0;
            }
            wm::GETDLGCODE if matches!(wp, 0x0d | 0x1b) => {
                return uxtheme::DefSubclassProc(hwnd, msg, wp, lp) | 4; // DLGC_WANTMESSAGE
            }
            wm::KILLFOCUS => {
                let ret = uxtheme::DefSubclassProc(hwnd, msg, wp, lp);
                finish_edit(this, hwnd, false);
                return ret;
            }
            wm::NCDESTROY => ComObj::inner(this).lock().editor = None,
            _ => {}
        }
    }
    uxtheme::DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe fn key_down(this: *mut View, key: WPARAM) -> bool {
    if ComObj::inner(this).lock().help_mode {
        if key == 0x1b {
            context_help(this, FALSE);
        }
        return true;
    }
    if key == 0x08 {
        // Wine shlview.c routes Backspace to the owning browser. Only the
        // browser may decide how to navigate, including rejecting the key.
        const SBSP_PARENT: u64 = 0x2000;
        let browser = ComObj::inner(this).lock().browser.clone();
        return browser
            .is_some_and(|host| com_call_slot(host.owner.as_ptr(), 11, 0, SBSP_PARENT, 0) == S_OK);
    }
    if key == 0x71 {
        // F2
        let (list, index) = {
            let m = ComObj::inner(this).lock();
            if m.selected.len() != 1 {
                return false;
            }
            (m.listing.clone(), m.selected.first().copied())
        };
        return index.is_some_and(|i| begin_edit(this, &list, i, SVSI_EDIT) == S_OK);
    }
    if key == 0x74 {
        return refresh(this) >= 0;
    } // F5
    if key == 0x0d {
        return default_command(this);
    }
    let (list, focus, page) = {
        let m = ComObj::inner(this).lock();
        (m.listing.clone(), m.focus, m.visible_count())
    };
    let Some(last) = list.rows.len().checked_sub(1) else {
        return false;
    };
    if key == 0x20 && toggle_check(this, &list, focus.unwrap_or(0)) {
        return true;
    }
    let index = match key {
        0x24 => 0,    // Home
        0x23 => last, // End
        0x26 => focus.unwrap_or(0).saturating_sub(1),
        0x28 => focus.map_or(0, |i| (i + 1).min(last)),
        0x21 => focus.unwrap_or(0).saturating_sub(page),
        0x22 => focus.map_or(0, |i| (i + page).min(last)),
        0x20 => focus.unwrap_or(0), // Space
        _ => return false,
    };
    let flags =
        SVSI_SELECT | SVSI_DESELECTOTHERS | SVSI_FOCUSED | SVSI_ENSUREVISIBLE | SVSI_SELECTIONMARK;
    select(this, &list, &[index], flags) == S_OK
}

// LVN_COLUMNCLICK and Wine's Arrange commands both reverse a second
// click on the same column. A fresh column starts in ascending order.
unsafe fn arrange_column(this: *mut View, column: u32) -> HRESULT {
    let state = ComObj::inner(this);
    let (owner, list, descending) = {
        let m = state.lock();
        if let Err(hr) = m.check_thread() {
            return hr;
        }
        if m.hwnd == 0 || m.loading || m.creating || m.opening_editor {
            return E_UNEXPECTED;
        }
        (m.hwnd, m.listing.clone(), m.sort == Some((column, false)))
    };
    if !list.columns.is_empty() {
        if column as usize >= list.columns.len() {
            return E_INVALIDARG;
        }
    } else if column != 0 {
        // List mode has no cached header. Ask the provider to confirm the
        // requested column before allowing it to reach CompareIDs.
        let details = match interface(state.folder.as_ptr(), &IID_FOLDER2) {
            Ok(details) => details,
            Err(hr) => return hr,
        };
        if let Err(hr) = cell(details.as_ptr(), null(), column) {
            return hr;
        }
    }
    {
        let m = state.lock();
        if m.hwnd != owner || !Arc::ptr_eq(&list, &m.listing) {
            return E_UNEXPECTED;
        }
    }
    drop(list);
    if messages::arrange(owner as HWND, column, descending) {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe fn click_header(this: *mut View, x: i32, y: i32) -> bool {
    let column = {
        let m = ComObj::inner(this).lock();
        if y < 0 || y >= m.header_height() {
            return false;
        }
        if x < 0 || x >= m.width {
            return true;
        }
        let mut right = 0;
        m.listing.columns.iter().position(|c| {
            right += c.width;
            x < right
        })
    };
    if let Some(index) = column {
        let hr = arrange_column(this, index as u32);
        if hr < 0 {
            log::warn!("IShellView cannot sort column {index} with HRESULT {hr:#x}");
        }
    }
    true
}

unsafe fn click(this: *mut View, x: i32, y: i32, keys: WPARAM) {
    let (list, index, selected, mark, single) = {
        let m = ComObj::inner(this).lock();
        let y = y - m.header_height();
        if y < 0 {
            return;
        }
        let index = m.scroll + (y / ROW_HEIGHT) as usize;
        (
            m.listing.clone(),
            index,
            m.selected.contains(&index),
            m.mark,
            m.flags & FWF_SINGLESEL != 0,
        )
    };
    if (0..ROW_HEIGHT).contains(&x) && toggle_check(this, &list, index) {
        return;
    }
    let control = keys & 8 != 0 && !single;
    if index >= list.rows.len() {
        if !control {
            select(this, &list, &[], SVSI_DESELECTOTHERS);
        }
        return;
    }
    let mut flags = SVSI_FOCUSED | SVSI_ENSUREVISIBLE;
    if !control {
        flags |= SVSI_DESELECTOTHERS;
    }
    if keys & 4 != 0 && !single {
        // MK_SHIFT
        if let Some(anchor) = mark {
            let mut range: Vec<usize> = (anchor.min(index)..=anchor.max(index)).collect();
            if anchor > index {
                range.reverse();
            }
            select(this, &list, &range, flags | SVSI_SELECT);
            return;
        }
    }
    if !control || !selected {
        flags |= SVSI_SELECT;
    }
    select(this, &list, &[index], flags | SVSI_SELECTIONMARK);
}

unsafe extern "win64" fn view_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let object = {
        let mut windows = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
        if msg == wm::NCDESTROY {
            windows.remove(&(hwnd as usize))
        } else {
            windows.get(&(hwnd as usize)).cloned()
        }
    };
    let Some(object) = object else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    let this = object.as_ptr().cast::<View>();
    match msg {
        wm::NCDESTROY => {
            let browser = {
                let mut m = ComObj::inner(this).lock();
                m.hwnd = 0;
                m.activation = 0;
                m.help_mode = false;
                m.editor = None;
                m.width = 0;
                m.height = 0;
                m.replace_listing(Arc::default());
                m.browser.take()
            };
            drop(browser);
        }
        wm::PAINT => {
            paint(this, hwnd);
            return 0;
        }
        wm::SIZE => {
            cancel_editor(this);
            let mut rect = RECT::default();
            if window::GetClientRect(hwnd, &mut rect) != FALSE {
                let mut m = ComObj::inner(this).lock();
                m.width = rect.right.max(0);
                m.height = rect.bottom.max(0);
                m.clamp_scroll();
            }
            window::InvalidateRect(hwnd, null(), TRUE);
            return 0;
        }
        wm::SETFOCUS | wm::KILLFOCUS => {
            let event = if msg == wm::SETFOCUS {
                let browser = ComObj::inner(this).lock().browser.clone();
                if let Some(browser) = browser {
                    com_call_slot(browser.owner.as_ptr(), 16, this as u64, 0, 0);
                }
                CDBOSC_SETFOCUS
            } else {
                CDBOSC_KILLFOCUS
            };
            notify_dialog(this, event);
            window::InvalidateRect(hwnd, null(), FALSE);
            return 0;
        }
        wm::COMMAND
            if lp == 0
                && wp >> 16 <= 1
                && matches!(
                    wp as u16 as u32,
                    LISTVIEW | REPORTVIEW | REFRESH | 0x30..=0x33
                ) =>
        {
            let hr = run_command(this, wp as u16 as u32);
            if hr < 0 {
                log::warn!("IShellView command {wp:#x} failed with HRESULT {hr:#x}");
            }
            return 0;
        }
        wm::GETDLGCODE => return 1, // DLGC_WANTARROWS
        wm::KEYDOWN if key_down(this, wp) => return 0,
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK => {
            if ComObj::inner(this).lock().help_mode {
                return 0;
            }
            input::SetFocus(hwnd);
            let (x, y) = (lp as i16 as i32, (lp >> 16) as i16 as i32);
            if click_header(this, x, y) {
                return 0;
            }
            click(this, x, y, wp);
            if msg == wm::LBUTTONDBLCLK {
                default_command(this);
            }
            return 0;
        }
        wm::MOUSEWHEEL => {
            cancel_editor(this);
            let ticks = (wp >> 16) as i16 as i32 / 120;
            let mut m = ComObj::inner(this).lock();
            m.scroll = m.scroll.saturating_add_signed((-3 * ticks) as isize);
            m.clamp_scroll();
            drop(m);
            window::InvalidateRect(hwnd, null(), TRUE);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::super::{
        computer_list, create_folder, SHGetDesktopFolder, CLSID_COMPUTER, IID_DATA_OBJECT,
    };
    use super::*;
    use crate::com::{com_call_add_ref, com_call_release, qi_helper, IID_IUnknown};
    use crate::misc::shell32::{ILCombine, ILFree, ILIsEqual, SHGetIDListFromObject};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    type Create = unsafe extern "win64" fn(*const u8, *mut Interface) -> HRESULT;

    #[test]
    fn descriptors_validate_win64_size_identity_and_out_pointers() {
        unsafe {
            let regular: Create = SHCreateShellFolderView;
            let old: Create = SHCreateShellFolderViewEx;
            for (name, ordinal, create) in [
                ("SHCreateShellFolderView", 256, regular),
                ("SHCreateShellFolderViewEx", 174, old),
            ] {
                assert_eq!(
                    crate::lookup("shell32.dll", name),
                    Some(create as *const ())
                );
                assert_eq!(
                    crate::lookup_ordinal("shell32.dll", ordinal),
                    Some(create as *const ())
                );
            }
            let mut desktop = null_mut();
            assert_eq!(SHGetDesktopFolder(&mut desktop), S_OK);
            let mut desc = [0u8; 58];
            let d = desc.as_mut_ptr().add(1);
            let mut output = [0xccu8; 10];
            let out = output.as_mut_ptr().add(1).cast::<Interface>();
            assert_eq!(regular(null(), out), E_INVALIDARG);
            assert!(out.read_unaligned().is_null());
            for size in [0, 31, 33] {
                d.cast::<u32>().write_unaligned(size);
                assert_eq!(regular(d, out), E_INVALIDARG);
            }
            d.cast::<u32>().write_unaligned(32);
            assert_eq!(regular(d, out), E_UNEXPECTED);
            d.add(8).cast::<Interface>().write_unaligned(desktop);
            for (size, create) in [(32, regular), (0, old), (56, old)] {
                d.cast::<u32>().write_unaligned(size);
                assert_eq!(create(d, out), S_OK);
                let view = out.read_unaligned();
                for identity in [IID_DEFVIEW, IID_VIEW2, IID_VIEW3] {
                    let interface = interface(view, &identity).unwrap();
                    assert_eq!(interface.as_ptr(), view);
                }
                let mut vid = Guid::ZERO;
                for (kind, mode) in [
                    (u32::MAX, FVM_TILE),
                    (0xffff_fffe, FVM_LIST),
                    (0, FVM_LIST),
                    (1, FVM_DETAILS),
                ] {
                    assert_eq!(
                        com_call_slot(view, 16, &mut vid as *mut _ as u64, kind as u64, 0),
                        S_OK
                    );
                    assert_eq!(vid, VIDS[mode as usize - 1]);
                }
                assert_eq!(com_call_slot(view, 16, 0, 0, 0), E_POINTER);
                assert_eq!(
                    com_call_slot(view, 16, &mut vid as *mut _ as u64, 2, 0),
                    E_INVALIDARG
                );
                assert_eq!(com_call_slot(view, 17, 0, 0, 0), E_INVALIDARG);
                assert_eq!(com_call_slot(view, 18, 0, 0, 0), E_UNEXPECTED);
                let fv = interface(view, &IID_FOLDER_VIEW).unwrap();
                let fv = fv.as_ptr();
                let identity = interface(fv, &IID_IUnknown).unwrap();
                assert_eq!(identity.as_ptr(), view);
                drop(identity);
                let mut mode = 0u32;
                assert_eq!(com_call_slot(fv, 3, &mut mode as *mut _ as u64, 0, 0), S_OK);
                assert_eq!(mode, FVM_TILE);
                assert_eq!(com_call_slot(view, 4, 1, 0, 0), E_UNEXPECTED);
                assert_eq!(com_call_slot(view, 6, 1, 0, 0), E_NOTIMPL);
                assert_eq!(com_call_slot(view, 8, 0, 0, 0), E_NOTIMPL);
                assert_eq!(com_call_slot(view, 12, 0, 0, 0), E_INVALIDARG);
                assert_eq!(
                    com_call_slot(view, 12, 0, page as *const () as u64, 1),
                    E_NOTIMPL
                );
                assert_eq!(com_call_slot(view, 13, 0, 0, 0), E_UNEXPECTED);
                assert_eq!(com_call_slot(fv, 12, 0, 0, 0), S_FALSE);
                assert_eq!(com_call_slot(fv, 4, FVM_AUTO as u64, 0, 0), S_OK);
                let mut buffer = [0xedu8; 10];
                let settings = buffer.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(com_call_slot(view, 11, settings as u64, 0, 0), S_OK);
                assert_eq!(settings.read_unaligned(), FVM_ICON);
                assert_eq!(settings.add(1).read_unaligned(), FWF_USESEARCHFOLDER);
                assert_eq!((buffer[0], buffer[9]), (0xed, 0xed));
                let mut id = null_mut();
                assert_eq!(SHGetIDListFromObject(view, &mut id), S_OK);
                assert_eq!(read_pidl_bytes(id).unwrap(), [0, 0]);
                ILFree(id);
                assert_eq!(com_call_release(view), 1);
            }
            assert_eq!((output[0], output[9]), (0xcc, 0xcc));
            com_call_release(desktop);
        }
    }

    #[derive(Default)]
    struct Events {
        created: AtomicUsize,
        included: AtomicUsize,
        selection: AtomicUsize,
        renamed: AtomicUsize,
        checked: AtomicUsize,
    }
    type Handler = ComObj<Arc<Events>>;
    struct BrowserStub {
        parent: usize,
        dialog: ComPtr,
        stream: ComPtr,
        supports_help: AtomicBool,
        active: AtomicUsize,
        parent_requests: AtomicUsize,
        help: AtomicBool,
        writable: AtomicBool,
    }
    type Host = ComObj<BrowserStub>;

    unsafe extern "win64" fn browser_qi(
        this: *mut Host,
        iid: *const Guid,
        out: *mut Interface,
    ) -> HRESULT {
        if iid.read_unaligned() == IID_COMM_DLG_BROWSER {
            let dialog = ComObj::inner(this).dialog.as_ptr();
            com_call_add_ref(dialog);
            out.write_unaligned(dialog);
            return S_OK;
        }
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn browser_window(this: *mut Host, out: *mut HWND) -> HRESULT {
        out.write_unaligned(ComObj::inner(this).parent as HWND);
        S_OK
    }

    unsafe extern "win64" fn browser_active(this: *mut Host, view: Interface) -> HRESULT {
        ComObj::inner(this)
            .active
            .store(view as usize, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn browser_help(this: *mut Host, enter: BOOL) -> HRESULT {
        let host = ComObj::inner(this);
        if !host.supports_help.load(Ordering::Relaxed) {
            return E_NOTIMPL;
        }
        host.help.store(enter != FALSE, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn browse_parent(this: *mut Host, id: *const u8, flags: u32) -> HRESULT {
        if !id.is_null() || flags != 0x2000 {
            return E_INVALIDARG;
        }
        ComObj::inner(this)
            .parent_requests
            .fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn browser_stream(
        this: *mut Host,
        access: u32,
        out: *mut Interface,
    ) -> HRESULT {
        let host = ComObj::inner(this);
        write_null_out(out);
        if access > 1 {
            return E_INVALIDARG;
        }
        if access == 1 && !host.writable.load(Ordering::Relaxed) {
            return E_NOTIMPL;
        }
        let stream = host.stream.as_ptr();
        com_call_add_ref(stream);
        out.write_unaligned(stream);
        S_OK
    }

    unsafe extern "win64" fn page(handle: usize, data: LPARAM) -> BOOL {
        if handle != 0xface || data == 0 {
            return FALSE;
        }
        (data as *const AtomicUsize)
            .as_ref()
            .unwrap()
            .fetch_add(1, Ordering::Relaxed);
        TRUE
    }

    unsafe extern "win64" fn created(
        this: *mut Handler,
        message: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> HRESULT {
        match message {
            SFVM_WINDOWCREATED => {
                ComObj::inner(this).created.store(wp, Ordering::Relaxed);
                S_OK
            }
            SFVM_ADDPROPERTYPAGES if wp == 0 && lp != 0 => {
                let payload = (lp as *const PropertyPageData).read_unaligned();
                if payload.reserved != 0 || payload.add_page != page as *const () as usize {
                    return E_INVALIDARG;
                }
                let callback: unsafe extern "win64" fn(usize, LPARAM) -> BOOL =
                    std::mem::transmute(payload.add_page);
                if callback(0xface, payload.data) == TRUE {
                    S_OK
                } else {
                    E_FAIL
                }
            }
            _ => E_NOTIMPL,
        }
    }

    unsafe extern "win64" fn include(
        this: *mut Handler,
        _view: Interface,
        id: *const u8,
    ) -> HRESULT {
        if id.is_null() {
            return E_INVALIDARG;
        }
        ComObj::inner(this).included.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn changed(this: *mut Handler, _view: Interface, event: u32) -> HRESULT {
        if event == CDBOSC_SELCHANGE {
            ComObj::inner(this)
                .selection
                .fetch_add(1, Ordering::Relaxed);
        }
        if event == CDBOSC_RENAME {
            ComObj::inner(this).renamed.fetch_add(1, Ordering::Relaxed);
        }
        if event == CDBOSC_STATECHANGE {
            ComObj::inner(this).checked.fetch_add(1, Ordering::Relaxed);
        }
        S_OK
    }

    unsafe fn new_browser(parent: HWND, events: Arc<Events>) -> *mut Host {
        static BROWSER: OnceLock<[usize; 18]> = OnceLock::new();
        static DIALOG: OnceLock<[usize; 6]> = OnceLock::new();
        let dialog = register_vtable_once(&DIALOG, || {
            [
                0,
                com_add_ref::<Arc<Events>> as *const () as usize,
                com_release::<Arc<Events>> as *const () as usize,
                0,
                changed as *const () as usize,
                include as *const () as usize,
            ]
        });
        let browser = register_vtable_once(&BROWSER, || {
            [
                browser_qi as *const () as usize,
                com_add_ref::<BrowserStub> as *const () as usize,
                com_release::<BrowserStub> as *const () as usize,
                browser_window as *const () as usize,
                browser_help as *const () as usize,
                0,
                0,
                0,
                0,
                0,
                0,
                browse_parent as *const () as usize,
                browser_stream as *const () as usize,
                0,
                0,
                0,
                browser_active as *const () as usize,
                0,
            ]
        });
        ComObj::new(
            browser,
            BrowserStub {
                parent: parent as usize,
                stream: ComPtr::from_raw(crate::misc::shlwapi::SHCreateMemStream(null(), 0))
                    .unwrap(),
                supports_help: AtomicBool::new(false),
                active: AtomicUsize::new(0),
                parent_requests: AtomicUsize::new(0),
                help: AtomicBool::new(false),
                writable: AtomicBool::new(false),
                dialog: ComPtr::from_raw(ComObj::new(dialog, events).cast()).unwrap(),
            },
        )
    }

    struct HiddenParent(HWND);
    impl Drop for HiddenParent {
        fn drop(&mut self) {
            unsafe {
                window::DestroyWindow(self.0);
            }
        }
    }

    #[test]
    fn label_edit_accepts_only_committed_filesystem_names_and_reports_the_resolved_child() {
        use super::super::{SHBindToParent, IID_FOLDER};
        use crate::misc::ole32::{CoInitializeEx, CoUninitialize};
        use crate::misc::shell32::{build_pidl_bytes_for_path, SHOpenFolderAndSelectItems};
        use crate::user32::{dialog::GetDlgItem, message::SendMessageW};
        use std::fs;
        let _guard = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            assert!(CoInitializeEx(null_mut(), 2) >= 0);
            let key = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!("shell-edit-{}-{key}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            let source = dir.join("report.txt");
            let target = dir.join("file.txt");
            let occupied = dir.join("occupied.txt");
            fs::write(&source, b"before").unwrap();
            fs::write(&occupied, b"existing").unwrap();
            let mount = crate::path::tests::scoped_mount_for_test(r"Q:\ShellEdit", &dir);

            let parent = window::CreateWindowExW(
                0,
                to_wide_z("STATIC").as_ptr(),
                null(),
                0,
                0,
                0,
                400,
                260,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!parent.is_null());
            let _parent = HiddenParent(parent);
            let events = Arc::new(Events::default());
            let browser = new_browser(parent, events.clone());
            let absolute =
                build_pidl_bytes_for_path(r"Q:\ShellEdit\report.txt", false, 6, 0x20).unwrap();
            let mut folder = null_mut();
            let mut child = null();
            assert_eq!(
                SHBindToParent(
                    absolute.as_ptr(),
                    IID_FOLDER.to_bytes().as_ptr(),
                    &mut folder,
                    &mut child
                ),
                S_OK
            );
            let view = new_view(ComPtr::from_raw(folder).unwrap(), None);
            let mut hwnd = null_mut();
            let rect = RECT::new(0, 0, 360, 225);
            let modes = [FVM_DETAILS, FWF_CHECKSELECT];
            assert_eq!(
                create_window(
                    view,
                    null_mut(),
                    modes.as_ptr(),
                    browser.cast(),
                    &rect,
                    &mut hwnd
                ),
                S_OK
            );
            input::SetFocus(hwnd);
            assert_eq!(
                ComObj::inner(browser).active.load(Ordering::Relaxed),
                view as usize
            );
            // Never modify the user's extension preference to run a test.
            // Both visible and hidden labels must retain the same real suffix.
            let hide = super::super::hidden_extension("report.txt").is_some();
            let original = if hide { "report" } else { "report.txt" };
            let occupied_label = if hide { "occupied" } else { "occupied.txt" };
            let target_label = if hide { "file" } else { "file.txt" };
            let edit = || {
                let edit = GetDlgItem(hwnd, LABEL_EDIT as i32);
                assert!(!edit.is_null());
                assert_eq!(input::GetFocus(), edit);
                assert_eq!(
                    window::internal_text(edit as usize).unwrap(),
                    original.encode_utf16().collect::<Vec<_>>()
                );
                assert_eq!(SendMessageW(edit, wm::EM_GETLIMITTEXT, 0, 0), 255);
                edit
            };
            // Resolve the current view from the absolute folder. A bulk
            // request may mix an immediate absolute ID and a relative ID.
            let root = build_pidl_bytes_for_path(r"Q:\ShellEdit", true, 0, 0x10).unwrap();
            let occupied_id =
                build_pidl_bytes_for_path(r"Q:\ShellEdit\occupied.txt", false, 8, 0x20).unwrap();
            let missing_id =
                build_pidl_bytes_for_path(r"Q:\ShellEdit\absent.txt", false, 0, 0x20).unwrap();
            let many = [child, occupied_id.as_ptr()];
            assert_eq!(
                SHOpenFolderAndSelectItems(root.as_ptr(), 2, many.as_ptr(), 1),
                S_OK
            );
            assert_eq!(ComObj::inner(view).lock().selected.len(), 2);
            assert!(GetDlgItem(hwnd, LABEL_EDIT as i32).is_null());
            assert!(!key_down(view, 0x71));
            // True bytes differ even though both files display as 1 KB.
            // Sorting must carry the selection, focus and mark with the IDs.
            let size_cell = {
                let m = ComObj::inner(view).lock();
                (m.listing.columns[0].width + 4) as isize | (9 << 16)
            };
            for (descending, first, focus) in [(false, original, 1), (true, occupied_label, 0)] {
                SendMessageW(hwnd, wm::LBUTTONDOWN, 1, size_cell);
                let m = ComObj::inner(view).lock();
                assert_eq!(m.sort, Some((1, descending)));
                assert_eq!(
                    String::from_utf16(&m.listing.rows[0].cells[0]).unwrap(),
                    first
                );
                assert_eq!(m.selected.len(), 2);
                assert_eq!(m.focus, Some(focus));
                assert_eq!(m.mark, Some(focus));
            }
            assert_eq!(arrange_column(view, 5), E_INVALIDARG);
            SendMessageW(hwnd, wm::COMMAND, 0x30, 0);
            assert_eq!(ComObj::inner(view).lock().sort, Some((0, false)));
            let stale = [child, missing_id.as_ptr()];
            assert_eq!(
                SHOpenFolderAndSelectItems(root.as_ptr(), 2, stale.as_ptr(), 0),
                E_INVALIDARG
            );
            assert_eq!(ComObj::inner(view).lock().selected.len(), 2);
            // With no array the leaf of the supplied absolute ID is the
            // requested object. OFASI_EDIT starts a single edit.
            assert_eq!(
                SHOpenFolderAndSelectItems(absolute.as_ptr(), 0, null(), 1),
                S_OK
            );
            assert_eq!(ComObj::inner(view).lock().selected.len(), 1);
            let editor = edit();
            let selection = SendMessageW(editor, wm::EM_GETSEL, 0, 0);
            assert_eq!(selection, 6 << 16);
            assert_eq!(
                window::SetWindowTextW(editor, to_wide_z("cancel.txt").as_ptr()),
                TRUE
            );
            let mut key = MSG {
                hwnd: editor as usize,
                message: wm::KEYDOWN,
                wparam: 0x08,
                ..MSG::default()
            };
            assert_eq!(translate(view, &key), S_FALSE); // Editing Backspace stays in the EDIT.
            key.wparam = 0x1b;
            assert_eq!(translate(view, &key), S_OK);
            assert_eq!(window::IsWindow(editor), FALSE);
            assert_eq!(fs::read(&source).unwrap(), b"before");
            assert!(!dir.join("cancel.txt").exists());

            // Only a selected item in the originating live view can expose
            // Rename. Check the issued offset and its canonical verb.
            let iid = guid("000214e4-0000-0000-c000-000000000046");
            let mut menu = null_mut();
            assert_eq!(item_object(view, SVGIO_SELECTION, &iid, &mut menu), S_OK);
            let popup = misc::CreatePopupMenu();
            let query = |popup: usize, flags| {
                com_call_slot_raw(menu, 3, &[popup as u64, 0, 10, 200, flags]).unwrap() as HRESULT
            };
            let invoke = |verb: usize| {
                let info = [56usize, hwnd as usize, verb, 0, 0, 0, 0];
                com_call_slot(menu, 4, info.as_ptr() as u64, 0, 0)
            };
            assert_eq!(query(popup, 0), 26);
            assert_eq!(invoke(0x50), E_INVALIDARG);
            assert_eq!(misc::DestroyMenu(popup), TRUE);
            let popup = misc::CreatePopupMenu();
            assert_eq!(query(popup, 0x10), 0x51); // CMF_CANRENAME
            assert_eq!(misc::GetMenuItemID(popup, 2), 90);
            let mut text = [0xadu8; 8];
            assert_eq!(
                com_call_slot_raw(menu, 5, &[0x50, 0, 0, text.as_mut_ptr() as u64, 7]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(&text, b"rename\0\xad");
            assert_eq!(misc::DestroyMenu(popup), TRUE);

            // Focus loss and refresh must discard actual text changes.
            assert_eq!(invoke(0x50), S_OK);
            let editor = edit();
            assert_eq!(
                window::SetWindowTextW(editor, to_wide_z("aborted").as_ptr()),
                TRUE
            );
            input::SetFocus(parent);
            assert_eq!(window::IsWindow(editor), FALSE);
            assert_eq!(fs::read(&source).unwrap(), b"before");
            assert_eq!(invoke(b"rename\0".as_ptr() as usize), S_OK);
            let editor = edit();
            assert_eq!(
                window::SetWindowTextW(editor, to_wide_z("discarded").as_ptr()),
                TRUE
            );
            assert_eq!(refresh(view), S_OK);
            assert_eq!(window::IsWindow(editor), FALSE);
            assert_eq!(fs::read(&source).unwrap(), b"before");
            assert_eq!(invoke(0x50), E_UNEXPECTED);
            assert_eq!(com_call_release(menu), 0);
            // A committed occupied name reaches the folder but cannot
            // replace the preexisting target.
            assert_eq!(select_id(view, child, SVSI_EDIT), S_OK);
            let editor = edit();
            assert_eq!(
                window::SetWindowTextW(editor, to_wide_z(occupied_label).as_ptr()),
                TRUE
            );
            SendMessageW(editor, wm::KEYDOWN, 0x0d, 0);
            assert_eq!(fs::read(&occupied).unwrap(), b"existing");
            assert_eq!(fs::read(&source).unwrap(), b"before");
            assert_eq!(events.renamed.load(Ordering::Relaxed), 0);

            SendMessageW(hwnd, wm::KEYDOWN, 0x71, 0);
            let editor = edit();
            assert_eq!(
                window::SetWindowTextW(editor, to_wide_z(target_label).as_ptr()),
                TRUE
            );
            SendMessageW(editor, wm::KEYDOWN, 0x0d, 0);
            assert_eq!(window::IsWindow(editor), FALSE);
            assert!(!source.exists());
            assert_eq!(fs::read(&target).unwrap(), b"before");
            assert_eq!(events.renamed.load(Ordering::Relaxed), 1);
            {
                let m = ComObj::inner(view).lock();
                let i = m.focus.unwrap();
                assert!(m.selected.contains(&i));
                assert_eq!(
                    String::from_utf16(&m.listing.rows[i].cells[0]).unwrap(),
                    target_label
                );
            }
            SendMessageW(hwnd, wm::KEYDOWN, 0x71, 0);
            let pending = GetDlgItem(hwnd, LABEL_EDIT as i32);
            assert!(!pending.is_null());
            assert_eq!(destroy_window(view), S_OK);
            assert_eq!(window::IsWindow(pending), FALSE);
            assert_eq!(com_call_release(view.cast()), 0);
            assert_eq!(com_call_release(browser.cast()), 0);
            assert!(view_for_folder(&root).is_none());
            CoUninitialize();
            drop(mount);
            fs::remove_file(target).unwrap();
            fs::remove_file(occupied).unwrap();
            fs::remove_dir(dir).unwrap();
        })
        .join()
        .unwrap();
    }

    unsafe fn verify_background_menu(view: Interface, hwnd: HWND) -> ComPtr {
        use crate::user32::misc::{
            CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemID, GetMenuState,
            GetMenuStringW, GetSubMenu,
        };
        let iid = guid("000214e4-0000-0000-c000-000000000046");
        let mut raw: Interface = null_mut();
        assert_eq!(
            com_call_slot(
                view,
                15,
                0,
                &iid as *const _ as u64,
                &mut raw as *mut _ as u64
            ),
            S_OK
        );
        let menu = ComPtr::from_raw(raw).unwrap();
        let call = |slot, args: &[u64]| com_call_slot_raw(raw, slot, args).unwrap() as HRESULT;
        let state = ComObj::inner(view.cast::<View>());
        let compact = CreatePopupMenu();
        assert_eq!(call(3, &[compact as u64, 0, 1, 2, 1]), 0); // CMF_DEFAULTONLY
        assert_eq!(GetMenuItemCount(compact), 0);
        assert_eq!(call(3, &[compact as u64, 0, 1, 2, 0]), 2);
        let modes = GetSubMenu(compact, 0);
        assert_ne!(modes, 0);
        assert_eq!(GetMenuItemCount(compact), 1);
        assert_eq!(GetMenuItemID(modes, 0), 1);
        assert_eq!(GetMenuItemID(modes, 1), 2);
        assert_eq!(GetMenuState(modes, 1, 0) & 8, 8);
        assert_eq!(GetMenuState(modes, 2, 0) & 8, 0);
        assert_eq!(DestroyMenu(compact), TRUE);

        let root = CreatePopupMenu();
        assert_eq!(call(3, &[root as u64, 0, 100, 500, 0]), 0x101);
        let modes = GetSubMenu(root, 0);
        assert_eq!(GetMenuItemCount(root), 2);
        assert_eq!(GetMenuItemID(modes, 0), 100 + 0x2b);
        assert_eq!(GetMenuItemID(modes, 1), 100 + 0x2c);
        assert_eq!(GetMenuItemID(root, 1), 100 + 0x100);
        let mut text = [0u16; 32];
        assert_eq!(
            GetMenuStringW(modes, 100 + 0x2c, text.as_mut_ptr(), 32, 0),
            8
        );
        assert_eq!(String::from_utf16(&text[..8]).unwrap(), "&Details");
        let mut output = [0xcdu8; 26];
        let out = output.as_mut_ptr().add(1);
        assert_eq!(call(5, &[0x2c, 4, 0, out as u64, 12]), S_OK);
        assert_eq!(
            read_wide_units_z(out.cast(), 12),
            "ViewDetails".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!((output[0], output[25]), (0xcd, 0xcd));
        assert_eq!(call(5, &[0x2b, 0, 0, out as u64, 9]), S_OK);
        assert_eq!(&output[1..10], b"ViewList\0");
        assert_eq!(call(5, &[0x100, 0, 0, out as u64, 8]), S_OK);
        assert_eq!(&output[1..9], b"Refresh\0");
        assert_eq!(call(5, &[0x100, 6, 0, 0, 0]), S_OK);
        assert_eq!(call(5, &[0, 6, 0, 0, 0]), S_FALSE);
        assert_eq!(DestroyMenu(root), TRUE);
        let invoke = |verb: usize| {
            let args = [56usize, hwnd as usize, verb, 0, 0, 0, 0];
            call(4, &[args.as_ptr() as u64])
        };
        assert_eq!(invoke(b"paste\0".as_ptr() as usize), E_INVALIDARG);
        assert_eq!(invoke(0x2c), S_OK);
        assert_eq!(state.lock().mode, FVM_DETAILS);
        assert_eq!(state.lock().focus, Some(0));
        assert_eq!(invoke(b"ViewList\0".as_ptr() as usize), S_OK);
        assert_eq!(state.lock().mode, FVM_LIST);
        crate::user32::message::SendMessageW(hwnd, wm::COMMAND, REPORTVIEW as usize, 0);
        assert_eq!(state.lock().mode, FVM_DETAILS);
        assert_eq!(state.lock().selected.len(), 1);
        assert_eq!(invoke(0x100), S_OK);
        assert!(state.lock().selected.is_empty());
        menu
    }

    #[test]
    fn child_view_reaches_folder_callbacks_selection_and_data_then_detaches() {
        let _guard = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let parent = window::CreateWindowExW(
                0,
                to_wide_z("STATIC").as_ptr(),
                null(),
                0,
                0,
                0,
                400,
                260,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!parent.is_null());
            let _parent = HiddenParent(parent);
            let events = Arc::new(Events::default());
            let browser = new_browser(parent, events.clone());
            let computer = create_folder(CLSID_COMPUTER, Some(computer_list()));
            let mut view = null_mut();
            let mut through_folder: Interface = null_mut();
            assert_eq!(
                com_call_slot(
                    computer,
                    8,
                    0,
                    &IID_VIEW as *const _ as u64,
                    &mut through_folder as *mut _ as u64
                ),
                S_OK
            );
            assert_eq!(com_call_release(through_folder), 0);

            static CB: OnceLock<[usize; 4]> = OnceLock::new();
            let cb = register_vtable_once(&CB, || {
                [
                    0,
                    com_add_ref::<Arc<Events>> as *const () as usize,
                    com_release::<Arc<Events>> as *const () as usize,
                    created as *const () as usize,
                ]
            });
            let callback = ComObj::new(cb, events.clone());
            let desc = [32usize, computer as usize, 0, callback as usize];
            assert_eq!(
                SHCreateShellFolderView(desc.as_ptr().cast(), &mut view),
                S_OK
            );
            assert_eq!(ComObj::release(callback), 1);
            let fv_ref = interface(view, &IID_FOLDER_VIEW).unwrap();
            let fv = fv_ref.as_ptr();
            let rect = RECT::new(0, 0, 360, 240);
            let open = |mode: u32, hwnd: &mut HWND| {
                let settings = [mode, 0];
                com_call_slot_raw(
                    view,
                    9,
                    &[
                        0,
                        settings.as_ptr() as u64,
                        browser as u64,
                        &rect as *const _ as u64,
                        hwnd as *mut _ as u64,
                    ],
                )
                .unwrap() as HRESULT
            };
            let mut hwnd = parent;
            assert_eq!(open(FVM_ICON, &mut hwnd), E_NOTIMPL);
            assert!(hwnd.is_null());
            assert_eq!(open(FVM_LIST, &mut hwnd), S_OK);
            assert_eq!(window::IsWindow(hwnd), TRUE);
            assert_eq!(events.created.load(Ordering::Relaxed), hwnd as usize);
            assert_eq!(ComObj::ref_count(browser), 2);
            assert!(view_for_folder(&[1, 0, 0, 0]).is_none());
            assert!(view_for_folder(&[0, 0]).is_none());
            assert_eq!(view_for_folder(&computer_list()).unwrap().as_ptr(), view);
            assert!(
                std::thread::spawn(|| view_for_folder(&computer_list()).is_none())
                    .join()
                    .unwrap()
            );
            let host = ComObj::inner(browser);
            let mut raw_key = [0xbbu8; 50];
            let msg = raw_key.as_mut_ptr().add(1).cast::<MSG>();
            msg.write_unaligned(MSG {
                hwnd: hwnd as usize,
                message: wm::KEYDOWN,
                wparam: 0x08,
                ..MSG::default()
            });
            assert_eq!(com_call_slot(view, 5, msg as u64, 0, 0), S_OK);
            assert_eq!(host.parent_requests.load(Ordering::Relaxed), 1);
            assert_eq!((raw_key[0], raw_key[49]), (0xbb, 0xbb));
            assert_eq!(com_call_slot(view, 4, 1, 0, 0), E_NOTIMPL);
            host.supports_help.store(true, Ordering::Relaxed);
            assert_eq!(com_call_slot(view, 4, 1, 0, 0), S_OK);
            assert!(host.help.load(Ordering::Relaxed));
            assert!(key_down(view.cast(), 0x1b));
            assert!(!host.help.load(Ordering::Relaxed));
            let pages = AtomicUsize::new(0);
            assert_eq!(
                com_call_slot(
                    view,
                    12,
                    0,
                    page as *const () as u64,
                    &pages as *const _ as u64
                ),
                S_OK
            );
            assert_eq!(pages.load(Ordering::Relaxed), 1);
            let mut duplicate = hwnd;
            assert_eq!(open(FVM_LIST, &mut duplicate), E_UNEXPECTED);
            assert!(duplicate.is_null());
            let mut count = -1i32;
            assert_eq!(
                com_call_slot(fv, 7, SVGIO_ALLVIEW as u64, &mut count as *mut _ as u64, 0),
                S_OK
            );
            assert!(count > 0);
            assert_eq!(events.included.load(Ordering::Relaxed), count as usize);
            let mut drive: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(fv, 6, 0, &mut drive as *mut _ as u64, 0),
                S_OK
            );
            for bad_flags in [3, 0x80, 0x100] {
                assert_eq!(com_call_slot(fv, 15, 0, bad_flags, 0), E_NOTIMPL);
            }
            assert_eq!(com_call_slot(fv, 15, 0, 0x800, 0), E_INVALIDARG);
            assert_eq!(events.selection.load(Ordering::Relaxed), 0);
            let flags = SVSI_SELECT | SVSI_FOCUSED | SVSI_SELECTIONMARK;
            assert_eq!(com_call_slot(view, 14, drive as u64, flags as u64, 0), S_OK);
            assert_eq!(events.selection.load(Ordering::Relaxed), 1);
            assert_eq!(
                com_call_slot(
                    view,
                    19,
                    drive as u64,
                    (flags | SVSI_DESELECTOTHERS) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(events.selection.load(Ordering::Relaxed), 1);
            assert_eq!(com_call_slot(view, 18, 0, 0, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(view, 18, computer_list().as_ptr() as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(events.renamed.load(Ordering::Relaxed), 0);
            assert_eq!(com_call_slot(view, 18, drive as u64, 0, 0), S_OK);
            assert_eq!(events.renamed.load(Ordering::Relaxed), 1);
            for slot in [9, 10] {
                let mut index = -1i32;
                assert_eq!(
                    com_call_slot(fv, slot, &mut index as *mut _ as u64, 0, 0),
                    S_OK
                );
                assert_eq!(index, 0);
            }
            assert_eq!(
                com_call_slot(
                    fv,
                    7,
                    SVGIO_SELECTION as u64,
                    &mut count as *mut _ as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(count, 1);
            let mut data: Interface = null_mut();
            assert_eq!(
                com_call_slot(
                    view,
                    15,
                    SVGIO_SELECTION as u64,
                    &IID_DATA_OBJECT as *const _ as u64,
                    &mut data as *mut _ as u64
                ),
                S_OK
            );
            let mut absolute = null_mut();
            assert_eq!(SHGetIDListFromObject(data, &mut absolute), S_OK);
            let expected = ILCombine(computer_list().as_ptr(), drive);
            assert_eq!(ILIsEqual(absolute, expected), TRUE);
            ILFree(absolute);
            ILFree(expected);
            com_call_release(data);
            ILFree(drive);

            let mut array: Interface = null_mut();
            assert_eq!(
                com_call_slot(
                    fv,
                    8,
                    SVGIO_SELECTION as u64,
                    &IID_ARRAY as *const _ as u64,
                    &mut array as *mut _ as u64
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(array, 7, &mut count as *mut _ as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 1);
            com_call_release(array);
            let background = verify_background_menu(view, hwnd);
            assert_eq!(com_call_slot(view, 8, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(
                    fv,
                    7,
                    SVGIO_SELECTION as u64,
                    &mut count as *mut _ as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(count, 0);
            assert_eq!(com_call_slot(fv, 4, FVM_DETAILS as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(view, 13, 0, 0, 0), E_NOTIMPL);
            host.writable.store(true, Ordering::Relaxed);
            assert_eq!(com_call_slot(view, 13, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(view, 10, 0, 0, 0), S_OK);
            assert_eq!(window::IsWindow(hwnd), FALSE);
            assert_eq!(ComObj::ref_count(browser), 1);
            assert_eq!(open(FVM_AUTO, &mut hwnd), S_OK);
            let old_command = [56usize, hwnd as usize, 0x2b, 0, 0, 0, 0];
            assert_eq!(
                com_call_slot(background.as_ptr(), 4, old_command.as_ptr() as u64, 0, 0),
                E_UNEXPECTED
            );
            drop(background);
            let mut mode = 0u32;
            assert_eq!(com_call_slot(fv, 3, &mut mode as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(mode, FVM_DETAILS);
            assert_eq!(com_call_slot(view, 10, 0, 0, 0), S_OK);
            assert_eq!(ComObj::ref_count(browser), 1);

            let mut params = [0x9du8; 58];
            let p = params.as_mut_ptr().add(1).cast::<usize>();
            let settings = [FVM_LIST, FWF_NOCOLUMNHEADER];
            p.write_unaligned(55);
            assert_eq!(com_call_slot(view, 17, p as u64, 0, 0), E_INVALIDARG);
            p.write_unaligned(56);
            p.add(1).write_unaligned(0);
            p.add(2).write_unaligned(settings.as_ptr() as usize);
            p.add(3).write_unaligned(browser as usize);
            p.add(4).write_unaligned(&rect as *const _ as usize);
            p.add(5)
                .write_unaligned(&VIDS[FVM_DETAILS as usize - 1] as *const _ as usize);
            assert_eq!(com_call_slot(view, 17, p as u64, 0, 0), S_OK);
            assert_eq!((params[0], params[57]), (0x9d, 0x9d));
            let h2 = p.add(6).read_unaligned() as HWND;
            assert_eq!(window::IsWindow(h2), TRUE);
            let mut actual = [0u32; 2];
            assert_eq!(
                com_call_slot(view, 11, actual.as_mut_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(actual, [FVM_DETAILS, FWF_NOCOLUMNHEADER]);
            assert_eq!(com_call_slot(view, 13, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(view, 10, 0, 0, 0), S_OK);
            assert_eq!(window::IsWindow(h2), FALSE);

            let mut h3 = parent;
            assert_eq!(
                create_window3(
                    view.cast(),
                    browser.cast(),
                    null_mut(),
                    8,
                    0,
                    0,
                    FVM_LIST,
                    null(),
                    &rect,
                    &mut h3
                ),
                E_INVALIDARG
            );
            assert!(h3.is_null());
            assert_eq!(
                create_window3(
                    view.cast(),
                    browser.cast(),
                    null_mut(),
                    0,
                    0,
                    0,
                    FVM_LIST,
                    &IID_VIEW,
                    &rect,
                    &mut h3
                ),
                E_NOTIMPL
            );
            assert!(h3.is_null());
            for (policy, expected) in [
                (0, [FVM_DETAILS, FWF_NOCOLUMNHEADER | FWF_SINGLESEL]),
                (FORCE_MODE | FORCE_FLAGS, [FVM_LIST, FWF_SINGLESEL]),
            ] {
                assert_eq!(
                    create_window3(
                        view.cast(),
                        browser.cast(),
                        null_mut(),
                        policy,
                        FWF_SINGLESEL,
                        FWF_SINGLESEL | FWF_NOVISIBLE,
                        FVM_LIST,
                        null(),
                        &rect,
                        &mut h3
                    ),
                    S_OK
                );
                assert_eq!(window::IsWindow(h3), TRUE);
                assert_eq!(
                    com_call_slot(view, 11, actual.as_mut_ptr() as u64, 0, 0),
                    S_OK
                );
                assert_eq!(actual, expected);
                assert_eq!(com_call_slot(view, 10, 0, 0, 0), S_OK);
            }
            assert_eq!(ComObj::ref_count(browser), 1);
            // Check marks are separate from selection in explicit check mode.
            assert_eq!(
                create_window3(
                    view.cast(),
                    browser.cast(),
                    null_mut(),
                    FORCE_MODE | FORCE_FLAGS,
                    u32::MAX,
                    FWF_CHECKSELECT | FWF_TRICHECKSELECT,
                    FVM_LIST,
                    null(),
                    &rect,
                    &mut h3
                ),
                S_OK
            );
            let model = ComObj::inner(view.cast::<View>());
            assert_eq!(model.lock().checkbox(0), Some(0));
            click(view.cast(), 10, 8, 0);
            assert_eq!(model.lock().checkbox(0), Some(SVSI_CHECK));
            assert!(key_down(view.cast(), 0x20));
            assert_eq!(model.lock().checkbox(0), Some(SVSI_CHECK2));
            assert!(key_down(view.cast(), 0x20));
            assert_eq!(model.lock().checkbox(0), Some(0));
            assert_eq!(com_call_slot(fv, 15, 0, SVSI_CHECK2 as u64, 0), S_OK);
            assert_eq!(
                com_call_slot(fv, 15, 0, (SVSI_CHECK | SVSI_CHECK2) as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(model.lock().checkbox(0), Some(SVSI_CHECK2));
            assert!(model.lock().selected.is_empty());
            assert_eq!(events.checked.load(Ordering::Relaxed), 4);
            assert_eq!(com_call_slot(view, 10, 0, 0, 0), S_OK);

            // Auto-check boxes track selection. A NULL child and
            // SVSI_DESELECTOTHERS must clear the full selection.
            assert_eq!(
                create_window3(
                    view.cast(),
                    browser.cast(),
                    null_mut(),
                    FORCE_MODE | FORCE_FLAGS,
                    u32::MAX,
                    FWF_AUTOCHECKSELECT,
                    FVM_LIST,
                    null(),
                    &rect,
                    &mut h3
                ),
                S_OK
            );
            assert_eq!(com_call_slot(fv, 15, 0, SVSI_CHECK2 as u64, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(fv, 15, 0, SVSI_CHECK as u64, 0), S_OK);
            assert_eq!(model.lock().checkbox(0), Some(SVSI_CHECK));
            assert!(model.lock().selected.contains(&0));
            assert_eq!(
                com_call_slot(view, 14, 0, SVSI_DESELECTOTHERS as u64, 0),
                S_OK
            );
            assert_eq!(model.lock().checkbox(0), Some(0));
            assert!(model.lock().selected.is_empty());
            assert_eq!(events.checked.load(Ordering::Relaxed), 6);
            assert_eq!(com_call_slot(view, 10, 0, 0, 0), S_OK);
            assert_eq!(ComObj::ref_count(browser), 1);
            drop(fv_ref);
            assert_eq!(com_call_release(view), 0);
            assert_eq!(ComObj::release(browser), 0);
            assert_eq!(com_call_release(computer), 0);
            assert_eq!(Arc::strong_count(&events), 1);
        })
        .join()
        .unwrap();
    }
}
