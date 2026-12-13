//! Ordinal-only file menus. Adapted from Wine 12.0-rc2
//! dlls/shell32/shlmenu.c, Copyright 1999, 2000 Juergen Schmied and
//! Copyright 2011 Jay Yang. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! USER32 owns the actual menu tree. Keep the backing FMINFO and FMITEM
//! allocations alive here, and resolve opaque itemData by identity instead
//! of following untrusted pointers supplied to WM_DRAWITEM/WM_MEASUREITEM.
//! Only the callback-free USER32 object operations run under the lock.

use super::{accessible, checked_units, read_pidl_bytes, MAX_SELECTION_BYTES, MAX_SELECTION_ITEMS};
use crate::com::{com_call_slot, com_call_slot_raw, guid, ComPtr, Guid};
use crate::misc::{comctl32_v6, gdi32 as gdi, shlwapi};
use crate::types::*;
use crate::user32::{misc as user, window, RECT};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

const FM_SEPARATOR: usize = 1;
const FMF_NO_EMPTY_ITEM: u32 = 1;
const FMF_LARGE_ICONS: u32 = 8;
const MIM_MENUDATA: u32 = 8;
const MIIM_STATE: u32 = 1;
const MIIM_ID: u32 = 2;
const MIIM_SUBMENU: u32 = 4;
const MIIM_DATA: u32 = 32;
const MIIM_FTYPE: u32 = 0x100;
const MFT_OWNERDRAW: u32 = 0x100;
const MFT_SEPARATOR: u32 = 0x800;
const MFS_DEFAULT: u32 = 0x1000;
const MFS_DISABLED: u32 = 3;
const MFS_HILITE: u32 = 0x80;
const MF_BYPOSITION: u32 = 0x400;
const SHCONTF_FOLDERS: u32 = 0x20;
const SHCONTF_NONFOLDERS: u32 = 0x40;
const IID_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");

#[repr(C)]
#[derive(Default)]
struct MenuInfo {
    size: u32,
    mask: u32,
    unused: [u64; 3],
    data: usize,
}

#[repr(C)]
#[derive(Default)]
struct MenuItemInfo {
    size: u32,
    mask: u32,
    kind: u32,
    state: u32,
    id: u32,
    pad: u32,
    submenu: usize,
    checkmarks: [usize; 2],
    data: usize,
    text: usize,
    length: u32,
    pad2: u32,
    bitmap: usize,
}

const _: () = assert!(std::mem::size_of::<MenuInfo>() == 40);
const _: () = assert!(std::mem::size_of::<MenuItemInfo>() == 80);

unsafe fn item_info(menu: usize, id: u32, by_position: bool) -> Option<MenuItemInfo> {
    let mut info = MenuItemInfo {
        size: 80,
        mask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_DATA,
        ..Default::default()
    };
    (user::GetMenuItemInfoW(
        menu,
        id,
        by_position as BOOL,
        std::ptr::addr_of_mut!(info).cast(),
    ) != FALSE)
        .then_some(info)
}

// Private Win64 layout returned through MENUINFO.dwMenuData. Never recover
// Rust pointers, callback targets or allocation lengths from this mirror.
#[repr(C)]
#[derive(Default)]
struct MenuData {
    initialized: BOOL,
    fixed: BOOL,
    color: u32,
    width: i32,
    bitmap: usize,
    pidl: usize,
    id: u32,
    flags: u32,
    filter: u32,
    pad: u32,
    callback: usize,
}
const _: () = assert!(std::mem::size_of::<MenuData>() == 56);

#[derive(Clone, Copy, Default)]
struct Style {
    color: u32,
    border: i32,
    bitmap: usize,
    large: bool,
}

impl Style {
    fn icon_size(self) -> i32 {
        if self.large {
            32
        } else {
            16
        }
    }
}

#[derive(Clone)]
struct Source {
    folder: Arc<[u8]>,
    id: u32,
    flags: u32,
    filter: u32,
    callback: usize,
}

struct Selection {
    folder: Arc<[u8]>,
    child: Arc<[u8]>,
}

// In Wine's FMITEM the length and image index precede the HMENU, with
// UTF-16 text directly following the 16-byte header.
struct Item {
    record: Box<[u16]>,
    position_hint: u32,
    menu: usize,
    icon: i32,
    height: i32,
    batch: Option<Arc<()>>,
    selection: Option<Selection>,
}

impl Item {
    fn text(&self) -> &[u16] {
        &self.record[8..self.record.len() - 1]
    }

    fn data(&self) -> usize {
        self.record.as_ptr() as usize
    }

    // The caller can reorder or remove rows through ordinary USER32
    // operations. A copied dwItemData in another popup is not ownership.
    unsafe fn attached(&self, owner_draw: bool) -> bool {
        let count = user::GetMenuItemCount(self.menu).max(0) as u32;
        let matches = |pos| {
            item_info(self.menu, pos, true).is_some_and(|info| {
                info.data == self.data() && (!owner_draw || info.kind & MFT_OWNERDRAW != 0)
            })
        };
        (self.position_hint < count && matches(self.position_hint))
            || (0..count).any(|pos| pos != self.position_hint && matches(pos))
    }
}

#[derive(Default)]
struct FileMenu {
    info: Box<MenuData>,
    style: Style,
    source: Option<Source>,
    initialized: bool,
    loading: Option<Arc<()>>,
    items: HashMap<usize, Arc<Item>>,
}

impl FileMenu {
    fn set_source(&mut self, source: Source) {
        self.info.pidl = source.folder.as_ptr() as usize;
        self.info.id = source.id;
        self.info.flags = source.flags;
        self.info.filter = source.filter;
        self.info.callback = source.callback;
        self.source = Some(source);
    }

    fn mark_loaded(&mut self, initialized: bool) {
        self.initialized = initialized;
        self.info.initialized = initialized as BOOL;
        self.loading = None;
    }

    fn descriptor(&self) -> MenuInfo {
        MenuInfo {
            size: 40,
            mask: MIM_MENUDATA,
            data: std::ptr::addr_of!(*self.info) as usize,
            ..Default::default()
        }
    }

    unsafe fn live(&self, menu: usize) -> bool {
        let mut info = self.descriptor();
        let expected = info.data;
        info.data = 0;
        user::GetMenuInfo(menu, std::ptr::addr_of_mut!(info).cast()) != FALSE
            && info.data == expected
    }
}

type Menus = HashMap<usize, FileMenu>;

fn menus() -> MutexGuard<'static, Menus> {
    static MENUS: OnceLock<Mutex<Menus>> = OnceLock::new();
    MENUS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

unsafe fn live(menus: &mut Menus, menu: usize) -> Option<&mut FileMenu> {
    menus.get_mut(&menu).filter(|state| state.live(menu))
}

// USER32 recursively destroys child popups, including ones added via
// ordinary menu calls. Reap their storage only after that call succeeds.
// IsMenu sets last error on the handles we expect to have disappeared.
unsafe fn reap(menus: &mut Menus) {
    let saved = crate::teb::last_error();
    menus.retain(|&h, _| user::IsMenu(h) != FALSE);
    crate::teb::set_last_error(saved);
}

unsafe fn create(menus: &mut Menus, style: Style, source: Option<Source>) -> usize {
    let mut state = FileMenu {
        style,
        ..Default::default()
    };
    state.info.color = style.color;
    state.info.width = style.border;
    state.info.bitmap = style.bitmap;
    if let Some(source) = source {
        state.set_source(source);
    }
    if menus.try_reserve(1).is_err() {
        return 0;
    }
    let h = user::CreatePopupMenu();
    if h == 0 {
        return 0;
    }
    if user::SetMenuInfo(h, (&state.descriptor() as *const MenuInfo).cast()) == FALSE {
        user::DestroyMenu(h);
        return 0;
    }
    menus.insert(h, state);
    h
}

pub(super) unsafe extern "win64" fn FileMenu_Create(
    color: u32,
    border: i32,
    bitmap: usize,
    _selection_height: i32,
    flags: u32,
) -> usize {
    let mut states = menus();
    reap(&mut states);
    create(
        &mut states,
        Style {
            color,
            border,
            bitmap,
            large: flags & FMF_LARGE_ICONS != 0,
        },
        None,
    )
}

pub(super) unsafe extern "win64" fn FileMenu_Destroy(menu: usize) {
    let mut states = menus();
    if states.contains_key(&menu) {
        user::DestroyMenu(menu);
        reap(&mut states);
    }
}

struct Row<'a> {
    text: Option<&'a [u16]>,
    id: u32,
    icon: i32,
    submenu: usize,
    height: i32,
    batch: Option<Arc<()>>,
    selection: Option<Selection>,
}

impl Row<'_> {
    fn separator(id: u32) -> Self {
        Self {
            text: None,
            id,
            icon: -1,
            submenu: 0,
            height: 0,
            batch: None,
            selection: None,
        }
    }
}

unsafe fn append(state: &mut FileMenu, menu: usize, row: Row<'_>) -> bool {
    let mut info = MenuItemInfo {
        size: 80,
        mask: MIIM_ID | MIIM_FTYPE,
        kind: MFT_SEPARATOR,
        id: row.id,
        ..Default::default()
    };
    let mut item = None;
    // Also tag a separator generated by AppendFilesForPidl. Invalidate
    // removes it with the files while retaining caller-owned separators.
    let generated = row.batch.is_some();
    if row.text.is_some() || generated {
        let text = row.text.unwrap_or_default();
        if state.items.try_reserve(1).is_err() {
            return false;
        }
        let mut record = Vec::new();
        if record.try_reserve_exact(text.len() + 9).is_err() {
            return false;
        }
        record.resize(8, 0u16);
        let ptr = record.as_mut_ptr();
        ptr.cast::<i32>().write_unaligned(text.len() as i32);
        ptr.add(2).cast::<i32>().write_unaligned(row.icon);
        ptr.add(4).cast::<usize>().write_unaligned(menu);
        record.extend_from_slice(text);
        record.push(0);
        let entry = Arc::new(Item {
            record: record.into_boxed_slice(),
            menu,
            icon: row.icon,
            height: row.height,
            position_hint: user::GetMenuItemCount(menu) as u32,
            batch: row.batch,
            selection: row.selection,
        });
        info.mask |= MIIM_DATA;
        info.data = entry.data();
        if row.text.is_some() {
            info.kind = MFT_OWNERDRAW;
            if row.submenu != 0 {
                info.mask |= MIIM_SUBMENU;
                info.submenu = row.submenu;
            } else {
                info.mask |= MIIM_STATE;
                info.state = if generated && entry.selection.is_none() {
                    MFS_DISABLED
                } else {
                    MFS_DEFAULT
                };
            }
        }
        item = Some(entry);
    }
    if user::InsertMenuItemW(menu, u32::MAX, TRUE, std::ptr::addr_of!(info).cast()) == FALSE {
        return false;
    }
    if let Some(item) = item {
        state.items.insert(info.data, item);
    }
    if !generated {
        state.info.fixed = TRUE;
    }
    true
}

// The ordinal selects the Unicode branch on NT. FM_SEPARATOR is a tag,
// not an address. Copy the caption before publishing any USER32 state.
pub(super) unsafe extern "win64" fn FileMenu_AppendItemAW(
    menu: usize,
    text: LPCWSTR,
    id: u32,
    icon: i32,
    submenu: usize,
    height: i32,
) -> BOOL {
    let caption;
    let row = if text as usize == FM_SEPARATOR {
        if submenu != 0 {
            return FALSE;
        }
        Row::separator(id)
    } else {
        let Ok(units) = checked_units(text, crate::strings::DEFAULT_MAX_STR_LEN) else {
            return FALSE;
        };
        if units.len() == crate::strings::DEFAULT_MAX_STR_LEN {
            return FALSE;
        }
        caption = units;
        Row {
            text: Some(&caption),
            id,
            icon,
            submenu,
            height,
            batch: None,
            selection: None,
        }
    };
    let mut states = menus();
    live(&mut states, menu).is_some_and(|state| append(state, menu, row)) as BOOL
}

#[derive(Clone, Copy)]
enum Remove<'a> {
    All,
    Generated,
    Batch(&'a Arc<()>),
}

impl Remove<'_> {
    fn includes(self, item: Option<&Arc<Item>>) -> bool {
        let token = item.and_then(|item| item.batch.as_ref());
        match self {
            Self::All => true,
            Self::Generated => token.is_some(),
            Self::Batch(batch) => token.is_some_and(|t| Arc::ptr_eq(t, batch)),
        }
    }
}

unsafe fn remove_rows(state: &mut FileMenu, menu: usize, remove: Remove<'_>) -> bool {
    let count = user::GetMenuItemCount(menu);
    if count < 0 {
        return false;
    }
    // User callbacks may have inserted ordinary menu entries alongside ours.
    // Invalidate retains those and all fixed rows. DeleteAll removes both.
    for pos in (0..count as u32).rev() {
        let Some(info) = item_info(menu, pos, true) else {
            return false;
        };
        if !remove.includes(state.items.get(&info.data)) {
            continue;
        }
        if user::DeleteMenu(menu, pos, MF_BYPOSITION) == FALSE {
            return false;
        }
    }
    // Drop records only once all matching rows have been removed, even
    // if a caller duplicated a data pointer or deleted a row externally.
    state.items.retain(|_, item| !remove.includes(Some(item)));
    if matches!(remove, Remove::All) {
        state.info.fixed = FALSE;
    }
    true
}

unsafe fn clear(states: &mut Menus, menu: usize, remove: Remove<'_>) -> bool {
    let Some(state) = live(states, menu) else {
        return false;
    };
    let ok = remove_rows(state, menu, remove);
    if ok {
        state.mark_loaded(false);
    }
    reap(states);
    ok
}

pub(super) unsafe extern "win64" fn FileMenu_DeleteAllItems(menu: usize) -> BOOL {
    clear(&mut menus(), menu, Remove::All) as BOOL
}

pub(super) unsafe extern "win64" fn FileMenu_Invalidate(menu: usize) {
    clear(&mut menus(), menu, Remove::Generated);
}

unsafe fn delete(states: &mut Menus, menu: usize, id: u32, by_position: bool) -> BOOL {
    if live(states, menu).is_none() {
        return FALSE;
    }
    let Some(info) = item_info(menu, id, by_position) else {
        return FALSE;
    };
    let flags = if by_position { MF_BYPOSITION } else { 0 };
    if user::DeleteMenu(menu, id, flags) == FALSE {
        return FALSE;
    }
    // By-command searches can descend into child menus.
    if info.data != 0 {
        for state in states.values_mut() {
            if let Some(item) = state.items.get(&info.data) {
                if !item.attached(false) {
                    state.items.remove(&info.data);
                }
                break;
            }
        }
    }
    if info.submenu != 0 {
        reap(states);
    }
    TRUE
}

pub(super) unsafe extern "win64" fn FileMenu_DeleteItemByCmd(menu: usize, id: u32) -> BOOL {
    delete(&mut menus(), menu, id, false)
}

pub(super) unsafe extern "win64" fn FileMenu_DeleteItemByIndex(menu: usize, pos: u32) -> BOOL {
    delete(&mut menus(), menu, pos, true)
}

unsafe fn delete_first(menu: usize, predicate: impl Fn(&MenuItemInfo) -> bool) -> BOOL {
    let mut states = menus();
    if live(&mut states, menu).is_none() {
        return FALSE;
    }
    for pos in 0..user::GetMenuItemCount(menu) {
        if item_info(menu, pos as u32, true).is_some_and(|info| predicate(&info)) {
            return delete(&mut states, menu, pos as u32, true);
        }
    }
    FALSE
}

// Unlike MF_BYCOMMAND, match the first direct row, even when that ID
// is reused inside a submenu or by multiple files from the same folder.
pub(super) unsafe extern "win64" fn FileMenu_DeleteItemByFirstID(menu: usize, id: u32) -> BOOL {
    delete_first(menu, |info| info.id == id && info.kind & MFT_SEPARATOR == 0)
}

pub(super) unsafe extern "win64" fn FileMenu_DeleteSeparator(menu: usize) -> BOOL {
    delete_first(menu, |info| info.kind & MFT_SEPARATOR != 0)
}

pub(super) unsafe extern "win64" fn FileMenu_EnableItemByCmd(
    menu: usize,
    id: u32,
    enable: BOOL,
) -> BOOL {
    let mut states = menus();
    if live(&mut states, menu).is_none() {
        return FALSE;
    }
    let flags = if enable != FALSE { 0 } else { MFS_DISABLED };
    // EnableMenuItem returns the *old* state. Zero is a valid previous state.
    (user::EnableMenuItem(menu, id, flags) != -1) as BOOL
}

pub(super) unsafe extern "win64" fn FileMenu_FindSubMenuByPidl(
    menu: usize,
    pidl: *const u8,
) -> usize {
    let Some(target) = read_pidl_bytes(pidl) else {
        return 0;
    };
    let mut pending = vec![menu];
    let mut seen = HashSet::new();
    while let Some(h) = pending.pop() {
        if !seen.insert(h) {
            continue;
        }
        let folder = {
            let mut states = menus();
            match live(&mut states, h) {
                Some(state) => state
                    .source
                    .as_ref()
                    .map(|source| Arc::clone(&source.folder)),
                None if h == menu => return 0,
                // Fixed entries can contain ordinary popup menus between
                // the FileMenu root and a folder-backed descendant.
                None => None,
            }
        };
        if h != menu
            && folder.is_some_and(|p| super::ILIsEqual(p.as_ptr(), target.as_ptr()) != FALSE)
        {
            return h;
        }
        for pos in (0..user::GetMenuItemCount(h)).rev() {
            let child = user::GetSubMenu(h, pos);
            if child != 0 {
                pending.push(child);
            }
        }
    }
    0
}

// An abort affects active enumerations, including one blocked in a callback.
// Starting another menu must not accidentally clear an earlier abort.
static ABORT_GENERATION: AtomicUsize = AtomicUsize::new(0);

pub(super) unsafe extern "win64" fn FileMenu_AbortInitMenu() {
    ABORT_GENERATION.fetch_add(1, Ordering::Release);
}

fn callable(address: usize) -> bool {
    use crate::kernel32::memory::{inaccessible, query, MEM_COMMIT};
    address > u16::MAX as usize
        && !crate::is_unregistered_host_text(address)
        && inaccessible(address, 1, false).is_none()
        && (crate::try_loader().is_some_and(|loader| loader.is_guest_pe_code(address))
            || query(address).is_some_and(|m| m.state == MEM_COMMIT && m.protect & 0xf0 != 0))
}

// Use the same IShellFolder as the rest of shell32, including namespace
// roots, VFS conversions and SHCONTF filtering. No native directory walk.
unsafe fn enumerate(source: &Source) -> Option<(ComPtr, ComPtr)> {
    let mut desktop = null_mut();
    if super::SHGetDesktopFolder(&mut desktop) < 0 {
        return None;
    }
    let desktop = ComPtr::from_raw(desktop)?;
    let folder = if source.folder.as_ref() == [0, 0] {
        desktop
    } else {
        let mut raw: LPVOID = null_mut();
        let iid = IID_FOLDER.to_bytes();
        let hr = com_call_slot_raw(
            desktop.as_ptr(),
            5, // IShellFolder::BindToObject
            &[
                source.folder.as_ptr() as u64,
                0,
                iid.as_ptr() as u64,
                std::ptr::addr_of_mut!(raw) as u64,
            ],
        )? as HRESULT;
        if hr < 0 {
            return None;
        }
        ComPtr::from_raw(raw)?
    };
    let mut raw: LPVOID = null_mut();
    if com_call_slot(
        folder.as_ptr(),
        4, // IShellFolder::EnumObjects
        0,
        source.filter as u64,
        std::ptr::addr_of_mut!(raw) as u64,
    ) < 0
    {
        return None;
    }
    Some((folder, ComPtr::from_raw(raw)?))
}

unsafe fn describe(folder: &ComPtr, child: *const u8) -> Option<(Vec<u16>, bool, i32)> {
    let mut attrs = super::SFGAO_FOLDER;
    if com_call_slot(
        folder.as_ptr(),
        9, // IShellFolder::GetAttributesOf
        1,
        std::ptr::addr_of!(child) as u64,
        std::ptr::addr_of_mut!(attrs) as u64,
    ) < 0
    {
        return None;
    }
    let is_folder = attrs & super::SFGAO_FOLDER != 0;
    let mut name = [0u64; 34]; // Win64 STRRET
    let mut label = [0u16; super::MAX_PATH_CHARS];
    if com_call_slot(
        folder.as_ptr(),
        11, // IShellFolder::GetDisplayNameOf
        child as u64,
        0x8001, // SHGDN_INFOLDER | SHGDN_FORPARSING
        name.as_mut_ptr() as u64,
    ) < 0
        || shlwapi::StrRetToBufW(
            name.as_mut_ptr().cast(),
            child,
            label.as_mut_ptr(),
            label.len() as u32,
        ) < 0
    {
        return None;
    }
    if !is_folder {
        super::PathRemoveExtensionW(label.as_mut_ptr());
    }
    let len = label.iter().position(|&c| c == 0)?;
    let icon = super::SHMapPIDLToSystemImageListIndex(folder.as_ptr(), child, null_mut());
    Some((label[..len].to_vec(), is_folder, icon))
}

enum Load {
    Insert(Source),
    Replace(Source),
    Append(Option<Arc<[u8]>>, bool),
    Popup,
}

struct Loading {
    menu: usize,
    token: Arc<()>,
    generation: usize,
}

impl Loading {
    // The callback may have cleared, replaced, invalidated or destroyed this
    // menu. Never let an older enumeration publish into a subsequent one.
    unsafe fn current<'a>(&self, states: &'a mut Menus) -> Option<&'a mut FileMenu> {
        live(states, self.menu).filter(|m| {
            m.loading
                .as_ref()
                .is_some_and(|t| Arc::ptr_eq(t, &self.token))
        })
    }

    unsafe fn rows(&self, source: &Source, load: &Load) -> Option<i32> {
        if source.callback != 0 && !callable(source.callback) {
            return None;
        }
        let (folder, objects) = enumerate(source)?;
        {
            let mut states = menus();
            self.current(&mut states)?;
            if matches!(load, Load::Replace(_)) {
                // Bind before removing the old rows. A bad PIDL must leave
                // a usable menu and its previous source intact.
                if !clear(&mut states, self.menu, Remove::All) {
                    return None;
                }
                live(&mut states, self.menu)?.loading = Some(self.token.clone());
            }
            let state = self.current(&mut states)?;
            if matches!(load, Load::Insert(_) | Load::Replace(_)) {
                state.set_source(source.clone());
            }
        }

        let mut count = 0;
        let mut budget = MAX_SELECTION_BYTES;
        while ABORT_GENERATION.load(Ordering::Acquire) == self.generation {
            self.current(&mut menus())?;
            let mut raw: *mut u8 = null_mut();
            let mut fetched = 0u32;
            let hr = com_call_slot(
                objects.as_ptr(),
                3, // IEnumIDList::Next
                1,
                std::ptr::addr_of_mut!(raw) as u64,
                std::ptr::addr_of_mut!(fetched) as u64,
            );
            if hr == S_FALSE && fetched == 0 && raw.is_null() {
                break;
            }
            let bytes = read_pidl_bytes(raw);
            super::ILFree(raw);
            let child: Arc<[u8]> = bytes?.into();
            if hr != S_OK
                || fetched != 1
                || child.len() <= 2
                || count as usize >= MAX_SELECTION_ITEMS
            {
                return None;
            }
            let (text, is_folder, icon) = describe(&folder, child.as_ptr())?;
            budget = budget.checked_sub(child.len() + 2 * text.len())?;
            let popup = if is_folder {
                let parent = &source.folder[..source.folder.len() - 2];
                budget = budget.checked_sub(parent.len())?;
                let mut absolute = Vec::new();
                absolute
                    .try_reserve_exact(parent.len() + child.len())
                    .ok()?;
                absolute.extend_from_slice(parent);
                absolute.extend_from_slice(&child);
                Some(Source {
                    folder: absolute.into(),
                    id: 0,
                    flags: 0,
                    filter: SHCONTF_FOLDERS | SHCONTF_NONFOLDERS,
                    callback: 0,
                })
            } else {
                None
            };
            if ABORT_GENERATION.load(Ordering::Acquire) != self.generation {
                break;
            }
            {
                let mut states = menus();
                self.current(&mut states)?;
                let submenu = if let Some(popup) = popup {
                    let h = create(&mut states, Style::default(), Some(popup));
                    if h == 0 {
                        return None;
                    }
                    h
                } else {
                    0
                };
                let row = Row {
                    text: Some(&text),
                    id: source.id,
                    icon,
                    submenu,
                    height: 0,
                    batch: Some(self.token.clone()),
                    selection: Some(Selection {
                        folder: source.folder.clone(),
                        child: child.clone(),
                    }),
                };
                if !self
                    .current(&mut states)
                    .is_some_and(|m| append(m, self.menu, row))
                {
                    if submenu != 0 {
                        user::DestroyMenu(submenu);
                        states.remove(&submenu);
                    }
                    return None;
                }
            }
            count += 1;
            if source.callback != 0 {
                // Both PIDLs are borrowed and pinned independently of menu
                // lifetime. The guest can call any FileMenu operation here.
                if !callable(source.callback) {
                    return None;
                }
                crate::call_guest8(
                    source.callback,
                    source.folder.as_ptr() as u64,
                    child.as_ptr() as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
        }
        let mut states = menus();
        let state = self.current(&mut states)?;
        if user::GetMenuItemCount(self.menu) == 0
            && source.flags & FMF_NO_EMPTY_ITEM == 0
            && ABORT_GENERATION.load(Ordering::Acquire) == self.generation
        {
            let empty: Vec<_> = "(empty)".encode_utf16().collect();
            let row = Row {
                text: Some(&empty),
                batch: Some(self.token.clone()),
                ..Row::separator(source.id)
            };
            if !append(state, self.menu, row) {
                return None;
            }
            count += 1;
        }
        if matches!(load, Load::Append(_, true)) {
            let separator = Row {
                batch: Some(self.token.clone()),
                ..Row::separator(0)
            };
            if !append(state, self.menu, separator) {
                return None;
            }
        }
        Some(count)
    }
}

unsafe fn populate(menu: usize, load: Load) -> Option<i32> {
    let run = Loading {
        menu,
        token: Arc::new(()),
        generation: ABORT_GENERATION.load(Ordering::Acquire),
    };
    let source = {
        let mut states = menus();
        let state = live(&mut states, menu)?;
        if state.loading.is_some() {
            return None;
        }
        let source = match &load {
            Load::Popup if state.initialized || state.source.is_none() => return Some(0),
            Load::Popup => state.source.clone()?,
            Load::Insert(source) if state.initialized => {
                // FM_SetMenuParameter precedes FM_InitMenuPopup. The new
                // source applies at the next invalidation, without adding
                // a second copy of the current rows.
                state.set_source(source.clone());
                return Some(0);
            }
            Load::Insert(source) | Load::Replace(source) => source.clone(),
            Load::Append(folder, _) => {
                let mut source = match &state.source {
                    Some(source) => source.clone(),
                    None => Source {
                        folder: folder.clone()?,
                        id: 0,
                        flags: 0,
                        filter: SHCONTF_FOLDERS | SHCONTF_NONFOLDERS,
                        callback: 0,
                    },
                };
                if let Some(folder) = folder {
                    source.folder = folder.clone();
                }
                source
            }
        };
        state.loading = Some(run.token.clone());
        source
    };
    let count = run.rows(&source, &load);
    let mut states = menus();
    let state = states.get_mut(&menu)?;
    if !state
        .loading
        .as_ref()
        .is_some_and(|t| Arc::ptr_eq(t, &run.token))
    {
        // A callback canceled this load by invalidating or replacing it.
        return None;
    }
    state.loading = None;
    if count.is_none() || !state.live(menu) {
        // Do not strand half of a failed enumeration or a permanent
        // loading flag when a callback temporarily changes dwMenuData.
        if user::IsMenu(menu) != FALSE {
            remove_rows(state, menu, Remove::Batch(&run.token));
        }
        reap(&mut states);
        return None;
    }
    state.mark_loaded(true);
    count
}

pub(super) unsafe extern "win64" fn FileMenu_InitMenuPopup(menu: usize) -> BOOL {
    populate(menu, Load::Popup).is_some() as BOOL
}

pub(super) unsafe extern "win64" fn FileMenu_InsertUsingPidl(
    menu: usize,
    id: u32,
    pidl: *const u8,
    flags: u32,
    filter: u32,
    callback: usize,
) -> i32 {
    if callback != 0 && !callable(callback) {
        return 0;
    }
    let Some(folder) = read_pidl_bytes(pidl) else {
        return 0;
    };
    populate(
        menu,
        Load::Insert(Source {
            folder: folder.into(),
            id,
            flags,
            filter,
            callback,
        }),
    )
    .unwrap_or(0)
}

pub(super) unsafe extern "win64" fn FileMenu_AddFilesForPidl(
    menu: usize,
    _reserved: u32,
    id: u32,
    pidl: *const u8,
    flags: u32,
    filter: u32,
    callback: usize,
) -> i32 {
    FileMenu_InsertUsingPidl(menu, id, pidl, flags, filter, callback)
}

pub(super) unsafe extern "win64" fn FileMenu_ReplaceUsingPidl(
    menu: usize,
    id: u32,
    pidl: *const u8,
    filter: u32,
    callback: usize,
) -> i32 {
    let Some(folder) = read_pidl_bytes(pidl) else {
        return 0;
    };
    populate(
        menu,
        Load::Replace(Source {
            folder: folder.into(),
            id,
            flags: 0,
            filter,
            callback,
        }),
    )
    .unwrap_or(0)
}

pub(super) unsafe extern "win64" fn FileMenu_AppendFilesForPidl(
    menu: usize,
    pidl: *const u8,
    separator: BOOL,
) -> i32 {
    let folder = if pidl.is_null() {
        None
    } else if let Some(bytes) = read_pidl_bytes(pidl) {
        Some(bytes.into())
    } else {
        return 0;
    };
    // Wine's #124 returns zero even when it adds rows. The alternate
    // folder does not replace the menu's primary PIDL or its callback.
    let _ = populate(menu, Load::Append(folder, separator != FALSE));
    0
}

thread_local! {
    // A highlighted row is not an executed command. Hold a weak reference
    // only to a row actually chosen for execution on this thread.
    static SELECTED: RefCell<Weak<Item>> = const { RefCell::new(Weak::new()) };
}

fn remember(item: Option<&Arc<Item>>) {
    SELECTED.with(|slot| *slot.borrow_mut() = item.map(Arc::downgrade).unwrap_or_default());
}

fn mnemonic(text: &[u16]) -> Option<char> {
    let mut chars = char::decode_utf16(text.iter().copied()).filter_map(Result::ok);
    let mut first = None;
    while let Some(mut c) = chars.next() {
        if c == '&' {
            let Some(after) = chars.next() else {
                break;
            };
            if after != '&' {
                return Some(after);
            }
            c = after;
        }
        if !c.is_whitespace() && first.is_none() {
            first = Some(c);
        }
    }
    first
}

// WM_MENUCHAR packs the zero-based position into LOWORD and the action
// into HIWORD. Multiple matches cycle after the current highlight.
pub(super) unsafe extern "win64" fn FileMenu_HandleMenuChar(menu: usize, param: usize) -> isize {
    const MNC_EXECUTE: isize = 2 << 16;
    const MNC_SELECT: isize = 3 << 16;
    let Some(key) = char::from_u32(param as u16 as u32) else {
        return 0;
    };
    let mut states = menus();
    let Some(state) = live(&mut states, menu) else {
        return 0;
    };
    let mut matches = Vec::new();
    let mut highlight = None;
    for pos in 0..user::GetMenuItemCount(menu).min(65536) {
        let Some(info) = item_info(menu, pos as u32, true) else {
            continue;
        };
        if info.state & MFS_HILITE != 0 {
            highlight = Some(pos);
        }
        // SetMenuItemInfo can replace the caption and remove owner draw
        // without clearing dwItemData. The old text no longer applies.
        if info.state & MFS_DISABLED != 0
            || info.kind & (MFT_OWNERDRAW | MFT_SEPARATOR) != MFT_OWNERDRAW
        {
            continue;
        }
        let Some(item) = state.items.get(&info.data) else {
            continue;
        };
        if mnemonic(item.text()).is_some_and(|c| c.to_uppercase().eq(key.to_uppercase())) {
            matches.push((pos, info.submenu, item));
        }
    }
    match matches.as_slice() {
        [] => 0,
        [(pos, 0, item)] => {
            remember(Some(item));
            MNC_EXECUTE | *pos as isize
        }
        _ => {
            let next = matches
                .iter()
                .find(|(p, _, _)| highlight.is_none_or(|h| *p > h))
                .unwrap_or(&matches[0]);
            MNC_SELECT | next.0 as isize
        }
    }
}

pub(super) unsafe extern "win64" fn FileMenu_GetLastSelectedItemPidls(
    _reserved: u32,
    folder: *mut *mut u8,
    child: *mut *mut u8,
) -> BOOL {
    if !accessible(folder, 1, true)
        || !accessible(child, 1, true)
        || (folder as usize).abs_diff(child as usize) < std::mem::size_of::<usize>()
    {
        return FALSE;
    }
    let Some(item) = SELECTED.with(|slot| slot.borrow().upgrade()) else {
        return FALSE;
    };
    let Some(selected) = &item.selection else {
        return FALSE;
    };
    if !live(&mut menus(), item.menu)
        .and_then(|state| state.items.get(&item.data()))
        .is_some_and(|entry| Arc::ptr_eq(entry, &item) && item.attached(true))
    {
        return FALSE;
    }
    // Publish two independent task-allocator copies. Neither result may
    // dangle when the popup is destroyed during command processing.
    let root = super::alloc_cotask_bytes(&selected.folder);
    if root.is_null() {
        return FALSE;
    }
    let leaf = super::alloc_cotask_bytes(&selected.child);
    if leaf.is_null() || !accessible(folder, 1, true) || !accessible(child, 1, true) {
        super::ILFree(root);
        super::ILFree(leaf);
        return FALSE;
    }
    folder.write_unaligned(root);
    child.write_unaligned(leaf);
    TRUE
}

pub(super) unsafe extern "win64" fn FileMenu_TrackPopupMenuEx(
    menu: usize,
    flags: u32,
    x: i32,
    y: i32,
    owner: HWND,
    params: *const u8,
) -> BOOL {
    if live(&mut menus(), menu).is_none() {
        crate::teb::set_last_error(1401); // ERROR_INVALID_MENU_HANDLE
        return FALSE;
    }
    remember(None);
    // Track the actual executed row. Commands can have a zero ID, share
    // an ID across folders or come from a submenu. The return value alone
    // cannot distinguish those cases, especially without TPM_RETURNCMD.
    // Capture the identity before WM_UNINITMENUPOPUP. The owner can
    // replace a row and the allocator can reuse its dwItemData address
    // during that message. A weak reference stays tied to the old row.
    let mut selected = Weak::new();
    let result =
        user::track_popup_observed(menu, flags, x, y, owner, params, &mut |popup, data| {
            if let Some(item) = menus().get(&popup).and_then(|m| m.items.get(&data)) {
                selected = Arc::downgrade(item);
            }
        });
    SELECTED.with(|slot| *slot.borrow_mut() = selected);
    result
}

unsafe fn drawing_item(data: usize) -> Option<(Arc<Item>, Style)> {
    if data == 0 {
        return None;
    }
    let states = menus();
    let (item, state) = states
        .values()
        .find_map(|s| Some((s.items.get(&data)?, s)))?;
    if !state.live(item.menu) || !item.attached(true) {
        return None;
    }
    Some((item.clone(), state.style))
}

unsafe fn measure(owner: HWND, item: &Item, style: Style) -> Option<(u32, u32)> {
    let dc = window::GetDC(owner);
    if dc == 0 {
        return None;
    }
    let mut size = gdi::SIZE { cx: 0, cy: 0 };
    let text = item.text();
    let ok = gdi::GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size);
    window::ReleaseDC(owner, dc);
    if ok == FALSE {
        return None;
    }
    // FM_LEFTBORDER + FM_SPACE1 + icon + FM_SPACE2 + FM_RIGHTBORDER.
    let width = size
        .cx
        .checked_add(2 + 4 + style.icon_size() + 2 + 8)?
        .checked_add(style.border.max(0))?;
    let height = size.cy.max(style.icon_size() + 4).max(item.height);
    Some((width as u32, height as u32))
}

pub(super) unsafe extern "win64" fn FileMenu_MeasureItem(owner: HWND, mis: *mut u8) -> isize {
    // Win64 MEASUREITEMSTRUCT, including the four-byte hole before itemData.
    // The Wine API returns zero on success. Width and height are the outputs.
    if !accessible(mis, 32, true) || mis.cast::<u32>().read_unaligned() != 1 {
        return 0;
    }
    let Some((item, style)) = drawing_item(mis.add(24).cast::<usize>().read_unaligned()) else {
        return 0;
    };
    if let Some((width, height)) = measure(owner, &item, style) {
        if accessible(mis, 32, true) {
            mis.add(12).cast::<u32>().write_unaligned(width);
            mis.add(16).cast::<u32>().write_unaligned(height);
        }
    }
    0
}

unsafe fn border(dc: usize, bounds: RECT, style: Style) -> bool {
    if style.border <= 0 {
        return true;
    }
    if style.bitmap != 0 {
        if gdi::GetObjectType(style.bitmap) != 7 {
            // OBJ_BITMAP
            return false;
        }
        let source = gdi::CreateCompatibleDC(dc);
        if source == 0 {
            return false;
        }
        let old = gdi::SelectObject(source, style.bitmap);
        let copied = old != 0
            && gdi::BitBlt(
                dc,
                bounds.left,
                bounds.top,
                style.border,
                bounds.height(),
                source,
                0,
                bounds.top.max(0),
                0x00cc_0020, // SRCCOPY
            ) != FALSE;
        if old != 0 {
            gdi::SelectObject(source, old);
        }
        gdi::DeleteDC(source);
        return copied;
    }
    let strip = RECT::new(
        bounds.left,
        bounds.top,
        bounds.left.saturating_add(style.border),
        bounds.bottom,
    );
    let brush = gdi::CreateSolidBrush(style.color);
    if brush == 0 {
        return false;
    }
    let painted = user::FillRect(dc, &strip, brush) != 0;
    gdi::DeleteObject(brush);
    painted
}

unsafe fn draw(dc: usize, bounds: RECT, flags: u32, item: &Item, style: Style) -> bool {
    const ODS_SELECTED: u32 = 1;
    const ODS_GRAYED: u32 = 2;
    const ODS_DISABLED: u32 = 4;
    const ETO_OPAQUE: u32 = 2;
    const ETO_CLIPPED: u32 = 4;
    let selected = flags & ODS_SELECTED != 0;
    let disabled = flags & (ODS_GRAYED | ODS_DISABLED) != 0;
    let fg = user::GetSysColor(if disabled {
        17
    } else if selected {
        14
    } else {
        7
    });
    let bg = user::GetSysColor(if selected { 13 } else { 4 });
    let Some(left) = bounds
        .left
        .checked_add(style.border.max(0))
        .and_then(|x| x.checked_add(2))
    else {
        return false;
    };
    let Some(x) = left.checked_add(4 + style.icon_size() + 2) else {
        return false;
    };
    let Some(y) = bounds.top.checked_add(2) else {
        return false;
    };
    if !bounds.bottom.checked_sub(bounds.top).is_some_and(|h| h > 2)
        || !bounds.right.checked_sub(left).is_some_and(|w| w > 0)
        || gdi::IntersectClipRect(dc, bounds.left, bounds.top, bounds.right, bounds.bottom) == 0
        || !border(dc, bounds, style)
    {
        return false;
    }
    let rect = gdi::GdiRect {
        left,
        top: bounds.top,
        right: bounds.right,
        bottom: bounds.bottom - 2,
    };
    gdi::SetTextColor(dc, fg);
    gdi::SetBkColor(dc, bg);
    let text = item.text();
    if gdi::ExtTextOutW(
        dc,
        x,
        y,
        ETO_OPAQUE | ETO_CLIPPED,
        &rect,
        text.as_ptr(),
        text.len() as u32,
        null(),
    ) == FALSE
    {
        return false;
    }
    if item.icon < 0 {
        return true;
    }
    let mut list = null_mut();
    let ok = if style.large {
        super::Shell_GetImageLists(&mut list, null_mut())
    } else {
        super::Shell_GetImageLists(null_mut(), &mut list)
    };
    ok != FALSE && comctl32_v6::ImageList_Draw(list, item.icon, dc, left + 4, y, 0) != FALSE
}

pub(super) unsafe extern "win64" fn FileMenu_DrawItem(_owner: HWND, dis: *const u8) -> isize {
    // Read only the defined fields of the Win64 DRAWITEMSTRUCT.
    if !accessible(dis, 64, false) || dis.cast::<u32>().read_unaligned() != 1 {
        return 0;
    }
    let Some((item, style)) = drawing_item(dis.add(56).cast::<usize>().read_unaligned()) else {
        return 0;
    };
    let flags = dis.add(16).cast::<u32>().read_unaligned();
    let dc = dis.add(32).cast::<usize>().read_unaligned();
    let bounds = dis.add(40).cast::<RECT>().read_unaligned();
    let saved = gdi::SaveDC(dc);
    if saved == 0 {
        return 0;
    }
    let ok = draw(dc, bounds, flags, &item, style);
    (gdi::RestoreDC(dc, saved) != FALSE && ok) as isize
}

pub(super) unsafe extern "win64" fn FileMenu_GetItemExtent(menu: usize, pos: u32) -> u32 {
    if live(&mut menus(), menu).is_none() {
        return 0;
    }
    let Some(info) = item_info(menu, pos, true) else {
        return 0;
    };
    let mut rect = RECT::default();
    // Unattached popups have no screen rectangle. Use the owner-draw
    // measurement in that case instead of Wine's hardcoded 16x16 fallback.
    let (width, height) = if user::GetMenuItemRect(null_mut(), menu, pos, &mut rect) != FALSE {
        (
            rect.right.saturating_sub(rect.left).max(0) as u32,
            rect.bottom.saturating_sub(rect.top).max(0) as u32,
        )
    } else if info.kind & MFT_SEPARATOR != 0 {
        (0, (user::GetSystemMetrics(15).max(2) / 2) as u32)
    } else if let Some((item, style)) = drawing_item(info.data) {
        // A caller can copy dwItemData into another popup. Only a row
        // owned by this menu has a valid fallback measurement here.
        if item.menu != menu || info.kind & MFT_OWNERDRAW == 0 {
            return 0;
        }
        let Some(size) = measure(null_mut(), &item, style) else {
            return 0;
        };
        size
    } else {
        return 0;
    };
    (width.min(0xffff) << 16) | height.min(0xffff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shell32::{build_pidl_bytes_for_path, ILFree, ILIsEqual};
    use crate::strings::to_wide_z;
    use std::fs;

    #[test]
    fn ordinals_are_private_and_resolve_to_the_expected_entry_points() {
        macro_rules! check {
            ($n:literal, $entry:ident) => {{
                assert_eq!(
                    crate::lookup_ordinal("shell32.dll", $n),
                    Some($entry as *const ())
                );
                assert!(crate::lookup("shell32.dll", stringify!($entry)).is_none());
                assert!(crate::lookup("shell32.dll", concat!("#", stringify!($n))).is_none());
            }};
        }
        check!(104, FileMenu_DeleteAllItems);
        check!(105, FileMenu_DrawItem);
        check!(106, FileMenu_FindSubMenuByPidl);
        check!(107, FileMenu_GetLastSelectedItemPidls);
        check!(108, FileMenu_HandleMenuChar);
        check!(109, FileMenu_InitMenuPopup);
        check!(110, FileMenu_InsertUsingPidl);
        check!(111, FileMenu_Invalidate);
        check!(112, FileMenu_MeasureItem);
        check!(113, FileMenu_ReplaceUsingPidl);
        check!(114, FileMenu_Create);
        check!(115, FileMenu_AppendItemAW);
        check!(116, FileMenu_TrackPopupMenuEx);
        check!(117, FileMenu_DeleteItemByCmd);
        check!(118, FileMenu_Destroy);
        check!(120, FileMenu_AbortInitMenu);
        check!(124, FileMenu_AppendFilesForPidl);
        check!(125, FileMenu_AddFilesForPidl);
        check!(140, FileMenu_DeleteItemByIndex);
        check!(141, FileMenu_DeleteItemByFirstID);
        check!(142, FileMenu_DeleteSeparator);
        check!(143, FileMenu_EnableItemByCmd);
        check!(144, FileMenu_GetItemExtent);
        assert!(crate::lookup("shell32.dll", "FileMenu_AppendItem").is_none());
    }

    unsafe fn new_menu() -> usize {
        let h = FileMenu_Create(u32::MAX, 0, 0, 0, 0);
        assert_ne!(h, 0);
        assert_eq!(user::IsMenu(h), TRUE);
        h
    }

    unsafe fn add(menu: usize, text: &str, id: u32, submenu: usize) {
        assert_eq!(
            FileMenu_AppendItemAW(menu, to_wide_z(text).as_ptr(), id, -1, submenu, 0),
            TRUE
        );
    }

    #[test]
    fn fixed_rows_use_real_menu_state_and_destroy_subtrees() {
        unsafe {
            let h = new_menu();
            let sub = new_menu();
            assert_eq!(FileMenu_InitMenuPopup(h), TRUE);
            assert_eq!(FileMenu_AppendItemAW(h, null(), 1, 0, 0, 0), FALSE);
            assert_eq!(
                FileMenu_AppendItemAW(h, 2usize as LPCWSTR, 1, 0, 0, 0),
                FALSE
            );
            assert_eq!(
                FileMenu_AppendItemAW(h, to_wide_z("cycle").as_ptr(), 1, 0, h, 0),
                FALSE
            );
            assert_eq!(user::GetMenuItemCount(h), 0);
            add(sub, "&Edit", 77, 0);
            add(h, "&Folder", 90, sub);
            add(h, "&Open", 77, 0);
            assert_eq!(
                FileMenu_AppendItemAW(h, FM_SEPARATOR as LPCWSTR, 0, 0, 0, 0),
                TRUE
            );
            add(h, "Save && e&xit", 0xf012_3456, 0);
            assert_eq!(user::GetMenuItemCount(h), 4);
            assert_eq!(user::GetSubMenu(h, 0), sub);
            assert_eq!(user::GetMenuItemID(h, 3), 0xf012_3456);
            assert_eq!(
                user::GetMenuState(h, 2, MF_BYPOSITION) & MFT_SEPARATOR,
                MFT_SEPARATOR
            );
            assert_eq!(FileMenu_HandleMenuChar(h, b'f' as usize), 3 << 16);
            assert_eq!(
                FileMenu_HandleMenuChar(h, (0x10 << 16) | b'x' as usize),
                (2 << 16) | 3
            );
            assert_eq!(FileMenu_EnableItemByCmd(h, 0xf012_3456, FALSE), TRUE);
            assert_eq!(
                user::GetMenuState(h, 3, MF_BYPOSITION) & MFS_DISABLED,
                MFS_DISABLED
            );
            assert_eq!(FileMenu_HandleMenuChar(h, b'x' as usize), 0);
            assert_eq!(FileMenu_EnableItemByCmd(h, 0xf012_3456, TRUE), TRUE);
            assert_eq!(FileMenu_EnableItemByCmd(h, 999, TRUE), FALSE);
            assert_eq!(FileMenu_DeleteItemByFirstID(h, 77), TRUE);
            assert_eq!(user::GetMenuItemCount(sub), 1);
            assert_eq!(FileMenu_DeleteItemByCmd(h, 77), TRUE);
            assert_eq!(user::GetMenuItemCount(sub), 0);
            assert_eq!(FileMenu_DeleteItemByCmd(h, 77), FALSE);
            assert_eq!(FileMenu_DeleteSeparator(h), TRUE);
            assert_eq!(FileMenu_DeleteSeparator(h), FALSE);
            assert_eq!(FileMenu_DeleteItemByIndex(h, 7), FALSE);
            assert_eq!(FileMenu_DeleteItemByIndex(h, 0), TRUE);
            assert_eq!(user::IsMenu(sub), FALSE);
            assert!(!menus().contains_key(&sub));
            assert_eq!(user::GetMenuItemCount(h), 1);
            FileMenu_Invalidate(h);
            assert_eq!(user::GetMenuItemCount(h), 1);
            assert_eq!(FileMenu_DeleteAllItems(h), TRUE);
            assert_eq!(FileMenu_DeleteAllItems(h), TRUE);
            FileMenu_Destroy(h);
            assert_eq!(user::IsMenu(h), FALSE);
            assert_eq!(FileMenu_DeleteAllItems(h), FALSE);
            assert_eq!(FileMenu_InitMenuPopup(h), FALSE);
            assert_eq!(FileMenu_GetItemExtent(h, 0), 0);
            let plain = user::CreatePopupMenu();
            assert_eq!(
                FileMenu_AppendItemAW(plain, to_wide_z("foreign").as_ptr(), 2, -1, 0, 0),
                FALSE
            );
            FileMenu_Destroy(plain);
            assert_eq!(user::GetMenuItemCount(plain), 0);
            assert_eq!(user::DestroyMenu(plain), TRUE);
        }
    }

    #[test]
    fn external_user32_edits_do_not_transfer_row_ownership() {
        unsafe {
            let h = new_menu();
            let other = new_menu();
            add(h, "First", 1, 0);
            add(h, "Second", 2, 0);
            let data = item_info(h, 1, true).unwrap().data;
            let duplicate = MenuItemInfo {
                size: 80,
                mask: MIIM_FTYPE | MIIM_ID | MIIM_DATA,
                id: 80,
                kind: MFT_OWNERDRAW,
                data,
                ..Default::default()
            };
            assert_eq!(
                user::InsertMenuItemW(other, u32::MAX, TRUE, std::ptr::addr_of!(duplicate).cast()),
                TRUE
            );
            assert_eq!(FileMenu_GetItemExtent(other, 0), 0);
            assert_eq!(FileMenu_HandleMenuChar(other, b's' as usize), 0);
            assert_eq!(FileMenu_DeleteItemByCmd(other, 80), TRUE);
            assert!(drawing_item(data).is_some());
            assert_eq!(user::DeleteMenu(h, 0, MF_BYPOSITION), TRUE);
            assert!(drawing_item(data).is_some());
            assert_eq!(FileMenu_HandleMenuChar(h, b's' as usize), 2 << 16);
            let renamed = to_wide_z("Different");
            let mut plain = MenuItemInfo {
                size: 80,
                mask: MIIM_FTYPE | 0x40, // MIIM_STRING
                text: renamed.as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                user::SetMenuItemInfoW(h, 0, TRUE, std::ptr::addr_of!(plain).cast()),
                TRUE
            );
            assert_eq!(item_info(h, 0, true).unwrap().data, data);
            assert_eq!(FileMenu_HandleMenuChar(h, b's' as usize), 0);
            assert_eq!(FileMenu_GetItemExtent(h, 0), 0);
            plain.kind = MFT_OWNERDRAW;
            assert_eq!(
                user::SetMenuItemInfoW(h, 0, TRUE, std::ptr::addr_of!(plain).cast()),
                TRUE
            );
            assert_eq!(FileMenu_HandleMenuChar(h, b's' as usize), 2 << 16);
            assert_eq!(user::DeleteMenu(h, 0, MF_BYPOSITION), TRUE);
            assert!(drawing_item(data).is_none());
            FileMenu_Destroy(other);
            FileMenu_Destroy(h);
        }
    }

    #[test]
    fn menu_char_cycles_enabled_rows_after_the_highlight() {
        unsafe {
            let h = new_menu();
            add(h, "&Open", 1, 0);
            add(h, "No match", 2, 0);
            add(h, "O&ther", 3, 0);
            add(h, "Other", 4, 0);
            let highlight = MenuItemInfo {
                size: 80,
                mask: MIIM_STATE,
                state: MFS_HILITE,
                ..Default::default()
            };
            assert_eq!(FileMenu_HandleMenuChar(h, b'o' as usize), 3 << 16);
            assert_eq!(
                user::SetMenuItemInfoW(h, 0, TRUE, std::ptr::addr_of!(highlight).cast()),
                TRUE
            );
            assert_eq!(FileMenu_HandleMenuChar(h, b'O' as usize), (3 << 16) | 3);
            assert_eq!(
                user::SetMenuItemInfoW(h, 3, TRUE, std::ptr::addr_of!(highlight).cast()),
                TRUE
            );
            assert_eq!(FileMenu_HandleMenuChar(h, b'O' as usize), 3 << 16);
            assert_eq!(FileMenu_EnableItemByCmd(h, 1, FALSE), TRUE);
            assert_eq!(FileMenu_HandleMenuChar(h, b'O' as usize), (2 << 16) | 3);
            FileMenu_Destroy(h);
        }
    }

    #[test]
    fn owner_draw_uses_copied_utf16_unaligned_structs_and_restores_dc_state() {
        unsafe {
            let h = FileMenu_Create(0x0000_aa55, 6, 0, -1, 0);
            let mut bytes = [0xccu8; 10];
            let title = bytes.as_mut_ptr().add(1).cast::<u16>();
            title
                .cast::<[u16; 4]>()
                .write_unaligned([0x754c, 0xd83d, 0xde80, 0]);
            assert_eq!(FileMenu_AppendItemAW(h, title, 23, -1, 0, 28), TRUE);
            bytes.fill(0);
            let info = item_info(h, 0, true).unwrap();
            assert_eq!(info.kind, MFT_OWNERDRAW);
            let record = info.data as *const u8;
            assert!(!record.is_null());
            assert_eq!(record.cast::<u32>().read_unaligned(), 3);
            assert_eq!(record.add(4).cast::<i32>().read_unaligned(), -1);
            assert_eq!(record.add(8).cast::<usize>().read_unaligned(), h);
            assert_eq!(
                record.add(16).cast::<[u16; 4]>().read_unaligned(),
                [0x754c, 0xd83d, 0xde80, 0]
            );

            let mut mis = [0xcdu8; 34];
            let m = mis.as_mut_ptr().add(1);
            m.cast::<u32>().write_unaligned(1);
            m.add(24).cast::<usize>().write_unaligned(info.data);
            assert_eq!(FileMenu_MeasureItem(null_mut(), m), 0);
            let width = m.add(12).cast::<u32>().read_unaligned();
            let height = m.add(16).cast::<u32>().read_unaligned();
            assert!(width > 38 && width < 1024 && height >= 28 && height < 1024);
            assert_eq!(FileMenu_GetItemExtent(h, 0), (width << 16) | height);
            assert_eq!(FileMenu_GetItemExtent(h, 1), 0);
            assert_eq!((mis[0], mis[21], mis[33]), (0xcd, 0xcd, 0xcd));

            let dc = gdi::CreateCompatibleDC(0);
            let bmp = gdi::CreateBitmap(160, 32, 1, 32, null());
            let old = gdi::SelectObject(dc, bmp);
            assert_ne!(old, 0);
            gdi::SetBkColor(dc, 0x0022_1100);
            gdi::SetTextColor(dc, 0x0033_2211);
            let mut dis = [0xa5u8; 66];
            let d = dis.as_mut_ptr().add(1);
            d.cast::<u32>().write_unaligned(1);
            d.add(16).cast::<u32>().write_unaligned(1);
            d.add(32).cast::<usize>().write_unaligned(dc);
            d.add(40)
                .cast::<RECT>()
                .write_unaligned(RECT::new(0, 0, 160, 28));
            d.add(56).cast::<usize>().write_unaligned(info.data);
            let original = dis;
            assert_eq!(FileMenu_DrawItem(null_mut(), d), 1);
            assert_eq!(dis, original);
            assert_eq!(gdi::GetTextColor(dc), 0x0033_2211);
            assert_eq!(gdi::GetBkColor(dc), 0x0022_1100);
            assert_eq!(gdi::GetPixel(dc, 2, 3), 0x0000_aa55);
            assert_eq!(gdi::GetPixel(dc, 10, 3), user::GetSysColor(13));
            assert_eq!(gdi::GetPixel(dc, 10, 30), 0);
            assert_eq!(FileMenu_DeleteItemByCmd(h, 23), TRUE);
            assert_eq!(FileMenu_DrawItem(null_mut(), d), 0);
            m.add(12).cast::<u32>().write_unaligned(0xaaaa_bbbb);
            let before = mis;
            assert_eq!(FileMenu_MeasureItem(null_mut(), m), 0);
            assert_eq!(mis, before);
            assert_eq!(FileMenu_DrawItem(null_mut(), null()), 0);
            assert_eq!(FileMenu_MeasureItem(null_mut(), null_mut()), 0);
            gdi::SelectObject(dc, old);
            assert_eq!(gdi::DeleteObject(bmp), TRUE);
            assert_eq!(gdi::DeleteDC(dc), TRUE);
            FileMenu_Destroy(h);
        }
    }

    struct Fixture {
        dir: std::path::PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir =
                std::env::temp_dir().join(format!("pf-filemenu-{}-{nonce}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            fs::create_dir(dir.join("Branch.dir")).unwrap();
            fs::write(dir.join("Root.txt"), b"one").unwrap();
            fs::write(dir.join("Branch.dir").join("Leaf.dat"), b"two").unwrap();
            Self {
                _mount: crate::path::tests::scoped_mount_for_test(r"Q:\FileMenu", &dir),
                dir,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn pidl(path: &str) -> Vec<u8> {
        build_pidl_bytes_for_path(path, true, 0, 0x10).unwrap()
    }

    unsafe fn title(menu: usize, pos: u32) -> String {
        let info = item_info(menu, pos, true).unwrap();
        let (item, _) = drawing_item(info.data).unwrap();
        String::from_utf16(item.text()).unwrap()
    }

    #[test]
    fn pidl_enumeration_keeps_fixed_entries_and_publishes_owned_selection() {
        let fixture = Fixture::new();
        let root = pidl(r"Q:\FileMenu");
        let branch = pidl(r"Q:\FileMenu\Branch.dir");
        let mut unaligned = vec![0xcd];
        unaligned.extend_from_slice(&root);
        let all = SHCONTF_FOLDERS | SHCONTF_NONFOLDERS;
        unsafe {
            let h = new_menu();
            add(h, "Fixed", 1, 0);
            assert_eq!(
                FileMenu_InsertUsingPidl(h, 50, unaligned.as_ptr().add(1), 0, all, 0),
                2
            );
            unaligned.fill(0);
            assert_eq!(FileMenu_InitMenuPopup(h), TRUE);
            assert_eq!(user::GetMenuItemCount(h), 3);
            let sub = FileMenu_FindSubMenuByPidl(h, branch.as_ptr());
            assert_ne!(sub, 0);
            assert_eq!(FileMenu_FindSubMenuByPidl(h, root.as_ptr()), 0);
            assert_eq!(FileMenu_FindSubMenuByPidl(h, null()), 0);
            assert_eq!(user::GetMenuItemCount(sub), 0);
            assert_eq!(FileMenu_InitMenuPopup(sub), TRUE);
            assert_eq!(title(sub, 0), "Leaf");
            assert_eq!(FileMenu_HandleMenuChar(sub, b'l' as usize), 2 << 16);

            let mut out = [0xeeu8; 18];
            let parent = out.as_mut_ptr().add(1).cast::<*mut u8>();
            let leaf = parent.add(1);
            assert_eq!(FileMenu_GetLastSelectedItemPidls(0, parent, parent), FALSE);
            assert_eq!(
                FileMenu_GetLastSelectedItemPidls(0, parent, null_mut()),
                FALSE
            );
            assert_eq!(out, [0xee; 18]);
            assert_eq!(FileMenu_GetLastSelectedItemPidls(0, parent, leaf), TRUE);
            assert_eq!((out[0], out[17]), (0xee, 0xee));
            let folder = parent.read_unaligned();
            let child = leaf.read_unaligned();
            FileMenu_Invalidate(h);
            assert_eq!(user::GetMenuItemCount(h), 1);
            assert_eq!(user::IsMenu(sub), FALSE);
            assert_eq!(ILIsEqual(folder, branch.as_ptr()), TRUE);
            let absolute = super::super::ILCombine(folder, child);
            let expected =
                build_pidl_bytes_for_path(r"Q:\FileMenu\Branch.dir\Leaf.dat", false, 3, 0x20)
                    .unwrap();
            assert_eq!(ILIsEqual(absolute, expected.as_ptr()), TRUE);
            ILFree(absolute);
            ILFree(child);
            ILFree(folder);
            out.fill(0xaa);
            assert_eq!(FileMenu_GetLastSelectedItemPidls(0, parent, leaf), FALSE);
            assert_eq!(out, [0xaa; 18]);

            fs::write(fixture.dir.join("Another.txt"), b"three").unwrap();
            assert_eq!(FileMenu_InitMenuPopup(h), TRUE);
            assert_eq!(user::GetMenuItemCount(h), 4);
            let bad = [1u8, 0, 0, 0];
            assert_eq!(FileMenu_ReplaceUsingPidl(h, 4, bad.as_ptr(), all, 0), 0);
            assert_eq!(FileMenu_ReplaceUsingPidl(h, 4, branch.as_ptr(), all, 1), 0);
            assert_eq!(user::GetMenuItemCount(h), 4);
            assert_eq!(
                FileMenu_ReplaceUsingPidl(h, 4, branch.as_ptr(), SHCONTF_NONFOLDERS, 0),
                1
            );
            assert_eq!(user::GetMenuItemCount(h), 1);
            assert_eq!(user::GetMenuItemID(h, 0), 4);
            assert_eq!(title(h, 0), "Leaf");
            assert_eq!(FileMenu_AppendFilesForPidl(h, root.as_ptr(), TRUE), 0);
            assert_eq!(user::GetMenuItemCount(h), 4);
            assert_eq!(
                user::GetMenuState(h, 3, MF_BYPOSITION) & MFT_SEPARATOR,
                MFT_SEPARATOR
            );
            assert_eq!(FileMenu_DeleteAllItems(h), TRUE);
            assert_eq!(FileMenu_InitMenuPopup(h), TRUE);
            assert_eq!(user::GetMenuItemCount(h), 1);
            assert_eq!(title(h, 0), "Leaf");
            FileMenu_Destroy(h);
        }
    }

    #[test]
    fn folder_rows_draw_shell_icons_and_a_borrowed_bitmap_border() {
        let _fixture = Fixture::new();
        let folder = pidl(r"Q:\FileMenu\Branch.dir");
        unsafe {
            let source = gdi::CreateCompatibleDC(0);
            let strip = gdi::CreateBitmap(6, 48, 1, 32, null());
            let old_source = gdi::SelectObject(source, strip);
            assert_ne!(old_source, 0);
            assert_eq!(gdi::SetPixel(source, 2, 10, 0x0001_9876), 0x0001_9876);
            assert_eq!(gdi::SelectObject(source, old_source), strip);
            assert_eq!(gdi::DeleteDC(source), TRUE);
            let mut small_width = 0;
            for flags in [0, FMF_LARGE_ICONS] {
                let h = FileMenu_Create(0x0001_2345, 6, strip, 0, flags);
                assert_eq!(
                    FileMenu_InsertUsingPidl(h, 4, folder.as_ptr(), 0, SHCONTF_NONFOLDERS, 0),
                    1
                );
                let info = item_info(h, 0, true).unwrap();
                let (item, style) = drawing_item(info.data).unwrap();
                assert!(item.icon >= 0);
                let extent = FileMenu_GetItemExtent(h, 0);
                assert!(extent & 0xffff >= style.icon_size() as u32 + 4);
                if flags == 0 {
                    small_width = extent >> 16;
                } else {
                    assert_eq!(extent >> 16, small_width + 16);
                }
                let dc = gdi::CreateCompatibleDC(0);
                let canvas = gdi::CreateBitmap(160, 48, 1, 32, null());
                let old = gdi::SelectObject(dc, canvas);
                assert_ne!(old, 0);
                let mut raw = [0u8; 64];
                let d = raw.as_mut_ptr();
                d.cast::<u32>().write_unaligned(1);
                d.add(16).cast::<u32>().write_unaligned(4);
                d.add(32).cast::<usize>().write_unaligned(dc);
                d.add(40)
                    .cast::<RECT>()
                    .write_unaligned(RECT::new(0, 8, 160, 46));
                d.add(56).cast::<usize>().write_unaligned(info.data);
                assert_eq!(FileMenu_DrawItem(null_mut(), d), 1);
                assert_eq!(gdi::GetPixel(dc, 2, 10), 0x0001_9876);
                let bg = user::GetSysColor(4);
                assert_eq!(gdi::GetPixel(dc, 9, 10), bg);
                let span = style.icon_size();
                assert!(
                    (10..10 + span).any(|y| (12..12 + span).any(|x| gdi::GetPixel(dc, x, y) != bg))
                );
                assert_eq!(gdi::SelectObject(dc, old), canvas);
                assert_eq!(gdi::DeleteObject(canvas), TRUE);
                assert_eq!(gdi::DeleteDC(dc), TRUE);
                FileMenu_Destroy(h);
                assert_eq!(gdi::GetObjectType(strip), 7);
            }
            assert_eq!(gdi::DeleteObject(strip), TRUE);
        }
    }

    #[test]
    fn popup_tracks_the_executed_file_even_with_a_shared_command_id() {
        use crate::user32::{message, wm, TEST_SERIAL};
        thread_local! {
            static MESSAGES: std::cell::Cell<u32> = const {std::cell::Cell::new(0)};
            static ON_CLOSE: std::cell::Cell<(usize, usize)> = const {std::cell::Cell::new((0,0))};
        }
        unsafe extern "win64" fn owner_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
            match msg {
                0x002c => {
                    // WM_MEASUREITEM
                    FileMenu_MeasureItem(hwnd, lp as *mut u8);
                    MESSAGES.with(|seen| seen.set(seen.get() | 1));
                    1
                }
                0x002b => {
                    // WM_DRAWITEM
                    let drawn = FileMenu_DrawItem(hwnd, lp as *const u8);
                    if drawn != 0 {
                        MESSAGES.with(|seen| seen.set(seen.get() | 2));
                    }
                    drawn
                }
                0x0117 => FileMenu_InitMenuPopup(wp) as isize,
                0x0125 => {
                    // An application may release or replace the selected row
                    // while processing WM_UNINITMENUPOPUP.
                    let (target, replacement) = ON_CLOSE.with(std::cell::Cell::get);
                    if wp == target {
                        if replacement == 0 {
                            FileMenu_Invalidate(wp);
                        } else {
                            FileMenu_ReplaceUsingPidl(
                                wp,
                                71,
                                replacement as *const u8,
                                SHCONTF_NONFOLDERS,
                                0,
                            );
                        }
                    }
                    0
                }
                0x0120 => {
                    MESSAGES.with(|seen| seen.set(seen.get() | 4));
                    FileMenu_HandleMenuChar(lp as usize, wp)
                }
                _ => 0,
            }
        }
        MESSAGES.with(|seen| seen.set(0));
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _fixture = Fixture::new();
        let root = pidl(r"Q:\FileMenu");
        let branch = pidl(r"Q:\FileMenu\Branch.dir");
        unsafe {
            let h = new_menu();
            let handler = crate::user32::register_typed_host_wndproc(owner_proc);
            let owner = window::create_virtual_dialog_hwnd("FileMenuOwner", "", 0, handler) as HWND;
            assert!(!owner.is_null());
            assert_eq!(
                FileMenu_InsertUsingPidl(h, 88, branch.as_ptr(), 0, SHCONTF_NONFOLDERS, 0),
                1
            );
            assert_eq!(FileMenu_AppendFilesForPidl(h, root.as_ptr(), FALSE), 0);
            assert_eq!(user::GetMenuItemCount(h), 2);
            assert_eq!(user::GetMenuItemID(h, 0), 88);
            assert_eq!(user::GetMenuItemID(h, 1), 88);
            assert_eq!(
                FileMenu_TrackPopupMenuEx(h, 0x100, 0, 0, null_mut(), null()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), 1400);
            let mut raw = [0u8; 21];
            let params = raw.as_mut_ptr().add(1);
            assert_eq!(
                FileMenu_TrackPopupMenuEx(h, 0x180, 10, 10, owner, params),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            params.cast::<u32>().write_unaligned(20);
            for (key, expected) in [(0x23, &root), (0x24, &branch)] {
                assert_ne!(message::PostMessageW(owner, wm::KEYDOWN, key, 0), FALSE);
                assert_ne!(message::PostMessageW(owner, wm::KEYDOWN, 0x0d, 0), FALSE);
                assert_eq!(
                    FileMenu_TrackPopupMenuEx(h, 0x180, 10, 10, owner, params),
                    88
                );
                let mut folder = null_mut();
                let mut child = null_mut();
                assert_eq!(
                    FileMenu_GetLastSelectedItemPidls(0, &mut folder, &mut child),
                    TRUE
                );
                assert_eq!(ILIsEqual(folder, expected.as_ptr()), TRUE);
                ILFree(folder);
                ILFree(child);
            }
            // Also exercise WM_MENUCHAR and the posted WM_COMMAND path.
            assert_ne!(
                message::PostMessageW(owner, wm::CHAR, b'r' as usize, 0),
                FALSE
            );
            assert_eq!(FileMenu_TrackPopupMenuEx(h, 0, 10, 10, owner, null()), TRUE);
            let mut msg = crate::user32::MSG::default();
            assert_ne!(
                message::PeekMessageW(&mut msg, owner, wm::COMMAND, wm::COMMAND, 1),
                FALSE
            );
            assert_eq!((msg.wparam, msg.lparam), (88, 0));
            assert_eq!(MESSAGES.with(std::cell::Cell::get), 7);
            let mut selected_folder = null_mut();
            let mut selected_file = null_mut();
            assert_eq!(
                FileMenu_GetLastSelectedItemPidls(0, &mut selected_folder, &mut selected_file),
                TRUE
            );
            assert_eq!(ILIsEqual(selected_folder, root.as_ptr()), TRUE);
            ILFree(selected_folder);
            ILFree(selected_file);
            assert_ne!(message::PostMessageW(owner, wm::KEYDOWN, 0x1b, 0), FALSE);
            assert_eq!(
                FileMenu_TrackPopupMenuEx(h, 0x180, 10, 10, owner, params),
                FALSE
            );
            let mut folder = 1usize as *mut u8;
            let mut child = 2usize as *mut u8;
            assert_eq!(
                FileMenu_GetLastSelectedItemPidls(0, &mut folder, &mut child),
                FALSE
            );
            assert_eq!((folder as usize, child as usize), (1, 2));

            // WM_INITMENUPOPUP must populate the lazy submenu. Its file ID
            // is zero, so only the selected row distinguishes it from Esc.
            assert_eq!(
                FileMenu_ReplaceUsingPidl(h, 44, root.as_ptr(), SHCONTF_FOLDERS, 0),
                1
            );
            let submenu = user::GetSubMenu(h, 0);
            assert_ne!(submenu, 0);
            assert_eq!(user::GetMenuItemCount(submenu), 0);
            for action in [(0, 0), (submenu, 0), (submenu, root.as_ptr() as usize)] {
                ON_CLOSE.with(|s| s.set(action));
                for key in [0x24, 0x27, 0x0d] {
                    assert_ne!(message::PostMessageW(owner, wm::KEYDOWN, key, 0), FALSE);
                }
                assert_eq!(
                    FileMenu_TrackPopupMenuEx(h, 0x100, 10, 10, owner, null()),
                    0
                );
                assert_eq!(crate::teb::last_error(), 0);
                let mut folder = null_mut();
                let mut child = null_mut();
                let selected = FileMenu_GetLastSelectedItemPidls(0, &mut folder, &mut child);
                if action.0 == submenu {
                    assert_eq!(selected, FALSE);
                    assert!(folder.is_null() && child.is_null());
                    if action.1 == 0 {
                        assert_eq!(user::GetMenuItemCount(submenu), 0);
                    } else {
                        assert_eq!(user::GetMenuItemCount(submenu), 1);
                        assert_eq!(user::GetMenuItemID(submenu, 0), 71);
                        assert_eq!(title(submenu, 0), "Root");
                    }
                } else {
                    assert_eq!(selected, TRUE);
                    assert_eq!(user::GetMenuItemID(submenu, 0), 0);
                    assert_eq!(ILIsEqual(folder, branch.as_ptr()), TRUE);
                    assert_eq!(title(submenu, 0), "Leaf");
                    ILFree(folder);
                    ILFree(child);
                }
            }
            ON_CLOSE.with(|s| s.set((0, 0)));
            FileMenu_Destroy(h);
            assert_ne!(window::DestroyWindow(owner), FALSE);
        }
    }

    #[test]
    fn invalidate_removes_only_automatic_separators_and_reloads_primary_source() {
        let _fixture = Fixture::new();
        let root = pidl(r"Q:\FileMenu");
        let branch = pidl(r"Q:\FileMenu\Branch.dir");
        unsafe {
            let h = new_menu();
            assert_eq!(
                FileMenu_AppendItemAW(h, FM_SEPARATOR as LPCWSTR, 7, -1, 0, 0),
                TRUE
            );
            assert_eq!(
                FileMenu_InsertUsingPidl(h, 4, branch.as_ptr(), 0, SHCONTF_NONFOLDERS, 0),
                1
            );
            assert_eq!(FileMenu_AppendFilesForPidl(h, root.as_ptr(), TRUE), 0);
            assert_eq!(user::GetMenuItemCount(h), 4);
            let auto = item_info(h, 3, true).unwrap();
            assert_ne!(auto.kind & MFT_SEPARATOR, 0);
            assert!(drawing_item(auto.data).is_none());
            FileMenu_Invalidate(h);
            assert_eq!(user::GetMenuItemCount(h), 1);
            assert_ne!(item_info(h, 0, true).unwrap().kind & MFT_SEPARATOR, 0);
            assert_eq!(FileMenu_InitMenuPopup(h), TRUE);
            assert_eq!(user::GetMenuItemCount(h), 2);
            assert_eq!(title(h, 1), "Leaf");
            FileMenu_Destroy(h);
        }
    }

    #[test]
    fn repeated_insert_changes_the_next_reload_without_duplicating_rows() {
        let _fixture = Fixture::new();
        let root = pidl(r"Q:\FileMenu");
        let branch = pidl(r"Q:\FileMenu\Branch.dir");
        unsafe {
            let top = new_menu();
            let intermediary = user::CreatePopupMenu();
            let child = new_menu();
            assert_eq!(
                FileMenu_InsertUsingPidl(child, 41, branch.as_ptr(), 0, SHCONTF_NONFOLDERS, 0),
                1
            );
            add(top, "Fixed popup", 1, intermediary);
            assert_eq!(
                user::AppendMenuW(intermediary, 0x10, child, to_wide_z("Files").as_ptr()),
                TRUE
            );
            assert_eq!(FileMenu_FindSubMenuByPidl(top, branch.as_ptr()), child);
            assert_eq!(FileMenu_FindSubMenuByPidl(intermediary, branch.as_ptr()), 0);
            assert_eq!(
                FileMenu_InsertUsingPidl(child, 42, root.as_ptr(), 0, SHCONTF_NONFOLDERS, 0),
                0
            );
            assert_eq!(FileMenu_InitMenuPopup(child), TRUE);
            assert_eq!(user::GetMenuItemCount(child), 1);
            assert_eq!(user::GetMenuItemID(child, 0), 41);
            assert_eq!(title(child, 0), "Leaf");
            assert_eq!(FileMenu_FindSubMenuByPidl(top, branch.as_ptr()), 0);
            assert_eq!(FileMenu_FindSubMenuByPidl(top, root.as_ptr()), child);
            assert_eq!(
                FileMenu_InsertUsingPidl(child, 43, branch.as_ptr(), 0, SHCONTF_NONFOLDERS, 1),
                0
            );
            FileMenu_Invalidate(child);
            assert_eq!(FileMenu_InitMenuPopup(child), TRUE);
            assert_eq!(user::GetMenuItemID(child, 0), 42);
            assert_eq!(title(child, 0), "Root");
            FileMenu_Destroy(top);
            assert_eq!(user::IsMenu(intermediary), FALSE);
            assert_eq!(user::IsMenu(child), FALSE);
        }
    }

    #[test]
    fn empty_folder_filter_and_missing_selection_do_not_fabricate_results() {
        let _fixture = Fixture::new();
        let branch = pidl(r"Q:\FileMenu\Branch.dir");
        unsafe {
            let h = new_menu();
            assert_eq!(
                FileMenu_AddFilesForPidl(
                    h,
                    0,
                    12,
                    branch.as_ptr(),
                    FMF_NO_EMPTY_ITEM,
                    SHCONTF_FOLDERS,
                    0
                ),
                0
            );
            assert_eq!(user::GetMenuItemCount(h), 0);
            assert_eq!(
                FileMenu_ReplaceUsingPidl(h, 13, branch.as_ptr(), SHCONTF_FOLDERS, 0),
                1
            );
            assert_eq!(title(h, 0), "(empty)");
            assert_eq!(FileMenu_HandleMenuChar(h, b'(' as usize), 0);
            let mut root = 0x1234usize as *mut u8;
            let mut child = 0x5678usize as *mut u8;
            assert_eq!(
                FileMenu_GetLastSelectedItemPidls(0, &mut root, &mut child),
                FALSE
            );
            assert_eq!((root as usize, child as usize), (0x1234, 0x5678));
            FileMenu_Destroy(h);
        }
    }

    thread_local! {
        static CALL_MENU: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    unsafe extern "win64" fn replace_during_callback(parent: *const u8, child: *const u8) {
        let h = CALL_MENU.with(std::cell::Cell::get);
        FileMenu_Invalidate(h);
        if FileMenu_ReplaceUsingPidl(h, 91, parent, SHCONTF_NONFOLDERS, 0) == 1
            && read_pidl_bytes(child).is_some()
        {
            CALLS.with(|c| c.set(c.get() + 1));
        }
    }

    #[test]
    fn nested_replacement_outlives_the_enumeration_that_invoked_it() {
        let _fixture = Fixture::new();
        let root = pidl(r"Q:\FileMenu");
        let callback = replace_during_callback as *const () as usize;
        crate::register_native_va(callback as u64, callback);
        unsafe {
            let h = new_menu();
            CALL_MENU.with(|m| m.set(h));
            CALLS.with(|c| c.set(0));
            assert_eq!(
                FileMenu_InsertUsingPidl(h, 90, root.as_ptr(), 0, SHCONTF_FOLDERS, callback),
                0
            );
            assert_eq!(CALLS.with(std::cell::Cell::get), 1);
            assert_eq!(FileMenu_InitMenuPopup(h), TRUE);
            assert_eq!(user::GetMenuItemCount(h), 1);
            assert_eq!(user::GetMenuItemID(h, 0), 91);
            assert_eq!(title(h, 0), "Root");
            let state = menus();
            assert_eq!(state[&h].items.len(), 1);
            assert!(state[&h].initialized && state[&h].loading.is_none());
            drop(state);
            FileMenu_Destroy(h);
        }
    }

    unsafe extern "win64" fn detach_during_callback(_: *const u8, _: *const u8) {
        let h = CALL_MENU.with(std::cell::Cell::get);
        let info = MenuInfo {
            size: 40,
            mask: MIM_MENUDATA,
            ..Default::default()
        };
        if user::SetMenuInfo(h, std::ptr::addr_of!(info).cast()) != FALSE {
            CALLS.with(|c| c.set(c.get() + 1));
        }
    }

    #[test]
    fn interrupted_enumeration_rolls_back_its_own_rows_and_can_retry() {
        let _fixture = Fixture::new();
        let root = pidl(r"Q:\FileMenu");
        let callback = detach_during_callback as *const () as usize;
        crate::register_native_va(callback as u64, callback);
        unsafe {
            let h = new_menu();
            CALL_MENU.with(|m| m.set(h));
            CALLS.with(|c| c.set(0));
            add(h, "Fixed", 99, 0);
            let original = menus().get(&h).unwrap().descriptor();
            assert_eq!(
                FileMenu_InsertUsingPidl(h, 10, root.as_ptr(), 0, SHCONTF_FOLDERS, callback),
                0
            );
            assert_eq!(CALLS.with(std::cell::Cell::get), 1);
            assert_eq!(user::GetMenuItemCount(h), 1);
            assert_eq!(
                user::SetMenuInfo(h, std::ptr::addr_of!(original).cast()),
                TRUE
            );
            assert_eq!(
                FileMenu_InsertUsingPidl(h, 11, root.as_ptr(), 0, SHCONTF_NONFOLDERS, 0),
                1
            );
            assert_eq!(user::GetMenuItemCount(h), 2);
            assert_eq!(user::GetMenuItemID(h, 0), 99);
            assert_eq!(user::GetMenuItemID(h, 1), 11);
            FileMenu_Destroy(h);
        }
    }

    unsafe extern "win64" fn abort_after_first(parent: *const u8, child: *const u8) {
        let h = CALL_MENU.with(std::cell::Cell::get);
        if read_pidl_bytes(parent).is_some()
            && read_pidl_bytes(child).is_some()
            && FileMenu_InitMenuPopup(h) == FALSE
        {
            CALLS.with(|c| c.set(c.get() + 1));
        }
        FileMenu_AbortInitMenu();
    }

    unsafe extern "win64" fn destroy_during_callback(parent: *const u8, child: *const u8) {
        let h = CALL_MENU.with(std::cell::Cell::get);
        FileMenu_Destroy(h);
        if read_pidl_bytes(parent).is_some() && read_pidl_bytes(child).is_some() {
            CALLS.with(|c| c.set(c.get() + 1));
        }
    }

    #[test]
    fn guest_callbacks_can_cancel_and_destroy_without_stale_publication() {
        let _fixture = Fixture::new();
        let root = pidl(r"Q:\FileMenu");
        let all = SHCONTF_FOLDERS | SHCONTF_NONFOLDERS;
        let abort = abort_after_first as *const () as usize;
        let destroy = destroy_during_callback as *const () as usize;
        crate::register_native_va(abort as u64, abort);
        crate::register_native_va(destroy as u64, destroy);
        unsafe {
            let h = new_menu();
            CALL_MENU.with(|m| m.set(h));
            CALLS.with(|c| c.set(0));
            assert_eq!(
                FileMenu_AddFilesForPidl(h, 0, 700, root.as_ptr(), 0, all, abort),
                1
            );
            assert_eq!(CALLS.with(std::cell::Cell::get), 1);
            assert_eq!(user::GetMenuItemCount(h), 1);
            assert_eq!(FileMenu_ReplaceUsingPidl(h, 800, root.as_ptr(), all, 0), 2);
            assert_eq!(user::GetMenuItemCount(h), 2);
            assert_eq!(
                FileMenu_ReplaceUsingPidl(h, 900, root.as_ptr(), all, destroy),
                0
            );
            assert_eq!(CALLS.with(std::cell::Cell::get), 2);
            assert_eq!(user::IsMenu(h), FALSE);
            assert!(!menus().contains_key(&h));
        }
    }
}
